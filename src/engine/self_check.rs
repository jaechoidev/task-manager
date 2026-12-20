//! The developer's self-check: during its call, the agent in the develop
//! step asks the engine to build and test its work, and gets the result back
//! in the same call.
//!
//! The agent can't do it itself. Its sandbox blocks the build, the unit
//! tests and the simulator: even `xcrun` fails there, because it can't write
//! its cache file in `/tmp`. So the engine runs the check outside the
//! sandbox, as it runs the verify step, and the agent's own confinement
//! stays as it is.
//!
//! How the agent asks: the call is given one MCP tool, `self_check`, from a
//! server named `factory`. The agent's program starts that server as its own
//! child, `factory self-check-mcp`, and talks to it over stdin and stdout.
//! Claude Code and Codex both start an MCP server outside the confinement
//! they put the agent in, so the server can write where the agent can't. It
//! runs nothing itself: it writes the request into a folder of the run, next
//! to the call's other files, and waits for the answer there. The engine
//! looks in that folder for as long as the call runs, runs the check, and
//! writes the answer back.
//!
//! A check runs the workflow's check of the issue's flows, as
//! `check/verify-flows` defines it: `./verify.sh --only <flows>`, with the
//! issue's flows or those of them the agent named. It holds one slot of each
//! pool that check names, on this Mac, for as long as it runs and no longer.
//! A full run's flows may go to a lent Mac, but these never do. One call may
//! have `MAX_SELF_CHECKS_PER_CALL` of them.
//!
//! A self-check runs only a change the engine would accept after the call:
//! git history untouched, nothing in `.maestro/`, nothing outside the issue's
//! scope, apart from the older flows an accepted flow change request lets the
//! round edit. So it never runs a `verify.sh` the agent edited, unless the
//! scope allows that edit and verify would run it as well. In a conflict
//! round with the base branch the conflicted files may change, wherever they
//! are, and nothing else may.
//!
//! The time a call waits on its self-checks is not its own: the engine works
//! and the agent waits. So the clock of the call's limit stops from the
//! moment the engine takes a request until it answers, up to `most_added`
//! in all. The agent gets its whole limit for its own work.

use super::agent;
use super::lock;
use super::proc;
use super::providers::{Candidate, Cli};
use super::util;
use super::workflow::{Role, Step};
use super::{code_list, first_line, git, last_line, locked_flows, minutes, outside_scope, seconds, slot_env, tail, Evidence, Run, COULD_NOT_RUN};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How many self-checks one develop call may have. A request after that is
/// answered that the cap is reached.
pub const MAX_SELF_CHECKS_PER_CALL: u32 = 3;

/// How long a self-check waits for a free simulator. After that it answers
/// that none is free, and the call goes on.
const SLOT_WAIT: Duration = Duration::from_secs(120);

/// A self-check's own limit: its step's `timeout_minutes`, or 20.
fn check_timeout(check: &Step) -> Duration {
    minutes(check.def.timeout_minutes.unwrap_or(20))
}

/// The most a call's self-checks may add to its limit: each check it may
/// have, with its wait for a simulator, at the check's own limit. So a call
/// that uses all its checks to the full still gets its whole limit for its
/// own work, and no call runs forever.
pub fn most_added(check: &Step) -> Duration {
    (check_timeout(check) + SLOT_WAIT) * MAX_SELF_CHECKS_PER_CALL
}

/// How often the engine looks for a request, and the server for an answer.
const POLL: Duration = Duration::from_millis(250);

/// The MCP server's name, and the name of its one tool.
const SERVER: &str = "factory";
const TOOL: &str = "self_check";

/// The tool as Claude Code names it, for `--allowedTools`.
pub const CLAUDE_TOOL: &str = "mcp__factory__self_check";

/// The step name a self-check is recorded under.
const STEP: &str = "self-check";

/// What a refused or unanswered agent is told to do instead.
const HAND_OVER: &str = "Hand over your work when it is ready: the engine runs verify after you finish.";

/// How an agent's program starts the server, and where requests go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    /// This program, `factory`.
    pub program: PathBuf,
    /// The folder requests and answers go through.
    pub dir: PathBuf,
    /// How long the server waits for an answer: as long as the call may run,
    /// with all that its self-checks may add to its limit. So the server
    /// never gives up on a check while the call may still wait for it.
    pub wait: Duration,
}

impl Server {
    fn args(&self) -> Vec<String> {
        vec!["self-check-mcp".into(), "--dir".into(), self.dir.display().to_string(), "--wait-seconds".into(), self.wait.as_secs().to_string()]
    }

    /// How long the agent's program lets one use of the tool run: a minute
    /// past the server's own wait, so the server's answer always comes first.
    fn tool_timeout(&self) -> Duration {
        self.wait + Duration::from_secs(60)
    }

    /// The `--mcp-config` for Claude Code. Its `timeout` raises the limit on
    /// one use of the tool, and the limit on a quiet one with it.
    pub fn claude_config(&self) -> String {
        let server = json!({ "type": "stdio", "command": self.program.display().to_string(), "args": self.args(), "timeout": self.tool_timeout().as_millis() as u64 });
        json!({ "mcpServers": { SERVER: server } }).to_string()
    }

