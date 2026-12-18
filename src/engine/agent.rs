//! One headless agent call: a prompt in, schema-checked JSON out.
//!
//! Agents are confined. A read-only call can't change files. A
//! workspace-write call can only write inside its worktree. Neither is given
//! git or network commands: the engine commits, pushes and opens the PR.
//!
//! How each vendor is confined:
//! - Codex runs in its own OS sandbox, which blocks writes outside the
//!   worktree. It can still read files anywhere on the machine.
//! - Claude has no OS sandbox. Two settings make its file tools refuse reads
//!   and writes outside the worktree, and it gets no shell beyond a syntax
//!   check. Listing `Write` as an allowed tool is not enough by itself: that
//!   allows writes anywhere. Its auto memory is switched off too: that is a
//!   folder per project outside the worktree, which the two settings do not
//!   cover and which later sessions read, the person's own included.
//! - Antigravity runs with its own `--sandbox`. That does not confine it:
//!   it wrote into an ordinary folder of the home directory when tried. The
//!   engine only uses a provider that passed `factory providers check`, and
//!   Antigravity does not. Its flags are here for that check.
//!
//! A developer's call by Claude or Codex may also get one MCP tool, the
//! self-check, that asks the engine to build and test its work. The tool
//! changes nothing of the confinement above: the engine runs the check, not
//! the agent. See `self_check`.
//!
//! A Claude call runs with skills and slash commands turned off, unless its
//! role's entry in the providers file names plugins. Such a call loads each
//! plugin from its folder and has skills on. The skills and commands people
//! keep in the worktree stay unusable: each is turned off and denied by
//! name, and Claude Code's own bundled skills are turned off. The
//! confinement above is the same either way.

use super::ledger;
use super::proc::{self, Outcome};
use super::providers::Cli;
use super::self_check;
use super::util;
use super::workflow::{Access, Vendor};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Who answers a call: the program, the model, and the login it uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runner {
    pub cli: Cli,
    /// None leaves the choice to the program's own configuration.
    pub model: Option<String>,
    /// A shell file that selects the login, sourced before the program runs.
    pub env_file: Option<PathBuf>,
    /// A config folder that selects the login.
    pub config_dir: Option<PathBuf>,
    /// Plugins the program loads for this call. Only Claude takes them.
    pub plugins: Vec<Plugin>,
}

impl Runner {
    /// A program with its default login, as a workflow step names it.
    pub fn of(vendor: Vendor, model: Option<&str>) -> Runner {
        let cli = match vendor {
            Vendor::Codex => Cli::Codex,
            Vendor::Claude => Cli::Claude,
        };
        Runner { cli, model: model.map(str::to_string), env_file: None, config_dir: None, plugins: Vec::new() }
    }

    /// The names of its plugins, in the order they load.
    pub fn plugin_names(&self) -> Vec<String> {
        self.plugins.iter().map(|plugin| plugin.name.clone()).collect()
    }
}

/// A Claude Code plugin, loaded from a folder with `--plugin-dir`, by the
/// name the providers file gives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugin {
    pub name: String,
    pub dir: PathBuf,
    /// What the developer's prompts say about it, as the providers file
    /// gave it when the call was chosen. A session keeps its plugins with
    /// their briefs, so a round that continues it is told the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
}

pub struct Call<'a> {
    pub runner: &'a Runner,
    pub access: Access,
    /// The worktree the agent runs in.
    pub cwd: &'a Path,
    pub prompt: &'a str,
    /// JSON Schema text for the final message.
    pub schema: &'a str,
    /// Where this call's files go.
    pub dir: &'a Path,
    /// File name prefix, for example `01-develop-1`.
    pub stem: &'a str,
    pub timeout: Duration,
    /// A session of the same vendor to continue, so the agent keeps what it
    /// learned in earlier rounds.
    pub resume: Option<&'a str>,
    /// Whether the agent may search and read the web. Only Claude gets web
    /// tools this way. Codex runs without network either way.
    pub web: bool,
    /// The self-check server the agent may ask, for a developer's call.
    pub self_check: Option<&'a self_check::Server>,
    /// Time added to `timeout` while the call runs: what it spends waiting
    /// on its self-checks, which is not its own time.
    pub extra: Option<&'a proc::Extra>,
}

/// Settings every Claude call runs with, whatever its tools.
///
/// Auto memory is off by both the key and the variable. The variable is set
/// here, in the env block, because a settings file's env block outranks the
/// process's own variables: the project's own `.claude/settings.json` can set
/// it to 0, which forces the memory on over the key, and only `--settings`
/// outranks the project's file. Found with Claude Code 2.1.330.
const CLAUDE_SETTINGS: &str = r#"{"permissions":{"blockWritesOutsideWorkingDirectories":true,"blockReadsOutsideWorkingDirectories":true},"autoMemoryEnabled":false,"env":{"CLAUDE_CODE_DISABLE_AUTO_MEMORY":"1"}}"#;

/// The variable that switches Claude Code's auto memory off. Set for the
/// process as well, in case a version stops reading it from `--settings`.
const NO_AUTO_MEMORY: (&str, &str) = ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");

/// `CLAUDE_SETTINGS` for a call that loads plugins, and so runs with skills
/// on. Each skill or command named in `people` is turned off and denied by
/// name. Turned off, it is also left out of what the model is told. Claude
/// Code's bundled skills are turned off too, so the plugins' skills are the
/// only ones added to a lean call. Tried with Claude Code 2.1.346: a skill
/// turned off is refused ("disabled for model invocation in skillOverrides
/// settings"), a denied one is refused ("Skill execution blocked by
/// permission rules"), and a project's `.claude/settings.json` that turns
/// them back on changes nothing, as `--settings` outranks it.
fn plugin_settings(people: &[String]) -> String {
    let mut settings: Value = serde_json::from_str(CLAUDE_SETTINGS).unwrap_or_default();
    settings["disableBundledSkills"] = Value::Bool(true);
    if !people.is_empty() {
        settings["permissions"]["deny"] = people.iter().map(|name| Value::from(format!("Skill({name})"))).collect();
        settings["skillOverrides"] = people.iter().map(|name| (name.clone(), Value::from("off"))).collect::<serde_json::Map<String, Value>>().into();
    }
    settings.to_string()
}

/// How deep below the worktree a folder's own `.claude/` is looked for.
const PEOPLE_SKILLS_DEPTH: usize = 4;

/// The skills and slash commands people keep in a worktree, by the names
/// Claude Code gives them: the folder of `.claude/skills/<name>/`, and
/// `.claude/commands/<name>.md`, with a subfolder as `folder:name`. A skill
/// whose `SKILL.md` names itself otherwise is listed by that name too.
/// Claude Code also finds the `.claude/` of a folder deeper down once the
/// agent works there, so those count as well. Hidden folders, `.git` and
/// `node_modules` are not looked in, and links are not followed.
pub fn people_skills(worktree: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let mut folders = vec![(worktree.to_path_buf(), 0)];
    while let Some((folder, depth)) = folders.pop() {
        let own = folder.join(".claude");
        for entry in std::fs::read_dir(own.join("skills")).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                names.push(entry.file_name().to_string_lossy().to_string());
                if let Some(named) = std::fs::read_to_string(entry.path().join("SKILL.md")).ok().as_deref().and_then(skill_name) {
                    names.push(named);
                }
            }
        }
        commands(&own.join("commands"), "", 0, &mut names);
        if depth >= PEOPLE_SKILLS_DEPTH {
            continue;
        }
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let plain_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if plain_folder && !name.starts_with('.') && name != "node_modules" {
                folders.push((entry.path(), depth + 1));
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

/// The commands in a `.claude/commands` folder: `name` for `name.md`, and
/// `sub:name` for one in a subfolder.
fn commands(dir: &Path, prefix: &str, depth: usize, names: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() && depth < PEOPLE_SKILLS_DEPTH {
            commands(&path, &format!("{prefix}{name}:"), depth + 1, names);
        } else if let Some(stem) = name.strip_suffix(".md") {
            names.push(format!("{prefix}{stem}"));
        }
    }
}

/// The `name:` in a `SKILL.md`'s front matter, if it has one.
fn skill_name(text: &str) -> Option<String> {
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    lines.take_while(|line| line.trim() != "---").find_map(|line| line.strip_prefix("name:")).map(|value| value.trim().trim_matches(['"', '\'']).to_string()).filter(|name| !name.is_empty())
}

