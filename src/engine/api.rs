//! The local API: what the app and any other client read and ask for.
//!
//! Every route is under `/v1` and answers JSON. The engine returns data, not
//! layout: clients decide how things look. Clients poll. There is no event
//! stream yet.
//!
//! It listens on localhost unless told otherwise, because it can start runs.
//! It refuses any other address unless a token is set, and then every request
//! must carry that token.

use super::prices::{cost, vendor_of, Prices};
use super::state::{Call, IssueRow, Store};
use super::{board, config::Config, editing, first_line, git, ledger, lock, providers, providers_edit, qualify, remote, util};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub struct ServeOptions {
    pub bind: String,
    /// Required for any address that is not this machine.
    pub token: Option<String>,
    /// Checkouts of the repositories the API may act on and read workflows from.
    pub repo_dirs: Vec<PathBuf>,
    /// The checkouts are this machine's registered projects. The list is
    /// read again before each request, so a project added or removed shows
    /// without starting the server again.
    pub registered: bool,
}

/// `owner/name` to checkout, for each directory that is a checkout. What
/// can't be read is returned as a message, and the rest still counts.
fn checkouts(dirs: &[PathBuf]) -> (BTreeMap<String, PathBuf>, Vec<String>) {
    let mut repos = BTreeMap::new();
    let mut problems = Vec::new();
    for dir in dirs {
        match dir.canonicalize().map_err(anyhow::Error::from).and_then(|dir| Ok((repo_of(&dir)?, dir))) {
            Ok((repo, dir)) => {
                repos.insert(repo, dir);
            }
            Err(e) => problems.push(format!("{}: {e:#}", dir.display())),
        }
    }
    (repos, problems)
}

/// A request, reduced to what the routes need.
pub struct Request<'a> {
    pub method: &'a str,
    /// The path without its query string.
    pub path: &'a str,
    pub query: BTreeMap<String, String>,
    pub body: &'a str,
}

/// What the server knows besides the database.
pub struct Context_ {
    pub home: PathBuf,
    /// `owner/name` to the checkout that holds it.
    pub repos: BTreeMap<String, PathBuf>,
    /// This program, for commands that start a run.
    pub program: PathBuf,
}

/// What a person would call the state of an issue, and what it waits on.
pub fn describe(row: &IssueRow) -> (&'static str, String) {
    let failure = row.failure.clone().unwrap_or_default();
    match (row.stage.as_str(), row.status.as_str()) {
        ("merged", _) => ("merged", String::new()),
        (stage, "stopped") => ("needs-a-person", format!("stopped by hand at {stage}")),
        (_, "failed") => ("needs-a-person", first_line(failure.split("\n\nJudgment: ").next().unwrap_or(""))),
        (_, "dropped") => ("dropped", String::new()),
        (_, "waiting") => ("waiting", first_line(&failure)),
        ("github", "running") => ("waiting", "GitHub's checks and review".to_string()),
        ("github", "green") => ("pr-open", "a person to merge it".to_string()),
        ("pr", "open") => ("pr-open", "a person to look at it".to_string()),
        (_, "passed") => ("passed", String::new()),
        (_, "running") => ("running", String::new()),
        _ => ("unknown", String::new()),
    }
}

fn judgment_of(row: &IssueRow) -> Option<String> {
    row.failure.as_deref().and_then(|f| f.split_once("\n\nJudgment: ")).map(|(_, judgment)| judgment.trim().to_string())
}

fn issue_json(store: &Store, row: &IssueRow) -> Result<Value> {
    let (state, waits_on) = describe(row);
    let steps = store.steps(&row.repo, row.number, &row.run_id)?;
    let pass = steps.iter().map(|s| s.round).max().unwrap_or(0) + 1;
    Ok(json!({
        "repo": row.repo,
        "number": row.number,
        "key": row.key,
        "title": row.title,
        "state": state,
        "stage": row.stage,
        "status": row.status,
        "waits_on": waits_on,
        "pass": pass,
        "device": row.device,
        "run_id": row.run_id,
        "head_sha": row.head_sha,
        "pr_url": row.pr_url,
        "judgment": judgment_of(row),
        "updated_at": row.updated_at,
    }))
}

fn run_dir(home: &Path, row: &IssueRow) -> PathBuf {
    home.join("runs").join(util::repo_dir_name(&row.repo)).join(format!("issue-{}", row.number)).join(&row.run_id)
}

fn detail_json(home: &Path, store: &Store, row: &IssueRow) -> Result<Value> {
    let mut value = issue_json(store, row)?;
    let steps: Vec<Value> = store
        .steps(&row.repo, row.number, &row.run_id)?
        .into_iter()
        .map(|ran| {
            json!({ "step": ran.step, "vendor": ran.vendor, "model": ran.model, "attempt": ran.attempt, "verdict": ran.verdict, "exit_code": ran.exit_code, "seconds": ran.duration_ms as f64 / 1000.0, "pass": ran.round + 1, "plugins": ran.plugins })
        })
        .collect();
    let dir = run_dir(home, row);
    let summary: Option<Value> = std::fs::read_to_string(dir.join("summary.json")).ok().and_then(|t| serde_json::from_str(&t).ok());
    let mut files: Vec<String> = std::fs::read_dir(&dir).map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
    files.sort();
    let object = value.as_object_mut().ok_or_else(|| anyhow!("an issue must be an object"))?;
    object.insert("steps".into(), json!(steps));
    object.insert("summary".into(), json!(summary));
    object.insert("failure".into(), json!(row.failure.as_deref().map(|f| f.split("\n\nJudgment: ").next().unwrap_or("").trim().to_string())));
    object.insert("run_dir".into(), json!(dir.display().to_string()));
    object.insert("files".into(), json!(files));
    Ok(value)
}

/// The end of the file the run wrote to most recently: what the agent or
/// check that is running now has printed.
fn log_json(home: &Path, row: &IssueRow, file: Option<&str>) -> Value {
    let dir = run_dir(home, row);
    let chosen = match file {
        // A name from the client never leaves the run's folder.
        Some(name) if !name.contains('/') && !name.contains("..") => Some(dir.join(name)),
        Some(_) => None,
        None => std::fs::read_dir(&dir).ok().and_then(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().ends_with(".log"))
                .filter(|e| e.metadata().map(|m| m.len() > 0).unwrap_or(false))
                // The newest file wins. An agent's stderr is preferred to its
                // stdout, which is one line of raw JSON.
                .max_by_key(|e| (e.metadata().and_then(|m| m.modified()).ok(), e.file_name().to_string_lossy().ends_with(".stderr.log")))
                .map(|e| e.path())
        }),
    };
    match chosen {
        Some(path) => {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            let tail = lines[lines.len().saturating_sub(200)..].join("\n");
            let tail: String = tail.chars().rev().take(20_000).collect::<Vec<_>>().into_iter().rev().collect();
            json!({ "file": path.file_name().map(|n| n.to_string_lossy().to_string()), "text": tail })
        }
        None => json!({ "file": null, "text": "" }),
    }
}

/// The price table with this machine's prices over it. A config that can't
/// be read leaves the engine's own, as the schedule does.
fn prices(home: &Path) -> Prices {
    Prices::with_config(&Config::load(home).unwrap_or_default())
}

/// Agent calls added up.
#[derive(Default)]
struct Usage {
    calls: u64,
    seconds: f64,
    rate_limited: u64,
    /// All input, the cached part of it, and output.
    tokens: (u64, u64, u64),
    /// How many of the calls have a count. A call that failed early has none.
    token_calls: u64,
    cost_usd: f64,
    /// Calls with no known price, whose cost is not in `cost_usd`.
    unpriced_calls: u64,
}

impl Usage {
    fn add(&mut self, prices: &Prices, call: &Call) {
        self.calls += 1;
        self.seconds += call.seconds;
        self.rate_limited += u64::from(call.rate_limited);
        if let Some((input, cached, output)) = call.tokens {
            self.tokens = (self.tokens.0 + input, self.tokens.1 + cached, self.tokens.2 + output);
            self.token_calls += 1;
        }
        match prices.for_call(&call.vendor, call.model.as_deref(), call.answered_model.as_deref()) {
            Some(price) => self.cost_usd += call.tokens.map_or(0.0, |(input, cached, output)| cost(price, input, cached, output)),
            None => self.unpriced_calls += 1,
        }
    }
}