    /// The `-c` overrides for Codex. `codex exec` asks nobody, so a tool that
    /// needs approval would be refused: this one is approved.
    pub fn codex_overrides(&self) -> Vec<String> {
        // A JSON string, or list of strings, is a TOML one too.
        let set = |field: &str, value: Value| ["-c".to_string(), format!("mcp_servers.{SERVER}.{field}={value}")];
        [
            set("command", Value::from(self.program.display().to_string())),
            set("args", Value::from(self.args())),
            set("tool_timeout_sec", Value::from(self.tool_timeout().as_secs())),
            set("default_tools_approval_mode", Value::from("approve")),
        ]
        .concat()
    }
}

/// What the agent asked for, as the server passes it on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// The flows to run. None runs the issue's flows, an empty list none.
    #[serde(default)]
    pub flows: Option<Vec<String>>,
}

/// The engine's answer, as the agent reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    /// The check did not run.
    pub refused: bool,
}

impl Answer {
    fn ran(text: String) -> Answer {
        Answer { text, refused: false }
    }

    fn refused(text: impl Into<String>) -> Answer {
        Answer { text: text.into(), refused: true }
    }
}

const REQUEST: &str = ".request.json";
const ANSWER: &str = ".answer.json";

/// Writes a file whole or not at all, so the other side never reads half.
fn write_whole(path: &Path, text: &str) -> Result<()> {
    let part = path.with_extension("part");
    std::fs::write(&part, text).with_context(|| format!("writing {}", part.display()))?;
    std::fs::rename(&part, path).with_context(|| format!("writing {}", path.display()))
}

/// The server's side: hands the request to the engine and waits for its
/// answer, for as long as `wait`.
fn ask_engine(dir: &Path, id: &str, request: &Request, wait: Duration) -> Answer {
    let sent = serde_json::to_string(request).map_err(anyhow::Error::from).and_then(|text| write_whole(&dir.join(format!("{id}{REQUEST}")), &text));
    if let Err(e) = sent {
        return Answer::refused(format!("The request could not be passed to the engine: {e:#}. {HAND_OVER}"));
    }
    let answer = dir.join(format!("{id}{ANSWER}"));
    let started = Instant::now();
    loop {
        if let Some(found) = std::fs::read_to_string(&answer).ok().and_then(|text| serde_json::from_str::<Answer>(&text).ok()) {
            return found;
        }
        if started.elapsed() >= wait {
            return Answer::refused(format!("The engine did not answer within {} minutes. {HAND_OVER}", wait.as_secs() / 60));
        }
        std::thread::sleep(POLL);
    }
}

/// The engine's side: the requests in the folder that are not in `seen`,
/// oldest first, each read or with why it could not be.
fn requests(dir: &Path, seen: &BTreeSet<String>) -> Vec<(String, std::result::Result<Request, String>)> {
    let mut ids: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().and_then(|name| name.strip_suffix(REQUEST)).map(str::to_string))
        .filter(|id| !seen.contains(id))
        .collect();
    ids.sort();
    ids.into_iter()
        .map(|id| {
            let read = std::fs::read_to_string(dir.join(format!("{id}{REQUEST}"))).map_err(|e| e.to_string()).and_then(|text| serde_json::from_str::<Request>(&text).map_err(|e| e.to_string()));
            (id, read)
        })
        .collect()
}

fn answer(dir: &Path, id: &str, answer: &Answer) -> Result<()> {
    write_whole(&dir.join(format!("{id}{ANSWER}")), &serde_json::to_string(answer)?)
}

/// The flows a check runs: the issue's own, or those of them the agent
/// named, by path or by file name. A name that is none of the issue's flows
/// refuses the request, so only the engine's own paths reach the command.
pub fn pick_flows(named: Option<&[String]>, issue: &[String]) -> std::result::Result<Vec<String>, String> {
    let Some(named) = named else {
        return Ok(issue.to_vec());
    };
    let (mut picked, mut unknown): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for name in named {
        let name = name.trim().trim_start_matches("./");
        let found: Vec<&String> = issue.iter().filter(|path| path.as_str() == name || Path::new(path.as_str()).file_name().and_then(|file| file.to_str()) == Some(name)).collect();
        if found.is_empty() {
            unknown.push(format!("`{name}`"));
        }
        for path in found {
            if !picked.contains(path) {
                picked.push(path.clone());
            }
        }
    }
    if unknown.is_empty() {
        return Ok(picked);
    }
    let known = if issue.is_empty() {
        "This issue has no flows, so leave `flows` out or pass an empty list.".to_string()
    } else {
        format!("Name some of these, or leave `flows` out to run them all: {}.", issue.iter().map(|path| format!("`{path}`")).collect::<Vec<_>>().join(", "))
    };
    Err(format!("The check did not run, and it does not count: {} {} not among this issue's flows. {known}", unknown.join(", "), if unknown.len() == 1 { "is" } else { "are" }))
}

/// The self-checks one call has had, against the cap.
#[derive(Debug, Default)]
pub struct Tally {
    ran: u32,
}

impl Tally {
    /// The number the next check would get, from 1, or why it may not run.
    pub fn next(&self) -> std::result::Result<u32, String> {
        if self.ran >= MAX_SELF_CHECKS_PER_CALL {
            return Err(format!("The cap is reached: you have had all {MAX_SELF_CHECKS_PER_CALL} self-checks of this call, so this one did not run. {HAND_OVER}"));
        }
        Ok(self.ran + 1)
    }