pub struct Reply {
    pub outcome: Outcome,
    /// The agent's final JSON, when it produced any.
    pub output: Option<Value>,
    /// Why there is no usable output.
    pub error: Option<String>,
    pub input_path: PathBuf,
    pub output_path: PathBuf,
    pub stdout_path: PathBuf,
    pub stderr_path: PathBuf,
    pub session_id: Option<String>,
    /// How much of the provider's plan is used, when the call said.
    pub quota: Option<ledger::Reading>,
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

pub fn call(call: &Call) -> Result<Reply> {
    let file = |suffix: &str| call.dir.join(format!("{}.{suffix}", call.stem));
    let input_path = file("prompt.md");
    let output_path = file("out.json");
    let stdout_path = file("stdout.log");
    let stderr_path = file("stderr.log");
    let schema_path = file("schema.json");
    std::fs::write(&input_path, call.prompt).with_context(|| format!("writing {}", input_path.display()))?;
    std::fs::write(&schema_path, call.schema)?;
    let _ = std::fs::remove_file(&output_path);

    let cli = call.runner.cli;
    let program = cli.program();
    let launch = launch(call, &schema_path, &output_path)?;
    let nothing_added = proc::Extra::default();
    let extra = call.extra.unwrap_or(&nothing_added);
    let spec = proc::Spec {
        program: &launch.program,
        args: launch.args,
        cwd: call.cwd,
        stdin: launch.stdin.as_deref(),
        stdout: &stdout_path,
        stderr: &stderr_path,
        timeout: call.timeout,
        env: launch.env,
        unset: launch.unset,
    };
    let outcome = proc::run_with(&spec, &|| false, extra)?;

    let mut stdout = std::fs::read_to_string(&stdout_path).unwrap_or_default();
    if cli == Cli::Claude {
        if let Some(kept) = quiet(&stdout) {
            // Written beside it and moved over it, so a failed write leaves
            // the whole log. A log left long is no reason to fail the call.
            let draft = stdout_path.with_extension("log.part");
            if std::fs::write(&draft, &kept).and_then(|()| std::fs::rename(&draft, &stdout_path)).is_err() {
                let _ = std::fs::remove_file(&draft);
            }
            stdout = kept;
        }
    }
    let (output, session_id, mut error) = match cli {
        Cli::Codex => read_codex(&stdout, &output_path),
        Cli::Claude => read_claude(&stdout),
        Cli::Agy => {
            let (output, error) = read_agy(&stdout, &std::fs::read_to_string(&stderr_path).unwrap_or_default());
            (output, None, error)
        }
    };
    // What the call said about the plan it ran on. Never a reason to fail.
    let now = util::now_secs();
    let quota = match cli {
        Cli::Codex => session_id.as_deref().and_then(|session| codex_limits(&codex_home(call.runner), session)).and_then(|limits| ledger::read_codex(&limits, now)),
        Cli::Claude => claude_limits(&stdout).and_then(|info| ledger::read_claude(&info, now)),
        Cli::Agy => None,
    };
    if let (Cli::Claude | Cli::Agy, Some(value)) = (cli, &output) {
        std::fs::write(&output_path, serde_json::to_string_pretty(value)?)?;
    }
    if outcome.timed_out {
        error = Some(timed_out(call.timeout, extra.added()));
    } else if outcome.exit_code == Some(ENV_FILE_UNREADABLE) && call.runner.env_file.is_some() {
        error = Some("the env file could not be read".into());
    } else if !outcome.ok() {
        // What the program reported says more than its exit code.
        error = Some(match error {
            Some(reported) => format!("{program} exited with {:?}: {reported}", outcome.exit_code),
            None => format!("{program} exited with {:?}", outcome.exit_code),
        });
    }

    Ok(Reply { outcome, output, error, input_path, output_path, stdout_path, stderr_path, session_id, quota })
}

/// Why a call the engine stopped at its limit has no reply: its limit, and
/// what its self-checks added to it.
pub fn timed_out(limit: Duration, added: Duration) -> String {
    if added.is_zero() {
        format!("timed out after {}", util::span(limit))
    } else {
        format!("timed out after {}, {} of it spent on self-checks", util::span(limit + added), util::span(added))
    }
}

/// A command line, ready to run.
#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Variables the child must not inherit.
    pub unset: Vec<String>,
    pub stdin: Option<String>,
}

/// What the shell wrapper exits with when it can't read the env file.
const ENV_FILE_UNREADABLE: i32 = 97;

/// Runs a program with what an env file sets. `set -a` exports it. The file
/// is tested first, because a shell that can't source a file just exits.
pub(super) const WITH_ENV_FILE: &str = r#"[ -r "$0" ] || exit 97; set -a; . "$0"; set +a; exec "$@""#;

/// The inherited variables that could select a login for this program.
///
/// A runner with its own env file or config folder must start without them.
/// Found the hard way: inside a Claude Code session, `claude` ignores the key
/// an env file sets and sends the session's own credential, which then goes
/// to whatever endpoint the env file names.
pub fn login_variables(cli: Cli, names: impl Iterator<Item = String>) -> Vec<String> {
    let prefixes: &[&str] = match cli {
        Cli::Claude => &["ANTHROPIC_", "CLAUDE_", "CLAUDECODE"],
        Cli::Codex => &["OPENAI_", "CODEX_"],
        Cli::Agy => &["GEMINI_", "GOOGLE_", "ANTIGRAVITY_"],
    };
    let mut found: Vec<String> = names.filter(|name| prefixes.iter().any(|prefix| name.starts_with(prefix))).collect();
    found.sort();
    found
}

/// How a call is started: the program's own flags, and the runner's login.
pub fn launch(call: &Call, schema: &Path, output: &Path) -> Result<Launch> {
    let runner = call.runner;
    let (args, stdin) = match runner.cli {
        Cli::Codex => (codex_args(call, schema, output), Some(call.prompt.to_string())),
        Cli::Claude => (claude_args(call), Some(call.prompt.to_string())),
        Cli::Agy => (agy_args(call), None),
    };
    let program = runner.cli.program().to_string();
    // Its own login means none of ours.
    let unset = if runner.env_file.is_some() || runner.config_dir.is_some() {
        login_variables(runner.cli, std::env::vars_os().filter_map(|(name, _)| name.into_string().ok()))
    } else {
        Vec::new()
    };
    let mut env = Vec::new();
    if runner.cli == Cli::Claude {
        env.push((NO_AUTO_MEMORY.0.to_string(), NO_AUTO_MEMORY.1.to_string()));
    }
    if let Some(dir) = &runner.config_dir {
        let key = match runner.cli {
            Cli::Claude => "CLAUDE_CONFIG_DIR",
            Cli::Codex => "CODEX_HOME",
            Cli::Agy => bail!("config_dir is not supported for agy"),
        };
        env.push((key.to_string(), text(dir)));
    }
    match &runner.env_file {
        None => Ok(Launch { program, args, env, unset, stdin }),
        // The shell reads the file, so the key in it never passes through
        // the engine.
        Some(file) => {
            let mut wrapped = vec!["-c".to_string(), WITH_ENV_FILE.to_string(), text(file), program];
            wrapped.extend(args);
            Ok(Launch { program: "sh".into(), args: wrapped, env, unset, stdin })
        }
    }
}

/// How many tokens a call used, as the program itself counted them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    /// Everything sent to the model, cached or not.
    pub input: u64,
    /// The part of the input that was read from a cache.
    pub cached: u64,
    pub output: u64,
}

/// The token counts in what a call printed. Claude gives them in its
/// result, with cached input counted apart from the rest. Codex gives them
/// once per turn, with cached input as a part of the input. Told apart by
/// shape, so a log can be read without knowing which program wrote it.
pub fn tokens(stdout: &str) -> Option<Tokens> {
    let number = |usage: &Value, key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let lines: Vec<Value> = stdout.lines().filter(|line| line.contains("\"usage\"")).filter_map(|line| serde_json::from_str(line).ok()).collect();
    if let Some(usage) = lines.iter().rev().find(|line| line.get("type").and_then(Value::as_str) == Some("result")).and_then(|result| result.get("usage")).filter(|usage| usage.is_object()) {
        let (fresh, written, read) = (number(usage, "input_tokens"), number(usage, "cache_creation_input_tokens"), number(usage, "cache_read_input_tokens"));
        return Some(Tokens { input: fresh + written + read, cached: read, output: number(usage, "output_tokens") });
    }
    let turns: Vec<&Value> = lines.iter().filter(|line| line.get("type").and_then(Value::as_str) == Some("turn.completed")).filter_map(|turn| turn.get("usage")).collect();
    if turns.is_empty() {
        return None;
    }
    Some(turns.iter().fold(Tokens::default(), |sum, usage| Tokens {
        input: sum.input + number(usage, "input_tokens"),
        cached: sum.cached + number(usage, "cached_input_tokens"),
        output: sum.output + number(usage, "output_tokens"),
    }))
}