/// Calls and tokens per vendor, every run of one project or of all, how
/// often a usage limit was hit, and what the calls would cost at API list
/// prices. The tokens are what each program counted for its own calls.
fn usage_json(store: &Store, prices: &Prices, repo: Option<&str>) -> Result<Value> {
    let mut by_vendor: BTreeMap<String, (String, Usage)> = BTreeMap::new();
    for call in store.calls(repo)? {
        let (id, name) = vendor_of(&call.vendor);
        by_vendor.entry(id).or_insert_with(|| (name, Usage::default())).1.add(prices, &call);
    }
    let list: Vec<Value> = by_vendor
        .into_iter()
        .map(|(vendor, (name, sum))| {
            let (input, cached, output) = sum.tokens;
            json!({ "vendor": vendor, "name": name, "calls": sum.calls, "seconds": sum.seconds, "rate_limited": sum.rate_limited, "tokens_in": input, "tokens_cached": cached, "tokens_out": output, "token_calls": sum.token_calls, "cost_usd": sum.cost_usd, "unpriced_calls": sum.unpriced_calls })
        })
        .collect();
    Ok(json!(list))
}

/// The same calls by the UTC hour they ended in, project and vendor.
fn usage_hours_json(store: &Store, prices: &Prices, repo: Option<&str>) -> Result<Value> {
    let mut buckets: BTreeMap<(String, String, String), Usage> = BTreeMap::new();
    for call in store.calls(repo)? {
        // `2026-11-30T14:05:00Z` ended in the hour `2026-11-30T14`.
        let hour = call.finished_at.get(..13).unwrap_or(&call.finished_at).to_string();
        let (vendor, _) = vendor_of(&call.vendor);
        buckets.entry((hour, call.repo.clone(), vendor)).or_default().add(prices, &call);
    }
    let list: Vec<Value> = buckets
        .into_iter()
        .map(|((hour, repo, vendor), sum)| {
            let (input, cached, output) = sum.tokens;
            json!({ "hour": hour, "repo": repo, "vendor": vendor, "calls": sum.calls, "tokens_in": input, "tokens_cached": cached, "tokens_out": output, "cost_usd": sum.cost_usd, "unpriced_calls": sum.unpriced_calls })
        })
        .collect();
    Ok(json!(list))
}

/// What runs where, across every project: each running scheduler's places,
/// who holds each slot of each pool, and who is out of quota until when.
fn schedule_json(home: &Path, store: &Store) -> Result<Value> {
    let now = util::now_secs();
    let rows = store.issues()?;
    // What the database knows about an issue the scheduler names.
    let known = |repo: &str, entry: &mut Value| -> Result<()> {
        let number = entry.get("number").and_then(Value::as_u64).unwrap_or(0);
        if let (Some(row), Some(object)) = (rows.iter().find(|row| row.repo == repo && row.number == number), entry.as_object_mut()) {
            let issue = issue_json(store, row)?;
            for field in ["state", "stage", "pass", "device"] {
                object.insert(field.into(), issue[field].clone());
            }
            // A waiting issue's own reason is not replaced.
            if object.get("waits_on").is_none_or(Value::is_null) {
                object.insert("waits_on".into(), issue["waits_on"].clone());
            }
        }
        Ok(())
    };
    let mut schedulers = Vec::new();
    for scheduler in board::live(home) {
        let mut value = serde_json::to_value(&scheduler)?;
        for (index, project) in scheduler.projects.iter().enumerate() {
            for list in ["running", "parked"] {
                for entry in value["projects"][index][list].as_array_mut().into_iter().flatten() {
                    known(&project.repo, entry)?;
                }
            }
        }
        schedulers.push(value);
    }

    let holders = lock::holders(home);
    let config = Config::load(home).unwrap_or_default();
    let mut names: Vec<String> = config.pools.keys().cloned().chain(holders.iter().map(|holder| holder.pool.clone())).collect();
    names.sort();
    names.dedup();
    let pools: Vec<Value> = names
        .iter()
        .map(|name| {
            let highest = holders.iter().filter(|holder| &holder.pool == name).map(|holder| holder.slot).max().unwrap_or(0);
            let size = config.pool(name).max(highest);
            let slots: Vec<Value> = (1..=size)
                .map(|slot| {
                    let holder = holders.iter().find(|holder| &holder.pool == name && holder.slot == slot);
                    json!({ "slot": slot, "holder": holder.map(|h| json!({ "repo": h.repo, "number": h.issue, "what": h.what, "since": h.since })) })
                })
                .collect();
            json!({ "name": name, "size": size, "slots": slots })
        })
        .collect();

    let availability = ledger::load(home);
    let out: Vec<Value> = availability
        .out
        .iter()
        .filter(|(_, entry)| entry.until > now)
        .map(|(who, entry)| json!({ "who": who, "until": entry.until, "hits": entry.hits, "reason": first_line(&entry.reason) }))
        .collect();
    let quota: Vec<Value> = availability
        .quota
        .iter()
        .map(|(provider, reading)| json!({ "provider": provider, "at": reading.at, "windows": reading.windows, "out_until": reading.out_until.filter(|until| *until > now) }))
        .collect();
    // Each lent Mac, with what it last answered and the run using it. The
    // engine doesn't ask a Mac here: that is a full run's or a check's job.
    let lent: Vec<Value> = config
        .remote_simulators
        .iter()
        .map(|host| {
            json!({
                "host": host.host,
                "user": host.user,
                "slots": host.slots,
                "paused": host.paused,
                "last": remote::last_answer(home, &host.host),
                "in_use": remote::in_use(home, &host.host),
            })
        })
        .collect();
    Ok(json!({ "now": now, "schedulers": schedulers, "pools": pools, "out": out, "quota": quota, "lent": lent, "here_paused": config.here_paused }))
}

/// The providers file as `factory providers` shows it, with the jobs a
/// list can be given for and the tiers being checked right now.
fn providers_json(home: &Path) -> Result<Value> {
    let mut value = serde_json::to_value(providers::report_as_known(home)?)?;
    let checking = providers::Providers::load(home).ok().flatten().map(|set| qualify::being_checked(home, &set)).unwrap_or_default();
    if let Some(object) = value.as_object_mut() {
        object.insert("role_names".into(), json!(providers_edit::ROLES));
        object.insert("checking".into(), json!(checking));
    }
    Ok(value)
}

/// Starts `factory providers check` for one tier, on its own: three short
/// real calls. The result shows up in the providers report when it is done.
fn start_check(context: &Context_, provider: &str, tier: &str) -> Result<String> {
    let logs = context.home.join("checks");
    std::fs::create_dir_all(&logs)?;
    let log = logs.join(format!("check-{provider}-{tier}.log"));
    let out = std::fs::File::create(&log)?;
    Command::new(&context.program).args(["providers", "check", provider, "--tier", tier]).stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out).spawn().context("starting factory providers check")?;
    Ok(log.display().to_string())
}

fn find(store: &Store, owner: &str, name: &str, number: &str) -> Result<Option<IssueRow>> {
    let Ok(number) = number.parse::<u64>() else { return Ok(None) };
    store.issue(&format!("{owner}/{name}"), number)
}