    /// Counts a check that runs, and gives its number.
    fn count(&mut self) -> u32 {
        self.ran += 1;
        self.ran
    }
}

/// The line the log gets when a call's limit moved: what its self-checks
/// took so far, and the limit now. `base` is the call's own limit.
fn extended(base: Duration, added: Duration, most: Duration) -> String {
    let span = util::span;
    let line = format!("self-checks took {} so far, so the call's limit moves from {} to {}", span(added), span(base), span(base + added));
    if added >= most {
        format!("{line}, the most it may run")
    } else {
        line
    }
}

/// What the agent is told it has left after check `n`.
fn left(n: u32) -> String {
    match MAX_SELF_CHECKS_PER_CALL.saturating_sub(n) {
        0 => "That was the last self-check of this call.".to_string(),
        1 => "You have 1 self-check left in this call.".to_string(),
        more => format!("You have {more} self-checks left in this call."),
    }
}

/// The last `count` lines of a log.
fn last_lines(path: &Path, count: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(count)..].join("\n").trim().to_string()
}

/// The tool, as `tools/list` gives it.
fn tool() -> Value {
    let description = format!(
        "Checks your work as it is now, outside your sandbox. The engine runs the project's `./verify.sh --only`, which builds the app, runs the unit tests, then runs acceptance flows on one of this Mac's simulators, and answers with how it went and the end of its output. Without `flows` it runs this issue's flows. Name some of them in `flows` to run only those, or pass an empty list to only build and run the unit tests. It takes some minutes. At most {MAX_SELF_CHECKS_PER_CALL} per call."
    );
    json!({
        "name": TOOL,
        "title": "Check my work",
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "flows": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Some of this issue's flow files, by path or file name. Leave it out to run all of them. An empty list runs none."
                }
            },
            "additionalProperties": false
        },
        // It changes none of the agent's files and reaches nothing beyond
        // this Mac. Codex runs a tool with these hints without asking.
        "annotations": { "title": "Check my work", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
    })
}

/// The request in a call's arguments. `flows` may be left out, or null.
fn request_of(arguments: Option<&Value>) -> std::result::Result<Request, String> {
    let wrong = || "The check did not run: `flows` must be a list of flow file names.".to_string();
    match arguments.and_then(|arguments| arguments.get("flows")) {
        None | Some(Value::Null) => Ok(Request { flows: None }),
        Some(Value::Array(items)) => items.iter().map(|item| item.as_str().map(str::to_string)).collect::<Option<Vec<_>>>().map(|flows| Request { flows: Some(flows) }).ok_or_else(wrong),
        Some(_) => Err(wrong()),
    }
}

/// One use of the tool, as a `tools/call` result.
fn call_tool(dir: &Path, id: &str, params: &Value, wait: Duration) -> Value {
    let answer = match params.get("name").and_then(Value::as_str) {
        Some(TOOL) => match request_of(params.get("arguments")) {
            Ok(request) => ask_engine(dir, id, &request, wait),
            Err(why) => Answer::refused(why),
        },
        other => Answer::refused(format!("There is no tool {}. This server has only `{TOOL}`.", other.unwrap_or("without a name"))),
    };
    json!({ "content": [{ "type": "text", "text": answer.text }], "isError": answer.refused })
}

/// The answer to `initialize`. The version the client asks for is the one
/// answered: this server's few messages are the same in each.
fn initialized(message: &Value) -> Value {
    let version = message.pointer("/params/protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18");
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") }
    })
}

fn send(out: &Mutex<impl Write>, message: &Value) {
    // A client that is gone can't be told anything.
    if let Ok(mut out) = out.lock() {
        let _ = writeln!(out, "{message}").and_then(|()| out.flush());
    }
}

/// Serves the tool over stdin and stdout until the agent's program closes
/// stdin. `factory self-check-mcp` runs this.
pub fn serve(dir: &Path, wait: Duration) -> Result<()> {
    serve_on(std::io::stdin().lock(), Arc::new(Mutex::new(std::io::stdout())), dir, wait)
}

/// Serves MCP's JSON-RPC, one message to a line. A use of the tool is
/// answered from its own thread, so the server still answers a ping while a
/// check runs. When the input ends, the server ends with it.
fn serve_on<W: Write + Send + 'static>(input: impl BufRead, out: Arc<Mutex<W>>, dir: &Path, wait: Duration) -> Result<()> {
    let mut calls = 0u32;
    for line in input.lines() {
        let line = line.context("reading from the agent's program")?;
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(e) => {
                send(&out, &json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("not JSON: {e}") } }));
                continue;
            }
        };
        // A notification, or a reply to the client's own request, wants no answer.
        let (Some(id), Some(method)) = (message.get("id").cloned(), message.get("method").and_then(Value::as_str)) else {
            continue;
        };
        let result = match method {
            "initialize" => initialized(&message),
            "ping" => json!({}),
            "tools/list" => json!({ "tools": [tool()] }),
            "tools/call" => {
                calls += 1;
                // Unique among this server's requests, and in the order they came.
                let name = format!("{}-{calls:04}", std::process::id());
                let (out, dir, params) = (out.clone(), dir.to_path_buf(), message.get("params").cloned().unwrap_or(Value::Null));
                std::thread::spawn(move || {
                    let result = call_tool(&dir, &name, &params, wait);
                    send(&out, &json!({ "jsonrpc": "2.0", "id": id, "result": result }));
                });
                continue;
            }
            other => {
                send(&out, &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("no method {other}") } }));
                continue;
            }
        };
        send(&out, &json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }
    Ok(())
}