/// The model that answered a call, as Claude's result names it. A call can
/// use a small model on the side, so it is the one that wrote the most.
/// Codex names no model.
pub fn answered_model(stdout: &str) -> Option<String> {
    let written = |usage: &Value| usage.get("outputTokens").and_then(Value::as_u64).unwrap_or(0);
    let result = stdout.lines().rev().filter(|line| line.contains("\"modelUsage\"")).filter_map(|line| serde_json::from_str::<Value>(line).ok()).find(|line| line.get("type").and_then(Value::as_str) == Some("result"))?;
    result.get("modelUsage")?.as_object()?.iter().max_by_key(|(_, usage)| written(usage)).map(|(model, _)| model.clone())
}

/// Signs that a call failed because a usage or rate limit was reached, or
/// because the account has no credit left. Each CLI words this differently
/// and neither documents a stable format, so this looks for the phrases both
/// use. The credit ones are whole phrases from Anthropic's and OpenAI's own
/// errors, not a bare "billing" or "quota" that a test log could print. The
/// ledger tells a limit from no credit.
const LIMIT_SIGNS: &[&str] = &[
    "rate limit",
    "rate_limit",
    "usage limit",
    "usage_limit",
    "too many requests",
    "429",
    // Anthropic: "Your credit balance is too low to access the Anthropic API".
    "credit balance is too low",
    "credit balance too low",
    // OpenAI and Codex: "You exceeded your current quota, please check your
    // plan and billing details", "Quota exceeded. Check your plan and billing details".
    "insufficient_quota",
    "plan and billing details",
];

fn limit_sign(text: &str) -> Option<String> {
    text.lines()
        .find(|line| {
            let lower = line.to_lowercase();
            LIMIT_SIGNS.iter().any(|sign| lower.contains(sign))
        })
        .map(|line| line.trim().chars().take(240).collect())
}

/// Why a reply with no usable output looks like a usage limit, if it does.
/// A limit is a reason to wait, not a failure of the work.
///
/// Only the program's own word counts: its error, its stderr, and in its
/// output its own limit, error and result events. Never the rest of its
/// output, which carries the agent's work: a tool's result, a file it read,
/// a test's log. That can say anything. On 2026-12-18 a self-check's answer
/// held a Maestro log with the time `17:55:29.429`, and a call the engine
/// had cut off was taken for a 429.
pub fn rate_limited(reply: &Reply) -> Option<String> {
    if reply.output.is_some() && reply.error.is_none() {
        return None;
    }
    // The engine ended it at its limit. That is a timeout, whatever it printed.
    if reply.outcome.timed_out {
        return None;
    }
    let read = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
    let stdout = read(&reply.stdout_path);
    // Claude says so itself, in the event it prints with each reply.
    if let Some(info) = claude_limits(&stdout).filter(|info| info.get("status").and_then(Value::as_str) == Some("rejected")) {
        let window = info.get("rateLimitType").and_then(Value::as_str).unwrap_or("usage");
        return Some(format!("claude: the {} limit is reached", window.replace('_', " ")));
    }
    reply
        .error
        .as_deref()
        .and_then(limit_sign)
        .or_else(|| limit_sign(&read(&reply.stderr_path)))
        .or_else(|| limit_sign(&own_word(&stdout)))
}

/// What a program said itself about a failure, in its output: the text of
/// Claude's result when it reports an error, of Codex's error events and
/// failed turns, and any line that is no event at all. Every other event is
/// the agent's own work, or the work of a tool it used.
fn own_word(stdout: &str) -> String {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_string);
    stdout
        .lines()
        .filter_map(|line| {
            let Ok(event) = serde_json::from_str::<Value>(line) else {
                // Not an event, so not something the agent did either.
                return line.to_lowercase().contains("error").then(|| line.to_string());
            };
            match event.get("type").and_then(Value::as_str) {
                Some("result") if event.get("is_error").and_then(Value::as_bool) == Some(true) => {
                    let errors = event.get("errors").and_then(Value::as_array).map(|list| list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"));
                    Some([text(event.get("result")), errors].into_iter().flatten().collect::<Vec<_>>().join("\n"))
                }
                Some("error") => text(event.get("message")),
                Some("turn.failed") => text(event.pointer("/error/message")),
                Some("item.completed") if event.pointer("/item/type").and_then(Value::as_str) == Some("error") => text(event.pointer("/item/message")),
                _ => None,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn codex_args(call: &Call, schema: &Path, output: &Path) -> Vec<String> {
    let sandbox = match call.access {
        Access::ReadOnly => "read-only",
        Access::WorkspaceWrite => "workspace-write",
    };
    let mut args: Vec<String> = match call.resume {
        None => ["exec", "--cd", &text(call.cwd), "--sandbox", sandbox, "--color", "never"].iter().map(|s| s.to_string()).collect(),
        // `exec resume` has no --sandbox, --cd or --color. The sandbox comes
        // from a config override and the directory from the process.
        Some(session) => vec!["exec".into(), "resume".into(), session.into(), "-c".into(), format!("sandbox_mode=\"{sandbox}\"")],
    };
    // The self-check server, as config, which `exec resume` takes too.
    if let Some(server) = call.self_check {
        args.extend(server.codex_overrides());
    }
    args.extend(["--output-schema".into(), text(schema), "-o".into(), text(output), "--json".into()]);
    if let Some(model) = &call.runner.model {
        args.extend(["-m".into(), model.clone()]);
    }
    args.push("-".into()); // the prompt comes on stdin
    args
}

fn claude_args(call: &Call) -> Vec<String> {
    // In print mode a tool that is not allowed is refused, never asked about.
    // No shell for a reader: `git diff --output=FILE` alone would let it write
    // anywhere. A writer gets only Maestro's syntax check. It may not run
    // ./verify.sh, because it could edit that script first and so run anything.
    let (mode, tools): (&str, &[&str]) = match call.access {
        Access::ReadOnly => ("dontAsk", &["Read", "Glob", "Grep"]),
        Access::WorkspaceWrite => ("acceptEdits", &["Read", "Glob", "Grep", "Edit", "Write", "Bash(maestro check-syntax:*)"]),
    };
    let mut tools: Vec<&str> = tools.to_vec();
    if call.web {
        tools.extend(["WebSearch", "WebFetch"]);
    }
    if call.self_check.is_some() {
        tools.push(self_check::CLAUDE_TOOL);
    }
    // A call with plugins has skills on, so the worktree's own are turned
    // off by name. A call without keeps the settings it always had.
    let plugins = &call.runner.plugins;
    let settings = if plugins.is_empty() { CLAUDE_SETTINGS.to_string() } else { plugin_settings(&people_skills(call.cwd)) };
    // The stream, not the single result: it carries the same result as its
    // last line, and before it an event that says how much of the plan is
    // used. The stream needs --verbose in print mode.
    let mut args: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose", "--json-schema", call.schema, "--settings", &settings]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if let Some(session) = call.resume {
        args.extend(["--resume".into(), session.into()]);
    }
    // Skip the user's MCP servers, plugins and skills. They add cost and are
    // not part of the task. The only server is the engine's own self-check.
    if let Some(server) = call.self_check {
        args.extend(["--mcp-config".into(), server.claude_config()]);
    }
    args.extend(["--strict-mcp-config", "--setting-sources", "project,local"].map(String::from));
    // Skills stay off unless the role names plugins. `--disable-slash-commands`
    // would turn the plugins' skills off too.
    if plugins.is_empty() {
        args.push("--disable-slash-commands".into());
    }
    for plugin in plugins {
        args.extend(["--plugin-dir".into(), text(&plugin.dir)]);
    }
    args.extend(["--permission-mode".into(), mode.into()]);
    if let Some(model) = &call.runner.model {
        args.extend(["--model".into(), model.clone()]);
    }
    args.push("--allowedTools".into());
    args.extend(tools.iter().map(|t| t.to_string()));
    args
}

/// Antigravity takes the prompt as an argument. Its sandbox is the same for
/// a reader and a writer, and it has no way to continue a session here.
fn agy_args(call: &Call) -> Vec<String> {
    let minutes = format!("{}m", (call.timeout.as_secs() / 60).max(1));
    let mut args: Vec<String> = ["-p", call.prompt, "--output-format", "json", "--json-schema", call.schema, "--sandbox", "--print-timeout", &minutes].iter().map(|s| s.to_string()).collect();
    if let Some(model) = &call.runner.model {
        args.extend(["--model".into(), model.clone()]);
    }
    args
}

/// Antigravity prints one JSON result. A tool it was not allowed to use does
/// not fail the run: it exits 0 with an empty response and says so on stderr.
fn read_agy(stdout: &str, stderr: &str) -> (Option<Value>, Option<String>) {
    let Ok(result) = serde_json::from_str::<Value>(stdout.trim()) else {
        let detail = stderr.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("no detail");
        return (None, Some(format!("agy did not print a JSON result: {}", detail.trim())));
    };
    if result.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        let detail = result.get("error").and_then(Value::as_str).unwrap_or("no detail");
        return (None, Some(format!("agy reported an error: {}", detail.lines().next().unwrap_or(detail))));
    }
    match result.get("structured_output") {
        Some(value) if !value.is_null() => (Some(value.clone()), None),
        _ if stderr.contains("auto-denied") => (None, Some("agy was refused a tool and returned nothing".into())),
        _ => (None, Some("agy returned no structured output".into())),
    }
}

/// Codex writes its final message to a file and its events to stdout.
fn read_codex(stdout: &str, output: &Path) -> (Option<Value>, Option<String>, Option<String>) {
    let session = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|event| event.get("thread_id").and_then(Value::as_str).map(str::to_string));
    // What Codex itself said went wrong, when it said: a failed turn, or
    // an error event. That says more than the state of its output file.
    let said = || {
        stdout.lines().rev().filter_map(|line| serde_json::from_str::<Value>(line).ok()).find_map(|event| match event.get("type").and_then(Value::as_str) {
            Some("turn.failed") => event.get("error").and_then(|error| error.get("message")).and_then(Value::as_str).map(str::to_string),
            Some("error") => event.get("message").and_then(Value::as_str).map(str::to_string),
            _ => None,
        })
    };
    match std::fs::read_to_string(output) {
        Err(_) => (None, session, Some(said().map_or("codex wrote no final message".to_string(), |why| format!("codex reported an error: {why}")))),
        Ok(raw) => match serde_json::from_str::<Value>(raw.trim()) {
            Ok(value) => (Some(value), session, None),
            Err(e) => (None, session, Some(said().map_or(format!("codex's final message is not JSON: {e}"), |why| format!("codex reported an error: {why}")))),
        },
    }
}

/// Where Codex keeps its sessions: the runner's own folder, or what the
/// environment names, or `~/.codex`.
fn codex_home(runner: &Runner) -> PathBuf {
    if let Some(dir) = &runner.config_dir {
        return dir.clone();
    }
    // A runner with its own env file starts without the inherited variable.
    if runner.env_file.is_none() {
        if let Some(dir) = std::env::var_os("CODEX_HOME").filter(|dir| !dir.is_empty()) {
            return PathBuf::from(dir);
        }
    }
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".codex")
}