/// Answers one request: a status code and a JSON body.
pub fn route(context: &Context_, request: &Request) -> (u16, Value) {
    let answer = (|| -> Result<(u16, Value)> {
        let store = Store::open(&context.home)?;
        let parts: Vec<&str> = request.path.trim_matches('/').split('/').collect();
        let not_found = || Ok((404, json!({ "error": format!("no such route: {} {}", request.method, request.path) })));
        Ok(match (request.method, parts.as_slice()) {
            ("GET", ["v1", "health"]) => (200, json!({ "ok": true, "version": env!("CARGO_PKG_VERSION"), "commit": env!("FACTORY_COMMIT"), "pid": std::process::id(), "repos": context.repos.keys().collect::<Vec<_>>() })),
            ("GET", ["v1", "issues"]) => {
                let rows = store.issues()?;
                (200, json!(rows.iter().map(|row| issue_json(&store, row)).collect::<Result<Vec<_>>>()?))
            }
            ("GET", ["v1", "blocked"]) => {
                let rows: Vec<IssueRow> = store.issues()?.into_iter().filter(|r| matches!(r.status.as_str(), "failed" | "stopped")).collect();
                (200, json!(rows.iter().map(|row| issue_json(&store, row)).collect::<Result<Vec<_>>>()?))
            }
            ("GET", ["v1", "usage"]) => (200, usage_json(&store, &prices(&context.home), request.query.get("repo").map(String::as_str))?),
            ("GET", ["v1", "usage", "hours"]) => (200, usage_hours_json(&store, &prices(&context.home), request.query.get("repo").map(String::as_str))?),
            ("GET", ["v1", "schedule"]) => (200, schedule_json(&context.home, &store)?),
            ("GET", ["v1", "providers"]) => (200, providers_json(&context.home)?),
            // Changes which model a tier names and who is tried for each job.
            // With `"check": true` every tier whose model changed is checked
            // at once, because the engine uses a tier only after its check.
            ("POST", ["v1", "providers"]) => {
                let mut body: Value = match serde_json::from_str(request.body) {
                    Ok(body) => body,
                    Err(e) => return Ok((422, json!({ "ok": false, "problems": [format!("the request is not JSON: {e}")] }))),
                };
                let check = body.as_object_mut().and_then(|object| object.remove("check")).and_then(|flag| flag.as_bool()).unwrap_or(false);
                let change: providers_edit::Change = match serde_json::from_value(body) {
                    Ok(change) => change,
                    Err(e) => return Ok((422, json!({ "ok": false, "problems": [format!("the request is not a change: {e}")] }))),
                };
                match providers_edit::save(&context.home, &change)? {
                    Err(problems) => (422, json!({ "ok": false, "problems": problems })),
                    Ok(changed) => {
                        let mut started = Vec::new();
                        if check {
                            for (provider, tier) in &changed {
                                start_check(context, provider, tier)?;
                                started.push(format!("{provider}/{tier}"));
                            }
                        }
                        let unchecked: Vec<String> = changed.iter().map(|(provider, tier)| format!("{provider}/{tier}")).collect();
                        (200, json!({ "ok": true, "problems": [], "changed_tiers": unchecked, "checking": started, "providers": providers_json(&context.home)? }))
                    }
                }
            }
            ("POST", ["v1", "providers", "check"]) => {
                let wanted: Value = serde_json::from_str(request.body).unwrap_or(Value::Null);
                let (Some(provider), Some(tier)) = (wanted.get("provider").and_then(Value::as_str), wanted.get("tier").and_then(Value::as_str)) else {
                    return Ok((422, json!({ "ok": false, "problems": ["send {\"provider\": ..., \"tier\": ...}"] })));
                };
                // Only a tier the file has. The names go on a command line.
                let known = providers::Providers::load(&context.home)?.is_some_and(|set| set.providers.get(provider).is_some_and(|entry| entry.tiers.contains_key(tier)));
                if !known {
                    return Ok((404, json!({ "ok": false, "problems": [format!("there is no tier {tier} of a provider {provider}")] })));
                }
                (202, json!({ "ok": true, "started": true, "log": start_check(context, provider, tier)? }))
            }
            // Reading the plans takes a call to each provider, so it runs on
            // its own. The readings show up in the schedule when it is done.
            ("POST", ["v1", "quota", "refresh"]) => {
                let log = context.home.join("checks").join("refresh.log");
                std::fs::create_dir_all(context.home.join("checks"))?;
                let out = std::fs::File::create(&log)?;
                Command::new(&context.program).args(["providers", "refresh"]).stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out).spawn().context("starting factory providers refresh")?;
                (202, json!({ "ok": true, "started": true, "log": log.display().to_string() }))
            }
            ("GET", ["v1", "capacity"]) => (200, serde_json::to_value(super::capacity::read())?),
            ("GET", ["v1", "workflow"]) | ("GET", ["v1", "modules"]) | ("POST", ["v1", "workflow", "validate"]) | ("POST", ["v1", "workflow", "propose"]) | ("POST", ["v1", "modules"]) => {
                let repo = request.query.get("repo").cloned().or_else(|| context.repos.keys().next().cloned()).unwrap_or_default();
                let Some(dir) = context.repos.get(&repo) else {
                    return Ok((404, json!({ "error": format!("the server was not started with a checkout of '{repo}'") })));
                };
                let base = git::git(dir, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]).unwrap_or_default();
                match (request.method, parts.as_slice()) {
                    ("GET", [_, "workflow"]) => (200, editing::current_graph(dir)?),
                    ("GET", [_, "modules"]) => (200, json!(editing::modules(dir)?)),
                    // A draft is checked exactly as a run would check it.
                    ("POST", [_, "workflow", "validate"]) => match editing::check(dir, request.body)? {
                        Ok(parsed) => (200, json!({ "ok": true, "errors": [], "workflow": editing::graph(&base, &parsed) })),
                        Err(problems) => (200, json!({ "ok": false, "errors": problems, "workflow": null })),
                    },
                    // Saving is a pull request. Nothing reaches the default branch from here.
                    ("POST", [_, "workflow", "propose"]) => match editing::propose_workflow(dir, request.body)? {
                        Ok(url) => (200, json!({ "ok": true, "url": url, "errors": [] })),
                        Err(problems) => (422, json!({ "ok": false, "url": null, "errors": problems })),
                    },
                    _ => {
                        let wanted: Value = serde_json::from_str(request.body).unwrap_or(Value::Null);
                        let Some(module) = wanted.get("module").and_then(Value::as_str) else {
                            return Ok((422, json!({ "ok": false, "error": "send {\"module\": \"<kind>/<name>\", \"role\": ...}" })));
                        };
                        match editing::propose_module(dir, module, wanted.get("role").and_then(Value::as_str)) {
                            Ok((url, files)) => (200, json!({ "ok": true, "url": url, "files": files })),
                            Err(e) => (422, json!({ "ok": false, "error": format!("{e:#}") })),
                        }
                    }
                }
            }
            ("GET", ["v1", "issues", owner, name, number]) => match find(&store, owner, name, number)? {
                Some(row) => (200, detail_json(&context.home, &store, &row)?),
                None => return not_found(),
            },
            ("GET", ["v1", "issues", owner, name, number, "log"]) => match find(&store, owner, name, number)? {
                Some(row) => (200, log_json(&context.home, &row, request.query.get("file").map(String::as_str))),
                None => return not_found(),
            },
            ("POST", ["v1", "here", action @ ("pause" | "resume")]) => {
                let paused = *action == "pause";
                remote::set_here_paused(&context.home, paused)?;
                (200, json!({ "ok": true, "paused": paused }))
            }
            ("POST", ["v1", "remote", host, action @ ("pause" | "resume")]) => {
                let paused = *action == "pause";
                if remote::set_paused(&context.home, host, paused)? {
                    (200, json!({ "ok": true, "paused": paused }))
                } else {
                    (404, json!({ "error": format!("{host} is not in remote_simulators") }))
                }
            }
            ("POST", ["v1", "remote", host, "check"]) => {
                let Some(entry) = Config::load(&context.home)?.remote_simulators.into_iter().find(|known| known.host == *host) else {
                    return Ok((404, json!({ "error": format!("{host} is not in remote_simulators") })));
                };
                // A run using it holds it, so asking would only disturb the
                // share. Otherwise the probe takes seconds, and this server
                // answers one request at a time: it runs on its own, and the
                // answer reaches clients through the schedule.
                if let Some(use_) = remote::in_use(&context.home, host) {
                    (200, json!({ "ok": true, "in_use": use_ }))
                } else {
                    let home = context.home.clone();
                    std::thread::spawn(move || {
                        remote::check_now(&home, &entry);
                    });
                    (202, json!({ "ok": true, "checking": true }))
                }
            }
            ("POST", ["v1", "issues", owner, name, number, action @ ("retry" | "drop" | "stop")]) => {
                let repo = format!("{owner}/{name}");
                let (Some(row), Some(dir)) = (find(&store, owner, name, number)?, context.repos.get(&repo)) else {
                    return Ok((404, json!({ "error": format!("issue {repo}#{number} is unknown, or the server has no checkout of {repo}") })));
                };
                // The same commands a person types. A retry runs on its own,
                // with its output in the queue's log folder. A drop or a stop
                // is answered once it is done.
                let logs = context.home.join("queue").join(util::repo_dir_name(&repo));
                std::fs::create_dir_all(&logs)?;
                let log = logs.join(format!("issue-{}-{}-{action}.log", row.number, util::run_id()));
                let out = std::fs::File::create(&log)?;
                // `{"fresh": true}` has a retry write the acceptance flows again.
                let fresh = *action == "retry" && serde_json::from_str::<Value>(request.body).ok().and_then(|body| body.get("fresh").and_then(Value::as_bool)).unwrap_or(false);
                let mut command = Command::new(&context.program);
                command.args([*action, &row.number.to_string(), "--repo-dir"]).arg(dir);
                if fresh {
                    command.arg("--fresh");
                }
                command.stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
                if *action == "drop" {
                    let status = command.status().context("running factory drop")?;
                    (if status.success() { 200 } else { 500 }, json!({ "ok": status.success(), "log": log.display().to_string() }))
                } else if *action == "stop" {
                    // Answered once the run and what it started are gone.
                    // `factory stop` exits 1 when nothing was running it.
                    let status = command.status().context("running factory stop")?;
                    let code = match status.code() {
                        Some(0) => 200,
                        Some(1) => 409,
                        _ => 500,
                    };
                    (code, json!({ "ok": status.success(), "log": log.display().to_string() }))
                } else {
                    // Whether the new attempt keeps the last run's acceptance
                    // flows, by the rule the retry follows. Read before it
                    // starts and replaces that run's row.
                    let runs = context.home.join("runs").join(util::repo_dir_name(&repo)).join(format!("issue-{}", row.number));
                    let flows = super::retry_flows(dir, &runs, row.number, Some(&row.run_id), fresh, &|| super::contract_now(&repo, row.number));
                    command.spawn().context("starting factory retry")?;
                    (202, json!({ "ok": true, "started": true, "log": log.display().to_string(), "keep_flows": flows.kept.is_some(), "flows": flows.said }))
                }
            }
            _ => return not_found(),
        })
    })();
    answer.unwrap_or_else(|e| (500, json!({ "error": format!("{e:#}") })))
}