impl Run<'_> {
    /// The self-check a call is given: for the developer, answered by Claude
    /// or Codex, when the workflow has a check of the issue's flows. Its
    /// folder starts empty. Returns the server and that check.
    pub(super) fn self_check_for(&self, step: &Step, by: &Candidate, stem: &str, timeout: Duration) -> Result<Option<(Server, &Step)>> {
        let Some(check) = self.self_check_step.as_ref().filter(|_| step.def.role == Some(Role::Dev)) else {
            return Ok(None);
        };
        if !matches!(by.runner.cli, Cli::Claude | Cli::Codex) {
            return Ok(None);
        }
        let program = std::env::current_exe().context("finding this program, for the self-check")?;
        let dir = self.run_dir.join(format!("{stem}.self-check"));
        // A run picked up after an interruption may meet this call's
        // requests from before. They were for that process.
        if dir.exists() {
            std::fs::remove_dir_all(&dir).with_context(|| format!("clearing {}", dir.display()))?;
        }
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(Some((Server { program, dir, wait: timeout + most_added(check) }, check)))
    }

    /// What the developer's prompt says about the self-check: how to ask,
    /// what it runs and how often it may. Without one, that it may try
    /// `./verify.sh` itself.
    pub(super) fn self_check_note(&self) -> String {
        let Some(check) = &self.self_check_step else {
            return "You may run `./verify.sh`, which builds the app, runs the unit tests in `Tests/` and runs the flows on a simulator. If the sandbox blocks it, set `verify_ran` to `blocked` and carry on. The engine runs it again after you finish, and that run is the one that counts.".to_string();
        };
        let command = check.def.run.as_deref().unwrap_or("").replace("{{issue_flows}}", "<flows>").replace("{{new_flows}}", "<new flows>");
        let flows = self.issue_flows();
        let which = if flows.is_empty() {
            "This issue has no flows, so it builds the app and runs the unit tests.".to_string()
        } else {
            format!(
                "- Without `flows`, it runs this issue's flows: {}.\n- To run only some of them, name them in `flows`. An empty list only builds the app and runs the unit tests.",
                flows.iter().map(|flow| format!("`{flow}`")).collect::<Vec<_>>().join(", ")
            )
        };
        let open = self.open_flow_edits();
        let accepted = if self.conflict_left.is_some() {
            "It checks only a change the engine would accept in this round: the conflicted files, and nothing else.".to_string()
        } else if open.is_empty() {
            "It checks only a change the engine would accept: nothing in `.maestro/` and nothing outside the scope.".to_string()
        } else {
            format!("It checks only a change the engine would accept: nothing in `.maestro/` but {}, and nothing else outside the scope.", code_list(&open))
        };
        format!(
            "Your sandbox can't build the app, run the unit tests or start a simulator. The engine can. Call the `self_check` tool, and the engine checks your work as it is now, outside your sandbox: it runs `{command}` on one of this Mac's simulators, which builds the app, runs the unit tests, then runs the flows. It answers in the same call, after some minutes, with how it went and the end of its output.\n\n{which}\n- You may ask at most {MAX_SELF_CHECKS_PER_CALL} times in this call. A request that finds no free simulator doesn't count: try again later, or hand over.\n- {accepted}\n\nIf you changed code or tests, ask for a self-check before you hand over, so a broken build, a failing test or a failing flow is caught now and not in a later round. Fix what it finds. Set `verify_ran` to what your last self-check said, `passed` or `failed`, or to `not_run` if you asked for none. The engine runs verify again after you finish, and that run is the one that counts."
        )
    }

    /// Makes the developer's call and serves the self-checks it asks for
    /// while it runs. The call runs in a thread of its own. This one looks
    /// for requests and runs each check, one at a time, and stops a check
    /// the moment the call ends. While a request waits for its answer, the
    /// clock of the call's limit stops, through the call's `extra`.
    pub(super) fn call_with_self_checks(&self, name: &str, call: &agent::Call, check: &Step) -> Result<agent::Reply> {
        let server = call.self_check.ok_or_else(|| anyhow!("the {name} call was given no self-check"))?;
        std::thread::scope(|scope| {
            let agent = scope.spawn(|| agent::call(call));
            let ended = || agent.is_finished();
            let mut tally = Tally::default();
            let mut seen = BTreeSet::new();
            while !ended() {
                for (id, request) in requests(&server.dir, &seen) {
                    seen.insert(id.clone());
                    if let Some(extra) = call.extra {
                        extra.wait();
                    }
                    let reply = match request {
                        Ok(request) => self.self_check(name, call.stem, check, &mut tally, &request, &ended),
                        Err(why) => Answer::refused(format!("The engine could not read the request: {why}. {HAND_OVER}")),
                    };
                    if let Err(e) = answer(&server.dir, &id, &reply) {
                        println!("  {name}: could not answer a self-check: {e:#}");
                    }
                    if let Some(extra) = call.extra {
                        let (this, all) = extra.done();
                        // A request answered at once moves nothing worth a line.
                        if this >= Duration::from_secs(1) && !ended() {
                            println!("  {name}: {}", extended(call.timeout, all, extra.most()));
                        }
                    }
                }
                std::thread::sleep(POLL);
            }
            agent.join().unwrap_or_else(|_| Err(anyhow!("the {name} call stopped with a panic")))
        })
    }

    /// One self-check, answered. Whatever goes wrong is said to the agent,
    /// which goes on with its work.
    fn self_check(&self, name: &str, stem: &str, check: &Step, tally: &mut Tally, request: &Request, ended: &dyn Fn() -> bool) -> Answer {
        match self.try_self_check(name, stem, check, tally, request, ended) {
            Ok(reply) => reply,
            Err(e) => {
                println!("  {name}: self-check could not run: {e:#}");
                Answer::refused(format!("The engine could not run the check: {e:#}. {HAND_OVER}"))
            }
        }
    }

    fn try_self_check(&self, name: &str, stem: &str, check: &Step, tally: &mut Tally, request: &Request, ended: &dyn Fn() -> bool) -> Result<Answer> {
        if let Err(why) = tally.next() {
            println!("  {name}: self-check refused, the cap of {MAX_SELF_CHECKS_PER_CALL} is reached");
            return Ok(Answer::refused(why));
        }
        let flows = match pick_flows(request.flows.as_deref(), &self.issue_flows()) {
            Ok(flows) => flows,
            Err(why) => {
                println!("  {name}: self-check refused, it named flows that are not the issue's");
                return Ok(Answer::refused(why));
            }
        };
        if let Some(why) = self.not_checkable()? {
            println!("  {name}: self-check refused, {}", first_line(&why));
            return Ok(Answer::refused(format!(
                "The check did not run, and it does not count: {why}. A self-check runs outside your sandbox, so it runs only a change the engine would accept. Undo that, then ask again."
            )));
        }
        let who = self.holding(&format!("{name}, self-check"));
        let (held, env) = match self.self_check_slots(name, check, &who, ended)? {
            Ok(taken) => taken,
            Err(_) if ended() => return Ok(Answer::refused("The call ended before a check could start.")),
            Err(pool) => {
                let wait = SLOT_WAIT.as_secs() / 60;
                println!("  {name}: self-check not run, no {pool} was free within {wait} min");
                return Ok(Answer::refused(format!(
                    "No {pool} was free within {wait} minutes, so the check did not run, and it does not count. Try again later, or hand over: the engine runs verify after you finish."
                )));
            }
        };
        let n = tally.count();
        // Filled as check() fills it. Every flow is one of the engine's own
        // paths, checked to be a plain file name before the run began.
        let quoted = |paths: &[String]| paths.iter().map(|f| format!("'{f}'")).collect::<Vec<_>>().join(" ");
        let template = check.def.run.clone().unwrap_or_default();
        let command = template.replace("{{new_flows}}", &quoted(&self.flow_paths(true))).replace("{{issue_flows}}", &quoted(&flows));
        let stdout = self.run_dir.join(format!("{stem}.self-check-{n}.stdout.log"));
        let stderr = self.run_dir.join(format!("{stem}.self-check-{n}.stderr.log"));
        let timeout = check_timeout(check);
        let outcome = proc::run_until(
            &proc::Spec {
                program: "/bin/sh",
                args: vec!["-c".into(), command.clone()],
                cwd: &self.worktree,
                stdin: None,
                stdout: &stdout,
                stderr: &stderr,
                timeout,
                env,
                // Only `device_env` sets the simulator. With no flows runner,
                // verify.sh runs every flow here, never on a lent Mac.
                unset: vec!["FACTORY_SIMULATOR".to_string(), "FACTORY_FLOWS_RUNNER".to_string()],
            },
            ended,
        )?;
        drop(held);

        let mark = |verdict: &str| {
            let files = [None, None, Some(stdout.as_path()), Some(stderr.as_path())];
            self.record(check, STEP, n, verdict, Evidence { outcome: Some(&outcome), files, session: None, by: None })
        };
        let of = format!("{n} of {MAX_SELF_CHECKS_PER_CALL}");
        let took = seconds(outcome.duration);
        if outcome.exit_code.is_none() && !outcome.timed_out && ended() {
            mark("stopped")?;
            println!("  {name}: self-check {of} stopped after {took}, the call ended");
            return Ok(Answer::refused("The call ended before the check did."));
        }
        if outcome.ok() {
            mark("pass")?;
            println!("  {name}: self-check {of} passed in {took}");
            return Ok(Answer::ran(format!(
                "Self-check {of} passed in {took}: `{command}` exited 0 on your work as it is now.\n\nThe end of its output:\n\n```\n{}\n```\n\n{} The engine runs verify again after you hand over, and that run is the one that counts.",
                last_lines(&stdout, 15),
                left(n)
            )));
        }
        mark("fail")?;
        if outcome.timed_out {
            let limit = util::span(timeout);
            println!("  {name}: self-check {of} timed out after {limit}");
            return Ok(Answer::ran(format!("Self-check {of} timed out after {limit}: `{command}` was stopped. A hang is rarely something a change fixes. {}", left(n))));
        }
        if outcome.exit_code == Some(COULD_NOT_RUN) {
            let why = last_line(&[&stdout, &stderr]);
            println!("  {name}: self-check {of} couldn't run: {why}");
            return Ok(Answer::ran(format!("Self-check {of} couldn't run: {why}. That says nothing about your work. {}", left(n))));
        }
        let why = match outcome.exit_code {
            Some(code) => format!("exit code {code}"),
            None => "killed by a signal".to_string(),
        };
        println!("  {name}: self-check {of} failed in {took}, {why}");
        let mut shown = tail(&stdout);
        let errors = tail(&stderr);
        if !errors.is_empty() {
            shown.push_str("\n\n--- stderr ---\n");
            shown.push_str(&errors);
        }
        Ok(Answer::ran(format!(
            "Self-check {of} failed in {took}: `{command}` ended with {why}, on your work as it is now.\n\nThe end of its output:\n\n```\n{shown}\n```\n\nWhat it wrote is in your directory, under `build/`. When flows ran, Maestro's report and its screenshots of each failure are under `build/verify/`. Fix what failed. {}",
            left(n)
        )))
    }

    /// Why the worktree as it is now may not be checked: a change the engine
    /// would turn down after the call, as `develop` does. None when it may be.
    fn not_checkable(&self) -> Result<Option<String>> {
        if let Some(problem) = self.history_changed("you")? {
            return Ok(Some(problem));
        }
        // In a conflict round the conflicted files may change, wherever they
        // are, and nothing else may.
        if let Some(left) = &self.conflict_left {
            let allowed = self.conflict.as_ref().map(|c| c.files.clone()).unwrap_or_default();
            let changed = git::changed_between(&self.worktree, left, &git::snapshot(&self.worktree)?)?;
            let other: Vec<String> = changed.into_iter().filter(|f| !allowed.contains(f)).collect();
            if !other.is_empty() {
                return Ok(Some(format!("in this conflict round you may change only the files that conflicted, and you changed {}", other.join(", "))));
            }
            return Ok(None);
        }
        let changed = git::changed_now(&self.worktree, &self.expected)?;
        // Older flows an accepted flow change request lets this round edit.
        let open = self.open_flow_edits();
        let flows = locked_flows(&changed, &open, &|f| self.worktree.join(f).is_file());
        if !flows.is_empty() {
            return Ok(Some(format!("acceptance flows are locked, but your change touches {flows:?}")));
        }
        let outside: Vec<String> = outside_scope(&changed, &self.issue.marker.scope).into_iter().filter(|f| !open.contains(f)).collect();
        if !outside.is_empty() {
            return Ok(Some(format!("you changed files outside the issue's scope: {}", outside.join(", "))));
        }
        Ok(None)
    }

    /// One slot of each pool the check names, taken in the order check()
    /// takes them, and what the command is told about them. Waits at most
    /// `SLOT_WAIT` for all of them, and not once the call has ended. Err is
    /// the pool that had no slot free in time.
    #[allow(clippy::type_complexity)]
    fn self_check_slots(&self, name: &str, check: &Step, who: &lock::Who, ended: &dyn Fn() -> bool) -> Result<std::result::Result<(Vec<lock::Held>, Vec<(String, String)>), String>> {
        let mut wanted = check.def.locks.clone();
        wanted.sort();
        wanted.dedup();
        let deadline = Instant::now() + SLOT_WAIT;
        let mut held = Vec::new();
        let mut env = self.device_env();
        let waited = std::cell::Cell::new(false);
        for pool in &wanted {
            let size = self.config.pool(pool);
            let on_wait = || {
                waited.set(true);
                let _ = self.store.set_stage(&self.repo, self.issue.number, name, "waiting", Some(&format!("a free {pool} for a self-check: all {size} are in use")));
            };
            let taken = lock::acquire_slot_until(&self.home, pool, size, Some(who), deadline, ended, &on_wait)?;
            let Some((slot_held, slot)) = taken else {
                if waited.get() {
                    self.store.set_stage(&self.repo, self.issue.number, name, "running", None)?;
                }
                return Ok(Err(pool.clone()));
            };
            held.push(slot_held);
            env.extend(slot_env(pool, &[slot]));
        }
        if waited.get() {
            self.store.set_stage(&self.repo, self.issue.number, name, "running", None)?;
        }
        Ok(Ok((held, env)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[&str]) -> Vec<String> {
        list.iter().map(|flow| format!(".maestro/{flow}.yaml")).collect()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_check_runs_the_issue_s_flows_or_those_of_them_named() {
        let issue = paths(&["add", "list"]);
        // Nothing named: all of them. An empty list: none.
        assert_eq!(pick_flows(None, &issue), Ok(issue.clone()));
        assert_eq!(pick_flows(Some(&[]), &issue), Ok(Vec::new()));
        // By path or by file name, each once, in the order named.
        assert_eq!(pick_flows(Some(&names(&["list.yaml", "./.maestro/add.yaml", ".maestro/list.yaml"])), &issue), Ok(paths(&["list", "add"])));
        // Anything else is refused, and the answer says what may be named.
        let refused = pick_flows(Some(&names(&["other.yaml", "add.yaml", "x; rm -rf ."])), &issue).unwrap_err();
        assert!(refused.contains("`other.yaml`, `x; rm -rf .` are not among this issue's flows"), "{refused}");
        assert!(refused.contains("`.maestro/add.yaml`, `.maestro/list.yaml`"), "{refused}");
        assert!(pick_flows(Some(&names(&["a.yaml"])), &[]).unwrap_err().contains("This issue has no flows"));
        // A folder is not a flow.
        assert!(pick_flows(Some(&names(&[".maestro"])), &issue).is_err());
    }

    #[test]
    fn a_call_has_three_checks_and_a_fourth_is_refused() {
        assert_eq!(MAX_SELF_CHECKS_PER_CALL, 3);
        let mut tally = Tally::default();
        for n in 1..=3 {
            assert_eq!(tally.next(), Ok(n));
            // A request that does not run, as one with no simulator free, counts nothing.
            assert_eq!(tally.next(), Ok(n));
            assert_eq!(tally.count(), n);
        }
        let refused = tally.next().unwrap_err();
        assert!(refused.contains("cap is reached") && refused.contains("all 3 self-checks"), "{refused}");
        assert_eq!((left(1), left(2), left(3)), ("You have 2 self-checks left in this call.".to_string(), "You have 1 self-check left in this call.".to_string(), "That was the last self-check of this call.".to_string()));
    }

    /// The workflow's check of the issue's flows, as the built-in module
    /// defines it, with this limit.
    fn verify_flows(minutes: Option<u64>) -> Step {
        let text = crate::engine::workflow::builtin("check/verify-flows", "module.yaml").unwrap();
        let mut def: crate::engine::workflow::ModuleDef = crate::yaml::from_str(&text).unwrap();
        def.timeout_minutes = minutes;
        Step { name: "verify".into(), module: "check/verify-flows".into(), def, vendor: None, model: None, prompt: None, schema: None, fix_prompt: None, conflict_prompt: None, ruling_prompt: None, ruling_schema: None }
    }

    #[test]
    fn a_call_s_self_checks_add_at_most_three_checks_and_their_waits() {
        let minutes = |count: u64| Duration::from_secs(count * 60);
        // The built-in check has 20 minutes, and each waits at most 2 for a
        // simulator: a 30-minute developer call may run 96 minutes in all.
        assert_eq!(most_added(&verify_flows(Some(20))), minutes(66));
        assert_eq!(most_added(&verify_flows(None)), minutes(66));
        assert_eq!(most_added(&verify_flows(Some(40))), minutes(126));
        // The log line for each move, and for the last one there can be.
        assert_eq!(extended(minutes(30), minutes(22), minutes(66)), "self-checks took 22 minutes so far, so the call's limit moves from 30 minutes to 52 minutes");
        assert_eq!(extended(minutes(30), minutes(66), minutes(66)), "self-checks took 66 minutes so far, so the call's limit moves from 30 minutes to 96 minutes, the most it may run");
    }

    #[test]
    fn a_call_s_arguments_are_read_strictly() {
        assert_eq!(request_of(None), Ok(Request { flows: None }));
        assert_eq!(request_of(Some(&json!({}))), Ok(Request { flows: None }));
        assert_eq!(request_of(Some(&json!({ "flows": null }))), Ok(Request { flows: None }));
        assert_eq!(request_of(Some(&json!({ "flows": [] }))), Ok(Request { flows: Some(Vec::new()) }));
        assert_eq!(request_of(Some(&json!({ "flows": ["a.yaml"] }))), Ok(Request { flows: Some(names(&["a.yaml"])) }));
        assert!(request_of(Some(&json!({ "flows": "a.yaml" }))).is_err());
        assert!(request_of(Some(&json!({ "flows": [1] }))).is_err());
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("factory-self-check-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_request_goes_through_the_folder_and_its_answer_comes_back() {
        let dir = folder("handshake");
        let engine = |seen: &mut BTreeSet<String>| {
            // The engine finds each request once, oldest first.
            for _ in 0..200 {
                let found = requests(&dir, seen);
                if let Some((id, request)) = found.into_iter().next() {
                    seen.insert(id.clone());
                    let flows = request.unwrap().flows;
                    answer(&dir, &id, &Answer::ran(format!("checked {flows:?}"))).unwrap();
                    return id;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("no request came");
        };
        std::thread::scope(|scope| {
            let mut seen = BTreeSet::new();
            let first = scope.spawn(|| ask_engine(&dir, "1-0001", &Request { flows: Some(names(&["a.yaml"])) }, Duration::from_secs(20)));
            assert_eq!(engine(&mut seen), "1-0001");
            assert_eq!(first.join().unwrap(), Answer::ran("checked Some([\"a.yaml\"])".to_string()));
            let second = scope.spawn(|| ask_engine(&dir, "1-0002", &Request::default(), Duration::from_secs(20)));
            assert_eq!(engine(&mut seen), "1-0002");
            assert_eq!(second.join().unwrap().text, "checked None");
            // Nothing is left for the engine, and nothing half written was read.
            assert!(requests(&dir, &seen).is_empty());
        });
        // With nobody answering, the server gives up after its wait.
        let alone = ask_engine(&dir, "1-0003", &Request::default(), Duration::from_millis(300));
        assert!(alone.refused && alone.text.contains("did not answer"), "{alone:?}");
        // A request that can't be read is reported as such.
        std::fs::write(dir.join("1-0004.request.json"), "{not json").unwrap();
        let seen: BTreeSet<String> = ["1-0001", "1-0002", "1-0003"].iter().map(|s| s.to_string()).collect();
        let found = requests(&dir, &seen);
        assert_eq!(found.len(), 1);
        assert!(found[0].1.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs the server on these lines, answering every request in the
    /// folder as the engine would, and returns what it wrote, by id.
    fn converse(dir: &Path, lines: &[Value], engine_says: Answer) -> Vec<Value> {
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let out = Arc::new(Mutex::new(Vec::<u8>::new()));
        let calls = lines.iter().filter(|line| line["method"] == "tools/call").count();
        std::thread::scope(|scope| {
            let engine = scope.spawn(|| {
                let mut seen = BTreeSet::new();
                let started = Instant::now();
                while seen.len() < calls && started.elapsed() < Duration::from_secs(20) {
                    for (id, _) in requests(dir, &seen) {
                        answer(dir, &id, &engine_says).unwrap();
                        seen.insert(id);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            });
            serve_on(std::io::Cursor::new(input), out.clone(), dir, Duration::from_secs(20)).unwrap();
            engine.join().unwrap();
        });
        // A use of the tool answers from its own thread, after the input ended.
        let started = Instant::now();
        loop {
            let written = String::from_utf8(out.lock().unwrap().clone()).unwrap();
            let replies: Vec<Value> = written.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
            let answered = replies.iter().filter(|reply| reply.get("result").and_then(|result| result.get("content")).is_some()).count();
            if answered == calls || started.elapsed() > Duration::from_secs(20) {
                return replies;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn by_id(replies: &[Value], id: u64) -> &Value {
        replies.iter().find(|reply| reply["id"] == id).unwrap_or_else(|| panic!("no reply to {id} in {replies:?}"))
    }

    #[test]
    fn the_server_speaks_mcp_and_hands_each_use_of_the_tool_to_the_engine() {
        let dir = folder("mcp");
        let lines = [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }),
            json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "self_check", "arguments": { "flows": [] } } }),
            json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "self_check", "arguments": { "flows": "a.yaml" } } }),
            json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "rm", "arguments": {} } }),
            json!({ "jsonrpc": "2.0", "id": 7, "method": "resources/list" }),
        ];
        let replies = converse(&dir, &lines, Answer::ran("Self-check 1 of 3 passed".to_string()));
        // It answers the version it was asked for, and says it has tools.
        let init = &by_id(&replies, 1)["result"];
        assert_eq!((init["protocolVersion"].as_str(), init["serverInfo"]["name"].as_str()), (Some("2025-03-26"), Some("factory")), "{init}");
        assert!(init["capabilities"]["tools"].is_object(), "{init}");
        // One tool, which Codex may run without asking.
        let tools = by_id(&replies, 2)["result"]["tools"].as_array().unwrap().clone();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "self_check");
        assert_eq!((&tools[0]["annotations"]["destructiveHint"], &tools[0]["annotations"]["openWorldHint"]), (&json!(false), &json!(false)));
        assert!(tools[0]["description"].as_str().unwrap().contains("At most 3 per call"));
        assert_eq!(by_id(&replies, 3)["result"], json!({}));
        // The use with good arguments went to the engine, and its answer came back.
        assert_eq!(by_id(&replies, 4)["result"], json!({ "content": [{ "type": "text", "text": "Self-check 1 of 3 passed" }], "isError": false }));
        // Bad arguments and another tool never reach the engine.
        assert_eq!(by_id(&replies, 5)["result"]["isError"], true);
        assert!(by_id(&replies, 6)["result"]["content"][0]["text"].as_str().unwrap().contains("no tool rm"));
        assert_eq!(by_id(&replies, 7)["error"]["code"], -32601);
        // A notification got no reply. Each reply is one of the seven requests.
        assert_eq!(replies.len(), 7, "{replies:?}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".request.json")).count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_program_is_told_how_to_start_the_server_and_how_long_to_wait() {
        let server = Server { program: PathBuf::from("/opt/factory/bin/factory"), dir: PathBuf::from("/runs/o__r/issue-7/r1/04-develop-1.self-check"), wait: Duration::from_secs(1800) };
        let args = json!(["self-check-mcp", "--dir", "/runs/o__r/issue-7/r1/04-develop-1.self-check", "--wait-seconds", "1800"]);
        // Claude: the JSON --mcp-config takes, with a limit past the server's wait.
        let claude: Value = serde_json::from_str(&server.claude_config()).unwrap();
        let entry = &claude["mcpServers"]["factory"];
        assert_eq!((&entry["type"], &entry["command"], &entry["args"], &entry["timeout"]), (&json!("stdio"), &json!("/opt/factory/bin/factory"), &args, &json!(1_860_000)), "{claude}");
        // Codex: -c overrides whose values read as TOML, here also as JSON.
        let overrides = server.codex_overrides();
        assert_eq!(overrides.iter().step_by(2).collect::<Vec<_>>(), ["-c"; 4]);
        let values: Vec<(&str, Value)> = overrides.iter().skip(1).step_by(2).map(|o| o.split_once('=').unwrap()).map(|(key, value)| (key, serde_json::from_str(value).unwrap())).collect();
        assert_eq!(
            values,
            [
                ("mcp_servers.factory.command", json!("/opt/factory/bin/factory")),
                ("mcp_servers.factory.args", args),
                ("mcp_servers.factory.tool_timeout_sec", json!(1860)),
                ("mcp_servers.factory.default_tools_approval_mode", json!("approve")),
            ]
        );
    }
}