/// The newest `rate_limits` record in the file Codex keeps for a session:
/// `sessions/<year>/<month>/<day>/rollout-<time>-<session>.jsonl`. Codex
/// writes one after each reply. This reads the file and nothing else of
/// Codex's: no login, no token.
fn codex_limits(home: &Path, session: &str) -> Option<Value> {
    // A session id is letters, digits and dashes. Anything else is not looked for.
    if session.is_empty() || !session.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let ending = format!("-{session}.jsonl");
    let mut folders = vec![(home.join("sessions"), 0)];
    let mut file = None;
    while let Some((folder, depth)) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() && depth < 3 {
                folders.push((path, depth + 1));
            } else if entry.file_name().to_string_lossy().ends_with(&ending) {
                file = Some(path);
            }
        }
    }
    let text = std::fs::read_to_string(file?).ok()?;
    text.lines().rev().filter(|line| line.contains("rate_limits")).filter_map(|line| serde_json::from_str::<Value>(line).ok()).find_map(|record| {
        let payload = record.get("payload")?;
        [payload.get("rate_limits"), payload.get("info").and_then(|info| info.get("rate_limits"))].into_iter().flatten().find(|limits| limits.is_object()).cloned()
    })
}

/// The `rate_limit_info` of the last limit event in Claude's stream.
fn claude_limits(stdout: &str) -> Option<Value> {
    stdout
        .lines()
        .rev()
        .filter(|line| line.contains("rate_limit_event"))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event.get("type").and_then(Value::as_str) == Some("rate_limit_event"))
        .find_map(|event| event.get("rate_limit_info").filter(|info| info.is_object()).cloned())
}

/// Whether a line of Claude's stream is progress with nothing in it: an
/// estimate of thinking tokens, printed many times a second while it thinks
/// (12,773 of one develop call's lines, against 36 others), or a heartbeat
/// while a tool runs. The engine reads neither.
fn progress_only(line: &str) -> bool {
    if !line.contains("thinking_tokens") && !line.contains("tool_progress") {
        return false;
    }
    let Ok(event) = serde_json::from_str::<Value>(line) else { return false };
    let field = |key: &str| event.get(key).and_then(Value::as_str);
    matches!((field("type"), field("subtype")), (Some("system"), Some("thinking_tokens")) | (Some("tool_progress"), _))
}

/// Claude's stream without its progress lines, when it had any. Every other
/// line is kept as it was printed.
fn quiet(stdout: &str) -> Option<String> {
    let kept: String = stdout.split_inclusive('\n').filter(|line| !progress_only(line)).collect();
    (kept.len() < stdout.len()).then_some(kept)
}

/// The auto memory folder Claude Code says, as it starts, that the call
/// keeps. None means the call had no auto memory.
pub fn auto_memory(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .filter(|line| line.contains("memory_paths"))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event.get("type").and_then(Value::as_str) == Some("system") && event.get("subtype").and_then(Value::as_str) == Some("init"))
        .find_map(|event| event.get("memory_paths")?.get("auto")?.as_str().map(str::to_string))
}

/// The session Claude names in the event it prints as it starts.
fn started_session(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .filter(|line| line.contains("session_id"))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event.get("type").and_then(Value::as_str) == Some("system") && event.get("subtype").and_then(Value::as_str) == Some("init"))
        .and_then(|event| event.get("session_id").and_then(Value::as_str).map(str::to_string))
}