fn parse_query(raw: &str) -> BTreeMap<String, String> {
    let decode = |text: &str| {
        let mut out = Vec::new();
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'%' if i + 2 < bytes.len() && text.is_char_boundary(i + 1) && text.is_char_boundary(i + 3) => match u8::from_str_radix(&text[i + 1..i + 3], 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        i += 1;
                    }
                },
                b'+' => {
                    out.push(b' ');
                    i += 1;
                }
                other => {
                    out.push(other);
                    i += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).to_string()
    };
    raw.split('&').filter(|pair| !pair.is_empty()).map(|pair| pair.split_once('=').unwrap_or((pair, ""))).map(|(k, v)| (decode(k), decode(v))).collect()
}

/// `owner/name` of a checkout, from its origin URL. No network.
pub fn repo_of(dir: &Path) -> Result<String> {
    let url = git::git(dir, &["remote", "get-url", "origin"])?;
    let trimmed = url.trim().trim_end_matches('/').trim_end_matches(".git");
    let mut parts = trimmed.rsplit(['/', ':']);
    let (Some(name), Some(owner)) = (parts.next(), parts.next()) else {
        bail!("can't read owner and name from the origin URL of {}", dir.display());
    };
    Ok(format!("{owner}/{name}"))
}

/// Whether a request may be served, given the token the server was started with.
pub fn authorized(token: Option<&str>, header: Option<&str>) -> bool {
    match token {
        None => true,
        Some(token) => header.and_then(|h| h.strip_prefix("Bearer ")).is_some_and(|given| given == token),
    }
}

pub fn serve(opts: &ServeOptions) -> Result<()> {
    let address: SocketAddr = opts.bind.parse().with_context(|| format!("'{}' is not an address like 127.0.0.1:7878", opts.bind))?;
    if !address.ip().is_loopback() && opts.token.as_deref().is_none_or(|t| t.trim().is_empty()) {
        bail!("refusing to listen on {address}: it is not this machine only, and no --token is set. This API can start runs");
    }
    let (repos, problems) = checkouts(&opts.repo_dirs);
    if let Some(problem) = problems.first() {
        bail!("{problem}");
    }
    let home = util::home()?;
    let mut context = Context_ { home: home.clone(), repos, program: std::env::current_exe().context("finding the factory program")? };
    let server = tiny_http::Server::http(address).map_err(|e| anyhow!("could not listen on {address}: {e}"))?;
    let shown = |repos: &BTreeMap<String, PathBuf>| if repos.is_empty() { "no repository (read only)".to_string() } else { repos.keys().cloned().collect::<Vec<_>>().join(", ") };
    println!("factory API on http://{address}/v1, for {}", shown(&context.repos));
    let mut listed = opts.repo_dirs.clone();
    let mut said: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for mut request in server.incoming_requests() {
        if opts.registered {
            match super::config::Config::load(&home) {
                Ok(config) => {
                    let dirs: Vec<PathBuf> = config.projects.iter().map(|entry| entry.path()).collect();
                    if dirs != listed {
                        let (repos, problems) = checkouts(&dirs);
                        problems.into_iter().filter(|p| said.insert(p.clone())).for_each(|p| eprintln!("warning: {p}"));
                        context.repos = repos;
                        listed = dirs;
                        println!("now for {}", shown(&context.repos));
                    }
                }
                Err(e) => {
                    let problem = format!("could not read the registered projects again: {e:#}");
                    if said.insert(problem.clone()) {
                        eprintln!("warning: {problem}");
                    }
                }
            }
        }
        let url = request.url().to_string();
        let (path, query) = url.split_once('?').unwrap_or((&url, ""));
        let method = request.method().as_str().to_string();
        let header = request.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.as_str().to_string());
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(request.as_reader(), &mut text);
        let (status, body) = if authorized(opts.token.as_deref(), header.as_deref()) {
            route(&context, &Request { method: &method, path, query: parse_query(query), body: &text })
        } else {
            (401, json!({ "error": "this server needs a token: send `Authorization: Bearer <token>`" }))
        };
        let response = tiny_http::Response::from_string(body.to_string())
            .with_status_code(status)
            .with_header(tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).expect("a valid header"));
        if let Err(e) = request.respond(response) {
            eprintln!("warning: could not answer {method} {path}: {e}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::state::StepRecord;

    fn home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("factory-api-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn record_of(issue: u64, name: &str, vendor: Option<&str>, verdict: &str, round: u32) -> StepRecord {
        StepRecord {
            ts: util::now(),
            repo: "o/r".into(),
            issue,
            run_id: "run1".into(),
            step: name.into(),
            kind: "agent".into(),
            module: format!("agent/{name}"),
            vendor: vendor.map(str::to_string),
            model: vendor.map(|_| "gpt-x".to_string()),
            answered_model: None,
            subscription: None,
            round,
            attempt: 1,
            sha: None,
            exit_code: Some(0),
            timed_out: false,
            verdict: verdict.into(),
            duration_ms: 30_000,
            input: None,
            output: None,
            stdout: None,
            stderr: None,
            session_id: None,
            tokens_in: vendor.map(|_| 1_000),
            tokens_cached: vendor.map(|_| 600),
            tokens_out: vendor.map(|_| 50),
            plugins: Vec::new(),
        }
    }

    fn step(store: &Store, issue: u64, name: &str, vendor: Option<&str>, verdict: &str, round: u32) {
        store.record(&record_of(issue, name, vendor, verdict, round)).unwrap();
    }

    /// A develop call of issue 7 that read 1,000 tokens, 600 of them from a
    /// cache, and wrote 50.
    fn call(store: &Store, repo: &str, run_id: &str, vendor: &str, model: Option<&str>, finished_at: &str) {
        let record = StepRecord { repo: repo.into(), run_id: run_id.into(), model: model.map(str::to_string), ts: finished_at.into(), ..record_of(7, "develop", Some(vendor), "replied", 0) };
        store.record(&record).unwrap();
    }

    /// A machine config with one made-up model's price, so a test doesn't
    /// hang on real prices. A call of `call` costs $0.0016 at it.
    fn priced(home: &Path) {
        std::fs::create_dir_all(home).unwrap();
        std::fs::write(home.join("config.yaml"), "prices:\n  test-model: {input: 2, cached: 0.5, output: 10}\n").unwrap();
    }

    fn near(value: &Value, expected: f64) -> bool {
        value.as_f64().is_some_and(|got| (got - expected).abs() < 1e-12)
    }

    fn get(context: &Context_, path: &str) -> (u16, Value) {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        route(context, &Request { method: "GET", path, query: parse_query(query), body: "" })
    }

    fn post(context: &Context_, path: &str) -> (u16, Value) {
        route(context, &Request { method: "POST", path, query: BTreeMap::new(), body: "" })
    }

    fn lent_home(name: &str, entry: &str) -> (PathBuf, Context_) {
        let home = home(name);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("config.yaml"), format!("remote_simulators: [{entry}]\n")).unwrap();
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };
        (home, context)
    }

    #[test]
    fn the_schedule_lists_each_lent_mac() {
        let (home, context) = lent_home("lent-schedule", "{ host: jae-macbook.local, user: r, slots: 3, paused: true }");
        let answer = super::super::remote::LastAnswer { at: 5, lendable: false, why: Some("not quiet: CPU 41% idle".into()), probe: None };
        super::super::remote::record_answer(&home, "jae-macbook.local", &answer).unwrap();
        let _mark = super::super::remote::mark_in_use(&home, "jae-macbook.local", "o/r", 176).unwrap();
        let (status, schedule) = get(&context, "/v1/schedule");
        assert_eq!(status, 200, "{schedule}");
        let lent = &schedule["lent"][0];
        assert_eq!((lent["host"].as_str(), lent["user"].as_str(), lent["slots"].as_u64(), lent["paused"].as_bool()), (Some("jae-macbook.local"), Some("r"), Some(3), Some(true)), "{lent}");
        assert_eq!(lent["last"]["why"], "not quiet: CPU 41% idle", "{lent}");
        assert_eq!(lent["last"]["lendable"], false, "{lent}");
        assert_eq!((lent["in_use"]["repo"].as_str(), lent["in_use"]["number"].as_u64()), (Some("o/r"), Some(176)), "{lent}");
        assert_eq!(lent["in_use"]["pid"].as_u64(), Some(std::process::id() as u64), "{lent}");
    }

    #[test]
    fn the_schedule_has_an_empty_lent_list_without_hosts() {
        let home = home("lent-none");
        priced(&home);
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };
        let (_, schedule) = get(&context, "/v1/schedule");
        assert_eq!(schedule["lent"], json!([]), "{schedule}");
    }

    #[test]
    fn pause_and_resume_through_the_api() {
        let (home, context) = lent_home("lent-pause", "{ host: jae-macbook.local, user: r, slots: 3 }");
        let (status, body) = post(&context, "/v1/remote/jae-macbook.local/pause");
        assert_eq!((status, body["paused"].as_bool()), (200, Some(true)), "{body}");
        assert!(Config::load(&home).unwrap().remote_simulators[0].paused);
        let (status, body) = post(&context, "/v1/remote/jae-macbook.local/resume");
        assert_eq!((status, body["paused"].as_bool()), (200, Some(false)), "{body}");
        assert!(!Config::load(&home).unwrap().remote_simulators[0].paused);
        assert_eq!(post(&context, "/v1/remote/nope.local/pause").0, 404);
        assert_eq!(post(&context, "/v1/remote/nope.local/check").0, 404);
    }

    #[test]
    fn pause_and_resume_here_through_the_api() {
        let (home, context) = lent_home("here-pause", "{ host: jae-macbook.local, user: r, slots: 3 }");
        let (status, body) = post(&context, "/v1/here/pause");
        assert_eq!((status, body["paused"].as_bool()), (200, Some(true)), "{body}");
        assert!(Config::load(&home).unwrap().here_paused);
        assert_eq!(get(&context, "/v1/schedule").1["here_paused"], true);
        let (status, body) = post(&context, "/v1/here/resume");
        assert_eq!((status, body["paused"].as_bool()), (200, Some(false)), "{body}");
        assert_eq!(get(&context, "/v1/schedule").1["here_paused"], false);
    }

    #[test]
    fn a_check_while_in_use_answers_without_contacting() {
        let (home, context) = lent_home("lent-check", "{ host: jae-macbook.local, user: r, slots: 3 }");
        let _mark = super::super::remote::mark_in_use(&home, "jae-macbook.local", "o/r", 176).unwrap();
        let (status, body) = post(&context, "/v1/remote/jae-macbook.local/check");
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["in_use"]["number"].as_u64(), Some(176), "{body}");
        // Nothing was asked of the Mac, so no answer was recorded.
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(super::super::remote::last_answer(&home, "jae-macbook.local").is_none());
    }

    #[test]
    fn health_says_which_build_answers() {
        let home = home("health");
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };
        let (status, health) = get(&context, "/v1/health");
        assert_eq!(status, 200);
        let commit = health["commit"].as_str().unwrap();
        assert_eq!(commit, env!("FACTORY_COMMIT"));
        assert!(commit == "unknown" || commit.trim_end_matches("-dirty").len() == 12, "{commit}");
        assert_eq!(health["pid"], std::process::id());
    }

    #[test]
    fn issues_are_described_for_a_person() {
        let home = home("issues");
        let store = Store::open(&home).unwrap();
        store.start_issue("o/r", 7, "trial", "a", "Add the file", "run1", "b", "/w", "abc").unwrap();
        step(&store, 7, "develop", Some("codex"), "replied", 0);
        step(&store, 7, "develop", Some("codex"), "rate-limited", 1);
        store.set_stage("o/r", 7, "verify", "failed", Some("3 fix rounds were used.\nlog\n\nJudgment: escalate. The simulator is broken.")).unwrap();
        store.start_issue("o/r", 8, "trial", "b", "Wait on CI", "run1", "b", "/w", "abc").unwrap();
        store.set_stage("o/r", 8, "github", "running", None).unwrap();
        let run = home.join("runs/o__r/issue-7/run1");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("03-develop-1.stdout.log"), "first\nlast line\n").unwrap();
        std::fs::write(run.join("summary.json"), "{\"what_changed\":\"x\",\"how_it_went\":\"y\",\"for_a_human\":[]}").unwrap();
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };

        let (status, list) = get(&context, "/v1/issues");
        assert_eq!(status, 200);
        let by_number = |n: u64| list.as_array().unwrap().iter().find(|i| i["number"] == n).unwrap().clone();
        assert_eq!(by_number(7)["state"], "needs-a-person");
        assert_eq!(by_number(7)["waits_on"], "3 fix rounds were used.");
        assert_eq!(by_number(7)["judgment"], "escalate. The simulator is broken.");
        assert_eq!(by_number(7)["pass"], 2);
        assert_eq!((by_number(8)["state"].as_str(), by_number(8)["waits_on"].as_str()), (Some("waiting"), Some("GitHub's checks and review")));

        let (_, blocked) = get(&context, "/v1/blocked");
        assert_eq!(blocked.as_array().unwrap().len(), 1);

        let (status, detail) = get(&context, "/v1/issues/o/r/7");
        assert_eq!(status, 200);
        assert_eq!(detail["steps"].as_array().unwrap().len(), 2);
        assert_eq!(detail["steps"][1]["pass"], 2);
        assert_eq!((detail["steps"][0]["vendor"].as_str(), detail["steps"][0]["model"].as_str()), (Some("codex"), Some("gpt-x")));
        // Each step says which plugins it loaded, none here.
        assert_eq!(detail["steps"][0]["plugins"], json!([]));
        assert_eq!(detail["summary"]["what_changed"], "x");
        assert_eq!(detail["failure"], "3 fix rounds were used.\nlog");
        assert!(detail["files"].as_array().unwrap().iter().any(|f| f == "summary.json"));

        let (_, log) = get(&context, "/v1/issues/o/r/7/log");
        assert_eq!((log["file"].as_str(), log["text"].as_str()), (Some("03-develop-1.stdout.log"), Some("first\nlast line")));
        // A file name from the client can't leave the run's folder.
        assert_eq!(get(&context, "/v1/issues/o/r/7/log?file=..%2F..%2Fstate.db").1["file"], Value::Null);

        let (_, usage) = get(&context, "/v1/usage");
        assert_eq!(
            usage[0],
            json!({ "vendor": "chatgpt", "name": "ChatGPT", "calls": 2, "seconds": 60.0, "rate_limited": 1, "tokens_in": 2_000, "tokens_cached": 1_200, "tokens_out": 100, "token_calls": 2, "cost_usd": 0.0, "unpriced_calls": 2 })
        );

        assert_eq!(get(&context, "/v1/issues/o/r/99").0, 404);
        assert_eq!(get(&context, "/v2/issues").0, 404);
        assert_eq!(get(&context, "/v1/workflow?repo=o/r").0, 404);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_stopped_issue_needs_a_person() {
        let home = home("stopped");
        let store = Store::open(&home).unwrap();
        store.start_issue("o/r", 9, "trial", "c", "Stopped by hand", "run1", "b", "/w", "abc").unwrap();
        store.set_stage("o/r", 9, "develop", "stopped", Some("stopped by hand")).unwrap();
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };

        let (_, list) = get(&context, "/v1/issues");
        let issue = &list[0];
        assert_eq!((issue["state"].as_str(), issue["status"].as_str()), (Some("needs-a-person"), Some("stopped")));
        assert_eq!(issue["waits_on"], "stopped by hand at develop");
        let (_, blocked) = get(&context, "/v1/blocked");
        assert_eq!(blocked.as_array().unwrap().iter().map(|i| i["number"].as_u64().unwrap()).collect::<Vec<_>>(), vec![9]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn stop_answers_by_what_factory_stop_said() {
        let home = home("stop");
        let store = Store::open(&home).unwrap();
        store.start_issue("o/r", 7, "trial", "a", "Add the file", "run1", "b", "/w", "abc").unwrap();
        // Stands in for `factory`: says what it was asked, and exits as told.
        let program = home.join("factory-stand-in");
        std::fs::write(&program, format!("#!/bin/sh\necho \"$@\" > '{0}/args'\nexit $(cat '{0}/code')\n", home.display())).unwrap();
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let context = Context_ { home: home.clone(), repos: BTreeMap::from([("o/r".to_string(), home.clone())]), program };
        let post = |code: &str| {
            std::fs::write(home.join("code"), code).unwrap();
            route(&context, &Request { method: "POST", path: "/v1/issues/o/r/7/stop", query: BTreeMap::new(), body: "" })
        };

        let (status, stopped) = post("0");
        assert_eq!((status, stopped["ok"].as_bool()), (200, Some(true)));
        assert!(stopped["log"].as_str().unwrap().ends_with("-stop.log"), "{stopped}");
        assert_eq!(std::fs::read_to_string(home.join("args")).unwrap().trim(), format!("stop 7 --repo-dir {}", home.display()));
        // Nothing was running it.
        let (status, idle) = post("1");
        assert_eq!((status, idle["ok"].as_bool()), (409, Some(false)));
        assert_eq!(post("2").0, 500);
        // An issue the engine never ran is not found.
        assert_eq!(route(&context, &Request { method: "POST", path: "/v1/issues/o/r/8/stop", query: BTreeMap::new(), body: "" }).0, 404);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn retry_says_whether_the_flows_are_kept_and_passes_fresh_on() {
        let home = home("retry");
        let store = Store::open(&home).unwrap();
        store.start_issue("o/r", 7, "trial", "a", "Add the file", "run1", "b", "/w", "abc").unwrap();
        // Stands in for `factory`: says what it was asked, one call to a file.
        let program = home.join("factory-stand-in");
        std::fs::write(&program, format!("#!/bin/sh\necho \"$@\" > '{0}/args.tmp' && mv '{0}/args.tmp' '{0}/args'\n", home.display())).unwrap();
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let context = Context_ { home: home.clone(), repos: BTreeMap::from([("o/r".to_string(), home.clone())]), program };
        let retry = |body: &str| {
            let _ = std::fs::remove_file(home.join("args"));
            let answer = route(&context, &Request { method: "POST", path: "/v1/issues/o/r/7/retry", query: BTreeMap::new(), body });
            // It answers before the retry has started.
            let args = home.join("args");
            for _ in 0..100 {
                if args.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            (answer, std::fs::read_to_string(args).unwrap_or_default().trim().to_string())
        };

        // The last run committed no flows.
        let ((status, answer), args) = retry("");
        assert_eq!((status, answer["started"].as_bool(), answer["keep_flows"].as_bool()), (202, Some(true), Some(false)), "{answer}");
        assert_eq!(answer["flows"], "no acceptance flows to keep: the last run committed none");
        assert_eq!(args, format!("retry 7 --repo-dir {}", home.display()));

        // It did, and their commit is not saved in this checkout. Said
        // without asking GitHub about the issue.
        let run = home.join("runs/o__r/issue-7/run1");
        std::fs::create_dir_all(&run).unwrap();
        let progress = json!({
            "names": ["acceptance", "red", "develop", "verify", "review"], "index": 4,
            "used": {"local": 0, "github": 0, "syncs": 0}, "feedback": null,
            "base_sha": "aaa", "expected": "bbb", "head_sha": "bbb",
            "acceptance": {"vendor": "claude", "sha": "ccc", "contract": "0123456789abcdef", "report": {"summary": "s", "flows": [".maestro/a.yaml"], "added_ids": [], "notes": ""}},
            "acceptance_step": "acceptance", "red_step": "red",
            "red": "passed (exit 0, 3 s)", "ids": ["a.b"], "fixes": [], "pr": null, "merged": false,
            "dev": null, "dev_vendor": "codex", "dev_subject": null, "first_subject": null, "dev_session": null,
            "earlier_review": null, "ruling": null, "verify": null, "review": null
        });
        std::fs::write(run.join("progress.json"), progress.to_string()).unwrap();
        let ((_, answer), _) = retry("");
        assert_eq!(answer["keep_flows"].as_bool(), Some(false), "{answer}");
        assert_eq!(answer["flows"], "writes the acceptance flows again, not those of run run1: their saved commit refs/factory/flows/7 is missing");

        // `fresh` becomes --fresh. Any other body is no request for it.
        let ((status, answer), args) = retry(r#"{"fresh": true}"#);
        assert_eq!((status, answer["keep_flows"].as_bool()), (202, Some(false)), "{answer}");
        assert_eq!(answer["flows"], "writes the acceptance flows again (--fresh)");
        assert_eq!(args, format!("retry 7 --repo-dir {} --fresh", home.display()));
        assert_eq!(retry(r#"{"fresh": false}"#).1, format!("retry 7 --repo-dir {}", home.display()));
        assert_eq!(retry("not json").1, format!("retry 7 --repo-dir {}", home.display()));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn usage_counts_every_run_not_just_the_latest() {
        let home = home("usage-runs");
        let store = Store::open(&home).unwrap();
        store.start_issue("o/r", 7, "trial", "a", "Add the file", "run1", "b", "/w", "abc").unwrap();
        call(&store, "o/r", "run1", "claude", Some("opus"), "2026-11-30T14:05:00Z");
        // A retry starts a new run. The first run's call still happened.
        store.start_issue("o/r", 7, "trial", "a", "Add the file", "run2", "b", "/w", "abc").unwrap();
        call(&store, "o/r", "run2", "claude", Some("opus"), "2026-11-30T15:05:00Z");
        // A check is not a call.
        store.record(&StepRecord { run_id: "run2".into(), kind: "check".into(), ..record_of(7, "verify", None, "pass", 0) }).unwrap();
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };

        let (status, usage) = get(&context, "/v1/usage");
        assert_eq!(status, 200);
        assert_eq!(usage.as_array().map(Vec::len), Some(1), "{usage}");
        assert_eq!((usage[0]["vendor"].as_str(), usage[0]["calls"].as_u64(), usage[0]["token_calls"].as_u64()), (Some("claude"), Some(2), Some(2)));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn usage_groups_codex_with_chatgpt_and_names_vendors() {
        let home = home("usage-vendors");
        let store = Store::open(&home).unwrap();
        store.start_issue("o/r", 7, "trial", "a", "Add the file", "run1", "b", "/w", "abc").unwrap();
        for vendor in ["codex", "chatgpt", "glm", "agy"] {
            call(&store, "o/r", "run1", vendor, None, "2026-11-30T14:05:00Z");
        }
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };

        let (_, usage) = get(&context, "/v1/usage");
        let vendors: Vec<_> = usage.as_array().unwrap().iter().map(|row| (row["vendor"].as_str(), row["name"].as_str(), row["calls"].as_u64())).collect();
        // Sorted by id. A vendor the engine has no name for keeps its own.
        assert_eq!(vendors, [(Some("agy"), Some("agy"), Some(1)), (Some("chatgpt"), Some("ChatGPT"), Some(2)), (Some("glm"), Some("Z.ai"), Some(1))]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn usage_for_one_project() {
        let home = home("usage-project");
        let store = Store::open(&home).unwrap();
        store.start_issue("o/r", 7, "trial", "a", "Add the file", "run1", "b", "/w", "abc").unwrap();
        store.start_issue("o/other", 7, "trial", "a", "Add the file", "run1", "b", "/w", "abc").unwrap();
        call(&store, "o/r", "run1", "claude", None, "2026-11-30T14:05:00Z");
        call(&store, "o/other", "run1", "claude", None, "2026-11-30T14:06:00Z");
        call(&store, "o/other", "run1", "glm", None, "2026-11-30T14:07:00Z");
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };

        let (_, all) = get(&context, "/v1/usage");
        assert_eq!((all[0]["vendor"].as_str(), all[0]["calls"].as_u64(), all[1]["vendor"].as_str()), (Some("claude"), Some(2), Some("glm")));
        let (status, one) = get(&context, "/v1/usage?repo=o/r");
        assert_eq!(status, 200);
        assert_eq!(one.as_array().map(Vec::len), Some(1), "{one}");
        assert_eq!((one[0]["vendor"].as_str(), one[0]["calls"].as_u64()), (Some("claude"), Some(1)));
        // A project with no calls has no usage.
        assert_eq!(get(&context, "/v1/usage?repo=o/none").1, json!([]));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn usage_has_an_estimated_cost_and_counts_unpriced_calls() {
        let home = home("usage-cost");
        priced(&home);
        let store = Store::open(&home).unwrap();
        store.start_issue("o/r", 7, "trial", "a", "Add the file", "run1", "b", "/w", "abc").unwrap();
        call(&store, "o/r", "run1", "chatgpt", Some("test-model"), "2026-11-30T14:05:00Z");
        call(&store, "o/r", "run1", "codex", None, "2026-11-30T14:06:00Z");
        call(&store, "o/r", "run1", "agy", Some("agy-1"), "2026-11-30T14:07:00Z");
        // Started as a tier name with a price of its own. The model that
        // answered is the one priced.
        store.record(&StepRecord { model: Some("opus".into()), answered_model: Some("test-model".into()), ..record_of(7, "review", Some("claude"), "approve", 0) }).unwrap();
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };

        let (_, usage) = get(&context, "/v1/usage");
        let row = |vendor: &str| usage.as_array().unwrap().iter().find(|row| row["vendor"] == vendor).cloned().unwrap_or_default();
        let chatgpt = row("chatgpt");
        assert!(near(&chatgpt["cost_usd"], 0.0016), "{chatgpt}");
        assert_eq!((chatgpt["calls"].as_u64(), chatgpt["unpriced_calls"].as_u64()), (Some(2), Some(1)));
        let claude = row("claude");
        assert!(near(&claude["cost_usd"], 0.0016), "{claude}");
        assert_eq!(claude["unpriced_calls"].as_u64(), Some(0));
        // A vendor with no priced call is still listed, at no cost.
        let agy = row("agy");
        assert_eq!((agy["calls"].as_u64(), agy["cost_usd"].as_f64(), agy["unpriced_calls"].as_u64()), (Some(1), Some(0.0), Some(1)));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn usage_hours_bucket_by_utc_hour_and_repo() {
        let home = home("usage-hours");
        priced(&home);
        let store = Store::open(&home).unwrap();
        call(&store, "o/r", "run1", "codex", Some("test-model"), "2026-11-30T14:05:00Z");
        call(&store, "o/r", "run1", "chatgpt", None, "2026-11-30T14:55:00Z");
        call(&store, "o/r", "run1", "chatgpt", Some("test-model"), "2026-11-30T15:01:00Z");
        call(&store, "o/other", "run1", "glm", None, "2026-11-30T14:30:00Z");
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };

        let (status, hours) = get(&context, "/v1/usage/hours");
        assert_eq!(status, 200, "{hours}");
        // Sorted by hour, then project, then vendor.
        let buckets: Vec<_> = hours.as_array().unwrap().iter().map(|bucket| (bucket["hour"].as_str(), bucket["repo"].as_str(), bucket["vendor"].as_str(), bucket["calls"].as_u64())).collect();
        assert_eq!(
            buckets,
            [(Some("2026-11-30T14"), Some("o/other"), Some("glm"), Some(1)), (Some("2026-11-30T14"), Some("o/r"), Some("chatgpt"), Some(2)), (Some("2026-11-30T15"), Some("o/r"), Some("chatgpt"), Some(1))]
        );
        assert_eq!(hours[0], json!({ "hour": "2026-11-30T14", "repo": "o/other", "vendor": "glm", "calls": 1, "tokens_in": 1_000, "tokens_cached": 600, "tokens_out": 50, "cost_usd": 0.0, "unpriced_calls": 1 }));
        let fourteen = &hours[1];
        assert_eq!((fourteen["tokens_in"].as_u64(), fourteen["tokens_cached"].as_u64(), fourteen["tokens_out"].as_u64(), fourteen["unpriced_calls"].as_u64()), (Some(2_000), Some(1_200), Some(100), Some(1)));
        assert!(near(&fourteen["cost_usd"], 0.0016), "{fourteen}");

        let (_, one) = get(&context, "/v1/usage/hours?repo=o/r");
        let repos: Vec<_> = one.as_array().unwrap().iter().map(|bucket| bucket["repo"].as_str()).collect();
        assert_eq!(repos, [Some("o/r"), Some("o/r")]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_schedule_says_who_has_each_place_and_each_slot() {
        let home = home("schedule");
        let store = Store::open(&home).unwrap();
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };
        // Nothing runs: no scheduler, and every slot of every pool is free.
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("config.yaml"), "pools:\n  simulator: 2\n  claude: 1\n").unwrap();
        let (status, idle) = get(&context, "/v1/schedule");
        assert_eq!(status, 200);
        assert_eq!(idle["schedulers"], json!([]));
        assert_eq!(idle["pools"][1], json!({ "name": "simulator", "size": 2, "slots": [{ "slot": 1, "holder": null }, { "slot": 2, "holder": null }] }));

        // A scheduler with one issue running, one waiting and one parked.
        store.start_issue("o/r", 7, "trial", "a", "Add the file", "run1", "b", "/w", "abc").unwrap();
        store.set_device("o/r", 7, "ipad").unwrap();
        step(&store, 7, "develop", Some("chatgpt"), "replied", 0);
        store.set_stage("o/r", 7, "verify", "waiting", Some("a free simulator: all 2 are in use by other issues")).unwrap();
        store.start_issue("o/r", 9, "trial", "c", "Park it", "run1", "b", "/w", "abc").unwrap();
        store.set_parked("o/r", 9, "develop", 5_000_000_000, "everyone who may develop is out of quota").unwrap();
        let entry = |number: u64, key: &str| board::Entry { number, key: key.into(), title: format!("Issue {number}"), ..board::Entry::default() };
        let project = board::ProjectBoard {
            repo: "o/r".into(),
            label: "today".into(),
            max_parallel: Some(1),
            running: vec![board::Entry { since: Some(1_000), ..entry(7, "a") }],
            waiting: vec![board::Entry { waits_on: Some("this project's limit of 1 at once".into()), ..entry(8, "b") }],
            parked: vec![board::Entry { until: Some(5_000_000_000), ..entry(9, "c") }],
            merged: vec![3],
            opened: Vec::new(),
            failed: Vec::new(),
        };
        let scheduler = board::Board { pid: std::process::id(), started_at: 900, updated_at: 1_000, places: 3, in_order: false, watch: false, held_back: None, projects: vec![project] };
        board::write(&home, &scheduler).unwrap();
        let who = lock::Who { repo: "o/r".into(), issue: 7, what: "verify".into() };
        let (_held, slot) = lock::acquire_slot(&home, "simulator", 2, Some(&who), &|| {}).unwrap();
        // A pool the config does not list still shows up while it is held.
        let caller = lock::Who { repo: "o/r".into(), issue: 7, what: "review, opus".into() };
        let (_call, _) = lock::acquire_slot(&home, "glm", 1, Some(&caller), &|| {}).unwrap();
        ledger::hit(&home, "chatgpt/gpt-x", "You have hit your usage limit\nTry again later").unwrap();

        let (_, busy) = get(&context, "/v1/schedule");
        let board = &busy["schedulers"][0];
        assert_eq!((board["places"].as_u64(), board["pid"].as_u64()), (Some(3), Some(u64::from(std::process::id()))));
        let project = &board["projects"][0];
        // What the scheduler wrote, joined with what the database knows.
        let running = &project["running"][0];
        assert_eq!((running["number"].as_u64(), running["since"].as_u64(), running["stage"].as_str(), running["state"].as_str()), (Some(7), Some(1_000), Some("verify"), Some("waiting")));
        assert_eq!(running["waits_on"], "a free simulator: all 2 are in use by other issues");
        // The device its run picked, and none for a row from before devices.
        assert_eq!((running["device"].as_str(), &project["parked"][0]["device"]), (Some("ipad"), &Value::Null));
        // An issue that never ran has only the scheduler's word.
        assert_eq!(project["waiting"][0]["waits_on"], "this project's limit of 1 at once");
        assert_eq!(project["waiting"][0].get("stage"), None);
        assert_eq!((project["parked"][0]["until"].as_u64(), project["parked"][0]["waits_on"].as_str()), (Some(5_000_000_000), Some("everyone who may develop is out of quota")));
        let names: Vec<&str> = busy["pools"].as_array().unwrap().iter().map(|pool| pool["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["claude", "glm", "simulator"]);
        let simulator = &busy["pools"][2];
        assert_eq!(slot, 1);
        assert_eq!((simulator["slots"][0]["holder"]["number"].as_u64(), simulator["slots"][0]["holder"]["what"].as_str()), (Some(7), Some("verify")));
        assert_eq!(simulator["slots"][1]["holder"], Value::Null);
        assert_eq!(busy["pools"][1]["slots"][0]["holder"]["what"], "review, opus");
        assert_eq!((busy["out"][0]["who"].as_str(), busy["out"][0]["reason"].as_str(), busy["out"][0]["hits"].as_u64()), (Some("chatgpt/gpt-x"), Some("You have hit your usage limit"), Some(1)));
        assert!(busy["out"][0]["until"].as_u64() > busy["now"].as_u64());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_schedule_marks_a_run_the_scheduler_did_not_start() {
        let home = home("schedule-outside");
        let store = Store::open(&home).unwrap();
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("factory") };
        // A board an older scheduler wrote has no such mark: each running
        // issue reads as its own, and every field it had is still there.
        let me = std::process::id();
        let old = format!(r#"{{"pid":{me},"started_at":900,"updated_at":1000,"places":2,"in_order":false,"watch":true,"held_back":null,"projects":[{{"repo":"o/r","label":"today","max_parallel":null,"running":[{{"number":7,"key":"a","title":"Issue 7","since":1000,"until":null,"waits_on":null}}],"waiting":[],"parked":[],"merged":[],"opened":[],"failed":[]}}]}}"#);
        std::fs::create_dir_all(home.join("schedulers")).unwrap();
        std::fs::write(home.join(format!("schedulers/{me}.json")), old).unwrap();
        let (status, before) = get(&context, "/v1/schedule");
        assert_eq!(status, 200, "{before}");
        assert_eq!(before["schedulers"][0]["projects"][0]["running"][0]["outside"], json!(false), "{before}");
        assert_eq!(before["schedulers"][0]["projects"][0]["running"][0]["since"], json!(1_000), "{before}");

        // The scheduler runs 7. A person resumed 11 by hand, and 12 waits for its files.
        store.start_issue("o/r", 11, "trial", "home", "Home screen", "run1", "b", "/w", "abc").unwrap();
        store.set_stage("o/r", 11, "full", "running", None).unwrap();
        let entry = |number: u64, key: &str| board::Entry { number, key: key.into(), title: format!("Issue {number}"), ..board::Entry::default() };
        let project = board::ProjectBoard {
            repo: "o/r".into(),
            label: "today".into(),
            max_parallel: None,
            running: vec![board::Entry { since: Some(1_000), ..entry(7, "a") }, board::Entry { since: Some(950), outside: true, ..entry(11, "home") }],
            waiting: vec![board::Entry { waits_on: Some("#11, which changes the same files".into()), ..entry(12, "jar") }],
            parked: Vec::new(),
            merged: Vec::new(),
            opened: Vec::new(),
            failed: Vec::new(),
        };
        let scheduler = board::Board { pid: me, started_at: 900, updated_at: 1_000, places: 2, in_order: false, watch: true, held_back: None, projects: vec![project] };
        board::write(&home, &scheduler).unwrap();
        let (_, now) = get(&context, "/v1/schedule");
        let project = &now["schedulers"][0]["projects"][0];
        let running: Vec<(u64, bool)> = project["running"].as_array().unwrap().iter().map(|entry| (entry["number"].as_u64().unwrap(), entry["outside"].as_bool().unwrap())).collect();
        assert_eq!(running, [(7, false), (11, true)], "{now}");
        // It is joined with what the database knows, as the scheduler's own are.
        let theirs = &project["running"][1];
        assert_eq!((theirs["since"].as_u64(), theirs["stage"].as_str(), theirs["key"].as_str()), (Some(950), Some("full"), Some("home")), "{now}");
        assert_eq!(project["waiting"][0]["waits_on"], "#11, which changes the same files");
        assert_eq!(project["waiting"][0]["outside"], json!(false));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn providers_are_read_and_changed_through_the_api() {
        let home = home("providers");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("providers.yaml"), "# mine\nproviders:\n  chatgpt:\n    cli: codex\n    family: openai\n    tiers:\n      sol: gpt-6.2-sol   # the big one\n  claude:\n    cli: claude\n    family: anthropic\n    tiers:\n      high: opus\nroles:\n  develop:\n    - { use: chatgpt, tier: sol }\n").unwrap();
        // The check can't be started from here: `program` is not a program.
        let context = Context_ { home: home.clone(), repos: BTreeMap::new(), program: PathBuf::from("/nonexistent/factory") };
        let post = |path: &str, body: &str| route(&context, &Request { method: "POST", path, query: BTreeMap::new(), body });

        let (status, read) = get(&context, "/v1/providers");
        assert_eq!(status, 200);
        assert_eq!(read["role_names"], json!(["research", "acceptance", "develop", "review", "summary", "judgment"]));
        assert_eq!(read["checking"], json!([]));
        assert_eq!(read["providers"][0]["tiers"][0]["model"], "gpt-6.2-sol");
        assert_eq!(read["roles"]["develop"][0]["usable"], false);

        // A model and the lists change in one request. Nothing was asked to
        // be checked, so nothing is started, and the answer says which tier
        // has no check for its model now.
        let (status, saved) = post("/v1/providers", r#"{"tiers":[{"provider":"chatgpt","tier":"sol","model":"gpt-7"}],"roles":{"develop":[{"use":"chatgpt","tier":"sol"}],"review":[{"use":"claude","tier":"high"}]}}"#);
        assert_eq!(status, 200, "{saved}");
        assert_eq!((saved["ok"].as_bool(), &saved["changed_tiers"], &saved["checking"]), (Some(true), &json!(["chatgpt/sol"]), &json!([])));
        assert_eq!(saved["providers"]["roles"]["review"][0]["provider"], "claude");
        let text = std::fs::read_to_string(home.join("providers.yaml")).unwrap();
        assert!(text.starts_with("# mine\n") && text.contains("      sol: gpt-7   # the big one\n") && text.contains("  review:\n    - { use: claude, tier: high }\n"), "{text}");
        assert!(home.join("providers.yaml.bak").is_file());

        // What makes no sense is refused, with why, and the file stays.
        let (status, refused) = post("/v1/providers", r#"{"roles":{"review":[{"use":"nobody","tier":"x"}]}}"#);
        assert_eq!(status, 422);
        assert!(refused["problems"][0].as_str().unwrap().contains("unknown provider nobody"), "{refused}");
        assert_eq!(post("/v1/providers", "not json").0, 422);
        assert_eq!(post("/v1/providers", r#"{"surprise":1}"#).0, 422);
        assert_eq!(std::fs::read_to_string(home.join("providers.yaml")).unwrap(), text);
        // A check is only started for a tier the file has.
        assert_eq!(post("/v1/providers/check", r#"{"provider":"chatgpt","tier":"nope"}"#).0, 404);
        assert_eq!(post("/v1/providers/check", r#"{"provider":"chatgpt; rm -rf /","tier":"sol"}"#).0, 404);
        assert_eq!(post("/v1/providers/check", "{}").0, 422);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_token_is_all_or_nothing() {
        assert!(authorized(None, None));
        assert!(authorized(Some("s3cret"), Some("Bearer s3cret")));
        assert!(!authorized(Some("s3cret"), None));
        assert!(!authorized(Some("s3cret"), Some("Bearer wrong")));
        assert!(!authorized(Some("s3cret"), Some("s3cret")));
        // Anywhere but this machine needs a token.
        let open = ServeOptions { bind: "0.0.0.0:7878".into(), token: None, repo_dirs: Vec::new(), registered: false };
        assert!(serve(&open).unwrap_err().to_string().contains("refusing to listen on 0.0.0.0:7878"));
    }

    #[test]
    fn queries_are_decoded() {
        let query = parse_query("repo=o%2Fr&file=a+b.log&flag");
        assert_eq!(query.get("repo").map(String::as_str), Some("o/r"));
        assert_eq!(query.get("file").map(String::as_str), Some("a b.log"));
        assert_eq!(query.get("flag").map(String::as_str), Some(""));
    }
}