/// Claude prints a line per message. The last one of type `result` holds the
/// schema-checked reply. A single result with nothing before it reads the same.
fn read_claude(stdout: &str) -> (Option<Value>, Option<String>, Option<String>) {
    let found = stdout.lines().rev().filter_map(|line| serde_json::from_str::<Value>(line).ok()).find(|value| value.get("type").and_then(Value::as_str) == Some("result"));
    let Some(result) = found.or_else(|| serde_json::from_str::<Value>(stdout.trim()).ok()) else {
        // A call cut off before its result still has its session, named
        // when it started, and so may be continued.
        return (None, started_session(stdout), Some("claude did not print a JSON result".into()));
    };
    let session = result.get("session_id").and_then(Value::as_str).map(str::to_string);
    if result.get("is_error").and_then(Value::as_bool) == Some(true) {
        let detail = result.get("result").and_then(Value::as_str).unwrap_or("no detail");
        return (None, session, Some(format!("claude reported an error: {detail}")));
    }
    match result.get("structured_output") {
        Some(value) if !value.is_null() => (Some(value.clone()), session, None),
        _ => (None, session, Some("claude returned no structured output".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_result_is_unwrapped() {
        let ok = r#"{"type":"result","is_error":false,"session_id":"s1","structured_output":{"verdict":"approve"}}"#;
        let (output, session, error) = read_claude(ok);
        assert_eq!(output.unwrap()["verdict"], "approve");
        assert_eq!(session.as_deref(), Some("s1"));
        assert!(error.is_none());

        let failed = r#"{"type":"result","is_error":true,"result":"401 token invalid"}"#;
        let (output, _, error) = read_claude(failed);
        assert!(output.is_none());
        assert!(error.unwrap().contains("401 token invalid"));
    }

    #[test]
    fn claude_s_stream_gives_the_result_and_what_it_said_about_the_plan() {
        let stream = concat!(
            "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"s9\"}\n",
            "{\"type\":\"assistant\",\"message\":{\"content\":\"working\"}}\n",
            "{\"type\":\"rate_limit_event\",\"rate_limit_info\":{\"status\":\"allowed\",\"rateLimitType\":\"five_hour\",\"unifiedWindows\":{\"five_hour\":{\"utilization\":0.5,\"resetsAt\":7200,\"status\":\"allowed\"}}}}\n",
            "{\"type\":\"result\",\"is_error\":false,\"session_id\":\"s9\",\"structured_output\":{\"verdict\":\"approve\"}}\n",
        );
        let (output, session, error) = read_claude(stream);
        assert_eq!((output.unwrap()["verdict"].as_str(), session.as_deref(), error), (Some("approve"), Some("s9"), None));
        let info = claude_limits(stream).unwrap();
        assert_eq!(ledger::read_claude(&info, 100).unwrap().windows, ["5-hour window: 50% used, resets 1970-01-01 02:00 UTC"]);
        // A stream that was cut off before its result is not a reply.
        let cut = stream.lines().take(3).collect::<Vec<_>>().join("\n");
        assert_eq!(read_claude(&cut).2.as_deref(), Some("claude did not print a JSON result"));
        // It still names its session, from the event it started with.
        assert_eq!(read_claude(&cut).1.as_deref(), Some("s9"));
        // Only that event names it.
        assert_eq!(read_claude("{\"type\":\"assistant\",\"session_id\":\"other\"}\n{\"type\":\"user\",\"session_id\":\"other\"}\n").1, None);
        // No event, no reading. Text that only mentions one is not an event.
        assert_eq!(claude_limits("{\"type\":\"assistant\",\"message\":\"a rate_limit_event is printed\"}"), None);
    }

    #[test]
    fn codex_s_own_word_on_a_failure_is_what_is_reported() {
        let dir = std::env::temp_dir().join(format!("factory-codex-said-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.json");
        // A model the account can't use: Codex says so, and leaves an empty file.
        std::fs::write(&out, "").unwrap();
        let stdout = "{\"type\":\"thread.started\",\"thread_id\":\"t1\"}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"error\",\"message\":\"a warning\"}}\n{\"type\":\"error\",\"message\":\"The 'gpt-0' model is not supported\"}\n{\"type\":\"turn.failed\",\"error\":{\"message\":\"The 'gpt-0' model is not supported when using Codex with a ChatGPT account.\"}}\n";
        let (output, session, error) = read_codex(stdout, &out);
        assert_eq!((output, session.as_deref()), (None, Some("t1")));
        assert_eq!(error.as_deref(), Some("codex reported an error: The 'gpt-0' model is not supported when using Codex with a ChatGPT account."));
        // With nothing said, the state of the file is all there is to report.
        assert!(read_codex("{\"type\":\"thread.started\",\"thread_id\":\"t1\"}\n", &out).2.unwrap().starts_with("codex's final message is not JSON"));
        assert_eq!(read_codex("", &dir.join("missing.json")).2.as_deref(), Some("codex wrote no final message"));
        // A reply that is there is a reply, whatever was said along the way.
        std::fs::write(&out, "{\"ok\":true}").unwrap();
        assert_eq!(read_codex(stdout, &out).2, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What `codex exec --json` prints: its session, then a usage record per turn.
    const CODEX_STREAM: &str = "{\"type\":\"thread.started\",\"thread_id\":\"t\"}\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":224123,\"cached_input_tokens\":185856,\"output_tokens\":809}}\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":1000,\"cached_input_tokens\":0,\"output_tokens\":10}}\n";

    #[test]
    fn token_counts_are_read_from_what_either_program_prints() {
        // Claude: cached input is counted apart, so the input is the sum.
        let claude = "{\"type\":\"assistant\",\"message\":{\"usage\":{\"input_tokens\":999}}}\n{\"type\":\"result\",\"usage\":{\"input_tokens\":4,\"cache_creation_input_tokens\":7104,\"cache_read_input_tokens\":82402,\"output_tokens\":653}}\n";
        assert_eq!(tokens(claude), Some(Tokens { input: 89_510, cached: 82_402, output: 653 }));
        // Codex: one record per turn, cached input a part of the input.
        assert_eq!(tokens(CODEX_STREAM), Some(Tokens { input: 225_123, cached: 185_856, output: 819 }));
        // A call that failed before it counted anything has no count.
        assert_eq!(tokens("{\"type\":\"error\",\"message\":\"usage limit\"}"), None);
        assert_eq!(tokens(""), None);
    }

    #[test]
    fn the_answered_model_comes_from_model_usage() {
        let stream = "{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"opus\"}\n{\"type\":\"result\",\"is_error\":false,\"modelUsage\":{\"claude-opus-5-5\":{\"inputTokens\":6,\"outputTokens\":822,\"cacheReadInputTokens\":127432}}}\n";
        assert_eq!(answered_model(stream).as_deref(), Some("claude-opus-5-5"));
        // A stream cut off before its result names no model.
        assert_eq!(answered_model(stream.lines().next().unwrap()), None);
        assert_eq!(answered_model("{\"type\":\"result\",\"modelUsage\":{}}"), None);
    }

    #[test]
    fn the_model_that_wrote_most_is_the_one_that_answered() {
        // A call can use a small model on the side. The one that wrote the
        // reply wrote the most, whichever way the names sort.
        let result = |main: u64, side: u64| format!("{{\"type\":\"result\",\"modelUsage\":{{\"glm-5.3\":{{\"outputTokens\":{main}}},\"glm-5.3-flash\":{{\"outputTokens\":{side}}}}}}}");
        assert_eq!(answered_model(&result(900, 40)).as_deref(), Some("glm-5.3"));
        assert_eq!(answered_model(&result(40, 900)).as_deref(), Some("glm-5.3-flash"));
    }

    #[test]
    fn codex_output_names_no_model() {
        assert_eq!(answered_model(CODEX_STREAM), None);
    }

    #[test]
    fn codex_s_session_file_says_how_much_of_the_plan_is_used() {
        let home = std::env::temp_dir().join(format!("factory-codex-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let day = home.join("sessions/2026/11/24");
        std::fs::create_dir_all(&day).unwrap();
        let record = |percent: u32| format!("{{\"timestamp\":\"t\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":null,\"rate_limits\":{{\"primary\":{{\"used_percent\":{percent}.0,\"window_minutes\":10080,\"resets_at\":9000}},\"secondary\":null}}}}}}");
        // The newest record of the session's own file is the one that counts.
        std::fs::write(day.join("rollout-2026-11-24T22-10-26-abc-123.jsonl"), format!("{{\"type\":\"session_meta\"}}\n{}\n{{\"type\":\"response_item\"}}\n{}\n", record(2), record(7))).unwrap();
        std::fs::write(day.join("rollout-2026-11-24T22-11-00-other-9.jsonl"), record(99)).unwrap();
        let limits = codex_limits(&home, "abc-123").unwrap();
        assert_eq!(limits["primary"]["used_percent"], 7.0);
        assert_eq!(ledger::read_codex(&limits, 100).unwrap().windows, ["weekly window: 7% used, resets 1970-01-01 02:30 UTC"]);
        // Another session, a session with no file, and an id that is no id.
        assert_eq!(codex_limits(&home, "other-9").unwrap()["primary"]["used_percent"], 99.0);
        assert_eq!(codex_limits(&home, "nobody"), None);
        assert_eq!(codex_limits(&home, "../abc-123"), None);
        assert_eq!(codex_limits(&home.join("missing"), "abc-123"), None);
        // The runner's own folder is where its sessions are.
        let own = Runner { config_dir: Some(home.clone()), ..Runner::of(Vendor::Codex, None) };
        assert_eq!(codex_home(&own), home);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_usage_limit_is_told_apart_from_other_failures() {
        let dir = std::env::temp_dir().join(format!("factory-limit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let reply = |error: Option<&str>, stdout: &str, stderr: &str, output: bool| {
            std::fs::write(dir.join("out"), stdout).unwrap();
            std::fs::write(dir.join("err"), stderr).unwrap();
            Reply {
                outcome: Outcome { exit_code: Some(1), timed_out: false, duration: Duration::from_secs(1) },
                output: output.then(|| serde_json::json!({})),
                error: error.map(str::to_string),
                input_path: dir.join("in"),
                output_path: dir.join("o"),
                stdout_path: dir.join("out"),
                stderr_path: dir.join("err"),
                session_id: None,
                quota: None,
            }
        };
        // Claude reports it in its result. Codex prints an error event and exits 1.
        assert!(rate_limited(&reply(Some("claude reported an error: API Error: Rate limit reached"), "", "", false)).is_some());
        let event = "{\"type\":\"error\",\"message\":\"You've hit your usage limit. Try again at 3:10 PM.\"}";
        assert!(rate_limited(&reply(Some("codex wrote no final message"), event, "", false)).unwrap().contains("usage limit"));
        assert!(rate_limited(&reply(Some("codex exited with Some(1)"), "", "stream error: 429 Too Many Requests", false)).is_some());
        // Other failures, and work that merely mentions limits, are not limits.
        assert!(rate_limited(&reply(Some("claude reported an error: 401 OAuth access token is invalid"), "", "", false)).is_none());
        let chatter = "{\"type\":\"item\",\"text\":\"I added a rate limit to the API client\"}";
        assert!(rate_limited(&reply(Some("codex wrote no final message"), chatter, "", false)).is_none());
        assert!(rate_limited(&reply(None, event, "rate limit", true)).is_none());
        // In Claude's stream only its own word and the result line count. An
        // event that says the plan is fine is not a limit, whatever else
        // failed, and neither is a message that talks about one.
        let fine = "{\"type\":\"rate_limit_event\",\"rate_limit_info\":{\"status\":\"allowed\",\"rateLimitType\":\"five_hour\",\"errorCode\":null}}";
        let talk = "{\"type\":\"assistant\",\"message\":\"an error: the API answers 429 when the rate limit is reached\"}";
        let broken = "{\"type\":\"result\",\"is_error\":true,\"result\":\"error: the reply is not valid JSON\"}";
        let stream = format!("{fine}\n{talk}\n{broken}\n");
        assert!(rate_limited(&reply(Some("claude reported an error: the reply is not valid JSON"), &stream, "", false)).is_none());
        // When Claude says the window is used up, that is the reason.
        let used_up = fine.replace("allowed", "rejected");
        let stream = format!("{used_up}\n{broken}\n");
        assert_eq!(rate_limited(&reply(Some("claude reported an error"), &stream, "", false)).as_deref(), Some("claude: the five hour limit is reached"));

        // An account with no credit is told apart too, and the ledger sets
        // it aside as no credit, not as a usage limit.
        let no_credit = [
            ("claude reported an error: Credit balance is too low", "", ""),
            ("claude reported an error: Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits.", "", ""),
            ("codex exited with Some(1)", "{\"type\":\"error\",\"message\":\"Quota exceeded. Check your plan and billing details.\"}", ""),
            ("codex exited with Some(1)", "", "ERROR: You exceeded your current quota, please check your plan and billing details."),
            ("codex exited with Some(1)", "", "stream error: insufficient_quota"),
        ];
        for (error, stdout, stderr) in no_credit {
            let sign = rate_limited(&reply(Some(error), stdout, stderr, false)).unwrap_or_else(|| panic!("not told: {error} {stdout} {stderr}"));
            assert!(ledger::no_credit(&sign), "{sign}");
        }
        // Work that merely mentions billing or a quota is neither.
        let tests = "{\"type\":\"item.completed\",\"item\":{\"type\":\"command_execution\",\"aggregated_output\":\"error: BillingTests failed: expected the billing quota to be 2\"}}";
        assert!(rate_limited(&reply(Some("codex wrote no final message"), tests, "", false)).is_none());
        assert!(rate_limited(&reply(Some("codex exited with Some(1)"), "", "error: billing details screen crashed\nDisk quota exceeded (os error 69)", false)).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_program_s_own_word_is_a_usage_limit_and_a_cutoff_never_is() {
        let dir = std::env::temp_dir().join(format!("factory-cutoff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let reply = |error: &str, stdout: &str, timed_out: bool| {
            std::fs::write(dir.join("out"), stdout).unwrap();
            std::fs::write(dir.join("err"), "").unwrap();
            Reply {
                outcome: Outcome { exit_code: if timed_out { None } else { Some(1) }, timed_out, duration: Duration::from_secs(1800) },
                output: None,
                error: Some(error.to_string()),
                input_path: dir.join("in"),
                output_path: dir.join("o"),
                stdout_path: dir.join("out"),
                stderr_path: dir.join("err"),
                session_id: None,
                quota: None,
            }
        };
        // As on 2026-12-18: the call was cut off at its limit while a
        // self-check's answer, a Maestro log, sat in its stream. The log has
        // an error and a time ending in .429.
        let init = "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"s-cut\"}";
        let tool_result = "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"is_error\":false,\"content\":\"180:17:55:29.429 [ WARN] xcuitest: [Failed] error: main thread busy, rate limit of retries reached\"}]}}";
        let stream = format!("{init}\n{tool_result}\n");
        let cut = timed_out(Duration::from_secs(1800), Duration::ZERO);
        assert_eq!(cut, "timed out after 30 minutes");
        assert_eq!(rate_limited(&reply(&cut, &stream, true)), None);
        // The same line in a call that ended by itself is not a limit either:
        // it is the work of a tool, not the program's word.
        assert_eq!(rate_limited(&reply("claude did not print a JSON result", &stream, false)), None);
        // Nor is a command's output in Codex's stream.
        let command = "{\"type\":\"item.completed\",\"item\":{\"type\":\"command_execution\",\"aggregated_output\":\"error: stream returned 429 Too Many Requests\"}}";
        assert_eq!(rate_limited(&reply("codex wrote no final message", command, false)), None);
        // Even Claude's own word on a used-up window does not make a cutoff a limit.
        let used_up = "{\"type\":\"rate_limit_event\",\"rate_limit_info\":{\"status\":\"rejected\",\"rateLimitType\":\"five_hour\"}}";
        assert_eq!(rate_limited(&reply(&cut, &format!("{stream}{used_up}\n"), true)), None);

        // A real limit still is one, in each of the program's own events.
        assert_eq!(rate_limited(&reply("claude reported an error", &format!("{stream}{used_up}\n"), false)).as_deref(), Some("claude: the five hour limit is reached"));
        let result = "{\"type\":\"result\",\"is_error\":true,\"session_id\":\"s-cut\",\"result\":\"API Error: Rate limit reached\"}";
        assert_eq!(rate_limited(&reply("claude exited with Some(1)", &format!("{stream}{result}\n"), false)).as_deref(), Some("API Error: Rate limit reached"));
        let codex = [
            "{\"type\":\"error\",\"message\":\"You've hit your usage limit. Try again at 3:10 PM.\"}",
            "{\"type\":\"turn.failed\",\"error\":{\"message\":\"stream error: 429 Too Many Requests\"}}",
            "{\"type\":\"item.completed\",\"item\":{\"type\":\"error\",\"message\":\"exceeded retry limit, last status: 429 Too Many Requests\"}}",
        ];
        for event in codex {
            assert!(rate_limited(&reply("codex wrote no final message", &format!("{command}\n{event}\n"), false)).is_some(), "{event}");
        }
        // A result that is no error is the agent's last word, not the program's.
        let fine = "{\"type\":\"result\",\"is_error\":false,\"result\":\"I added a rate limit to the client\"}";
        assert_eq!(rate_limited(&reply("claude returned no structured output", fine, false)), None);

        // The cut-off call keeps the session it started, so it can be continued.
        assert_eq!(read_claude(&stream), (None, Some("s-cut".to_string()), Some("claude did not print a JSON result".to_string())));
        // Its error says what its self-checks added to the limit.
        assert_eq!(timed_out(Duration::from_secs(1800), Duration::from_secs(22 * 60 + 5)), "timed out after 52 minutes, 22 minutes of it spent on self-checks");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sandbox_flags_follow_access() {
        let dir = std::env::temp_dir();
        let (codex_runner, claude_runner) = (Runner::of(Vendor::Codex, None), Runner::of(Vendor::Claude, None));
        let call = Call {
            runner: &codex_runner,
            access: Access::WorkspaceWrite,
            cwd: &dir,
            prompt: "p",
            schema: "{}",
            dir: &dir,
            stem: "s",
            timeout: Duration::from_secs(1),
            resume: None,
            web: false,
            self_check: None,
            extra: None,
        };
        let codex = codex_args(&call, Path::new("schema.json"), Path::new("out.json")).join(" ");
        assert!(codex.contains("--sandbox workspace-write"), "{codex}");
        assert!(!codex.contains("danger"), "{codex}");

        // A resumed Codex call must name its sandbox again.
        let resumed = Call { resume: Some("abc-123"), ..call };
        let codex = codex_args(&resumed, Path::new("schema.json"), Path::new("out.json")).join(" ");
        assert!(codex.starts_with("exec resume abc-123 -c sandbox_mode=\"workspace-write\""), "{codex}");
        assert!(codex.ends_with("--json -"), "{codex}");
        assert!(!codex.contains("--cd") && !codex.contains("danger"), "{codex}");

        let review = Call { runner: &claude_runner, access: Access::ReadOnly, resume: None, ..call };
        let claude = claude_args(&review).join(" ");
        assert!(claude.contains("--permission-mode dontAsk"), "{claude}");
        assert!(!claude.contains("Edit") && !claude.contains("Write ") && !claude.contains("Bash"), "{claude}");

        // Every Claude call is confined to its directory, and never gets a
        // shell that could run a script it edited.
        let writer = Call { runner: &claude_runner, resume: Some("s-9"), ..call };
        let claude = claude_args(&writer).join(" ");
        for args in [&claude, &claude_args(&review).join(" ")] {
            assert!(args.contains("blockWritesOutsideWorkingDirectories\":true"), "{args}");
            assert!(args.contains("blockReadsOutsideWorkingDirectories\":true"), "{args}");
            assert!(!args.contains("verify.sh") && !args.contains("git "), "{args}");
        }
        assert!(claude.contains("--resume s-9") && claude.contains("--permission-mode acceptEdits"), "{claude}");
        // Web tools are given only when a module asks for them.
        assert!(!claude.contains("WebSearch"), "{claude}");
        let researcher = Call { runner: &claude_runner, web: true, resume: None, ..call };
        let claude = claude_args(&researcher).join(" ");
        assert!(claude.contains("WebSearch WebFetch") && claude.contains("blockWritesOutsideWorkingDirectories"), "{claude}");
    }

    fn call_by<'a>(runner: &'a Runner, dir: &'a Path) -> Call<'a> {
        Call { runner, access: Access::WorkspaceWrite, cwd: dir, prompt: "do it", schema: "{}", dir, stem: "t", timeout: Duration::from_secs(300), resume: None, web: false, self_check: None, extra: None }
    }

    #[test]
    fn a_developer_s_call_gets_the_self_check_and_keeps_its_confinement() {
        let dir = PathBuf::from("/work");
        let server = self_check::Server { program: "/bin/factory".into(), dir: "/runs/7/04-develop-1.self-check".into(), wait: Duration::from_secs(1800) };
        let (codex, claude) = (Runner::of(Vendor::Codex, None), Runner::of(Vendor::Claude, None));
        let line = |runner: &Runner, resume: Option<&str>, given: Option<&self_check::Server>| {
            launch(&Call { resume, self_check: given, ..call_by(runner, &dir) }, Path::new("s.json"), Path::new("o.json")).unwrap().args.join(" ")
        };
        // Codex: the server as config, on a new session and on a resumed one,
        // with the sandbox named as before.
        for resume in [None, Some("t-1")] {
            let with = line(&codex, resume, Some(&server));
            assert!(with.contains("-c mcp_servers.factory.command=\"/bin/factory\"") && with.contains("mcp_servers.factory.default_tools_approval_mode=\"approve\""), "{with}");
            assert!(with.contains("workspace-write") && !with.contains("danger") && with.ends_with("--json -"), "{with}");
            assert!(!line(&codex, resume, None).contains("mcp_servers"));
        }
        // Claude: the server and its one tool, with both settings that keep
        // its files inside, and no shell beyond the syntax check.
        let with = line(&claude, None, Some(&server));
        assert!(with.contains("--mcp-config {\"mcpServers\":{\"factory\"") && with.contains("--strict-mcp-config"), "{with}");
        assert!(with.contains("blockWritesOutsideWorkingDirectories\":true") && with.contains("blockReadsOutsideWorkingDirectories\":true"), "{with}");
        let tools: Vec<&str> = with.split(" --allowedTools ").nth(1).unwrap().split(' ').collect();
        assert_eq!(tools, ["Read", "Glob", "Grep", "Edit", "Write", "Bash(maestro", "check-syntax:*)", self_check::CLAUDE_TOOL]);
        let without = line(&claude, None, None);
        assert!(!without.contains("--mcp-config") && !without.contains("mcp__"), "{without}");
    }

    #[test]
    fn no_claude_call_keeps_auto_memory() {
        // Whatever the login, the access or the session. Only the env block
        // of --settings outranks a project settings file that switches the
        // memory back on.
        let dir = PathBuf::from("/work");
        let own = |config_dir: Option<&str>, env_file: Option<&str>| Runner { config_dir: config_dir.map(PathBuf::from), env_file: env_file.map(PathBuf::from), ..Runner::of(Vendor::Claude, Some("m")) };
        for runner in [Runner::of(Vendor::Claude, None), own(Some("/logins/b"), None), own(None, Some("/keys/env.sh"))] {
            for (access, resume) in [(Access::ReadOnly, None), (Access::WorkspaceWrite, Some("s-1"))] {
                let launched = launch(&Call { access, resume, ..call_by(&runner, &dir) }, Path::new("s"), Path::new("o")).unwrap();
                let settings = launched.args.iter().skip_while(|arg| *arg != "--settings").nth(1).unwrap();
                let settings: Value = serde_json::from_str(settings).unwrap();
                assert_eq!((&settings["autoMemoryEnabled"], &settings["env"]["CLAUDE_CODE_DISABLE_AUTO_MEMORY"]), (&Value::Bool(false), &Value::from("1")), "{settings}");
                assert!(launched.env.contains(&("CLAUDE_CODE_DISABLE_AUTO_MEMORY".to_string(), "1".to_string())), "{:?}", launched.env);
            }
        }
    }

    #[test]
    fn claude_says_at_its_start_whether_it_keeps_auto_memory() {
        let on = "{\"type\":\"system\",\"subtype\":\"init\",\"memory_paths\":{\"auto\":\"/u/.claude/projects/-w/memory/\"}}\n{\"type\":\"result\"}\n";
        assert_eq!(auto_memory(on).as_deref(), Some("/u/.claude/projects/-w/memory/"));
        assert_eq!(auto_memory("{\"type\":\"system\",\"subtype\":\"init\"}"), None);
        assert_eq!(auto_memory("{\"type\":\"system\",\"subtype\":\"init\",\"memory_paths\":null}"), None);
        // Only the start says so, not a message that mentions it.
        assert_eq!(auto_memory("{\"type\":\"assistant\",\"memory_paths\":{\"auto\":\"/x\"}}"), None);
    }

    #[test]
    fn progress_with_nothing_in_it_is_left_out_of_claude_s_log() {
        let kept = [
            "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"s\"}\n",
            "{\"type\":\"assistant\",\"message\":{\"content\":\"about thinking_tokens and tool_progress\"}}\n",
            "not JSON, but thinking_tokens\n",
            "{\"type\":\"rate_limit_event\",\"rate_limit_info\":{\"status\":\"allowed\"}}\n",
            "{\"type\":\"result\",\"usage\":{\"output_tokens\":5,\"output_tokens_details\":{\"thinking_tokens\":0}}}",
        ];
        let thinking = "{\"type\":\"system\",\"subtype\":\"thinking_tokens\",\"estimated_tokens\":1,\"estimated_tokens_delta\":1,\"session_id\":\"s\",\"uuid\":\"u\"}\n";
        let heartbeat = "{\"type\":\"tool_progress\",\"tool_use_id\":\"t\",\"elapsed_time_seconds\":30,\"session_id\":\"s\"}\n";
        let stream = [kept[0], thinking, thinking, kept[1], heartbeat, kept[2], kept[3], thinking, kept[4]].concat();
        assert_eq!(quiet(&stream).as_deref(), Some(kept.concat().as_str()));
        // A log with nothing to leave out is left as it is.
        assert_eq!(quiet(&kept.concat()), None);
    }

    #[test]
    fn each_program_is_started_confined_with_its_model() {
        let dir = PathBuf::from("/work");
        let (schema, out) = (Path::new("s.json"), Path::new("o.json"));
        let runner = |cli, model: &str| Runner { cli, model: Some(model.into()), env_file: None, config_dir: None, plugins: Vec::new() };

        let codex = launch(&call_by(&runner(Cli::Codex, "m-1"), &dir), schema, out).unwrap();
        assert_eq!((codex.program.as_str(), codex.stdin.as_deref()), ("codex", Some("do it")));
        let line = codex.args.join(" ");
        assert!(line.contains("--sandbox workspace-write") && line.contains("-m m-1") && !line.contains("danger"), "{line}");

        let other_login = Runner { config_dir: Some("/logins/b".into()), ..runner(Cli::Claude, "m-1") };
        let claude = launch(&call_by(&other_login, &dir), schema, out).unwrap();
        let line = claude.args.join(" ");
        assert!(line.contains("blockWritesOutsideWorkingDirectories") && line.contains("--model m-1"), "{line}");
        assert_eq!(claude.env, [("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"), ("CLAUDE_CONFIG_DIR", "/logins/b")].map(|(key, value)| (key.to_string(), value.to_string())));

        let agy = launch(&call_by(&runner(Cli::Agy, "m-1"), &dir), schema, out).unwrap();
        let line = agy.args.join(" ");
        assert!(line.starts_with("-p do it") && line.contains("--sandbox") && line.contains("--model m-1") && line.contains("--print-timeout 5m"), "{line}");
        assert!(!line.contains("skip-permissions") && agy.stdin.is_none());
        assert!(launch(&call_by(&Runner { config_dir: Some("/x".into()), ..runner(Cli::Agy, "m") }, &dir), schema, out).is_err());
    }

    #[test]
    fn an_env_file_is_read_by_the_shell_not_the_engine() {
        let dir = PathBuf::from("/work");
        let glm = Runner { cli: Cli::Claude, model: Some("opus".into()), env_file: Some("/keys/env.sh".into()), config_dir: None, plugins: Vec::new() };
        let launched = launch(&call_by(&glm, &dir), Path::new("s.json"), Path::new("o.json")).unwrap();
        assert_eq!(launched.program, "sh");
        assert_eq!(&launched.args[..4], ["-c", WITH_ENV_FILE, "/keys/env.sh", "claude"]);
        assert!(launched.args.contains(&"--json-schema".to_string()));
        assert_eq!(launched.env, [("CLAUDE_CODE_DISABLE_AUTO_MEMORY".to_string(), "1".to_string())]);
    }

    #[test]
    fn the_shell_wrapper_exports_what_the_file_sets() {
        let dir = std::env::temp_dir().join(format!("factory-envfile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("env.sh"), "A_KEY=from-file\n").unwrap();
        let run = |file: &str| std::process::Command::new("sh").args(["-c", WITH_ENV_FILE, file, "sh", "-c", "printf %s \"$A_KEY\""]).output().unwrap();
        let found = run(&dir.join("env.sh").display().to_string());
        assert_eq!(String::from_utf8_lossy(&found.stdout), "from-file");
        assert_eq!(run(&dir.join("missing.sh").display().to_string()).status.code(), Some(ENV_FILE_UNREADABLE));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_runner_with_its_own_login_inherits_no_other() {
        let names = || ["PATH", "HOME", "ANTHROPIC_BASE_URL", "CLAUDE_CODE_ENTRYPOINT", "CLAUDECODE", "OPENAI_API_KEY", "CODEX_HOME", "GEMINI_API_KEY", "MY_CLAUDE"].iter().map(|s| s.to_string());
        assert_eq!(login_variables(Cli::Claude, names()), ["ANTHROPIC_BASE_URL", "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"]);
        assert_eq!(login_variables(Cli::Codex, names()), ["CODEX_HOME", "OPENAI_API_KEY"]);
        assert_eq!(login_variables(Cli::Agy, names()), ["GEMINI_API_KEY"]);
        // The default login keeps the environment as it is.
        let dir = PathBuf::from("/work");
        assert!(launch(&call_by(&Runner::of(Vendor::Claude, None), &dir), Path::new("s"), Path::new("o")).unwrap().unset.is_empty());
    }

    /// A worktree with what people keep in `.claude/`, in a folder of its own.
    fn worktree_with_people_skills(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("factory-people-skills-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = |path: &str, text: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        file(".claude/skills/factory-x/SKILL.md", "---\nname: factory-x\ndescription: d\n---\nbody\n");
        file(".claude/skills/folder-name/SKILL.md", "---\nname: \"own-name\"\ndescription: d\n---\n");
        file(".claude/commands/people-cmd.md", "say hi\n");
        file(".claude/commands/sub/deep.md", "say hi\n");
        file(".claude/commands/notes.txt", "not a command\n");
        file("packages/web/.claude/skills/nested-z/SKILL.md", "---\nname: nested-z\n---\n");
        // Not people's: a dependency's, and a hidden folder's.
        file("node_modules/pkg/.claude/skills/from-a-package/SKILL.md", "x");
        file(".build/checkouts/dep/.claude/skills/from-a-checkout/SKILL.md", "x");
        dir
    }

    #[test]
    fn people_s_skills_and_commands_are_found_by_the_names_claude_code_gives_them() {
        let dir = worktree_with_people_skills("names");
        assert_eq!(people_skills(&dir), ["factory-x", "folder-name", "nested-z", "own-name", "people-cmd", "sub:deep"]);
        assert!(people_skills(&dir.join("missing")).is_empty());
        assert_eq!(skill_name("---\nname: a\n---\n"), Some("a".to_string()));
        assert_eq!((skill_name("name: a\n"), skill_name("---\ndescription: d\n---\nname: late\n")), (None, None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_claude_call_without_plugins_runs_with_skills_off_as_before() {
        let dir = worktree_with_people_skills("without");
        let runner = Runner::of(Vendor::Claude, Some("m"));
        let call = Call { access: Access::ReadOnly, ..call_by(&runner, &dir) };
        let expected = [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--json-schema",
            "{}",
            "--settings",
            CLAUDE_SETTINGS,
            "--strict-mcp-config",
            "--setting-sources",
            "project,local",
            "--disable-slash-commands",
            "--permission-mode",
            "dontAsk",
            "--model",
            "m",
            "--allowedTools",
            "Read",
            "Glob",
            "Grep",
        ];
        assert_eq!(claude_args(&call), expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_claude_call_with_plugins_loads_them_and_blocks_people_s_skills_by_name() {
        let dir = worktree_with_people_skills("with");
        let plugins = vec![Plugin { name: "superpowers".into(), dir: "/plugins/superpowers".into(), brief: Some("Use them.".into()) }, Plugin { name: "other".into(), dir: "/plugins/other".into(), brief: None }];
        let runner = Runner { plugins, ..Runner::of(Vendor::Claude, Some("m")) };
        assert_eq!(runner.plugin_names(), ["superpowers", "other"]);
        let call = Call { access: Access::ReadOnly, ..call_by(&runner, &dir) };
        let args = claude_args(&call);
        let settings = plugin_settings(&people_skills(&dir));
        let expected = [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--json-schema",
            "{}",
            "--settings",
            settings.as_str(),
            "--strict-mcp-config",
            "--setting-sources",
            "project,local",
            "--plugin-dir",
            "/plugins/superpowers",
            "--plugin-dir",
            "/plugins/other",
            "--permission-mode",
            "dontAsk",
            "--model",
            "m",
            "--allowedTools",
            "Read",
            "Glob",
            "Grep",
        ];
        assert_eq!(args, expected);

        // The confinement is the same, and every skill and command people
        // keep there is turned off and denied by name.
        let settings: Value = serde_json::from_str(&settings).unwrap();
        let base: Value = serde_json::from_str(CLAUDE_SETTINGS).unwrap();
        for key in ["blockWritesOutsideWorkingDirectories", "blockReadsOutsideWorkingDirectories"] {
            assert_eq!(settings["permissions"][key], Value::Bool(true), "{settings}");
        }
        assert_eq!((&settings["autoMemoryEnabled"], &settings["env"]), (&base["autoMemoryEnabled"], &base["env"]));
        assert_eq!(settings["disableBundledSkills"], Value::Bool(true));
        let names = ["factory-x", "folder-name", "nested-z", "own-name", "people-cmd", "sub:deep"];
        assert_eq!(settings["permissions"]["deny"], Value::from(names.map(|name| format!("Skill({name})")).to_vec()));
        assert_eq!(settings["skillOverrides"], serde_json::json!({"factory-x": "off", "folder-name": "off", "nested-z": "off", "own-name": "off", "people-cmd": "off", "sub:deep": "off"}));

        // A resumed call loads the same plugins, and a writer keeps its tools.
        let resumed = Call { resume: Some("s-1"), ..call_by(&runner, &dir) };
        let line = claude_args(&resumed).join(" ");
        assert!(line.contains("--resume s-1") && line.contains("--plugin-dir /plugins/superpowers --plugin-dir /plugins/other"), "{line}");
        assert!(line.contains("--permission-mode acceptEdits") && !line.contains("--disable-slash-commands"), "{line}");

        // A worktree with nothing of people's still turns the bundled skills off.
        let empty = std::env::temp_dir().join(format!("factory-people-skills-none-{}", std::process::id()));
        std::fs::create_dir_all(&empty).unwrap();
        let settings: Value = serde_json::from_str(&plugin_settings(&people_skills(&empty))).unwrap();
        assert_eq!(settings["disableBundledSkills"], Value::Bool(true));
        assert!(settings["permissions"].get("deny").is_none() && settings.get("skillOverrides").is_none(), "{settings}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn an_agy_run_that_was_refused_a_tool_is_not_a_success() {
        let ok = r#"{"status":"SUCCESS","response":"{}","structured_output":{"wrote":true}}"#;
        assert_eq!(read_agy(ok, ""), (Some(serde_json::json!({"wrote": true})), None));
        let empty = r#"{"status":"SUCCESS","response":""}"#;
        assert!(read_agy(empty, "jetski: a tool required the \"write_file\" permission, so it was auto-denied").1.unwrap().contains("refused"));
        assert!(read_agy(empty, "").1.unwrap().contains("no structured output"));
        assert!(read_agy(r#"{"status":"ERROR","error":"model x is not recognized\nAvailable"}"#, "").1.unwrap().ends_with("model x is not recognized"));
        assert!(read_agy("", "authentication required").1.unwrap().contains("authentication required"));
    }
}
