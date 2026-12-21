//! The issue loop, run by code. An agent saying "done" is never a pass.
//!
//! This version takes one issue through acceptance flows, develop, verify and
//! review, opens a pull request, waits for GitHub's checks and review on the
//! same commit, and merges. A failure the developer can fix sends the issue
//! back to it, up to a round limit.

pub mod agent;
pub mod api;
pub mod board;
pub mod capacity;
pub mod checkout;
pub mod config;
pub mod editing;
pub mod failed_flows;
pub mod flows;
pub mod follow_ups;
pub mod git;
pub mod github;
pub mod handoff;
pub mod issue;
pub mod judgment;
pub mod ledger;
pub mod lock;
pub mod network;
pub mod prices;
pub mod proc;
pub mod providers;
pub mod providers_edit;
pub mod qualify;
pub mod queue;
pub mod remote;
pub mod review_items;
pub mod rounds;
pub mod self_check;
pub mod shards;
pub mod service;
pub mod state;
pub mod stop;
pub mod upgrade;
pub mod util;
pub mod vault;
pub mod workflow;

use crate::gh;
use crate::plan::create::{parse_marker, Marker};
use anyhow::{anyhow, bail, Context, Result};
use issue::Issue;
use providers::Candidate;
use review_items::Kind as ItemKind;
use rounds::{End, Feedback, Limits, Outcome, Start, Used};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use state::{StepRecord, Store};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};
use workflow::{Access, DeviceInfo, Kind, Role, SimulatorKind, Step, Vendor, VerifyPlan, Workflow};

/// Longest diff handed to a reviewer inline. The reviewer can read the rest.
const MAX_DIFF_CHARS: usize = 150_000;
/// How much of a failed check's output the developer is shown.
const LOG_TAIL_LINES: usize = 120;
const LOG_TAIL_CHARS: usize = 12_000;
/// What a check exits with when it couldn't run, as when a simulator is
/// missing. That says nothing about the code, so no fix round follows.
const COULD_NOT_RUN: i32 = 75;

pub struct RunOptions {
    /// A checkout of the project repository.
    pub repo_dir: PathBuf,
    pub issue: u64,
    /// Use this workflow file, not the one on the base branch.
    pub workflow_file: Option<PathBuf>,
    /// Stop after review, without pushing or opening a pull request.
    pub no_pr: bool,
    /// Follow the pull request on GitHub, but don't merge it.
    pub no_merge: bool,
    /// Start over even when an interrupted run could be picked up.
    pub restart: bool,
    /// Start over even when an earlier run left a branch and a pull request
    /// on GitHub: close that pull request and delete that branch first.
    pub take_over: bool,
    /// A person's `factory retry`: the new attempt keeps the acceptance flows
    /// of the issue's latest run when they still apply.
    pub retry: bool,
    /// With `retry`, write the acceptance flows again all the same.
    pub fresh: bool,
}

/// The developer's final message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DevReport {
    summary: String,
    commit_subject: String,
    files_changed: Vec<String>,
    verify_ran: String,
    notes: String,
    #[serde(default, deserialize_with = "request_or_none")]
    flow_change_request: Option<String>,
}

/// A flow change request, or None when there is none. Some models answer
/// the nullable field with text instead of null, so blank text, "null",
/// "none" and "n/a" mean no request too.
fn request_or_none<'de, D: serde::Deserializer<'de>>(de: D) -> std::result::Result<Option<String>, D::Error> {
    let text = Option::<String>::deserialize(de)?;
    Ok(text.filter(|t| {
        let t = t.trim();
        !t.is_empty() && !["null", "none", "n/a"].iter().any(|word| t.eq_ignore_ascii_case(word))
    }))
}

/// The acceptance writer's final message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AcceptanceReport {
    summary: String,
    /// Kept for the log. The engine reads what was written from git.
    #[allow(dead_code)]
    flows: Vec<String>,
    added_ids: Vec<String>,
    notes: String,
}

/// The acceptance writer's answer to a flow change request.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ruling {
    decision: String,
    reason: String,
}

/// Older flows an accepted flow change request named: flows already on the
/// base branch that are not the issue's own. The writer edits none of them.
/// The developer's next round that commits may, and nothing else in
/// `.maestro/`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct FlowEdit {
    /// The flows, as repo paths. Once committed, those the developer changed.
    files: Vec<String>,
    /// Why the acceptance writer accepted.
    reason: String,
    /// The developer's commit that changed them. None while it still may.
    commit: Option<String>,
}

/// What the acceptance stage left behind.
#[derive(Clone, Serialize, Deserialize)]
struct Acceptance {
    vendor: String,
    sha: String,
    report: AcceptanceReport,
    /// The `contract_hash` of the issue the flows were written for. None in
    /// a run from before it was recorded, whose flows a retry never keeps.
    #[serde(default)]
    contract: Option<String>,
}

/// An attempt's acceptance flows, carried into the next attempt because they
/// were not the problem. That attempt's acceptance step commits them again
/// instead of asking for new ones.
#[derive(Clone, Serialize, Deserialize)]
struct KeptFlows {
    /// The attempt they come from.
    attempt: u32,
    /// The run they come from, when a person's retry carried them over from
    /// the issue's latest run. None for an attempt of the same run.
    #[serde(default)]
    run: Option<String>,
    /// What that attempt's acceptance step left, with the commit they are in.
    acceptance: Acceptance,
    /// Who made the writer's model. The next developer must still differ.
    family: Option<String>,
    /// Every accessibility ID development must implement: the plan's, plus
    /// any the writer added.
    ids: Vec<String>,
    /// The base commit the red check found them failing on, and what it said.
    /// None when the workflow has no red check.
    red: Option<(String, String)>,
}

impl KeptFlows {
    /// Where they come from, as the log says it.
    fn source(&self) -> String {
        match &self.run {
            Some(_) => "the run before the retry".to_string(),
            None => format!("attempt {}", self.attempt),
        }
    }
}

/// Where an attempt stopped, and what the judgment made of it. The next
/// attempt's research, acceptance and develop prompts are told this, so its
/// agents don't run into the same thing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct LastAttempt {
    /// The attempt, counted in its run.
    attempt: u32,
    /// The run it was in, when a person's retry carried it over from the
    /// issue's latest run. None for an attempt of the same run.
    #[serde(default)]
    run: Option<String>,
    /// The step it stopped at.
    step: String,
    /// Why, in short.
    failure: String,
    /// The action the judgment chose, and its reason. None when no
    /// judgment ran.
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

impl LastAttempt {
    /// How attempt `attempt` stopped at `step`, and the judgment's action
    /// and reason when one ran.
    fn new(attempt: u32, step: &str, failure: &str, judged: Option<(&str, &str)>) -> LastAttempt {
        LastAttempt {
            attempt,
            run: None,
            step: step.to_string(),
            failure: brief(failure, BRIEF_FAILURE),
            action: judged.map(|(action, _)| action.to_string()),
            reason: judged.map(|(_, reason)| brief(reason, BRIEF_REASON)),
        }
    }
}

/// How much of a failure, and of a judgment's reason, the next attempt is
/// told. Enough for a gate's reason and a judgment's few sentences, not a
/// whole log.
const BRIEF_FAILURE: usize = 600;
const BRIEF_REASON: usize = 2000;

/// `text`, trimmed, cut after `max` characters.
fn brief(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str("...");
    out
}

/// The `{{last_attempt}}` of a prompt: where the attempt before this one
/// stopped and why, or that there was none.
fn last_attempt_text(last: Option<&LastAttempt>) -> String {
    let Some(last) = last else {
        return "None. This is the first attempt at this issue.".to_string();
    };
    let which = match &last.run {
        Some(_) => "The run before this one".to_string(),
        None => format!("Attempt {}", last.attempt),
    };
    let mut out = format!("{which} stopped at the `{}` step:\n\n{}", last.step, last.failure.trim());
    if let (Some(action), Some(reason)) = (&last.action, &last.reason) {
        out.push_str(&format!("\n\nThe judgment chose `{action}`: {}", reason.trim()));
    }
    if last.run.is_some() {
        out.push_str("\n\nA person then started the issue over.");
    }
    out.push_str("\n\nDon't repeat what stopped it.");
    out
}

/// How the issue's latest run, `run_id`, ended, from its files in `runs`.
/// None when it recorded no ending, as a run stopped by hand or one from
/// before endings were recorded.
fn ended_in(runs: &Path, run_id: &str) -> Option<LastAttempt> {
    let text = std::fs::read_to_string(runs.join(run_id).join("progress.json")).ok()?;
    let ended = serde_json::from_str::<Progress>(&text).ok()?.ended?;
    Some(LastAttempt { run: Some(run_id.to_string()), ..ended })
}

/// How an attempt ended, as far as its acceptance flows go.
struct Ending<'a> {
    /// The step it stopped at.
    stopped_at: &'a str,
    /// The steps that write the flows and check that they fail.
    acceptance: &'a str,
    red: Option<&'a str>,
    /// Whether the judgment said the flows are not part of the problem.
    keep_flows: bool,
    /// Whether the developer asked for a flow change in this attempt, and
    /// whether the acceptance writer accepted one.
    asked: bool,
    accepted: bool,
}

/// Whether an attempt's flows may go on to the next attempt. Only what the
/// engine knows counts, never the judgment's free text. Err says why the
/// flows are written again.
fn flows_stand(ending: &Ending) -> std::result::Result<(), String> {
    if ending.stopped_at == ending.acceptance || Some(ending.stopped_at) == ending.red {
        return Err(format!("the attempt stopped at `{}`", ending.stopped_at));
    }
    if ending.accepted {
        return Err("an accepted flow change request changed them".to_string());
    }
    if ending.asked {
        return Err("the developer asked for a flow change".to_string());
    }
    if !ending.keep_flows {
        return Err("the judgment did not say they are not part of the problem".to_string());
    }
    Ok(())
}

/// Whether the developer asked for a flow change in an attempt, and whether
/// the acceptance writer accepted one, from the attempt's last ruling and
/// developer's report.
fn flow_requests(ruling: Option<&(Ruling, Option<String>)>, dev: Option<&DevReport>) -> (bool, bool) {
    let accepted = matches!(ruling, Some((_, Some(_))));
    let asked = ruling.is_some() || dev.is_some_and(|d| d.flow_change_request.is_some());
    (asked, accepted)
}

/// A stable hash of what an issue's acceptance flows are written from: the
/// plan, key, scope, criteria, flows and accessibility IDs of the marker in
/// its body. FNV-1a over their JSON, the same in every build and on every
/// machine. Not a secret, only a way to see that the contract changed.
fn contract_hash(marker: &Marker) -> String {
    let parts = (&marker.plan, &marker.key, &marker.scope, &marker.accept, &marker.flows, &marker.accessibility_ids);
    let text = serde_json::to_string(&parts).unwrap_or_default();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Where the project's checkout keeps the latest acceptance commit of issue
/// `number`, so that a person's retry still finds it once the branch and
/// the worktree are gone. Never pushed: every push names the branch.
fn flows_ref(number: u64) -> String {
    format!("refs/factory/flows/{number}")
}

/// The commit saved for issue `number`, when the ref is there and the
/// commit it names is in the checkout.
fn saved_flows(repo_dir: &Path, number: u64) -> Option<String> {
    git::git(repo_dir, &["rev-parse", "--verify", "--quiet", &format!("{}^{{commit}}", flows_ref(number))]).ok()
}

/// Removes the saved acceptance commit of issue `number`, once the issue
/// merged or was dropped. Whether there was one.
fn forget_flows(repo_dir: &Path, number: u64) -> Result<bool> {
    let name = flows_ref(number);
    if git::git(repo_dir, &["rev-parse", "--verify", "--quiet", &name]).is_err() {
        return Ok(false);
    }
    git::git(repo_dir, &["update-ref", "-d", &name])?;
    Ok(true)
}

/// The issue's contract as it is on GitHub now. Unlike `issue::load`, it
/// checks nothing else about the issue.
fn contract_now(repo: &str, number: u64) -> Result<Marker> {
    let value = gh::api("GET", &format!("repos/{repo}/issues/{number}"), None)?;
    let body = value.get("body").and_then(Value::as_str).unwrap_or("");
    parse_marker(body).ok_or_else(|| anyhow!("issue #{number} has no contract line"))
}

/// What a person's retry does with the acceptance flows of the issue's
/// latest run.
struct RetryFlows {
    /// The flows the new attempt keeps, unless they no longer apply on its
    /// base.
    kept: Option<KeptFlows>,
    /// Why the latest run's flows are written again, for the acceptance
    /// step's log. None when it left none, or with `--fresh`.
    refused: Option<String>,
    /// What the retry says about it, in one line.
    said: String,
}

/// What a person's retry of issue `number` does with the acceptance flows
/// of its latest run, `run_id`, whose files are in `runs`. They are kept
/// when nothing the engine recorded says they were the problem, by the rule
/// of `flows_stand`, their commit is saved in `repo_dir`, and the issue's
/// contract is the one they were written for. `fresh` has them written
/// again all the same. `contract` reads the issue's marker as it is now. It
/// may ask GitHub, so it is called last.
fn retry_flows(repo_dir: &Path, runs: &Path, number: u64, run_id: Option<&str>, fresh: bool, contract: &dyn Fn() -> Result<Marker>) -> RetryFlows {
    let none = || RetryFlows { kept: None, refused: None, said: "no acceptance flows to keep: the last run committed none".to_string() };
    let Some(run_id) = run_id else { return none() };
    let Some(progress) = std::fs::read_to_string(runs.join(run_id).join("progress.json")).ok().and_then(|text| serde_json::from_str::<Progress>(&text).ok()) else {
        return none();
    };
    // Its own flows, or those an earlier attempt handed it that it had not
    // reached its acceptance step to commit, as when research came first.
    let earlier = match (progress.acceptance.clone(), progress.keep.clone()) {
        (Some(acceptance), _) => KeptFlows {
            attempt: 0,
            run: None,
            acceptance,
            family: progress.acceptance_family.clone(),
            ids: progress.ids.clone(),
            red: progress.red.clone().map(|result| (progress.base_sha.clone(), result)),
        },
        (None, Some(keep)) => keep,
        (None, None) => return none(),
    };
    if fresh {
        return RetryFlows { kept: None, refused: None, said: "writes the acceptance flows again (--fresh)".to_string() };
    }
    let refuse = |why: String| RetryFlows { said: format!("writes the acceptance flows again, not those of run {run_id}: {why}"), refused: Some(why), kept: None };
    let stopped_at = progress.names.get(progress.index).map(String::as_str).unwrap_or("the end");
    let (asked, accepted) = flow_requests(progress.ruling.as_ref(), progress.dev.as_ref());
    // A person asked for the retry, so no judgment has to clear the flows.
    let ending = Ending { stopped_at, acceptance: progress.acceptance_step.as_deref().unwrap_or(""), red: progress.red_step.as_deref(), keep_flows: true, asked, accepted };
    if let Err(why) = flows_stand(&ending) {
        return refuse(why);
    }
    let Some(then) = earlier.acceptance.contract.clone() else {
        return refuse("that run recorded no contract to compare the issue with".to_string());
    };
    match saved_flows(repo_dir, number) {
        None => return refuse(format!("their saved commit {} is missing", flows_ref(number))),
        Some(sha) if sha != earlier.acceptance.sha => return refuse(format!("{} holds another commit than theirs", flows_ref(number))),
        Some(_) => {}
    }
    match contract() {
        Err(e) => refuse(format!("the issue could not be read: {e:#}")),
        Ok(marker) if contract_hash(&marker) != then => refuse("the issue changed since they were written".to_string()),
        Ok(_) => RetryFlows {
            said: format!("keeps the acceptance flows of run {run_id} (contract unchanged), unless they no longer apply on the new base"),
            kept: Some(KeptFlows { run: Some(run_id.to_string()), ..earlier }),
            refused: None,
        },
    }
}

/// The researcher's final message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResearchReport {
    summary: String,
    sources: Vec<String>,
    open_questions: Vec<String>,
}

/// What the research step left behind.
#[derive(Clone, Serialize, Deserialize)]
struct Research {
    vendor: String,
    sha: String,
    report: ResearchReport,
}

/// The summary module's final message: the part of a pull request's body
/// written for a person.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    pub what_changed: String,
    pub how_it_went: String,
    pub for_a_human: Vec<String>,
}

/// The reviewer's final message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Verdict {
    verdict: String,
    head_sha: String,
    /// One line per acceptance criterion: where the code meets it, or why it
    /// doesn't. Empty from a reviewer module that doesn't ask for it.
    #[serde(default)]
    criteria: Vec<String>,
    summary: String,
    /// Each a change, a person check or a suggestion. Plain text from a
    /// reviewer module that doesn't mark them.
    items: Vec<review_items::Item>,
    /// Problems already on the base branch, in files outside the issue's
    /// scope that the change doesn't touch. The engine checks each one. Empty
    /// from a reviewer module that doesn't ask for them.
    #[serde(default)]
    follow_ups: Vec<follow_ups::FollowUp>,
}

impl Verdict {
    /// The texts of the items that count as `kind`, in order.
    fn of(&self, kind: ItemKind) -> Vec<String> {
        self.items.iter().filter(|item| item.sort(&self.verdict).0 == kind).map(|item| item.text().to_string()).collect()
    }

    /// Every item as one line with what it counts as, for an agent that
    /// reads the record.
    fn lines(&self) -> Vec<String> {
        self.items.iter().map(|item| item.line(&self.verdict)).collect()
    }
}

/// What a step left on disk, for the request log.
#[derive(Default)]
struct Evidence<'a> {
    outcome: Option<&'a proc::Outcome>,
    /// Input, output, stdout, stderr.
    files: [Option<&'a Path>; 4],
    session: Option<String>,
    /// Who answered, for an agent call.
    by: Option<&'a Candidate>,
}

/// What an agent call gives back: the reply, the session it came from and
/// who answered. Or why there is no usable reply.
type Answered<T> = Result<(T, Option<String>, Candidate), String>;

/// One agent call: what to send and how to name it.
struct Ask<'a> {
    /// The step's name in the log and in file names.
    name: &'a str,
    prompt: Prompt<'a>,
    schema: Option<&'a str>,
    /// A session to continue.
    resume: Option<&'a str>,
}

/// What an agent call is told.
enum Prompt<'a> {
    /// The same, whoever answers.
    Text(&'a str),
    /// A developer's prompt, which shows the briefs of the plugins the call
    /// that answers loads: see `plugin_briefs`.
    ForPlugins(&'a dyn Fn(&[agent::Plugin]) -> String),
}

impl Prompt<'_> {
    /// The prompt for a call that loads `plugins`.
    fn for_call(&self, plugins: &[agent::Plugin]) -> String {
        match self {
            Prompt::Text(text) => text.to_string(),
            Prompt::ForPlugins(render) => render(plugins),
        }
    }
}

/// A fix round that ended in a commit.
#[derive(Clone, Serialize, Deserialize)]
struct Fix {
    round: u32,
    /// The step whose failure caused the round.
    from: String,
    /// The first line of what failed.
    why: String,
    commit: String,
    subject: String,
}

/// A merge of the base branch that conflicted, left in the worktree for the
/// developer's conflict round. An attempt has one such round.
#[derive(Clone, Serialize, Deserialize)]
struct Conflict {
    /// The step that took the base branch in: sync, full or merge.
    step: String,
    /// The base branch's commit being merged in, and the branch's commit it
    /// is merged into.
    theirs: String,
    ours: String,
    /// The files the merge left conflict markers in.
    files: Vec<String>,
    /// The merge commit, once the developer resolved the files and the
    /// engine committed them. None while the round is under way, or when it
    /// did not resolve the conflict.
    #[serde(default)]
    merged: Option<String>,
    /// What the developer said about its resolution.
    #[serde(default)]
    summary: String,
    #[serde(default)]
    notes: String,
}

/// What a developer's notes start with when the two sides of a conflict
/// can't both be kept. The conflict prompt asks for it.
const CANNOT_KEEP_BOTH: &str = "CANNOT KEEP BOTH";

/// Whether people keep this file, so that no conflict round may change it:
/// the acceptance flows, the agents' skills and settings, GitHub's
/// workflows, and `factory.yaml`.
fn kept_by_people(path: &str) -> bool {
    path == "factory.yaml" || [".maestro/", ".claude/", ".github/"].iter().any(|folder| path.starts_with(folder))
}

/// A file's name without its folders, for a line of the log.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Everything a run knows that is not on disk or on GitHub already, written
/// before each step so an interrupted run can pick up at that step.
#[derive(Serialize, Deserialize)]
struct Progress {
    /// The steps of the run. A workflow that changed since can't be resumed.
    names: Vec<String>,
    /// The step that was about to run.
    index: usize,
    used: Used,
    feedback: Option<Feedback>,
    base_sha: String,
    expected: String,
    head_sha: Option<String>,
    #[serde(default)]
    research: Option<Research>,
    #[serde(default)]
    research_question: Option<String>,
    #[serde(default)]
    summary: Option<Summary>,
    acceptance: Option<Acceptance>,
    red: Option<String>,
    ids: Vec<String>,
    fixes: Vec<Fix>,
    pr: Option<(u64, String)>,
    merged: bool,
    dev: Option<DevReport>,
    dev_vendor: Option<String>,
    #[serde(default)]
    dev_family: Option<String>,
    #[serde(default)]
    dev_by: Option<String>,
    #[serde(default)]
    dev_plugins: Vec<agent::Plugin>,
    #[serde(default)]
    acceptance_family: Option<String>,
    dev_subject: Option<String>,
    first_subject: Option<String>,
    dev_session: Option<String>,
    earlier_review: Option<Verdict>,
    ruling: Option<(Ruling, Option<String>)>,
    /// Older flows an accepted request lets the developer edit, or that it did.
    #[serde(default)]
    flow_edit: Option<FlowEdit>,
    verify: Option<String>,
    review: Option<(String, Verdict)>,
    /// The follow-ups the reviews of this attempt found, and their issues.
    #[serde(default)]
    follow_ups: Vec<follow_ups::Filed>,
    /// The patch ID of the issue's own change when the reviewer last approved
    /// it. A review of the same change is skipped.
    #[serde(default)]
    approved_patch: Option<String>,
    #[serde(default)]
    carried: Vec<String>,
    #[serde(default)]
    flaky: Vec<String>,
    /// Flows an earlier attempt left, for the acceptance step to keep.
    #[serde(default)]
    keep: Option<KeptFlows>,
    #[serde(default)]
    red_stands: Option<String>,
    /// The names of the steps that write the flows and check that they
    /// fail, so a person's retry can tell whether the run stopped there.
    #[serde(default)]
    acceptance_step: Option<String>,
    #[serde(default)]
    red_step: Option<String>,
    /// The attempt's conflict round, if it had one. A run cut off during the
    /// round merges the same commit in again and starts the round over.
    #[serde(default)]
    conflict: Option<Conflict>,
    /// The commit the last check of the code passed on. None when the last
    /// one failed, and from an engine before this field.
    #[serde(default)]
    verified: Option<String>,
    /// Extra fix rounds a judgment's `extend` granted this attempt. A run cut
    /// off after the grant keeps it.
    #[serde(default)]
    extended: u32,
    /// What a judgment's `ship-with-follow-up` shipped the issue with.
    #[serde(default)]
    shipped: Option<follow_ups::Shipping>,
    /// Where the attempt before this one stopped, and the judgment's reason.
    /// Its prompts are told it.
    #[serde(default)]
    last_attempt: Option<LastAttempt>,
    /// Where this attempt stopped, and the judgment's reason, once it
    /// stopped for good. A person's retry tells the run after it.
    #[serde(default)]
    ended: Option<LastAttempt>,
}

/// A run that stopped because everyone who may answer its next call is out
/// of quota. Nothing failed. The issue keeps its place, holds no simulator
/// or agent slot, and continues at the same step once it is picked up after
/// `until`. `factory queue` does that on its own.
#[derive(Debug)]
pub struct Parked {
    /// Seconds since 1970.
    pub until: u64,
    pub reason: String,
}

impl std::fmt::Display for Parked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parked until {}: {}", util::clock(self.until), self.reason)
    }
}

impl std::error::Error for Parked {}

/// How `factory run` refuses an issue another process holds. The scheduler
/// looks for these words, so that such an issue is not counted as blocked.
pub const ALREADY_RUNNING: &str = "is already being run by another process";

/// What `factory run` exits with when the issue is parked. Not a failure:
/// the conventional code for "try again later".
pub const PARKED_EXIT_CODE: u8 = 75;

/// A wait up to this long happens in place. A longer one parks the issue,
/// so the process and its place in the queue go to other work.
fn park_after() -> u64 {
    std::env::var("FACTORY_PARK_AFTER_SECONDS").ok().and_then(|v| v.parse().ok()).unwrap_or(90)
}

/// `count` minutes, as a step's `timeout_minutes` names them. A debug build
/// counts a minute as `FACTORY_TEST_MINUTE_MS` milliseconds when that is
/// set, so a test can reach the limit of an agent call or a self-check. Not
/// in release builds.
fn minutes(count: u64) -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("FACTORY_TEST_MINUTE_MS").ok().and_then(|value| value.parse::<u64>().ok()) {
        return Duration::from_millis(count * ms);
    }
    Duration::from_secs(count * 60)
}

/// How long a developer cut off at its limit has to hand over what it has,
/// in minutes. It is told to start nothing new, and gets no self-check.
const HAND_OVER_MINUTES: u64 = 10;

/// What a developer cut off at its limit is told when its session goes on,
/// so that it hands over what it has.
const CUT_OFF_PROMPT: &str = "Your call reached its time limit, and the engine stopped it. Your changes are still in the directory, as you left them.

Stop working now and hand over what you have. Start nothing new: this call is short, and it has no self-check. Reply with the JSON object your task asks for. Say in `notes` what is done, what is not, and what you would do next. Set `verify_ran` to what your last finished self-check said, `passed` or `failed`, or to `not_run` if none finished. The engine runs verify after you hand over, and that run is the one that counts.";

/// How many usage limits one call may meet before it gives up. Each one
/// already sets the provider aside for longer, so this only stops a call
/// that can never get through.
const MAX_LIMITS_PER_CALL: u32 = 12;

struct Run<'a> {
    store: &'a Store,
    /// Where the engine keeps its files, for locks.
    home: PathBuf,
    /// This machine's settings: how many of each resource may be in use.
    config: config::Config,
    /// This machine's agent subscriptions and who may fill which role. None
    /// when there is no providers file: each step then uses its own vendor.
    providers: Option<&'a providers::Providers>,
    /// What `factory providers check` found. Only what passed is used.
    checks: &'a qualify::Store,
    /// Families the developer may not come from in this attempt, because a
    /// judgment asked for another one.
    avoid_dev: Vec<String>,
    /// The workflow's dev step, to know ahead of time who is likely to develop.
    dev_step: Option<Step>,
    /// Which flows the workflow's checks of the code run, and when.
    verify_plan: VerifyPlan,
    /// Whether a check runs only the issue's flows, so a full run's failed
    /// flows have rounds to join.
    scoped_rounds: bool,
    /// What a developer's self-check runs: the workflow's check of the
    /// issue's flows. None when it has none, and then the developer is
    /// offered no self-check.
    self_check_step: Option<Step>,
    /// The device the issue's label picked: its kind of acceptance test, its
    /// simulators and the folder its flows are in.
    device: DeviceInfo,
    /// Every device the project lists, by name, in the file's order.
    devices: Vec<String>,
    repo: String,
    issue: &'a Issue,
    run_id: String,
    run_dir: PathBuf,
    worktree: PathBuf,
    /// The checkout the worktree belongs to.
    repo_dir: PathBuf,
    /// The branch pull requests go into, and its remote-tracking name.
    base: String,
    base_ref: String,
    branch: String,
    base_sha: String,
    /// Where the branch must be right now: the engine's latest commit.
    expected: String,
    /// The commit verify and review judge. Set once development is committed.
    head_sha: Option<String>,
    research: Option<Research>,
    /// A question a judgment wants answered before this attempt develops.
    research_question: Option<String>,
    summary: Option<Summary>,
    acceptance: Option<Acceptance>,
    /// The result of the check that new flows fail before development.
    red: Option<String>,
    /// Every accessibility ID development must implement: the plan's, plus
    /// any the acceptance writer added.
    ids: Vec<String>,
    /// 0 for the first pass, then one more each time the run goes back.
    round: u32,
    fixes: Vec<Fix>,
    /// The pull request, once open: number and URL.
    pr: Option<(u64, String)>,
    github: Option<github::Settings>,
    /// When the branch was last pushed.
    pushed: Option<Instant>,
    merged: bool,
    dev: Option<DevReport>,
    dev_vendor: Option<String>,
    /// Who made the developer's model. The reviewer and the acceptance writer
    /// must come from another family.
    dev_family: Option<String>,
    /// The provider and model the developer's session belongs to. Only the
    /// same one can continue it.
    dev_by: Option<String>,
    /// The plugins the developer's session started with. Every call that
    /// continues it loads the same ones.
    dev_plugins: Vec<agent::Plugin>,
    /// Who made the acceptance writer's model. The developer must differ.
    acceptance_family: Option<String>,
    dev_subject: Option<String>,
    /// The subject the developer proposed on its first attempt. It names the
    /// whole change even when a gate held that attempt back and the first
    /// commit comes out of a fix round.
    first_subject: Option<String>,
    /// The developer's session, continued in fix rounds.
    dev_session: Option<String>,
    /// The review before the current one, when it asked for changes.
    earlier_review: Option<Verdict>,
    /// An accepted or rejected flow change request, with the commit of an
    /// accepted change.
    ruling: Option<(Ruling, Option<String>)>,
    /// Older flows an accepted flow change request named. The developer's
    /// next round that commits may edit them, and the record stays.
    flow_edit: Option<FlowEdit>,
    /// Whether the developer's last pass changed and committed code. A
    /// rejected flow change request then leaves that code to be judged.
    dev_changed: bool,
    /// Whether a flow change request can be ruled on: the workflow has an
    /// acceptance step with a ruling prompt.
    can_rule: bool,
    /// The reason a flow change request was turned down while the code went
    /// on. The developer's next fix round is told it.
    rejection: Option<String>,
    /// The project's merge lock, held from the full run through the merge
    /// when the workflow has scoped rounds and a github block. Dropping it
    /// lets the next issue of the project in.
    merge_turn: Option<lock::Held>,
    /// Whether this run merges its pull request: a github block, without
    /// `--no-pr` or `--no-merge`. Only such a run takes a place in the queue.
    merges: bool,
    verify: Option<String>,
    review: Option<(String, Verdict)>,
    /// The follow-ups the reviews of this attempt found that held, with the
    /// issue each was filed as.
    follow_ups: Vec<follow_ups::Filed>,
    /// The patch ID of the issue's own change when the reviewer last approved
    /// it. A clean merge of the base branch leaves it as it was.
    approved_patch: Option<String>,
    /// Flows a full run failed, as repo paths. Every round runs them too,
    /// until a full run passes.
    carried: Vec<String>,
    /// Each flow that failed and then passed on a rerun, as its line in the
    /// log with the pass it was in: `pass 3: full: after-drop failed, then
    /// passed on a rerun (flaky)`.
    flaky: Vec<String>,
    /// Acceptance flows an earlier attempt wrote, which this attempt keeps
    /// when they still apply. The acceptance step takes them.
    keep: Option<KeptFlows>,
    /// Why the red step need not run: the acceptance step kept flows whose
    /// red check stands for this base. What the red step logs.
    red_stands: Option<String>,
    /// Why a person's retry could not keep the flows of the run before it.
    /// The acceptance step says so before it asks for new ones.
    flows_refused: Option<String>,
    /// The workflow's step that writes the flows and its check that they
    /// fail, by name, for `progress.json`.
    acceptance_step: Option<String>,
    red_step: Option<String>,
    /// The attempt's conflict round with the base branch, once it had one.
    conflict: Option<Conflict>,
    /// The worktree as the conflicting merge left it, as a tree object,
    /// while the developer resolves it. A self-check then allows changes to
    /// the conflicted files only.
    conflict_left: Option<String>,
    /// The commit the last check of the code passed on, None when it failed.
    /// What a judgment's `extend` and `ship-with-follow-up` need to match
    /// the commit the review judged.
    verified: Option<String>,
    /// Extra fix rounds a judgment's `extend` granted this attempt.
    extended: u32,
    /// The review's blocking items the issue ships with, filed as follow-ups,
    /// once a judgment chose `ship-with-follow-up`.
    shipped: Option<follow_ups::Shipping>,
    /// Where the attempt before this one stopped, and the judgment's reason,
    /// for the research, acceptance and develop prompts.
    last_attempt: Option<LastAttempt>,
}

/// How merging the base branch in went.
enum BaseMerge {
    /// It hadn't moved.
    Unmoved,
    /// It moved and merged in cleanly, with the line to log.
    Merged(String),
    /// It moved and conflicted. The outcome is what the step ends with:
    /// Again when the developer resolved the conflict and the merge is
    /// committed, Stop when a person resolves it.
    Conflict(Outcome),
}

/// A failure's reason, followed by a flow change rejection when there was one.
fn with_rejection(reason: &str, rejection: Option<&str>) -> String {
    match rejection {
        Some(rejection) => format!("{reason}\n\n{rejection}"),
        None => reason.to_string(),
    }
}

/// Paths as code, in one line.
fn code_list(paths: &[String]) -> String {
    paths.iter().map(|path| format!("`{path}`")).collect::<Vec<_>>().join(", ")
}

/// Older flows by name, as `the older flow `a`` or `the older flows `a`, `b``.
fn older_named(files: &[String]) -> String {
    let noun = if files.len() == 1 { "flow" } else { "flows" };
    format!("the older {noun} {}", code_list(files))
}

/// The changed files in `.maestro/` the developer may not change: every one
/// but the older flows in `open` that are still there. Those it may edit, an
/// accepted flow change request said, but not delete.
fn locked_flows(changed: &[String], open: &[String], there: &dyn Fn(&str) -> bool) -> Vec<String> {
    changed.iter().filter(|f| f.starts_with(".maestro/") && !(open.contains(f) && there(f))).cloned().collect()
}

/// The developer prompt's rule on `.maestro/`, with the older flows in
/// `open` that it may edit in this round.
fn flow_rule(open: &[String]) -> String {
    if open.is_empty() {
        return "Never create or edit a file in `.maestro/`.".to_string();
    }
    format!(
        "Never create or edit a file in `.maestro/`, apart from {}. The acceptance writer accepted your request, so make that change in this round, and only that. Keep every assertion: drop or weaken none, and delete no flow. Change nothing else in `.maestro/`.",
        older_named(open)
    )
}

/// What the developer is told after the acceptance writer accepted its
/// request to change the older flows in `files`, with the writer's reason.
fn older_flows_told(files: &[String], reason: &str) -> String {
    format!(
        "The acceptance writer accepted your flow change request. Its reason: {reason}\n\nThe request is about {}, not one of this issue's own flows, so the writer changed nothing. Make the change you asked for yourself, in this round, and only that. You may edit {} and no other file in `.maestro/`, even outside the scope. Keep every assertion: drop or weaken none, and delete no flow. The reviewer sees the change. Leave `flow_change_request` null unless another flow is wrong.",
        older_named(files),
        code_list(files)
    )
}

fn bullets(items: &[String], code: bool) -> String {
    if items.is_empty() {
        return "None.".to_string();
    }
    items
        .iter()
        .map(|item| if code { format!("- `{}`", item.trim()) } else { format!("- {}", item.trim()) })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A reply's files, for the steps table: its prompt, output, stdout and stderr.
fn reply_files(reply: &agent::Reply) -> [Option<&Path>; 4] {
    [Some(reply.input_path.as_path()), Some(reply.output_path.as_path()), Some(reply.stdout_path.as_path()), Some(reply.stderr_path.as_path())]
}

/// A reply's output read as `T`, or why it can't be.
fn parsed<T: for<'de> Deserialize<'de>>(reply: &agent::Reply) -> std::result::Result<T, String> {
    match (&reply.output, &reply.error) {
        (Some(value), None) => serde_json::from_value::<T>(value.clone()).map_err(|e| format!("reply does not match the schema: {e}")),
        (_, Some(error)) => Err(error.clone()),
        (None, None) => Err("no reply".to_string()),
    }
}

fn render(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    // Filled in order, so text inserted by one value is not scanned again for
    // the keys before it. Untrusted text such as the diff goes last.
    for (key, value) in values {
        out = out.replace(&format!("{{{{{key}}}}}"), value);
    }
    out
}

/// The `{{plugin_briefs}}` of a developer's prompt: the briefs of the
/// plugins its call loads, in the order they load, under a heading of
/// their own. Empty when none of them has a brief.
fn plugin_briefs(plugins: &[agent::Plugin]) -> String {
    let briefs: Vec<&str> = plugins.iter().filter_map(|plugin| plugin.brief.as_deref()).map(str::trim).filter(|brief| !brief.is_empty()).collect();
    if briefs.is_empty() {
        return String::new();
    }
    format!("# Skills in this session\n\n{}", briefs.join("\n\n"))
}

/// A developer's prompt for a call that loads `plugins`: their briefs are
/// filled in first, as they come from this machine's providers file, then
/// `values` in order. With no brief, a line that holds only
/// `{{plugin_briefs}}` goes, and the blank line after it.
fn render_for(template: &str, plugins: &[agent::Plugin], values: &[(&str, String)]) -> String {
    let briefs = plugin_briefs(plugins);
    let template = if briefs.is_empty() { template.replace("{{plugin_briefs}}\n\n", "") } else { template.to_string() };
    let mut pairs = vec![("plugin_briefs", briefs.as_str())];
    pairs.extend(values.iter().map(|(key, value)| (*key, value.as_str())));
    render(&template, &pairs)
}

/// Changed files that lie outside every scope path.
pub fn outside_scope(files: &[String], scope: &[String]) -> Vec<String> {
    let roots: Vec<String> =
        scope.iter().map(|s| s.trim().trim_start_matches("./").trim_end_matches('/').to_string()).collect();
    files
        .iter()
        .filter(|file| !roots.iter().any(|root| *file == root || file.starts_with(&format!("{root}/"))))
        .cloned()
        .collect()
}

/// One line, at most 72 characters. Falls back when the agent's is unusable.
fn commit_subject(proposed: &str, issue: &Issue) -> String {
    let line = proposed.lines().next().unwrap_or("").trim();
    if line.is_empty() || line.chars().count() > 72 {
        let mut fallback = format!("feat: {}", issue.title.trim());
        if fallback.chars().count() > 72 {
            fallback = fallback.chars().take(72).collect();
        }
        return fallback;
    }
    line.to_string()
}

pub(crate) fn repo_name(repo_dir: &Path) -> Result<String> {
    let output = Command::new("gh")
        .args(["repo", "view", "--json", "nameWithOwner", "--jq", ".nameWithOwner"])
        .current_dir(repo_dir)
        .output()
        .context("running gh")?;
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() || name.is_empty() {
        bail!("{} is not a checkout of a GitHub repository", repo_dir.display());
    }
    Ok(name)
}

/// The name of the lock a process holds while it works on an issue.
pub fn issue_lock(repo: &str, number: u64) -> String {
    format!("{}{number}", issue_lock_prefix(repo))
}

/// What the names of a repository's issue locks start with.
pub fn issue_lock_prefix(repo: &str) -> String {
    format!("issue-{}-", util::repo_dir_name(repo))
}

/// Labels mirror the state for people. A failure here never fails the run.
fn label(repo: &str, number: u64, add: Option<&str>, remove: Option<&str>) {
    if let Some(name) = remove {
        let _ = gh::api("DELETE", &format!("repos/{repo}/issues/{number}/labels/{}", gh::encode(name)), None);
    }
    if let Some(name) = add {
        if let Err(e) = gh::api("POST", &format!("repos/{repo}/issues/{number}/labels"), Some(&json!({ "labels": [name] }))) {
            eprintln!("warning: could not add label {name}: {e}");
        }
    }
}

/// The failed flows of a round that run once more: all of them, when none
/// is one of the issue's `new` flows. A new flow fails on purpose until the
/// developer makes it pass, and while one has failed the round fails
/// whatever a rerun says, so then none run again.
fn worth_rerunning(failed: Vec<String>, new: &[String]) -> Vec<String> {
    if failed.iter().any(|flow| new.contains(flow)) {
        Vec::new()
    } else {
        failed
    }
}

/// The end of a log file, for a prompt.
fn tail(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let mut out = lines[lines.len().saturating_sub(LOG_TAIL_LINES)..].join("\n");
    if out.len() > LOG_TAIL_CHARS {
        let cut = (out.len() - LOG_TAIL_CHARS..out.len()).find(|&i| out.is_char_boundary(i)).unwrap_or(0);
        out = out[cut..].to_string();
    }
    out.trim().to_string()
}

/// The last line with something on it in the first of these logs that has
/// one, as a check's own word on why it couldn't run.
fn last_line(logs: &[&Path]) -> String {
    for log in logs {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        if let Some(line) = text.lines().rev().find(|l| !l.trim().is_empty()) {
            return first_line(line);
        }
    }
    "no reason given".to_string()
}

pub(crate) fn first_line(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let mut out: String = line.chars().take(160).collect();
    if line.chars().count() > 160 {
        out.push_str("...");
    }
    out
}

fn seconds(duration: Duration) -> String {
    format!("{:.0} s", duration.as_secs_f64())
}

/// How the run's log names a device, as `ipad (maestro, iPad simulators)`.
fn device_line(device: &DeviceInfo) -> String {
    let runs_on = match device.simulator {
        Some(SimulatorKind::Iphone) => "iPhone simulators",
        Some(SimulatorKind::Ipad) => "iPad simulators",
        None => "no simulator",
    };
    format!("{} ({}, {runs_on})", device.name, device.acceptance.as_str())
}

/// The line a project's `verify.sh` carries when its red mode splits the
/// flows across every simulator slot it is given.
const RED_SHARDS: &str = "# factory: red shards";

/// Whether the `verify.sh` in `worktree` says its red mode splits the flows
/// across its simulator slots: a line that is `RED_SHARDS` alone. One that
/// can't be read says no.
fn splits_red(worktree: &Path) -> bool {
    std::fs::read_to_string(worktree.join("verify.sh")).is_ok_and(|text| text.lines().any(|line| line.trim() == RED_SHARDS))
}

/// What a command is told about the slots it holds of the pool `name`, the
/// first one first: `FACTORY_SLOT_SIMULATOR=2`, and for simulators the list
/// too, `FACTORY_SLOT_SIMULATORS=2,3`.
fn slot_env(name: &str, slots: &[u32]) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if name == "simulator" {
        env.push(("FACTORY_SLOT_SIMULATORS".to_string(), slots.iter().map(u32::to_string).collect::<Vec<_>>().join(",")));
    }
    if let Some(first) = slots.first() {
        let key: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
        env.push((format!("FACTORY_SLOT_{key}"), first.to_string()));
    }
    env
}

impl Run<'_> {
    /// `name` is the step's name in the log. It differs from `step.name` when
    /// one module does a second job, such as ruling on a flow change request.
    fn record(&self, step: &Step, name: &str, attempt: u32, verdict: &str, evidence: Evidence) -> Result<()> {
        let Evidence { outcome, files, session, by } = evidence;
        let path = |p: Option<&Path>| p.map(|p| p.display().to_string());
        // What an agent call used and which model answered, as its own
        // program said.
        let printed = by.and(files[2]).and_then(|stdout| std::fs::read_to_string(stdout).ok());
        let used = printed.as_deref().and_then(agent::tokens);
        self.store.record(&StepRecord {
            ts: util::now(),
            repo: self.repo.clone(),
            issue: self.issue.number,
            run_id: self.run_id.clone(),
            step: name.to_string(),
            kind: step.def.kind.name().to_string(),
            module: step.module.clone(),
            // The provider that answered. For a workflow step's own vendor
            // that is the vendor's name, as before.
            vendor: by.map(|c| c.provider.clone()),
            model: by.and_then(|c| c.runner.model.clone()),
            answered_model: printed.as_deref().and_then(agent::answered_model),
            subscription: by.map(|c| if c.listed { c.provider.clone() } else { "default".to_string() }),
            round: self.round,
            attempt,
            sha: Some(self.expected.clone()),
            exit_code: outcome.and_then(|o| o.exit_code),
            timed_out: outcome.is_some_and(|o| o.timed_out),
            verdict: verdict.to_string(),
            duration_ms: outcome.map_or(0, |o| o.duration.as_millis() as u64),
            input: path(files[0]),
            output: path(files[1]),
            stdout: path(files[2]),
            stderr: path(files[3]),
            session_id: session,
            tokens_in: used.map(|tokens| tokens.input),
            tokens_cached: used.map(|tokens| tokens.cached),
            tokens_out: used.map(|tokens| tokens.output),
            plugins: by.map(|c| c.runner.plugin_names()).unwrap_or_default(),
        })
    }

    /// Logs one of the engine's fixed gates. `failure` is why it failed. A
    /// failed gate stops the run. See `rework` for one the developer can fix.
    fn gate(&self, name: &str, failure: Option<String>) -> Result<Outcome> {
        self.store.record(&StepRecord {
            ts: util::now(),
            repo: self.repo.clone(),
            issue: self.issue.number,
            run_id: self.run_id.clone(),
            step: name.to_string(),
            kind: "gate".to_string(),
            module: format!("engine/{name}"),
            vendor: None,
            model: None,
            answered_model: None,
            subscription: None,
            round: self.round,
            attempt: 1,
            sha: Some(self.expected.clone()),
            exit_code: None,
            timed_out: false,
            verdict: if failure.is_some() { "fail" } else { "pass" }.to_string(),
            duration_ms: 0,
            input: None,
            output: None,
            stdout: None,
            stderr: None,
            session_id: None,
            tokens_in: None,
            tokens_cached: None,
            tokens_out: None,
            plugins: Vec::new(),
        })?;
        Ok(match failure {
            Some(reason) => Outcome::Stop(format!("{name} gate: {reason}")),
            None => Outcome::Pass,
        })
    }

    /// A failed gate that goes back to the developer.
    fn rework(&self, name: &str, reason: String) -> Result<Outcome> {
        Ok(match self.gate(name, Some(reason))? {
            Outcome::Stop(reason) => Outcome::Rework(reason),
            other => other,
        })
    }

    /// Logs a step the engine does itself, such as a push or a merge.
    fn engine_step(&self, name: &str, verdict: &str, started: Instant) -> Result<()> {
        self.store.record(&StepRecord {
            ts: util::now(),
            repo: self.repo.clone(),
            issue: self.issue.number,
            run_id: self.run_id.clone(),
            step: name.to_string(),
            kind: "engine".to_string(),
            module: format!("engine/{name}"),
            vendor: None,
            model: None,
            answered_model: None,
            subscription: None,
            round: self.round,
            attempt: 1,
            sha: Some(self.expected.clone()),
            exit_code: None,
            timed_out: false,
            verdict: verdict.to_string(),
            duration_ms: started.elapsed().as_millis() as u64,
            input: None,
            output: None,
            stdout: None,
            stderr: None,
            session_id: None,
            tokens_in: None,
            tokens_cached: None,
            tokens_out: None,
            plugins: Vec::new(),
        })
    }

    /// Held around git commands that touch what every worktree of the
    /// repository shares: fetched refs, the worktree list, branches.
    fn git_lock(&self) -> Result<lock::Held> {
        lock::acquire(&self.home, &format!("git-{}", util::repo_dir_name(&self.repo)), &|| {})
    }

    /// Makes one call to GitHub for the step `name`: a `git fetch`, a `git
    /// push` or a `gh` call. One the network failed, by DNS, a connection
    /// or an HTTP 5xx, is tried again for about ten minutes, as the
    /// scheduler looks again later. Any other failure comes back at once.
    fn patiently<T>(&self, name: &str, call: impl FnMut() -> Result<T>) -> Result<T> {
        let mut said = |said: network::Said| match said {
            network::Said::Lost(why, total) => {
                let total = if total.as_secs() >= 120 { format!("{} min", (total.as_secs() + 30) / 60) } else { seconds(total) };
                println!("  {name}: could not reach GitHub: {why}. Looking again later, for up to {total}");
                let _ = self.store.set_stage(&self.repo, self.issue.number, name, "waiting", Some(&format!("GitHub to answer: {why}")));
            }
            network::Said::Back(after) => {
                println!("  {name}: GitHub answers again, after {}", seconds(after));
                let _ = self.store.set_stage(&self.repo, self.issue.number, name, "running", None);
            }
        };
        network::patiently(&network::waits(), &mut std::thread::sleep, &mut said, call)
    }

    /// Writes where the run stands, before the step at `index` begins.
    fn save(&self, names: &[String], index: usize, used: Used, feedback: Option<&Feedback>) -> Result<()> {
        let progress = Progress {
            names: names.to_vec(),
            index,
            used,
            feedback: feedback.cloned(),
            base_sha: self.base_sha.clone(),
            expected: self.expected.clone(),
            head_sha: self.head_sha.clone(),
            research: self.research.clone(),
            research_question: self.research_question.clone(),
            summary: self.summary.clone(),
            acceptance: self.acceptance.clone(),
            red: self.red.clone(),
            ids: self.ids.clone(),
            fixes: self.fixes.clone(),
            pr: self.pr.clone(),
            merged: self.merged,
            dev: self.dev.clone(),
            dev_vendor: self.dev_vendor.clone(),
            dev_family: self.dev_family.clone(),
            dev_by: self.dev_by.clone(),
            dev_plugins: self.dev_plugins.clone(),
            acceptance_family: self.acceptance_family.clone(),
            dev_subject: self.dev_subject.clone(),
            first_subject: self.first_subject.clone(),
            dev_session: self.dev_session.clone(),
            earlier_review: self.earlier_review.clone(),
            ruling: self.ruling.clone(),
            flow_edit: self.flow_edit.clone(),
            verify: self.verify.clone(),
            review: self.review.clone(),
            follow_ups: self.follow_ups.clone(),
            approved_patch: self.approved_patch.clone(),
            carried: self.carried.clone(),
            flaky: self.flaky.clone(),
            keep: self.keep.clone(),
            red_stands: self.red_stands.clone(),
            acceptance_step: self.acceptance_step.clone(),
            red_step: self.red_step.clone(),
            conflict: self.conflict.clone(),
            verified: self.verified.clone(),
            extended: self.extended,
            shipped: self.shipped.clone(),
            last_attempt: self.last_attempt.clone(),
            ended: None,
        };
        self.write_progress(&progress)
    }

    /// Writes `progress.json`, whole or not at all, so a crash never leaves
    /// half a file.
    fn write_progress(&self, progress: &Progress) -> Result<()> {
        let file = self.run_dir.join("progress.json");
        let partial = self.run_dir.join("progress.json.partial");
        std::fs::write(&partial, serde_json::to_string_pretty(progress)?)?;
        std::fs::rename(&partial, &file)?;
        Ok(())
    }

    /// Adds where this attempt stopped to what was saved before its last
    /// step, for a person's retry to tell the run after it. A failure only
    /// means that retry is told nothing.
    fn save_ending(&self, ended: &LastAttempt) {
        let file = self.run_dir.join("progress.json");
        let saved = std::fs::read_to_string(&file)
            .map_err(anyhow::Error::from)
            .and_then(|text| serde_json::from_str::<Progress>(&text).map_err(anyhow::Error::from))
            .and_then(|progress| self.write_progress(&Progress { ended: Some(ended.clone()), ..progress }));
        if let Err(e) = saved {
            eprintln!("warning: a retry won't be told where this attempt stopped: {e:#}");
        }
    }

    /// Adds the conflict round to what was saved before the step that is
    /// running, so a run cut off during the round picks it up again.
    fn save_conflict(&self) -> Result<()> {
        let file = self.run_dir.join("progress.json");
        let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
        let mut progress: Progress = serde_json::from_str(&text).with_context(|| format!("reading {}", file.display()))?;
        progress.conflict = self.conflict.clone();
        self.write_progress(&progress)
    }

    /// Takes up what an interrupted run knew, and puts the worktree back to
    /// the engine's last commit. Whatever a step left half done is discarded,
    /// because that step runs again from its start.
    fn restore(&mut self, progress: Progress) -> Result<Start> {
        let _ = git::git(&self.worktree, &["merge", "--abort"]);
        git::git(&self.worktree, &["reset", "--quiet", "--hard", &progress.expected])?;
        git::git(&self.worktree, &["clean", "--quiet", "-fd"])?;
        self.base_sha = progress.base_sha;
        self.expected = progress.expected;
        self.head_sha = progress.head_sha;
        self.research = progress.research;
        self.research_question = progress.research_question;
        self.summary = progress.summary;
        self.acceptance = progress.acceptance;
        self.red = progress.red;
        self.ids = progress.ids;
        self.fixes = progress.fixes;
        self.pr = progress.pr;
        self.merged = progress.merged;
        self.dev = progress.dev;
        self.dev_vendor = progress.dev_vendor;
        self.dev_family = progress.dev_family;
        self.dev_by = progress.dev_by;
        self.dev_plugins = progress.dev_plugins;
        self.acceptance_family = progress.acceptance_family;
        self.dev_subject = progress.dev_subject;
        self.first_subject = progress.first_subject;
        self.dev_session = progress.dev_session;
        self.earlier_review = progress.earlier_review;
        self.ruling = progress.ruling;
        self.flow_edit = progress.flow_edit;
        self.verify = progress.verify;
        self.review = progress.review;
        self.follow_ups = progress.follow_ups;
        self.approved_patch = progress.approved_patch;
        self.carried = progress.carried;
        self.flaky = progress.flaky;
        self.keep = progress.keep;
        self.red_stands = progress.red_stands;
        self.conflict = progress.conflict;
        self.verified = progress.verified;
        self.extended = progress.extended;
        self.shipped = progress.shipped;
        self.last_attempt = progress.last_attempt;
        Ok(Start { index: progress.index, used: progress.used, feedback: progress.feedback })
    }

    /// What a slot's note says about this run.
    fn holding(&self, what: &str) -> lock::Who {
        lock::Who { repo: self.repo.clone(), issue: self.issue.number, what: what.to_string() }
    }

    /// The part of a file name that says which round it belongs to.
    fn round_tag(&self) -> String {
        if self.round == 0 {
            String::new()
        } else {
            format!("-r{}", self.round)
        }
    }

    /// The name a providers file uses for the job a step does.
    fn role_of(step: &Step) -> &'static str {
        match (step.def.kind, step.def.role) {
            (_, Some(Role::Research)) => "research",
            (_, Some(Role::Acceptance)) => "acceptance",
            (_, Some(Role::Dev)) => "develop",
            (_, Some(Role::Review)) => "review",
            (_, Some(Role::Summary)) => "summary",
            _ => "judgment",
        }
    }

    /// Who may answer a step, in the order to try. This machine's list for
    /// the step's role when it has one, and the step's own vendor otherwise.
    fn order(&self, step: &Step) -> Result<Vec<Candidate>> {
        if let Some(order) = self.providers.and_then(|set| set.order(Self::role_of(step))) {
            return Ok(order);
        }
        let vendor = step.vendor.ok_or_else(|| anyhow!("step '{}' has no vendor", step.name))?;
        Ok(vec![Candidate::of_step(vendor, step.model.as_deref())])
    }

    fn qualified(&self, candidate: &Candidate) -> bool {
        qualify::current(self.checks, &candidate.provider, &candidate.tier, candidate.model()).is_some_and(|checked| checked.qualified && !checked.unreliable)
    }

    /// The families a step may not use on this issue. The reviewer and the
    /// acceptance writer must not come from the developer's family, and the
    /// developer not from the acceptance writer's. Decided per issue, as the
    /// run goes: who develops depends on who had quota.
    fn not_families(&self, step: &Step, out_until: &dyn Fn(&Candidate) -> Option<u64>) -> Vec<String> {
        match step.def.role {
            Some(Role::Dev) => self.acceptance_family.iter().cloned().chain(self.avoid_dev.iter().cloned()).collect(),
            Some(Role::Review) => self.dev_family.iter().cloned().collect(),
            Some(Role::Acceptance) => match &self.dev_family {
                Some(family) => vec![family.clone()],
                // Nobody has developed yet. Leave the developer its first
                // choice, and write the flows with someone else.
                None => {
                    let likely = self.dev_step.as_ref().and_then(|dev| self.order(dev).ok()).and_then(|order| providers::choose(&order, &|c| self.qualified(c), &self.avoid_dev, out_until).ok());
                    likely.map(|c| vec![c.family]).unwrap_or_default()
                }
            },
            _ => Vec::new(),
        }
    }

    /// Calls an agent and parses its reply. An unusable reply gets one retry.
    /// `verdict_of` names what goes in the log for a usable reply. Returns
    /// the reply, the session it came from, and who answered.
    ///
    /// Who answers is the first in the step's order that is qualified,
    /// independent and in quota. One that hits a usage limit is set aside
    /// and the next takes over. When all are out, the call waits for the
    /// first to come back.
    ///
    /// A call cut off at its limit timed out: nobody is set aside, and
    /// nobody else takes over. A developer's call that was cut off goes on
    /// in its own session once, to hand over what it has. See `hand_over`.
    fn ask<T: for<'de> Deserialize<'de>>(&self, index: usize, step: &Step, ask: &Ask, verdict_of: fn(&T) -> String) -> Result<Answered<T>> {
        self.ask_of(index, step, ask, self.order(step)?, verdict_of)
    }

    /// As `ask`, with who may answer already chosen: `order`, in the order
    /// to try.
    fn ask_of<T: for<'de> Deserialize<'de>>(&self, index: usize, step: &Step, ask: &Ask, order: Vec<Candidate>, verdict_of: fn(&T) -> String) -> Result<Answered<T>> {
        let name = ask.name;
        let timeout = minutes(step.def.timeout_minutes.unwrap_or(30));
        // What a rejected reply adds to the prompt for the next attempt.
        let mut rejected = String::new();
        let mut resume = ask.resume;
        let mut last_error = String::new();
        let mut limits_met = 0u32;

        let mut attempt = 0u32;
        let mut call_number = 0u32;
        while attempt < 2 {
            // Where a provider's quota can be read, read it before choosing.
            for candidate in &order {
                if let (Some(providers::Quota::Zai), Some(env_file)) = (candidate.quota, &candidate.runner.env_file) {
                    ledger::refresh_zai(&self.home, &candidate.provider, env_file)?;
                }
            }
            // Every run on this machine shares what is known about quota.
            let known = ledger::load(&self.home);
            let out_until = |candidate: &Candidate| known.out_until(&candidate.provider, &candidate.limit_key(), util::now_secs());
            let by = match providers::choose(&order, &|c| self.qualified(c), &self.not_families(step, &out_until), &out_until) {
                Ok(candidate) => candidate,
                Err(skipped) => {
                    let why = providers::explain(Self::role_of(step), &skipped);
                    let Some(until) = providers::back_at(&skipped) else {
                        return Ok(Err(why));
                    };
                    let wait = until.saturating_sub(util::now_secs());
                    if wait > park_after() {
                        // Too long to sit on a place in the queue. The issue
                        // waits, the process does not.
                        self.store.set_parked(&self.repo, self.issue.number, &step.name, until, &why)?;
                        return Err(Parked { until, reason: why }.into());
                    }
                    println!("  {name}: everyone who may answer is out of quota. Waiting {} for the first to come back", seconds(Duration::from_secs(wait)));
                    self.store.set_stage(&self.repo, self.issue.number, name, "waiting", Some(&why))?;
                    std::thread::sleep(Duration::from_secs(wait));
                    self.store.set_stage(&self.repo, self.issue.number, name, "running", None)?;
                    continue;
                }
            };
            attempt += 1;
            call_number += 1;
            // Only who made a session can continue it, and with the plugins
            // it started with, whatever the role's entry names now.
            let continued = resume.filter(|_| self.dev_by.as_deref() == Some(by.limit_key().as_str()));
            let by = match continued {
                Some(_) => Candidate { runner: agent::Runner { plugins: self.dev_plugins.clone(), ..by.runner }, ..by },
                None => by,
            };
            let how = if continued.is_some() { ", continuing its session" } else { "" };
            println!("  {name}: {} call{}, attempt {attempt}{how}", by.label(), providers::with_plugins(&by.runner.plugin_names()));
            // Told about the plugins this call loads, which are those of
            // the session it continues.
            let prompt = format!("{}{rejected}", ask.prompt.for_call(&by.runner.plugins));
            let stem = self.stem(index, name, call_number);
            let this = Ask { name, prompt: Prompt::Text(&prompt), schema: ask.schema, resume: continued };
            let reply = self.call_once(step, &this, &by, &stem, timeout, true)?;
            let files = reply_files(&reply);
            // A usage limit is a reason to use someone else or to wait, not
            // a failed attempt.
            if let Some(sign) = agent::rate_limited(&reply) {
                self.record(step, name, attempt, "rate-limited", Evidence { outcome: Some(&reply.outcome), files, session: reply.session_id.clone(), by: Some(&by) })?;
                limits_met += 1;
                if limits_met > MAX_LIMITS_PER_CALL {
                    return Ok(Err(format!("{} is still rate limited after {MAX_LIMITS_PER_CALL} tries. Last sign: {sign}", by.label())));
                }
                let held = ledger::hit(&self.home, &by.limit_key(), &sign)?;
                println!("  {name}: {} {} ({sign}). {}", by.label(), held.what(), held.told(util::now_secs()));
                attempt -= 1;
                continue;
            }
            match parsed::<T>(&reply) {
                Ok(found) => {
                    println!("  {name}: replied in {}", seconds(reply.outcome.duration));
                    ledger::back(&self.home, &by.limit_key())?;
                    let session = reply.session_id.clone();
                    self.record(step, name, attempt, &verdict_of(&found), Evidence { outcome: Some(&reply.outcome), files, session: session.clone(), by: Some(&by) })?;
                    return Ok(Ok((found, session, by)));
                }
                Err(error) => {
                    // A developer cut off at its limit hands over what it
                    // has, in its own session.
                    let cut_session = reply.session_id.clone().filter(|_| reply.outcome.timed_out && step.def.role == Some(Role::Dev));
                    let said = if cut_session.is_some() { "cut off at its limit" } else { "unusable reply" };
                    println!("  {name}: {said} ({error})");
                    self.record(step, name, attempt, "invalid", Evidence { outcome: Some(&reply.outcome), files, session: reply.session_id.clone(), by: Some(&by) })?;
                    if let Some(session) = cut_session {
                        let next = self.stem(index, name, call_number + 1);
                        return self.hand_over(step, ask, by, &session, attempt, &next, &error, verdict_of);
                    }
                    // A timeout or a crash is not a format problem. Don't repeat it.
                    if reply.outcome.timed_out {
                        return Ok(Err(error));
                    }
                    if continued.is_some() && reply.output.is_none() {
                        // The session could not be continued. The prompt
                        // stands on its own, so start a new one.
                        println!("  {name}: the session could not be continued, starting a new one");
                        resume = None;
                    } else {
                        rejected = format!("{rejected}\n\n# Your previous reply was rejected\n\n{error}\n\nReply again with only the JSON object.");
                    }
                    last_error = error;
                }
            }
        }
        Ok(Err(format!("two unusable replies in a row. Last problem: {last_error}")))
    }

    /// The file name prefix of a step's `call_number`th call, such as
    /// `04-develop-1`.
    fn stem(&self, index: usize, name: &str, call_number: u32) -> String {
        format!("{:02}-{name}{}-{call_number}", index + 1, self.round_tag())
    }

    /// One call by `by`: holds a slot of its provider's pool for as long as
    /// it runs, gives a developer its self-check when `checks` allows, and
    /// keeps what the call said about the plan. The time the call waits on
    /// its self-checks is added to `timeout`.
    fn call_once(&self, step: &Step, ask: &Ask, by: &Candidate, stem: &str, timeout: Duration, checks: bool) -> Result<agent::Reply> {
        let name = ask.name;
        // A provider with a cap on this machine is a pool too. The slot is
        // held only for the call, so a wait on a usage limit frees it.
        let slot = match self.config.vendor_pool(&by.provider) {
            Some(size) => Some(lock::acquire_slot(&self.home, &by.provider, size, Some(&self.holding(&format!("{name}, {}", by.model()))), &|| {
                println!("  {name}: waiting for a free {} call, all {size} in use", by.provider);
                let _ = self.store.set_stage(&self.repo, self.issue.number, name, "waiting", Some(&format!("a free {} call: all {size} are in use", by.provider)));
            })?),
            None => None,
        };
        self.store.set_stage(&self.repo, self.issue.number, name, "running", None)?;
        // The developer may ask the engine to check its work during the call.
        let checks = if checks { self.self_check_for(step, by, stem, timeout)? } else { None };
        let extra = checks.as_ref().map(|(_, check)| proc::Extra::up_to(self_check::most_added(check)));
        let prompt = ask.prompt.for_call(&by.runner.plugins);
        let call = agent::Call {
            runner: &by.runner,
            access: step.def.access.unwrap_or(Access::ReadOnly),
            cwd: &self.worktree,
            prompt: &prompt,
            schema: ask.schema.unwrap_or("{}"),
            dir: &self.run_dir,
            stem,
            timeout,
            resume: ask.resume,
            web: step.def.web.unwrap_or(false),
            self_check: checks.as_ref().map(|(server, _)| server),
            extra: extra.as_ref(),
        };
        let reply = match &checks {
            Some((_, check)) => self.call_with_self_checks(name, &call, check)?,
            None => agent::call(&call)?,
        };
        drop(slot);
        // What the call said about its plan is kept for every run on
        // this machine. Where the provider has a report of its own to
        // ask for, that one stands.
        if by.quota.is_none() {
            if let Some(reading) = reply.quota.clone() {
                if let Some(until) = reading.out_until {
                    println!("  {name}: {} reports its plan used up. Set aside until {}", by.provider, util::clock(until));
                }
                ledger::note(&self.home, &by.provider, reading)?;
            }
        }
        Ok(reply)
    }

    /// A developer's call, as `ask` made it, was cut off at its limit, in
    /// session `session`. The same developer goes on in that session once,
    /// with the same provider, model and plugins, and is told to hand over
    /// what it has. It gets a short limit and no self-check. Only when that
    /// fails too does the step fail, with why: `cut` is why the first call did.
    #[allow(clippy::too_many_arguments)]
    fn hand_over<T: for<'de> Deserialize<'de>>(&self, step: &Step, ask: &Ask, by: Candidate, session: &str, attempt: u32, stem: &str, cut: &str, verdict_of: fn(&T) -> String) -> Result<Answered<T>> {
        let name = ask.name;
        println!("  {name}: {} call{}, attempt {attempt}, continuing its session to hand over what it has", by.label(), providers::with_plugins(&by.runner.plugin_names()));
        // Only a short turn to hand over. The session already has its
        // plugins' briefs from its earlier prompts.
        let finish = Ask { name, prompt: Prompt::Text(CUT_OFF_PROMPT), schema: ask.schema, resume: Some(session) };
        let reply = self.call_once(step, &finish, &by, stem, minutes(HAND_OVER_MINUTES), false)?;
        let files = reply_files(&reply);
        let evidence = |id: Option<String>| Evidence { outcome: Some(&reply.outcome), files, session: id, by: Some(&by) };
        // A limit met now is a limit, and is kept as one. The step does not
        // move on to someone else: they could not continue this session.
        if let Some(sign) = agent::rate_limited(&reply) {
            self.record(step, name, attempt, "rate-limited", evidence(reply.session_id.clone()))?;
            let held = ledger::hit(&self.home, &by.limit_key(), &sign)?;
            println!("  {name}: {} {} ({sign}). {}", by.label(), held.what(), held.told(util::now_secs()));
            return Ok(Err(format!("{cut}. Its session, continued to hand over, met a limit: {sign}")));
        }
        match parsed::<T>(&reply) {
            Ok(found) => {
                println!("  {name}: handed over in {}", seconds(reply.outcome.duration));
                ledger::back(&self.home, &by.limit_key())?;
                // Claude may name the continued session anew.
                let continued = reply.session_id.clone().or_else(|| Some(session.to_string()));
                self.record(step, name, attempt, &verdict_of(&found), evidence(continued.clone()))?;
                Ok(Ok((found, continued, by)))
            }
            Err(error) => {
                println!("  {name}: unusable reply ({error})");
                self.record(step, name, attempt, "invalid", evidence(reply.session_id.clone()))?;
                Ok(Err(format!("{cut}. Its session, continued to hand over, gave no usable reply either: {error}")))
            }
        }
    }

    /// The issue's flows as repo paths in its device's folder: those it
    /// adds, and those it keeps.
    fn flow_paths(&self, new: bool) -> Vec<String> {
        self.issue.marker.flows.iter().filter(|f| f.new == new).map(|f| flows::path_in(&self.device.folder, &f.file)).collect()
    }

    /// The older flows the developer may edit in this round, because an
    /// accepted flow change request named them. None once a round committed.
    fn open_flow_edits(&self) -> Vec<String> {
        self.flow_edit.as_ref().filter(|edit| edit.commit.is_none()).map(|edit| edit.files.clone()).unwrap_or_default()
    }

    /// The older flows a flow change request names: flows on the base branch
    /// the work last took in, other than the issue's `own`.
    fn older_flows(&self, request: &str, own: &[String]) -> Vec<String> {
        let base = git::git(&self.worktree, &["merge-base", &self.base_ref, "HEAD"]).unwrap_or_else(|_| self.base_sha.clone());
        let on_base = |path: &String| git::git(&self.worktree, &["cat-file", "-t", &format!("{base}:{path}")]).is_ok_and(|kind| kind == "blob");
        flows::named_in(request, &self.device.folder).into_iter().filter(|path| !own.contains(path) && on_base(path)).collect()
    }

    /// The flows a scoped verify round runs, as repo paths: the issue's new
    /// flows, then those it keeps, then those a full run failed. Each one
    /// appears once.
    fn issue_flows(&self) -> Vec<String> {
        let mut paths: Vec<String> = Vec::new();
        for path in self.flow_paths(true).into_iter().chain(self.flow_paths(false)).chain(self.carried.iter().cloned()) {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        paths
    }

    fn issue_values(&self) -> Vec<(&'static str, String)> {
        let marker = &self.issue.marker;
        let new = self.flow_paths(true);
        let existing = self.flow_paths(false);
        let mut flows: Vec<String> = new.iter().map(|f| format!("- `{f}`: written for this issue")).collect();
        flows.extend(existing.iter().map(|f| format!("- `{f}`: already there, and must keep passing")));
        let all: Vec<String> = new.iter().chain(existing.iter()).cloned().collect();
        let (verify_plan, verify_plan_for_review) = self.verify_plan_text();
        vec![
            ("number", self.issue.number.to_string()),
            // From factory.yaml, so before any text the issue wrote.
            ("device", self.device.name.clone()),
            // Not `acceptance`, which the review and the summary already use
            // for the acceptance writer's note.
            ("acceptance_kind", self.device.acceptance.as_str().to_string()),
            ("acceptance_dir", format!("{}/", self.device.folder)),
            ("title", self.issue.title.clone()),
            ("summary", self.issue.summary.clone()),
            ("scope", bullets(&marker.scope, true)),
            ("accept", bullets(&marker.accept, false)),
            ("accessibility_ids", bullets(&self.ids, true)),
            ("flows", if flows.is_empty() { "None.".to_string() } else { flows.join("\n") }),
            ("new_flows", bullets(&new, true)),
            ("existing_flows", bullets(&existing, true)),
            ("issue_flows", bullets(&all, true)),
            ("verify_plan", verify_plan),
            ("verify_plan_for_review", verify_plan_for_review),
            ("research_file", self.research_file()),
            (
                "research",
                match &self.research {
                    Some(research) => format!(
                        "A researcher looked into this issue first. Read `{}` before you start. Its main finding: {}",
                        self.research_file(),
                        research.report.summary.trim()
                    ),
                    None => "None was needed for this issue.".to_string(),
                },
            ),
            (
                "acceptance_notes",
                match self.acceptance.as_ref().map(|a| a.report.notes.trim()).filter(|n| !n.is_empty()) {
                    Some(notes) => notes.to_string(),
                    None => "None.".to_string(),
                },
            ),
            // Holds a failure and the judgment's words, so after the rest.
            ("last_attempt", last_attempt_text(self.last_attempt.as_ref())),
        ]
    }

    /// What the workflow's checks of the code run, as the developer is told
    /// it, then as the reviewer is.
    fn verify_plan_text(&self) -> (String, String) {
        let carried = if self.carried.is_empty() { "" } else { " and those a failed full run carried" };
        let folder = &self.device.folder;
        match self.verify_plan {
            VerifyPlan::EveryFlow => (
                format!("After you finish, the engine builds, runs the unit tests, and runs every flow in `{folder}/` each round."),
                format!("This round ran every flow in `{folder}/`."),
            ),
            VerifyPlan::IssueFlowsThenAll => (
                "After you finish, the engine builds, runs the unit tests, and runs this issue's flows each round. After the review approves, the whole suite runs once, and a failure comes back to you.".to_string(),
                format!("This round ran the issue's flows{carried}, and the whole suite runs once after this review."),
            ),
            VerifyPlan::AllAfterReview => (
                "No step runs the flows on your work before the review. After the review approves, the whole suite runs once, and a failure comes back to you.".to_string(),
                "No flow ran before this review, and the whole suite runs once after it.".to_string(),
            ),
            VerifyPlan::NoFlows => (
                "No step of this workflow runs the flows on your work.".to_string(),
                "No step of this workflow runs the flows on the code.".to_string(),
            ),
        }
    }

    fn research_file(&self) -> String {
        format!("research/issue-{}.md", self.issue.number)
    }

    /// Answers what has to be known before the work starts. It runs only for
    /// an issue labelled `needs-research`, or when a judgment asked for it.
    fn research(&mut self, index: usize, step: &Step) -> Result<Outcome> {
        let labelled = self.issue.labels.iter().any(|l| l == "needs-research");
        let question = match (&self.research_question, labelled) {
            (Some(question), _) => format!("An earlier attempt at this issue got stuck, and this question has to be answered first:\n\n{}", question.trim()),
            (None, true) => "The issue is labelled `needs-research`. Find out what a developer needs to know before starting: which existing code the change touches, and how any framework API it depends on behaves.".to_string(),
            (None, false) => {
                println!("  {}: skipped, the issue does not ask for research", step.name);
                self.note(step, "skipped")?;
                return Ok(Outcome::Pass);
            }
        };
        let file = self.research_file();
        let mut values = self.issue_values();
        values.push(("question", question));
        let pairs: Vec<(&str, &str)> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let prompt = render(step.prompt.as_deref().unwrap_or(""), &pairs);
        let ask = Ask { name: &step.name, prompt: Prompt::Text(&prompt), schema: step.schema.as_deref(), resume: None };
        let (report, _, by) = match self.ask::<ResearchReport>(index, step, &ask, |_| "replied".to_string())? {
            Ok(found) => found,
            Err(error) => return Ok(Outcome::Stop(error)),
        };
        if let Some(problem) = self.history_changed("the researcher")? {
            return self.gate("history", Some(problem));
        }
        let changed = git::changed_files(&self.worktree, &self.expected)?;
        if changed != [file.clone()] {
            return self.gate("research-notes", Some(format!("the researcher must write exactly `{file}`, and it changed {changed:?}")));
        }
        let notes = std::fs::read_to_string(self.worktree.join(&file)).unwrap_or_default();
        if !notes.contains("## Sources") || report.sources.is_empty() {
            return self.gate("research-notes", Some(format!("`{file}` must list its sources under `## Sources`, and it does not")));
        }
        self.gate("research-notes", None)?;
        let subject = format!("docs(research): notes for #{}", self.issue.number);
        let sha = git::commit_all(&self.worktree, &subject, &format!("Issue #{}", self.issue.number))?;
        println!("  committed {} \"{subject}\": {} source(s)", &sha[..sha.len().min(10)], report.sources.len());
        self.expected = sha.clone();
        self.research = Some(Research { vendor: by.provider, sha, report });
        Ok(Outcome::Pass)
    }

    /// Asks the summary module for the part of the pull request's body that
    /// is written for a person. A pull request is never held up by this: if
    /// the call fails, the body holds only what the engine records.
    fn summarize(&mut self, index: usize, step: &Step) -> Result<()> {
        let history: Vec<String> = self
            .store
            .steps(&self.repo, self.issue.number, &self.run_id)?
            .iter()
            .map(|ran| {
                let who = ran.vendor.as_deref().map(|v| format!(" ({v})")).unwrap_or_default();
                format!("pass {}: {}{who}: {}, {:.0} s", ran.round + 1, ran.step, ran.verdict, ran.duration_ms as f64 / 1000.0)
            })
            .collect();
        let fixes: Vec<String> = self.fixes.iter().map(|f| format!("`{}` failed: {} Fixed in \"{}\"", f.from, f.why, f.subject)).collect();
        let review = match &self.review {
            Some((vendor, verdict)) => format!("{} by {vendor}: {}\n{}{}{}", verdict.verdict, verdict.summary.trim(), bullets(&verdict.lines(), false), self.follow_ups_note(), self.shipped_note()),
            None => "No review ran.".to_string(),
        };
        let mut values = self.issue_values();
        values.extend([
            ("history", bullets(&history, false)),
            ("dev_report", self.dev_report().unwrap_or_else(|_| "None.".to_string())),
            ("fixes", bullets(&fixes, false)),
            ("acceptance", self.acceptance_note()),
            ("review", review),
            ("head_sha", self.head_sha.clone().unwrap_or_default()),
            ("verify_result", self.verify.clone().unwrap_or_else(|| "not run".to_string())),
        ]);
        let pairs: Vec<(&str, &str)> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let prompt = render(step.prompt.as_deref().unwrap_or(""), &pairs);
        let ask = Ask { name: "summary", prompt: Prompt::Text(&prompt), schema: step.schema.as_deref(), resume: None };
        match self.ask::<Summary>(index, step, &ask, |_| "replied".to_string())? {
            Ok((summary, _, _)) => {
                std::fs::write(self.run_dir.join("summary.json"), serde_json::to_string_pretty(&summary)?)?;
                self.summary = Some(summary);
            }
            Err(problem) => println!("  summary: none ({problem}). The pull request body holds only what the engine recorded"),
        }
        Ok(())
    }

    /// Records a step that made no call and ran no command.
    fn note(&self, step: &Step, verdict: &str) -> Result<()> {
        self.record(step, &step.name, 1, verdict, Evidence::default())
    }

    /// Reads flow files and applies the checks that need no simulator. `known`
    /// are the IDs a flow may use without them being in the code yet.
    fn flow_problems(&self, files: &[String], known: &[String]) -> Result<Option<(&'static str, String)>> {
        let mut unknown: Vec<String> = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(self.worktree.join(file)).with_context(|| format!("reading {file}"))?;
            let flow = match flows::read(&text) {
                Ok(flow) => flow,
                Err(problem) => return Ok(Some(("flow-format", format!("{file}: {problem}")))),
            };
            if !flow.banned.is_empty() {
                let found = flow.banned.join(", ");
                return Ok(Some(("plain-maestro", format!("{file} uses {found}. Flows may only use plain Maestro commands"))));
            }
            for id in flow.ids {
                if !known.contains(&id) && !unknown.contains(&id) && !git::in_code(&self.worktree, &format!("\"{id}\""), &[])? {
                    unknown.push(id);
                }
            }
        }
        if !unknown.is_empty() {
            return Ok(Some(("flow-ids", format!("flows use IDs that are neither listed for this issue nor in the code: {}", unknown.join(", ")))));
        }
        Ok(None)
    }

    /// Writes the issue's new acceptance flows, before any code exists. When
    /// an earlier attempt's flows were not the problem, it keeps those
    /// instead. `red` is the workflow's check that they fail, if it has one.
    fn acceptance(&mut self, index: usize, step: &Step, red: Option<&Step>) -> Result<Outcome> {
        let new = self.flow_paths(true);
        if new.is_empty() {
            println!("  {}: skipped, the issue adds no flow", step.name);
            self.note(step, "skipped")?;
            return Ok(Outcome::Pass);
        }
        if let Some(kept) = self.keep.take() {
            if let Some(outcome) = self.keep_flows(index, step, red, kept)? {
                return Ok(outcome);
            }
        } else if let Some(why) = self.flows_refused.take() {
            println!("  {}: could not keep the flows from the run before the retry: {why}. Writing them again", step.name);
        }
        let values = self.issue_values();
        let pairs: Vec<(&str, &str)> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let prompt = render(step.prompt.as_deref().unwrap_or(""), &pairs);

        let ask = Ask { name: &step.name, prompt: Prompt::Text(&prompt), schema: step.schema.as_deref(), resume: None };
        let (report, _, by) = match self.ask::<AcceptanceReport>(index, step, &ask, |_| "replied".to_string())? {
            Ok(found) => found,
            Err(error) => return Ok(Outcome::Stop(error)),
        };

        if let Some(problem) = self.history_changed("the acceptance writer")? {
            return self.gate("history", Some(problem));
        }
        let changed = git::changed_files(&self.worktree, &self.expected)?;
        let missing: Vec<&String> = new.iter().filter(|f| !changed.contains(f)).collect();
        let extra: Vec<&String> = changed.iter().filter(|f| !new.contains(f)).collect();
        if !missing.is_empty() || !extra.is_empty() {
            return self.gate(
                "acceptance-files",
                Some(format!("the acceptance writer must write exactly {new:?}. Not written: {missing:?}. Not asked for: {extra:?}")),
            );
        }
        self.gate("acceptance-files", None)?;

        let invalid: Vec<&String> = report.added_ids.iter().filter(|id| !flows::valid_id(id)).collect();
        if !invalid.is_empty() {
            return self.gate("flow-ids", Some(format!("added IDs break the naming rule in AGENTS.md: {invalid:?}")));
        }
        let mut ids = self.issue.marker.accessibility_ids.clone();
        for id in &report.added_ids {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        if let Some((gate, problem)) = self.flow_problems(&new, &ids)? {
            return self.gate(gate, Some(problem));
        }
        self.gate("flow-ids", None)?;

        let subject = format!("test(acceptance): flows for #{}", self.issue.number);
        let sha = git::commit_all(&self.worktree, &subject, &format!("Issue #{}", self.issue.number))?;
        println!("  committed {} \"{subject}\": {}", &sha[..sha.len().min(10)], new.join(", "));
        if !report.added_ids.is_empty() {
            println!("  the acceptance writer added IDs: {}", report.added_ids.join(", "));
            let body = format!(
                "The acceptance writer added accessibility IDs beyond the plan's list. Development must implement them too.\n\n{}",
                bullets(&report.added_ids, true)
            );
            // A rerun that adds the same IDs does not comment again.
            let comments = format!("repos/{}/issues/{}/comments", self.repo, self.issue.number);
            let said = gh::api_list(&comments)
                .map(|list| list.iter().any(|c| c.get("body").and_then(Value::as_str).map(str::trim) == Some(body.trim())))
                .unwrap_or(false);
            if !said {
                if let Err(e) = gh::api("POST", &comments, Some(&json!({ "body": body }))) {
                    eprintln!("warning: could not comment on the issue: {e}");
                }
            }
        }
        self.ids = ids;
        self.expected = sha.clone();
        self.save_flows(&sha);
        self.acceptance_family = Some(by.family.clone());
        self.acceptance = Some(Acceptance { vendor: by.provider, sha, report, contract: Some(contract_hash(&self.issue.marker)) });
        Ok(Outcome::Pass)
    }

    /// Points the issue's saved flows at `sha`, its newest acceptance commit,
    /// so a person's retry finds it after the branch is gone. A failure
    /// only means such a retry writes the flows again.
    fn save_flows(&self, sha: &str) {
        if let Err(e) = git::git(&self.repo_dir, &["update-ref", &flows_ref(self.issue.number), sha]) {
            eprintln!("warning: could not save the acceptance flows for a retry: {e:#}");
        }
    }

    /// Commits the flows an earlier attempt wrote, on this attempt's base, in
    /// place of a new call. The engine makes the commit, as for new flows.
    /// When the base moved, the red check runs on them first. None when they
    /// no longer apply: the worktree is then as it was, and the flows are
    /// written again.
    fn keep_flows(&mut self, index: usize, step: &Step, red: Option<&Step>, kept: KeptFlows) -> Result<Option<Outcome>> {
        let from = kept.source();
        let retried = kept.run.is_some();
        let before = self.expected.clone();
        let short = |sha: &str| sha[..sha.len().min(10)].to_string();
        // Written for another contract, as when the issue changed before an
        // interrupted run picked up.
        if kept.acceptance.contract.as_deref().is_some_and(|then| then != contract_hash(&self.issue.marker)) {
            return self.write_flows_again(step, &from, &before, "the issue changed since they were written");
        }
        // The developer must still come from another family than the writer.
        if let (Some(family), Some(dev)) = (kept.family.as_deref(), self.dev_step.as_ref()) {
            if !self.can_develop_apart(dev, &self.avoid_dev, family) {
                return self.write_flows_again(step, &from, &before, &format!("{family} wrote them, and nobody from another family may develop next"));
            }
        }
        if let Err(conflicts) = git::pick(&self.worktree, &kept.acceptance.sha)? {
            let why = if conflicts.is_empty() {
                format!("their commit {} could not be applied", short(&kept.acceptance.sha))
            } else {
                format!("applying them conflicts with {} in {}", self.base, conflicts.join(", "))
            };
            return self.write_flows_again(step, &from, &before, &why);
        }
        // The same gates new flows pass: exactly the issue's new flow files,
        // plain Maestro, and IDs that are listed or in the code.
        let new = self.flow_paths(true);
        let mut changed = git::changed_files(&self.worktree, &before)?;
        let mut wanted = new.clone();
        changed.sort();
        wanted.sort();
        if changed != wanted {
            return self.write_flows_again(step, &from, &before, &format!("they change {changed:?}, and the issue adds {wanted:?}"));
        }
        if let Some((_, problem)) = self.flow_problems(&new, &kept.ids)? {
            return self.write_flows_again(step, &from, &before, &problem);
        }
        let subject = format!("test(acceptance): flows for #{}", self.issue.number);
        let origin = match &kept.run {
            Some(run_id) => format!("run {run_id}"),
            None => from.clone(),
        };
        let body = format!("Issue #{}\n\nKept from {origin}, where they were {}.", self.issue.number, short(&kept.acceptance.sha));
        let sha = git::commit_all(&self.worktree, &subject, &body)?;
        println!("  committed {} \"{subject}\": {}", short(&sha), new.join(", "));
        self.expected = sha.clone();
        self.ids = kept.ids;
        self.acceptance_family = kept.family;
        self.acceptance = Some(Acceptance { sha: sha.clone(), ..kept.acceptance });
        // A retry's flows were checked against the issue as it is now.
        let contract = if retried { "contract unchanged, " } else { "" };
        match (red, kept.red) {
            (None, _) if retried => println!("  {}: kept the flows from {from} (contract unchanged)", step.name),
            (None, _) => println!("  {}: kept the flows from {from}", step.name),
            // They already failed on this exact app.
            (Some(_), Some((base, result))) if base == self.base_sha => {
                println!("  {}: kept the flows from {from} ({contract}base unchanged, red skipped)", step.name);
                self.red = Some(result);
                self.red_stands = Some(format!("the kept flows failed on this same base in {from}"));
            }
            // They must still fail on the new base. Run here, so that a
            // failure can still fall back to writing them again.
            (Some(red), earlier) => {
                let since = if earlier.is_some() { format!(" since {} moved", self.base) } else { String::new() };
                if retried {
                    println!("  {}: kept the flows from {from} ({contract}red again{since})", step.name);
                } else {
                    println!("  {}: kept the flows from {from}, red again{since}", step.name);
                }
                let outcome = self.check(index, red)?;
                if let Outcome::Rework(why) | Outcome::Stop(why) | Outcome::Again(why) = &outcome {
                    let why = format!("`{}` did not pass on them: {}", red.name, first_line(why));
                    return self.write_flows_again(step, &from, &before, &why);
                }
                self.red_stands = Some(format!("it already ran on the kept flows, at the {} step", step.name));
            }
        }
        self.save_flows(&sha);
        self.note(step, "reused")?;
        Ok(Some(Outcome::Pass))
    }

    /// Puts the worktree back to `before`, when kept flows no longer apply,
    /// and says why. None: the acceptance step writes the flows again.
    fn write_flows_again(&mut self, step: &Step, from: &str, before: &str, why: &str) -> Result<Option<Outcome>> {
        println!("  {}: could not keep the flows from {from}: {why}. Writing them again", step.name);
        git::git(&self.worktree, &["reset", "--quiet", "--hard", before])?;
        git::git(&self.worktree, &["clean", "--quiet", "-fd"])?;
        self.expected = before.to_string();
        self.ids = self.issue.marker.accessibility_ids.clone();
        self.acceptance_family = None;
        self.acceptance = None;
        self.red = None;
        self.red_stands = None;
        Ok(None)
    }

    /// The red step, when the acceptance step kept flows whose red check
    /// stands for this base.
    fn reuse_red(&mut self, step: &Step) -> Result<Outcome> {
        let why = self.red_stands.take().unwrap_or_default();
        println!("  {}: skipped, {why}", step.name);
        self.note(step, "reused")?;
        Ok(Outcome::Pass)
    }

    /// Whether the developer asked for a flow change in this attempt, and
    /// whether the acceptance writer accepted one.
    fn flow_requests(&self) -> (bool, bool) {
        flow_requests(self.ruling.as_ref(), self.dev.as_ref())
    }

    /// What the next attempt keeps of this one's flows, once a judgment
    /// asked for a new attempt. None when this attempt committed none.
    /// Otherwise the flows, or why they are written again. `next_dev` is the
    /// next attempt's developer step and `avoid` the families it rules out.
    fn flows_for_next(&self, attempt: u32, ending: &Ending, next_dev: &Step, avoid: &[String]) -> Option<std::result::Result<KeptFlows, String>> {
        let acceptance = self.acceptance.clone()?;
        if let Err(why) = flows_stand(ending) {
            return Some(Err(why));
        }
        // The next developer must still come from another family than the
        // writer, also when the vendors are swapped.
        if let Some(family) = &self.acceptance_family {
            if !self.can_develop_apart(next_dev, avoid, family) {
                return Some(Err(format!("{family} wrote them, and nobody from another family may develop next")));
            }
        }
        Some(Ok(KeptFlows {
            attempt,
            run: None,
            acceptance,
            family: self.acceptance_family.clone(),
            ids: self.ids.clone(),
            red: self.red.clone().map(|result| (self.base_sha.clone(), result)),
        }))
    }

    /// Whether someone qualified may develop who is from neither `family`
    /// nor a family in `avoid`. Quota is left out, since a wait fixes that.
    fn can_develop_apart(&self, dev: &Step, avoid: &[String], family: &str) -> bool {
        let Ok(order) = self.order(dev) else {
            return false;
        };
        let not: Vec<String> = avoid.iter().cloned().chain([family.to_string()]).collect();
        providers::choose(&order, &|c| self.qualified(c), &not, &|_| None).is_ok()
    }

    /// The developer's turn. With `feedback`, this is a fix round: the
    /// developer continues its session and is told what failed.
    fn develop(&mut self, index: usize, step: &Step, feedback: Option<&Feedback>) -> Result<Outcome> {
        let mut values = self.issue_values();
        values.push(("self_check", self.self_check_note()));
        // Older flows an accepted flow change request lets this round edit.
        let open = self.open_flow_edits();
        values.push(("flow_rule", flow_rule(&open)));
        // A flow change request turned down while the code went on. The
        // round after it says so once, so the developer doesn't ask again.
        let rejection = self.rejection.take();
        let first = step.prompt.as_deref().unwrap_or("");
        // The template, and what follows it unfilled in a fix round of a
        // module with no fix prompt.
        let (template, tail) = match feedback {
            None => (first, String::new()),
            Some(feedback) => {
                let state = match &self.head_sha {
                    Some(head) if *head == self.expected => format!("Your earlier work is committed as `{head}`. Build on it."),
                    Some(_) => "Your earlier work is committed, and the acceptance writer has since changed a flow at your request. Build on what is in the directory.".to_string(),
                    None => "Nothing of yours is committed yet. Your earlier changes are still in the directory, because a gate rejected them.".to_string(),
                };
                values.extend([
                    ("round", feedback.round.to_string()),
                    ("max_rounds", feedback.limit.to_string()),
                    ("failed_step", feedback.from.clone()),
                    ("state", state),
                    // Untrusted text, such as a log, goes last.
                    ("feedback", with_rejection(&feedback.reason, rejection.as_deref())),
                ]);
                match step.fix_prompt.as_deref() {
                    Some(template) => (template, String::new()),
                    None => (
                        first,
                        format!(
                            "\n\n# Your earlier work did not pass, at the `{}` step\n\n{}\n\nFix it and reply again with the JSON object.",
                            feedback.from,
                            with_rejection(&feedback.reason, rejection.as_deref())
                        ),
                    ),
                }
            }
        };
        let prompt = |plugins: &[agent::Plugin]| format!("{}{tail}", render_for(template, plugins, &values));
        let resume = if feedback.is_some() { self.dev_session.clone() } else { None };
        let ask = Ask { name: &step.name, prompt: Prompt::ForPlugins(&prompt), schema: step.schema.as_deref(), resume: resume.as_deref() };
        let (report, session, by) = match self.ask::<DevReport>(index, step, &ask, |_| "replied".to_string())? {
            Ok(found) => found,
            Err(error) => return Ok(Outcome::Stop(error)),
        };
        if session.is_some() {
            self.dev_session = session;
            self.dev_by = Some(by.limit_key());
            self.dev_plugins = by.runner.plugins.clone();
        }
        // Known from here on, whatever the gates below say: the reviewer
        // must be independent of whoever wrote this.
        self.dev_vendor = Some(by.provider.clone());
        self.dev_family = Some(by.family.clone());
        if self.first_subject.is_none() {
            self.first_subject = Some(report.commit_subject.clone());
        }
        // A gate the developer can fix sends it back with the reason, and
        // with the failure it was already working on, which still stands.
        let earlier = match feedback {
            Some(f) if f.from != step.name => format!("\n\nThe failure you were fixing still stands:\n\n{}", f.reason),
            _ => String::new(),
        };

        // Fixed gates. None of these can be turned off by a workflow file.
        if let Some(problem) = self.history_changed("the developer")? {
            return self.gate("history", Some(problem));
        }
        let changed = git::changed_files(&self.worktree, &self.expected)?;
        if changed.is_empty() {
            // A pass may change nothing and only say a flow is wrong. When
            // the acceptance writer can rule, the request goes to it next.
            if self.can_rule && report.flow_change_request.is_some() {
                self.gate("changes", None)?;
                println!("  {}: no file changed, the flow change request goes to the acceptance writer", step.name);
                self.dev_changed = false;
                self.dev = Some(report);
                return Ok(Outcome::Pass);
            }
            // Trying again would get the same answer, so a person decides.
            return self.gate("changes", Some(format!("the developer changed no files. Its notes: {}", report.notes)));
        }
        let flows = locked_flows(&changed, &open, &|f| self.worktree.join(f).is_file());
        if !flows.is_empty() {
            let leave = if open.is_empty() {
                String::new()
            } else {
                format!(" In this round you may edit {}, as the acceptance writer accepted, but delete no flow.", older_named(&open))
            };
            return self.rework(
                "locked-flows",
                format!("acceptance flows are locked, but your change touches {flows:?}.{leave} Undo that, and use flow_change_request if a flow is wrong.{earlier}"),
            );
        }
        self.gate("locked-flows", None)?;
        let outside: Vec<String> = outside_scope(&changed, &self.issue.marker.scope).into_iter().filter(|f| !open.contains(f)).collect();
        if !outside.is_empty() {
            return self.rework(
                "scope",
                format!("you changed files outside the issue's scope: {}. Undo those changes.{earlier}", outside.join(", ")),
            );
        }
        self.gate("scope", None)?;
        // The older flows this round edited, held to what the writer's own
        // changes are held to.
        let edited: Vec<String> = changed.iter().filter(|f| open.contains(f)).cloned().collect();
        if edited.is_empty() {
            println!("  scope gate: {} file(s), all inside scope", changed.len());
        } else {
            println!("  scope gate: {} file(s), all inside scope but the older flows the acceptance writer let it edit: {}", changed.len(), edited.join(", "));
            if let Some((gate, problem)) = self.flow_problems(&edited, &[])? {
                return self.rework(gate, format!("{problem}{earlier}"));
            }
            self.gate("flow-ids", None)?;
        }
        // Flows also use IDs that earlier issues made, on screens outside this
        // issue's scope, such as a tab bar. So an ID counts wherever the
        // app's code has it, as the acceptance step counts it. The flows
        // check that it is on the right element.
        let mut absent: Vec<&String> = Vec::new();
        for id in &self.ids {
            if !git::in_code(&self.worktree, &format!("\"{id}\""), &[])? {
                absent.push(id);
            }
        }
        if !absent.is_empty() {
            return self.rework(
                "ids-implemented",
                format!("these accessibility IDs are not string literals anywhere in the app's code: {absent:?}. Flows find elements by exactly these IDs.{earlier}"),
            );
        }
        self.gate("ids-implemented", None)?;

        // The developer's first commit holds the whole change, so it carries
        // the subject of the first attempt, whichever round it lands in.
        let first_commit = self.dev_subject.is_none();
        let proposed = if first_commit { self.first_subject.clone().unwrap_or_default() } else { report.commit_subject.clone() };
        let subject = commit_subject(&proposed, self.issue);
        let body = format!("Issue #{}", self.issue.number);
        let head = git::commit_all(&self.worktree, &subject, &body)?;
        println!("  committed {} \"{subject}\"", &head[..head.len().min(10)]);
        self.store.set_head(&self.repo, self.issue.number, &head)?;
        self.expected = head.clone();
        self.head_sha = Some(head.clone());
        if first_commit {
            self.dev_subject = Some(subject.clone());
        }
        // The permission to edit older flows ends with this commit. What it
        // changed is kept for the reviewer and the pull request.
        if !open.is_empty() {
            self.flow_edit = self.flow_edit.take().filter(|_| !edited.is_empty()).map(|edit| FlowEdit { files: edited, commit: Some(head.clone()), ..edit });
        }
        if let Some(feedback) = feedback {
            self.fixes.push(Fix { round: self.round, from: feedback.from.clone(), why: first_line(&feedback.reason), commit: head, subject });
        }
        self.dev_changed = true;
        self.dev = Some(report);
        Ok(Outcome::Pass)
    }

    fn dev_report(&self) -> Result<String> {
        let dev = self.dev.as_ref().ok_or_else(|| anyhow!("the developer's report is missing"))?;
        Ok(format!(
            "{}\n\nFiles it lists: {}\n\nIts own verify run: {}\n\nNotes: {}",
            dev.summary,
            dev.files_changed.join(", "),
            dev.verify_ran,
            if dev.notes.trim().is_empty() { "none" } else { dev.notes.trim() }
        ))
    }

    /// The developer may not edit a flow. When it says one is wrong, the
    /// acceptance writer rules. `step` is the acceptance step.
    fn rule(&mut self, index: usize, step: &Step, request: &str) -> Result<Outcome> {
        let name = "flow-ruling";
        // A pass that only asked has no commit of its own yet.
        let head = self.head_sha.clone().unwrap_or_else(|| self.expected.clone());
        let mut values = self.issue_values();
        values.extend([("head_sha", head), ("dev_report", self.dev_report()?), ("request", request.trim().to_string())]);
        let pairs: Vec<(&str, &str)> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let prompt = render(step.ruling_prompt.as_deref().unwrap_or(""), &pairs);

        let ask = Ask { name, prompt: Prompt::Text(&prompt), schema: step.ruling_schema.as_deref(), resume: None };
        let (ruling, _, _) = match self.ask::<Ruling>(index, step, &ask, |r| r.decision.clone())? {
            Ok(found) => found,
            Err(error) => return Ok(Outcome::Stop(error)),
        };
        println!("  {name}: {} ({})", ruling.decision, ruling.reason.trim());
        if let Some(problem) = self.history_changed("the acceptance writer")? {
            return self.gate("history", Some(problem));
        }
        match ruling.decision.as_str() {
            "reject" => {
                let problem = self.same_commit("the acceptance writer")?;
                let reason = ruling.reason.trim().to_string();
                self.ruling = Some((ruling, None));
                if let Some(problem) = problem {
                    return Ok(Outcome::Stop(problem));
                }
                let told = format!(
                    "The acceptance writer rejected your flow change request, so the code must change to meet the flow as it is. Its reason: {reason}"
                );
                if self.dev_changed {
                    // The same pass changed code. A rejection says the flow
                    // stands, not that the code is wrong, so the code goes on
                    // to be checked against the flow as it is.
                    println!("  {name}: the developer's code goes on to be checked against the flow as it is");
                    self.rejection = Some(told);
                    return Ok(Outcome::Pass);
                }
                Ok(Outcome::Rework(told))
            }
            "accept" => {
                let allowed: Vec<String> = self.flow_paths(true).into_iter().chain(self.flow_paths(false)).collect();
                // A flow already on the base branch that is not the issue's
                // own is the developer's to change, in its next round. The
                // writer changes only the issue's flows, if any.
                let older = self.older_flows(request, &allowed);
                let changed = git::changed_files(&self.worktree, &self.expected)?;
                let extra: Vec<&String> = changed.iter().filter(|f| !allowed.contains(f)).collect();
                if (changed.is_empty() && older.is_empty()) || !extra.is_empty() {
                    let older_note = if older.is_empty() { String::new() } else { format!(" The developer changes {}.", code_list(&older)) };
                    return self.gate(
                        "ruling-files",
                        Some(format!("an accepted flow change must edit the issue's flows and nothing else.{older_note} Changed: {changed:?}")),
                    );
                }
                self.gate("ruling-files", None)?;
                let mut sha = None;
                if !changed.is_empty() {
                    // Development is finished, so a changed flow may only use
                    // IDs that are in the code.
                    let present: Vec<String> = changed.iter().filter(|f| self.worktree.join(f).exists()).cloned().collect();
                    if let Some((gate, problem)) = self.flow_problems(&present, &[])? {
                        return self.gate(gate, Some(problem));
                    }
                    self.gate("flow-ids", None)?;
                    let subject = format!("test(acceptance): accept flow change for #{}", self.issue.number);
                    let commit = git::commit_all(&self.worktree, &subject, ruling.reason.trim())?;
                    println!("  committed {} \"{subject}\": {}", &commit[..commit.len().min(10)], changed.join(", "));
                    self.store.set_head(&self.repo, self.issue.number, &commit)?;
                    self.expected = commit.clone();
                    self.head_sha = Some(commit.clone());
                    sha = Some(commit);
                }
                let reason = ruling.reason.trim().to_string();
                self.ruling = Some((ruling, sha));
                if older.is_empty() {
                    return Ok(Outcome::Pass);
                }
                // Each round runs them until a full run passes, as it runs
                // the flows a full run failed.
                for path in &older {
                    if !self.carried.contains(path) {
                        self.carried.push(path.clone());
                    }
                }
                println!("  {name}: the developer may edit {} in its next round", older.join(", "));
                let told = older_flows_told(&older, &reason);
                self.flow_edit = Some(FlowEdit { files: older, reason, commit: None });
                Ok(Outcome::Rework(told))
            }
            other => Ok(Outcome::Stop(format!("the acceptance writer returned an unknown decision '{other}'"))),
        }
    }

    /// Only the engine commits. Names both commits when an agent moved HEAD.
    fn history_changed(&self, who: &str) -> Result<Option<String>> {
        let head = git::head(&self.worktree)?;
        if head == self.expected {
            return Ok(None);
        }
        let short = |sha: &str| sha[..sha.len().min(10)].to_string();
        Ok(Some(format!(
            "{who} changed git history: HEAD is {}, and the engine expected {}. Only the engine commits",
            short(&head),
            short(&self.expected)
        )))
    }

    /// Every step must leave the branch at the engine's latest commit, with
    /// nothing changed in the worktree.
    fn same_commit(&self, who: &str) -> Result<Option<String>> {
        let expected = &self.expected;
        if git::head(&self.worktree)? != *expected {
            return Ok(Some(format!("{who} moved the branch away from {expected}")));
        }
        let dirty = git::dirty(&self.worktree)?;
        if !dirty.is_empty() {
            return Ok(Some(format!("{who} left the worktree changed:\n{dirty}")));
        }
        Ok(None)
    }

    fn check(&mut self, index: usize, step: &Step) -> Result<Outcome> {
        let template = step.def.run.clone().unwrap_or_default();
        // A check on the new flows: they must fail before development.
        let red = template.contains("{{new_flows}}");
        let new = self.flow_paths(true);
        if red && new.is_empty() {
            println!("  {}: skipped, the issue adds no flow", step.name);
            self.note(step, "skipped")?;
            return Ok(Outcome::Pass);
        }
        // Flow names were checked to be plain file names before the run
        // began, and carried flows when they were read.
        let quoted = |paths: &[String]| paths.iter().map(|f| format!("'{f}'")).collect::<Vec<_>>().join(" ");
        let command = template.replace("{{new_flows}}", &quoted(&new)).replace("{{issue_flows}}", &quoted(&self.issue_flows()));
        let judges_code = step.def.judges_code();
        // A check of the code that names no flows runs the whole suite.
        let full = step.def.runs_every_flow();
        // The full run of a scoped workflow that merges on GitHub takes the
        // project's merge lock first and holds it through the merge, so the
        // whole suite runs once, on the base branch as it is at the merge.
        // Taken before any simulator, so waiting for it never holds one.
        if self.in_merge_queue(step) && self.merge_turn.is_none() {
            let name = format!("merge-{}", util::repo_dir_name(&self.repo));
            let turn = lock::acquire(&self.home, &name, &|| {
                println!("  {}: waiting in the merge queue for {}", step.name, self.repo);
                let _ = self.store.set_stage(&self.repo, self.issue.number, &step.name, "waiting", Some("its turn in the merge queue: another issue of this project is merging"));
            })?;
            self.merge_turn = Some(turn);
            println!("  {}: in the merge queue for {}", step.name, self.repo);
            match self.take_in_base(index, &step.name)? {
                BaseMerge::Unmoved => {}
                BaseMerge::Conflict(outcome) => return Ok(outcome),
                // A clean merge can still change the issue's own change, when
                // the base branch changed lines next to it. The reviewer's
                // approval then doesn't cover it, so the run goes back for a
                // round and a review, and lets the queue go meanwhile.
                BaseMerge::Merged(why) => {
                    if self.approved_patch.as_deref() != Some(self.own_patch()?.as_str()) {
                        self.merge_turn = None;
                        return Ok(Outcome::Again(format!("{why}, and that changed this issue's own change, so it is checked and reviewed again")));
                    }
                }
            }
        }
        // Shared resources the module names, such as the simulator. Each is a
        // pool on this machine, and the step takes one slot of it. Taken in
        // one order everywhere, and held until the command has finished. The
        // command is told which slot it has, so it uses that simulator.
        let mut wanted = step.def.locks.clone();
        wanted.sort();
        wanted.dedup();
        // How many simulators it may hold. The red check holds more than one
        // only when the worktree's verify.sh says its red mode splits the
        // flows, and no more than it has new flows. A simulator verify.sh
        // leaves alone, or one with no flow to run, would only keep another
        // issue's check waiting.
        let simulators = step.def.simulators.unwrap_or(1) as usize;
        let simulators = if !red {
            simulators
        } else if splits_red(&self.worktree) {
            simulators.min(new.len())
        } else {
            if simulators > 1 && new.len() > 1 && self.config.pool("simulator") > 1 {
                println!("  {}: takes one simulator, since verify.sh has no `{RED_SHARDS}` line", step.name);
            }
            1
        };
        let mut held = Vec::new();
        let mut env: Vec<(String, String)> = self.device_env();
        // Where its flows run, for what is kept of those that fail.
        let mut simulators_held: Vec<u32> = Vec::new();
        for name in &wanted {
            let size = self.config.pool(name);
            let who = self.holding(&step.name);
            let (slot_held, slot) = lock::acquire_slot(&self.home, name, size, Some(&who), &|| {
                println!("  {}: waiting for a free {name}, all {size} in use", step.name);
                let _ = self.store.set_stage(&self.repo, self.issue.number, &step.name, "waiting", Some(&format!("a free {name}: all {size} are in use by other issues")));
            })?;
            held.push(slot_held);
            let mut slots = vec![slot];
            if name == "simulator" {
                // A check that can use several simulators also takes the
                // ones that are free now, without waiting for more. They are
                // all this Mac's own: only the full run's flows runner
                // borrows a lent Mac.
                while slots.len() < simulators {
                    let Some((extra, slot)) = lock::try_slot(&self.home, name, size, Some(&who), &slots)? else { break };
                    held.push(extra);
                    slots.push(slot);
                }
                simulators_held = slots.clone();
            }
            if slots.len() > 1 {
                let list = slots.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
                println!("  {}: has {name}s {list} of {size}", step.name);
            } else if size > 1 {
                println!("  {}: has {name} {slot} of {size}", step.name);
            }
            env.extend(slot_env(name, &slots));
        }
        if !wanted.is_empty() {
            self.store.set_stage(&self.repo, self.issue.number, &step.name, "running", None)?;
        }
        // A round's second try of its failed flows reads them from the report too.
        let tries_again = !red && step.def.tries_failed_flows_again();
        if full || tries_again {
            // The flows a failed full run carries are read from the report it
            // leaves. An older verify.sh clears the report only once the flows
            // start, so a build failure would leave an earlier check's behind.
            let report = self.worktree.join(flows::REPORT);
            if let Err(e) = std::fs::remove_file(&report) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(e).with_context(|| format!("removing {}", report.display()));
                }
            }
        }
        let stem = format!("{:02}-{}{}", index + 1, step.name, self.round_tag());
        let stdout = self.run_dir.join(format!("{stem}.stdout.log"));
        let stderr = self.run_dir.join(format!("{stem}.stderr.log"));
        // The full run of a scoped workflow hands its flows to `factory flows
        // run` when verify.sh asks, which splits them across the simulators
        // by past times. The runner's summary lines come back through a file.
        let summary = self.run_dir.join(format!("{stem}.flows.log"));
        if full && self.verify_plan == VerifyPlan::IssueFlowsThenAll {
            let runner = self.run_dir.join(format!("{stem}.flows-runner"));
            let exe = std::env::current_exe().context("finding this program, for the flows runner")?;
            // It keeps what Maestro left for each flow that failed, in the run's folder.
            let keep = self.run_dir.join(failed_flows::FOLDER).join(&stem);
            let script = format!(
                "#!/bin/sh\nexec {} flows run --repo {} --issue {} --step {} --summary {} --keep-failed {} \"$@\"\n",
                util::sh_quote(&exe.display().to_string()),
                util::sh_quote(&self.repo),
                self.issue.number,
                util::sh_quote(&step.name),
                util::sh_quote(&summary.display().to_string()),
                util::sh_quote(&keep.display().to_string()),
            );
            std::fs::write(&runner, script).with_context(|| format!("writing {}", runner.display()))?;
            std::fs::set_permissions(&runner, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
            env.push(("FACTORY_FLOWS_RUNNER".into(), runner.display().to_string()));
        }
        println!("  {}: running {command}", step.name);
        let timeout = Duration::from_secs(step.def.timeout_minutes.unwrap_or(20) * 60);
        let worktree = self.worktree.clone();
        let run = |command: &str, stdout: &Path, stderr: &Path| {
            proc::run(&proc::Spec {
                program: "/bin/sh",
                args: vec!["-c".into(), command.to_string()],
                cwd: &worktree,
                stdin: None,
                stdout,
                stderr,
                timeout,
                env: env.clone(),
                // Only `device_env` sets the simulator, so a device without
                // simulators runs with none. Only the full run gets a flows
                // runner, so no other check, such as red, can hand its flows
                // to a lent Mac, whatever this process was started with.
                unset: vec!["FACTORY_SIMULATOR".to_string(), "FACTORY_FLOWS_RUNNER".to_string()],
            })
        };
        // What Maestro left for a failed flow is kept in the run's folder,
        // since the worktree goes once the issue merges. A red check's new
        // flows fail on purpose, so nothing of theirs is kept.
        let place = match simulators_held.as_slice() {
            [slot] => format!("sim-{slot}"),
            _ => "here".to_string(),
        };
        let since = SystemTime::now() - Duration::from_secs(1);
        let said_before = std::fs::metadata(&summary).map_or(0, |meta| meta.len());
        let mut outcome = run(&command, &stdout, &stderr)?;
        // The runner's lines, and the flows it found flaky. A check the
        // runner ran its flows for, which then wrote its lines, has its
        // failed flows kept by the runner.
        let mut flaky: Vec<String> = Vec::new();
        let by_runner = std::fs::metadata(&summary).map_or(0, |meta| meta.len()) > said_before;
        if let Ok(lines) = std::fs::read_to_string(&summary) {
            for line in lines.lines() {
                println!("  {line}");
                if line.ends_with(shards::FLAKY) {
                    flaky.push(line.to_string());
                }
            }
        }
        if !red && !by_runner {
            self.keep_failed_flows(&stem, &step.name, since, &place, &summary);
        }
        let files = [None, None, Some(stdout.as_path()), Some(stderr.as_path())];
        self.record(step, &step.name, 1, if outcome.ok() { "pass" } else { "fail" }, Evidence { outcome: Some(&outcome), files, session: None, by: None })?;
        let mut took = outcome.duration;
        let (mut stdout, mut stderr) = (stdout, stderr);

        // A round whose flows failed runs just those once more, on the
        // simulator it still holds, before the failure counts. A failure
        // that leaves no report, as a failed build does, names no flow.
        let mut tried: Vec<String> = Vec::new();
        let failed = if tries_again && !outcome.ok() && !outcome.timed_out && outcome.exit_code != Some(COULD_NOT_RUN) { self.flows_to_try_again() } else { Vec::new() };
        if !failed.is_empty() {
            let again = template.replace("{{issue_flows}}", &quoted(&failed));
            let they = if failed.len() == 1 { "1 flow failed, so it runs" } else { "flows failed, so they run" };
            println!("  {}: {they} once more: {again}", step.name);
            let (again_out, again_err) = (self.run_dir.join(format!("{stem}-again.stdout.log")), self.run_dir.join(format!("{stem}-again.stderr.log")));
            // What the second try says is read from its own report only.
            let _ = std::fs::remove_file(self.worktree.join(flows::REPORT));
            let since = SystemTime::now() - Duration::from_secs(1);
            outcome = run(&again, &again_out, &again_err)?;
            self.keep_failed_flows(&format!("{stem}-again"), &step.name, since, &place, &summary);
            took += outcome.duration;
            let files = [None, None, Some(again_out.as_path()), Some(again_err.as_path())];
            self.record(step, &step.name, 2, if outcome.ok() { "pass" } else { "fail" }, Evidence { outcome: Some(&outcome), files, session: None, by: None })?;
            let (still, ran, _) = if outcome.ok() { (Vec::new(), failed.clone(), Vec::new()) } else { self.report_flows() };
            for flow in &failed {
                let passed = if still.contains(flow) { Some(false) } else if ran.contains(flow) { Some(true) } else { None };
                let line = shards::again_line(&step.name, flow, passed);
                println!("  {line}");
                if passed == Some(true) {
                    flaky.push(line.clone());
                }
                tried.push(line);
            }
            (stdout, stderr) = (again_out, again_err);
        }
        drop(held);
        // The judgment and the pull request see each flaky flow, by pass.
        for line in &flaky {
            let noted = format!("pass {}: {line}", self.round + 1);
            if !self.flaky.contains(&noted) {
                self.flaky.push(noted);
            }
        }
        let passed = outcome.ok();

        if !passed {
            let why = match outcome.exit_code {
                _ if outcome.timed_out => "timed out".to_string(),
                Some(code) => format!("exit code {code}"),
                None => "killed by a signal".to_string(),
            };
            let could_not_run = !outcome.timed_out && outcome.exit_code == Some(COULD_NOT_RUN);
            let state = if could_not_run { "couldn't run" } else { "failed" };
            if judges_code {
                self.verify = Some(format!("{state} ({why})"));
                self.verified = None;
            }
            println!("  {}: {state}, {why}", step.name);
            let logs = format!("Full logs: {} and {}", stdout.display(), stderr.display());
            if outcome.timed_out {
                // A hang is rarely something a code change fixes.
                return Ok(Outcome::Stop(format!("`{command}` timed out. {logs}")));
            }
            if could_not_run {
                // The check says it couldn't run, so a code change can't fix it.
                return Ok(Outcome::Stop(format!("`{command}` couldn't run: {}. {logs}", last_line(&[&stdout, &stderr]))));
            }
            let mut shown = tail(&stdout);
            let errors = tail(&stderr);
            if !errors.is_empty() {
                shown.push_str("\n\n--- stderr ---\n");
                shown.push_str(&errors);
            }
            // A workflow whose rounds run every flow has no round for a
            // failed flow to join.
            let carried = if full && self.scoped_rounds { self.carry_failed_flows() } else { String::new() };
            let again = if tried.is_empty() {
                String::new()
            } else {
                format!("\n\nThe flows that failed ran once more, and the output below is from that second try:\n\n{}", bullets(&tried, false))
            };
            return Ok(Outcome::Rework(format!(
                "`{command}` failed: {why}, on commit `{}`.{again}\n\nThe end of its output:\n\n```\n{shown}\n```\n\nIf flows ran, Maestro's report and its screenshots of each failure are under `build/verify/` in your directory.{carried}\n\n{logs}",
                self.expected
            )));
        }
        if let Some(problem) = self.same_commit(&command)? {
            return Ok(Outcome::Stop(problem));
        }
        let mut result = format!("passed (exit 0, {})", seconds(took));
        if !flaky.is_empty() {
            result.push_str(&format!(". {}", flaky.join(". ")));
        }
        if red {
            self.red = Some(result.clone());
        }
        if judges_code {
            self.verify = Some(result);
            self.verified = Some(self.expected.clone());
        }
        if full {
            self.carried.clear();
        }
        println!("  {}: passed in {}", step.name, seconds(took));
        Ok(Outcome::Pass)
    }

    /// Keeps what Maestro left for each flow the report says failed, from a
    /// check that ran its flows without the flows runner, in the run's
    /// `failed-flows/<batch>`. Only a report and Maestro output written
    /// since the check began count. The line that says where goes in the
    /// run's log and in the step's flows summary log. Nothing about it
    /// fails the check.
    fn keep_failed_flows(&self, batch: &str, label: &str, since: SystemTime, place: &str, summary: &Path) {
        let report = self.worktree.join(flows::REPORT);
        let fresh = std::fs::metadata(&report).and_then(|meta| meta.modified()).is_ok_and(|at| at >= since);
        let failed = if fresh { flows::failed_in_report(&std::fs::read_to_string(&report).unwrap_or_default()) } else { Vec::new() };
        if failed.is_empty() {
            return;
        }
        let wanted: Vec<failed_flows::Wanted> = failed_flows::stamps(&self.worktree.join(failed_flows::DEBUG), Some(since))
            .into_iter()
            .map(|(below, stamp)| failed_flows::Wanted { place: if below.is_empty() { place.to_string() } else { below }, stamp, flows: failed.clone() })
            .collect();
        let base = self.run_dir.join(failed_flows::FOLDER).join(batch);
        let line = match failed_flows::keep(&base, label, &wanted, failed_flows::MOST) {
            Ok(Some(line)) => line,
            Ok(None) => format!("{label}: Maestro left no output under {} for the failed flows, so none was kept", failed_flows::DEBUG),
            Err(e) => format!("{label}: could not keep Maestro's output of the failed flows: {e:#}"),
        };
        println!("  {line}");
        let written = std::fs::OpenOptions::new().create(true).append(true).open(summary).and_then(|mut file| std::io::Write::write_all(&mut file, format!("{line}\n").as_bytes()));
        if let Err(e) = written {
            eprintln!("warning: could not write {}: {e}", summary.display());
        }
    }

    /// The report `verify.sh` left, read for the flows of the device's
    /// folder: the paths of those that failed, the paths of every one it has
    /// a result for, and the failed names that match no flow file there. No
    /// report gives three empty lists.
    fn report_flows(&self) -> (Vec<String>, Vec<String>, Vec<String>) {
        let report = std::fs::read_to_string(self.worktree.join(flows::REPORT)).unwrap_or_default();
        let (failed, unmatched) = flows::files_named(&self.worktree, &self.device.folder, &flows::failed_in_report(&report));
        let names: Vec<String> = shards::cases(&report).into_iter().map(|case| case.name).collect();
        let (ran, _) = flows::files_named(&self.worktree, &self.device.folder, &names);
        (failed, ran, unmatched)
    }

    /// The flows a failed round runs once more: each flow its report says
    /// failed, when every one is a flow the base branch has. None when a
    /// failed name matches no flow file, since only files can be run alone,
    /// or when one of the issue's new flows failed. Either way the round's
    /// failure stands as it is.
    fn flows_to_try_again(&self) -> Vec<String> {
        let (failed, _, unmatched) = self.report_flows();
        if unmatched.is_empty() {
            worth_rerunning(failed, &self.flow_paths(true))
        } else {
            Vec::new()
        }
    }

    /// What every check is told about the issue's device, whatever it locks.
    fn device_env(&self) -> Vec<(String, String)> {
        let mut env = vec![
            ("FACTORY_DEVICE".to_string(), self.device.name.clone()),
            ("FACTORY_ACCEPTANCE".to_string(), self.device.acceptance.as_str().to_string()),
            ("FACTORY_DEVICES".to_string(), self.devices.join(",")),
            ("FACTORY_ACCEPTANCE_DIR".to_string(), self.device.folder.clone()),
        ];
        if let Some(simulator) = self.device.simulator {
            env.push(("FACTORY_SIMULATOR".to_string(), simulator.as_str().to_string()));
        }
        env
    }

    /// After a failed full run, the flows its report names join every later
    /// round until a full run passes. No report, as when the build failed,
    /// names none. Only flows in the device's folder count. Returns what the
    /// developer is told about them.
    fn carry_failed_flows(&mut self) -> String {
        let report = std::fs::read_to_string(self.worktree.join(flows::REPORT)).unwrap_or_default();
        let (paths, unmatched) = flows::files_named(&self.worktree, &self.device.folder, &flows::failed_in_report(&report));
        for path in &paths {
            if !self.carried.contains(path) {
                self.carried.push(path.clone());
            }
        }
        let mut told = String::new();
        if !paths.is_empty() {
            let list = paths.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ");
            told.push_str(&format!("\n\nThese flows failed and now run in every round until a full run passes: {list}."));
        }
        if !unmatched.is_empty() {
            told.push_str(&format!("\n\nMaestro also reported: {}.", unmatched.join(", ")));
        }
        told
    }

    /// What the reviewer is told about the acceptance flows.
    fn acceptance_note(&self) -> String {
        let older = self.older_flows_note();
        let Some(acceptance) = &self.acceptance else {
            return format!("No acceptance flows were written in this run.{older}");
        };
        let mut out = format!(
            "Written before development by {} and committed as `{}`: {}. The developer may not edit them.",
            acceptance.vendor,
            acceptance.sha,
            self.flow_paths(true).join(", ")
        );
        match &self.red {
            Some(result) => out.push_str(&format!(" Before development, the check that they fail on the old app {result}.")),
            None => out.push_str(" They were not run against the old app."),
        }
        if let Some((ruling, Some(sha))) = &self.ruling {
            out.push_str(&format!(
                " After development the writer accepted a flow change request and changed the flows in `{sha}`: {}",
                ruling.reason.trim()
            ));
        }
        out.push_str(&older);
        out
    }

    /// What the reviewer is told about older flows the developer changed, as
    /// an accepted flow change request let it. Empty when it changed none.
    fn older_flows_note(&self) -> String {
        let Some((edit, sha)) = self.flow_edit.as_ref().and_then(|edit| edit.commit.as_ref().map(|sha| (edit, sha))) else {
            return String::new();
        };
        format!(
            " The acceptance writer accepted the developer's request to change {}, already on `{}` and not this issue's own. The developer made the change in `{sha}`. The writer's reason: {} Check that the change keeps every assertion.",
            older_named(&edit.files),
            self.base,
            edit.reason
        )
    }

    fn review(&mut self, index: usize, step: &Step) -> Result<Outcome> {
        let head = self.head_sha.clone().ok_or_else(|| anyhow!("review needs a commit"))?;
        // The branch's own changes. After the base branch was merged in, that
        // is no longer everything since the commit the branch started from.
        let from = git::git(&self.worktree, &["merge-base", &self.base_ref, &head]).unwrap_or_else(|_| self.base_sha.clone());
        let mut diff = git::diff(&self.worktree, &from, &head)?;
        // The reviewer judges only this issue's own change. A clean merge of
        // the base branch leaves that change as it was, so a change the
        // reviewer already approved isn't reviewed again.
        let patch = git::patch_id(&self.worktree, &diff)?;
        // A change the judgment shipped with follow-ups counts as approved.
        let approved = self.review.as_ref().is_some_and(|(_, v)| v.verdict == "approve");
        let shipped = self.review.as_ref().is_some_and(|(_, v)| self.shipped_on(&v.head_sha));
        if (approved || shipped) && !patch.is_empty() && self.approved_patch.as_deref() == Some(patch.as_str()) {
            let sha = self.review.as_ref().map(|(_, v)| v.head_sha.trim().to_string()).unwrap_or_default();
            let how = if approved { "approved" } else { "shipped with follow-ups" };
            println!("  {}: skipped, this issue's own change is unchanged since `{}` was {how}", step.name, &sha[..sha.len().min(10)]);
            self.note(step, "skipped")?;
            return Ok(Outcome::Pass);
        }
        if diff.len() > MAX_DIFF_CHARS {
            let cut = (0..=MAX_DIFF_CHARS).rev().find(|&i| diff.is_char_boundary(i)).unwrap_or(0);
            diff.truncate(cut);
            diff.push_str("\n[diff cut here: read the files for the rest]");
        }
        let dev_report = self.dev_report()?;
        let verify = self.verify.clone().unwrap_or_else(|| "not run".to_string());
        let mut values = self.issue_values();
        values.extend([
            ("head_sha", head.clone()),
            ("base_sha", from.clone()),
            ("base", self.base.clone()),
            ("verify_result", verify),
            ("acceptance", self.acceptance_note()),
            (
                "previous_review",
                match &self.earlier_review {
                    Some(earlier) => format!(
                        "An earlier commit, `{}`, was reviewed and these changes were asked for. The developer has worked on them since. Check each one, and don't ask for something new that the earlier review could have raised unless it is a bug or an unmet criterion.\n\n{}",
                        earlier.head_sha.trim(),
                        bullets(&earlier.of(ItemKind::Change), false)
                    ),
                    None => "None. This is the first review.".to_string(),
                },
            ),
            ("dev_report", dev_report),
            ("diff", diff),
        ]);
        let pairs: Vec<(&str, &str)> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let prompt = render(step.prompt.as_deref().unwrap_or(""), &pairs);

        let ask = Ask { name: &step.name, prompt: Prompt::Text(&prompt), schema: step.schema.as_deref(), resume: None };
        let (verdict, _, by) = match self.ask::<Verdict>(index, step, &ask, |v| v.verdict.clone())? {
            Ok(found) => found,
            Err(error) => return Ok(Outcome::Stop(error)),
        };
        if let Some(problem) = self.same_commit("the reviewer")? {
            return Ok(Outcome::Stop(problem));
        }
        // One SHA for every signal: a verdict on another commit is worthless.
        let reviewed = verdict.head_sha.trim();
        if reviewed.len() < 7 || !head.starts_with(reviewed) {
            return Ok(Outcome::Stop(format!("the reviewer judged commit '{reviewed}', not {head}")));
        }
        let vendor = by.provider;
        println!("  {}: {} by {vendor}", step.name, verdict.verdict);
        let mut verdict = verdict;
        // A follow-up counts only when the code agrees with the reviewer:
        // every file it names is outside the scope, untouched by this change
        // and on the base branch already. Any other is a change request.
        let changed: Vec<String> = git::git(&self.worktree, &["diff", "--name-only", "--no-renames", &from, &head])?
            .lines()
            .map(str::to_string)
            .filter(|line| !line.is_empty())
            .collect();
        let on_base = |path: &str| git::git(&self.worktree, &["cat-file", "-t", &format!("{from}:{path}")]).is_ok_and(|kind| kind == "blob");
        let mut held: Vec<follow_ups::FollowUp> = Vec::new();
        let mut sent_back: Vec<String> = Vec::new();
        for found in &verdict.follow_ups {
            match follow_ups::problem(found, &self.issue.marker.scope, &changed, &on_base) {
                None => held.push(found.clone()),
                Some(why) => {
                    println!("  {}: follow-up \"{}\" goes back as a change request: {why}", step.name, found.title());
                    sent_back.push(follow_ups::request(found, &why));
                }
            }
        }
        for found in &held {
            self.file_follow_up(&step.name, found);
        }
        // Each item counts as its mark says where the engine can check the
        // mark: a change needs a tie, and a person check may not ask for code.
        let (mut changes, mut others) = (0, 0);
        for (i, item) in verdict.items.iter().enumerate() {
            let (kind, why) = item.sort(&verdict.verdict);
            if let Some(why) = why {
                println!("  {}: item {} \"{}\": {why}", step.name, i + 1, first_line(item.text()));
            }
            match kind {
                ItemKind::Change => changes += 1,
                _ => others += 1,
            }
        }
        let known = matches!(verdict.verdict.as_str(), "approve" | "changes");
        if review_items::approves(&verdict.verdict, changes, others, &verdict.criteria, held.len(), sent_back.len()) {
            if verdict.verdict != "approve" {
                println!("  {}: counts as approved, nothing it lists blocks: only follow-ups, person checks and suggestions", step.name);
                verdict.verdict = "approve".to_string();
            }
        } else if known {
            verdict.verdict = "changes".to_string();
            verdict.items.extend(sent_back.into_iter().map(review_items::Item::Text));
        }
        self.approved_patch = if verdict.verdict == "approve" { Some(patch) } else { None };
        let result = match verdict.verdict.as_str() {
            "approve" => Outcome::Pass,
            "changes" => {
                let items: Vec<String> = verdict.of(ItemKind::Change).iter().enumerate().map(|(i, item)| format!("R{}: {}", i + 1, item)).collect();
                self.earlier_review = Some(verdict.clone());
                Outcome::Rework(format!(
                    "The reviewer ({vendor}) asked for changes on commit `{head}`.\n\n{}\n\nFix each of these:\n\n{}{}",
                    verdict.summary.trim(),
                    bullets(&items, false),
                    self.leave_alone(&held)
                ))
            }
            other => Outcome::Stop(format!("the reviewer returned an unknown verdict '{other}'")),
        };
        self.review = Some((vendor, verdict));
        Ok(result)
    }

    /// Files a follow-up as an issue of its own, once: a follow-up this run
    /// filed already, or one GitHub has open from an earlier run, is not
    /// filed again. A failure never fails the run. It is printed, and the
    /// pull request's body lists the follow-up for a person to file.
    fn file_follow_up(&mut self, name: &str, found: &follow_ups::FollowUp) {
        let at = format!("{}, already on {}", found.paths().join(", "), self.base);
        if let Some((number, _)) = self.follow_ups.iter().find(|f| f.finding.same(found)).and_then(|f| f.issue.clone()) {
            println!("  {name}: follow-up already filed as #{number} ({at})");
            return;
        }
        let body = follow_ups::body(found, self.issue.number, &self.base, &self.run_id, self.pr.as_ref().map(|(number, _)| *number));
        let milestone = self.issue.milestone.as_ref().map(|m| m.number);
        let filed = match github::file_follow_up(&self.repo, &found.title(), &body, &follow_ups::found_by(self.issue.number), milestone) {
            Ok((number, url, existed)) => {
                println!("  {name}: follow-up {} as #{number} ({at})", if existed { "already filed" } else { "filed" });
                follow_ups::Filed { finding: found.clone(), issue: Some((number, url)), error: None }
            }
            Err(e) => {
                println!("  {name}: follow-up \"{}\" could not be filed, so the pull request's body lists it ({at}): {e:#}", found.title());
                follow_ups::Filed { finding: found.clone(), issue: None, error: Some(format!("{e:#}")) }
            }
        };
        match self.follow_ups.iter_mut().find(|f| f.finding.same(found)) {
            Some(slot) => *slot = filed,
            None => self.follow_ups.push(filed),
        }
    }

    /// What the developer is told about follow-ups that held, so it leaves
    /// them alone. Empty when there are none.
    fn leave_alone(&self, held: &[follow_ups::FollowUp]) -> String {
        if held.is_empty() {
            return String::new();
        }
        let lines: Vec<String> = held
            .iter()
            .map(|found| match self.follow_ups.iter().find(|f| f.finding.same(found)).and_then(|f| f.issue.as_ref()) {
                Some((number, _)) => format!("#{number}: {} ({})", found.title(), found.places()),
                None => format!("{} ({})", found.title(), found.places()),
            })
            .collect();
        format!(
            "\n\nThe reviewer also found these already on `{}`, in files outside the issue's scope. Each is an issue of its own and not yours to fix, so leave those files alone:\n\n{}",
            self.base,
            bullets(&lines, false)
        )
    }

    /// The follow-ups, for an agent that reads the run's record. Empty when
    /// there are none.
    fn follow_ups_note(&self) -> String {
        if self.follow_ups.is_empty() {
            return String::new();
        }
        format!(
            "\n\nFollow-ups the reviews found already on `{}`, outside this issue's scope. The engine files each as an issue of its own, and none holds this issue back:\n{}",
            self.base,
            bullets(&follow_ups::lines(&self.follow_ups), false)
        )
    }

    /// Whether the judgment shipped the commit a review named, as the
    /// reviewer wrote its SHA.
    fn shipped_on(&self, reviewed: &str) -> bool {
        let reviewed = reviewed.trim();
        reviewed.len() >= 7 && self.shipped.as_ref().is_some_and(|s| s.commit.starts_with(reviewed))
    }

    /// The items of the last review that block it, as it counted them.
    fn blocking(&self) -> Vec<review_items::Item> {
        match &self.review {
            Some((_, verdict)) => verdict.items.iter().filter(|item| item.sort(&verdict.verdict).0 == ItemKind::Change).cloned().collect(),
            None => Vec::new(),
        }
    }

    /// Where this attempt stands for `extend` and `ship-with-follow-up`, from
    /// what the engine recorded. `review_ran_out` says the fix rounds ran out
    /// at the review step.
    fn standing(&self, review_ran_out: bool) -> judgment::Standing {
        let Some((_, verdict)) = &self.review else {
            return judgment::Standing { extended: self.extended, ..Default::default() };
        };
        let reviewed = verdict.head_sha.trim();
        let on = |sha: Option<&String>| reviewed.len() >= 7 && sha.is_some_and(|sha| sha.starts_with(reviewed));
        let blocking = self.blocking();
        judgment::Standing {
            review_ran_out: review_ran_out && verdict.verdict == "changes",
            // Verify passed on the commit the review judged, and nothing was
            // committed since.
            verified: on(self.verified.as_ref()) && on(self.head_sha.as_ref()),
            blocking: blocking.len(),
            regressions: blocking.iter().filter(|item| item.regression(&verdict.verdict)).count(),
            unmet: verdict.criteria.iter().any(|criterion| review_items::unmet(criterion)),
            extended: self.extended,
        }
    }

    /// Files each blocking item of the last review as a follow-up issue, and
    /// has the run go on as if the review approved. A failure to file never
    /// fails the run: it is printed, and the pull request's body lists the
    /// item for a person to file. An item filed before, by this run or an
    /// earlier one, is not filed again.
    fn ship(&mut self, reason: &str) -> Result<()> {
        let started = Instant::now();
        let name = "ship-with-follow-up";
        let commit = self.head_sha.clone().ok_or_else(|| anyhow!("nothing was committed to ship"))?;
        let mut shipping = self.shipped.take().unwrap_or_default();
        shipping.commit = commit.clone();
        shipping.reason = reason.trim().to_string();
        let milestone = self.issue.milestone.as_ref().map(|m| m.number);
        for item in self.blocking() {
            let tie = match &item {
                review_items::Item::Marked(marked) => marked.tie.clone(),
                review_items::Item::Text(_) => String::new(),
            };
            let mut left = follow_ups::Shipped::new(item.text(), &tie, self.issue.number);
            if let Some(number) = shipping.items.iter().find(|s| s.title == left.title).and_then(|s| s.issue.as_ref()).map(|(number, _)| *number) {
                println!("  {name}: already filed as #{number}: {}", left.title);
                continue;
            }
            let body = follow_ups::shipped_body(&left, self.issue.number, &self.base, &commit, &self.run_id);
            match github::file_follow_up(&self.repo, &left.title, &body, &follow_ups::left_by(self.issue.number), milestone) {
                Ok((number, url, existed)) => {
                    println!("  {name}: {} as #{number}: {}", if existed { "already filed" } else { "filed" }, left.title);
                    left.issue = Some((number, url));
                }
                Err(e) => {
                    println!("  {name}: \"{}\" could not be filed, so the pull request's body lists it: {e:#}", left.title);
                    left.error = Some(format!("{e:#}"));
                }
            }
            match shipping.items.iter_mut().find(|s| s.title == left.title) {
                Some(slot) => *slot = left,
                None => shipping.items.push(left),
            }
        }
        self.shipped = Some(shipping);
        // As an approval: a clean merge of the base branch that leaves this
        // change as it is needs no new review.
        self.approved_patch = Some(self.own_patch()?);
        self.engine_step(name, "shipped", started)
    }

    /// What a judgment shipped this attempt with, for an agent that reads
    /// the run's record. Empty when it shipped with nothing.
    fn shipped_note(&self) -> String {
        match self.shipped.as_ref().filter(|s| !s.items.is_empty()) {
            Some(shipping) => format!(
                "\n\nA judgment shipped `{}` as if its review approved, with the review's blocking items filed as follow-up issues:\n{}",
                &shipping.commit[..shipping.commit.len().min(10)],
                bullets(&shipping.items.iter().map(follow_ups::shipped_line).collect::<Vec<_>>(), false)
            ),
            None => String::new(),
        }
    }

    /// Takes in the base branch when it has moved since the branch last
    /// contained it. The branch then holds a commit nothing has judged, so
    /// every check runs again. `name` is the step doing the asking.
    fn sync(&mut self, index: usize, name: &str) -> Result<Outcome> {
        Ok(match self.take_in_base(index, name)? {
            BaseMerge::Unmoved => Outcome::Pass,
            BaseMerge::Merged(why) => Outcome::Again(why),
            BaseMerge::Conflict(outcome) => outcome,
        })
    }

    /// Whether this step is the full run that holds the project's merge lock
    /// through the merge: the full run of a workflow with scoped rounds that
    /// the engine merges on GitHub.
    fn in_merge_queue(&self, step: &Step) -> bool {
        self.merges && self.verify_plan == VerifyPlan::IssueFlowsThenAll && step.def.judges_code() && step.def.runs_every_flow()
    }

    /// The patch ID of the issue's own change: what the reviewer judges, from
    /// where the branch last took in the base branch.
    fn own_patch(&self) -> Result<String> {
        let from = git::git(&self.worktree, &["merge-base", &self.base_ref, "HEAD"])?;
        git::patch_id(&self.worktree, &git::diff(&self.worktree, &from, "HEAD")?)
    }

    /// Merges the base branch in when it moved, and says how it went. A
    /// merge that conflicts is left in the worktree for the developer's
    /// conflict round, once per attempt. `index` and `name` are the step
    /// doing the asking.
    fn take_in_base(&mut self, index: usize, name: &str) -> Result<BaseMerge> {
        let started = Instant::now();
        // The lock is held from a fetch that went through, and let go
        // while the network is waited for.
        let git_lock = self.patiently(name, || {
            let held = self.git_lock()?;
            git::git(&self.worktree, &["fetch", "--quiet", "origin"])?;
            Ok(held)
        })?;
        // A conflict round a cut-off run was in merges the same commit into
        // the same one again, and starts over.
        let pending = self.conflict.as_ref().filter(|c| c.merged.is_none() && c.ours == self.expected).map(|c| c.theirs.clone());
        let tip = match &pending {
            Some(theirs) => {
                println!("  {name}: picking up the conflict round, merging {} at {} in again", self.base, &theirs[..theirs.len().min(10)]);
                theirs.clone()
            }
            None if git::is_ancestor(&self.worktree, &self.base_ref, "HEAD")? => {
                if name == "sync" {
                    self.engine_step(name, "pass", started)?;
                }
                return Ok(BaseMerge::Unmoved);
            }
            None => git::git(&self.worktree, &["rev-parse", &self.base_ref])?,
        };
        let short = tip[..tip.len().min(10)].to_string();
        let message = format!("merge: {} into {}", self.base, self.branch);
        let from = if pending.is_some() { tip.as_str() } else { self.base_ref.as_str() };
        let files = match git::merge_in(&self.worktree, from, &message)? {
            Ok(sha) => {
                println!("  {name}: {} moved to {short}, merging it in", self.base);
                if pending.is_some() {
                    // It no longer conflicts, so there is no round to pick up.
                    self.conflict = None;
                }
                self.store.set_head(&self.repo, self.issue.number, &sha)?;
                self.expected = sha.clone();
                self.head_sha = Some(sha.clone());
                self.engine_step(name, "merged-base", started)?;
                return Ok(BaseMerge::Merged(format!("{} moved to {tip} and was merged in as {sha}", self.base)));
            }
            Err(files) => files,
        };
        // Nothing the round does touches what other runs share.
        drop(git_lock);
        self.engine_step(name, "conflict", started)?;
        let names = files.iter().map(|f| file_name(f)).collect::<Vec<_>>().join(", ");
        if let Some(earlier) = self.conflict.as_ref().filter(|c| c.merged.is_some()) {
            let at = format!("{} at {}", earlier.step, &earlier.theirs[..earlier.theirs.len().min(10)]);
            git::abort_merge(&self.worktree)?;
            println!("  {name}: {} moved to {short}, merging it in conflicts in {names}, and this attempt had its conflict round already, at {at}: a person resolves this", self.base);
            return Ok(BaseMerge::Conflict(Outcome::Stop(format!(
                "{} moved to {tip}, and merging it in conflicts in: {}. This is a second conflict: the attempt had its one conflict round already, at {at}. A person resolves this",
                self.base,
                files.join(", ")
            ))));
        }
        // A conflict without markers, as in a binary file or a file one side
        // deleted, would pass the marker check untouched, with one side lost.
        let marked = git::with_markers(&self.worktree, &files);
        let unmarked: Vec<String> = files.iter().filter(|f| !marked.contains(f)).cloned().collect();
        if !unmarked.is_empty() {
            git::abort_merge(&self.worktree)?;
            let unmarked = unmarked.join(", ");
            println!("  {name}: {} moved to {short}, merging it in conflicts in {names}, and {unmarked} holds no conflict markers: a person resolves this", self.base);
            return Ok(BaseMerge::Conflict(Outcome::Stop(format!(
                "{} moved to {tip}, and merging it in conflicts in: {}. There is no conflict round for it: {unmarked} holds no conflict markers, as a binary file or a file one side deleted holds none. A person resolves this",
                self.base,
                files.join(", ")
            ))));
        }
        // Files people keep are never the developer's to change, in a round
        // or out of one.
        let kept: Vec<String> = files.iter().filter(|f| kept_by_people(f)).cloned().collect();
        if !kept.is_empty() {
            git::abort_merge(&self.worktree)?;
            let kept = kept.join(", ");
            println!("  {name}: {} moved to {short}, merging it in conflicts in {names}, and {kept} is a file developers may not change: a person resolves this", self.base);
            return Ok(BaseMerge::Conflict(Outcome::Stop(format!(
                "{} moved to {tip}, and merging it in conflicts in: {}. There is no conflict round for it: {kept} is a file developers may not change (flows, skills, workflows or factory.yaml). A person resolves this",
                self.base,
                files.join(", ")
            ))));
        }
        println!("  {name}: {} moved to {short}, merging it in conflicts in {names}: the developer resolves them", self.base);
        self.conflict = Some(Conflict { step: name.to_string(), theirs: tip, ours: self.expected.clone(), files, merged: None, summary: String::new(), notes: String::new() });
        self.save_conflict()?;
        // The run goes back to verify after the round in any case, so the
        // project's merge queue goes on while the developer works.
        self.merge_turn = None;
        let round = self.conflict_round(index, name);
        self.conflict_left = None;
        // Whatever did not resolve it leaves the branch as it was, and a
        // person resolves it, as before conflict rounds.
        match round {
            Ok(BaseMerge::Conflict(Outcome::Again(why))) => Ok(BaseMerge::Conflict(Outcome::Again(why))),
            Ok(other) => {
                git::abort_merge(&self.worktree)?;
                Ok(other)
            }
            Err(e) => {
                let _ = git::abort_merge(&self.worktree);
                Err(e)
            }
        }
    }

    /// The developer's conflict round: it continues its session, with the
    /// same provider and model, and resolves the conflicts the merge left in
    /// the worktree. It may change those files and nothing else, even
    /// outside the issue's scope. The engine checks that, and that no marker
    /// is left, then commits the merge. Verify runs on it next, as on any
    /// new commit. Anything else goes to a person.
    fn conflict_round(&mut self, index: usize, name: &str) -> Result<BaseMerge> {
        let started = Instant::now();
        let conflict = self.conflict.clone().ok_or_else(|| anyhow!("no conflict to resolve"))?;
        let step = self.dev_step.clone().ok_or_else(|| anyhow!("the workflow has no dev step"))?;
        self.conflict_left = Some(git::snapshot(&self.worktree)?);

        // Only the developer's own provider and model can continue its session.
        let order: Vec<Candidate> = self.order(&step)?.into_iter().filter(|c| self.dev_by.as_deref().is_none_or(|by| c.limit_key() == by)).collect();
        if order.is_empty() {
            let by = self.dev_by.clone().unwrap_or_default();
            return self.unresolved(name, None, format!("{by} developed this issue, and it may no longer develop on this machine"));
        }
        let template = step.conflict_prompt.clone().or_else(|| workflow::builtin("agent/dev", "conflict.md")).unwrap_or_default();
        let mut values = self.issue_values();
        values.extend([
            ("base", self.base.clone()),
            ("base_sha", conflict.theirs.clone()),
            ("head_sha", conflict.ours.clone()),
            ("conflicts", bullets(&conflict.files, true)),
            ("self_check", self.self_check_note()),
        ]);
        let prompt = |plugins: &[agent::Plugin]| render_for(&template, plugins, &values);
        let session = self.dev_session.clone();
        let ask = Ask { name: "conflict", prompt: Prompt::ForPlugins(&prompt), schema: step.schema.as_deref(), resume: session.as_deref() };
        let (report, session, by) = match self.ask_of::<DevReport>(index, &step, &ask, order, |_| "replied".to_string())? {
            Ok(found) => found,
            Err(error) => return self.unresolved(name, None, format!("the developer gave no usable answer: {error}")),
        };
        if session.is_some() {
            self.dev_session = session;
            self.dev_by = Some(by.limit_key());
            self.dev_plugins = by.runner.plugins.clone();
        }
        #[cfg(debug_assertions)]
        test_crash("conflict");

        // Fixed gates, as after develop, with the conflicted files as the scope.
        if let Some(problem) = self.history_changed("the developer")? {
            return self.unresolved(name, Some("history"), problem);
        }
        if git::merging(&self.worktree).as_deref() != Some(conflict.theirs.as_str()) {
            return self.unresolved(name, Some("history"), "the developer ended the merge itself. Only the engine runs git".to_string());
        }
        let notes = report.notes.trim();
        if notes.to_ascii_uppercase().starts_with(CANNOT_KEEP_BOTH) {
            return self.unresolved(name, Some("conflict-sides"), format!("the developer says the two sides can't both be kept. Its notes: {notes}"));
        }
        let left = self.conflict_left.clone().unwrap_or_default();
        let changed = git::changed_between(&self.worktree, &left, &git::snapshot(&self.worktree)?)?;
        let other: Vec<String> = changed.iter().filter(|f| !conflict.files.contains(f)).cloned().collect();
        if !other.is_empty() {
            return self.unresolved(name, Some("conflict-files"), format!("the developer changed files that did not conflict: {}", other.join(", ")));
        }
        self.gate("conflict-files", None)?;
        let marked = git::with_markers(&self.worktree, &conflict.files);
        if !marked.is_empty() {
            return self.unresolved(name, Some("conflict-markers"), format!("conflict markers are left in {}", marked.join(", ")));
        }
        self.gate("conflict-markers", None)?;

        let resolved = if conflict.files.len() == 1 { "1 file".to_string() } else { format!("{} files", conflict.files.len()) };
        println!("  develop: conflict round, resolved {resolved}");
        let subject = format!("merge: {} into {}", self.base, self.branch);
        let body = format!("Issue #{}. The developer resolved the conflicts in {}.", self.issue.number, conflict.files.join(", "));
        let sha = git::commit_all(&self.worktree, &subject, &body)?;
        if git::merging(&self.worktree).is_some() || git::git(&self.worktree, &["rev-parse", "HEAD^2"]).ok().as_deref() != Some(conflict.theirs.as_str()) {
            bail!("committing the resolved merge did not make a merge of {}", conflict.theirs);
        }
        println!("  committed {} \"{subject}\"", &sha[..sha.len().min(10)]);
        self.store.set_head(&self.repo, self.issue.number, &sha)?;
        self.expected = sha.clone();
        self.head_sha = Some(sha.clone());
        self.conflict = Some(Conflict { merged: Some(sha.clone()), summary: report.summary.trim().to_string(), notes: notes.to_string(), ..conflict.clone() });
        self.engine_step(name, "resolved", started)?;
        Ok(BaseMerge::Conflict(Outcome::Again(format!(
            "{} moved to {}, and merging it in conflicted in {}. The developer resolved the conflicts, and the merge is committed as {sha}",
            self.base,
            conflict.theirs,
            conflict.files.join(", ")
        ))))
    }

    /// A conflict round that did not resolve the conflict. Logs the gate
    /// that failed, when one did, and leaves it to a person as before
    /// conflict rounds. `take_in_base` undoes the merge.
    fn unresolved(&mut self, name: &str, gate: Option<&str>, why: String) -> Result<BaseMerge> {
        let conflict = self.conflict.clone().ok_or_else(|| anyhow!("no conflict to resolve"))?;
        let why = match gate {
            Some(gate) => {
                self.gate(gate, Some(why.clone()))?;
                format!("{gate} gate: {why}")
            }
            None => why,
        };
        println!("  {name}: the conflict round did not resolve it, {}", first_line(&why));
        Ok(BaseMerge::Conflict(Outcome::Stop(format!(
            "{} moved to {}, and merging it in conflicts in: {}. The developer's conflict round did not resolve it: {why}. A person resolves this",
            self.base,
            conflict.theirs,
            conflict.files.join(", ")
        ))))
    }

    /// Pushes the branch and opens the pull request, or refreshes its body
    /// when it is already open.
    fn publish(&mut self, index: usize, summary: Option<&Step>) -> Result<Outcome> {
        if let Some(step) = summary {
            self.summarize(index, step)?;
            if let Some(problem) = self.same_commit("the summary")? {
                return Ok(Outcome::Stop(problem));
            }
        }
        let started = Instant::now();
        let pushed = self.patiently("pr", || {
            let _git = self.git_lock()?;
            git::git(&self.worktree, &["push", "--quiet", "-u", "origin", &self.branch])
        });
        if let Err(e) = pushed {
            self.engine_step("pr", "push-failed", started)?;
            return Ok(Outcome::Stop(format!("could not push {}: {e:#}", self.branch)));
        }
        self.pushed = Some(Instant::now());
        // A run interrupted right after opening the pull request finds it here.
        if self.pr.is_none() {
            self.pr = self.patiently("pr", || github::find_pr(&self.repo, &self.branch))?;
            if let Some((number, url)) = &self.pr {
                self.store.set_pr(&self.repo, self.issue.number, *number, url)?;
            }
        }
        let body = self.pr_body();
        std::fs::write(self.run_dir.join(format!("pr-body{}.md", self.round_tag())), &body)?;
        match &self.pr {
            Some((number, _)) => {
                self.patiently("pr", || github::update_pr_body(&self.repo, *number, &body))?;
                println!("  pr: pushed {} to #{number}", &self.expected[..self.expected.len().min(10)]);
            }
            None => {
                let title = match &self.dev_subject {
                    Some(subject) => subject.clone(),
                    None => git::git(&self.worktree, &["log", "-1", "--format=%s"])?,
                };
                // A try GitHub took but never answered may have opened it.
                let mut tries = 0;
                let opened = self.patiently("pr", || {
                    tries += 1;
                    if tries > 1 {
                        if let Some(found) = github::find_pr(&self.repo, &self.branch)? {
                            return Ok(found);
                        }
                    }
                    github::open_pr(&self.repo, &self.base, &self.branch, &title, &body)
                });
                let (number, url) = match opened {
                    Ok(found) => found,
                    Err(e) => {
                        self.engine_step("pr", "open-failed", started)?;
                        return Ok(Outcome::Stop(format!("could not open the pull request: {e:#}")));
                    }
                };
                self.store.set_pr(&self.repo, self.issue.number, number, &url)?;
                println!("  pr: opened {url}");
                // The pull request goes in its issue's milestone. A failure only prints a line.
                if let Some(milestone) = &self.issue.milestone {
                    if let Err(e) = github::set_milestone(&self.repo, number, milestone.number) {
                        println!("  could not set milestone {} on #{number}: {e:#}", milestone.title);
                    }
                }
                self.pr = Some((number, url));
            }
        }
        self.engine_step("pr", "pushed", started)?;
        Ok(Outcome::Pass)
    }

    /// Waits for GitHub's checks and review on the pull request's head
    /// commit. A check or a verdict for any other commit is ignored.
    fn github(&mut self) -> Result<Outcome> {
        let settings = self.github.clone().ok_or_else(|| anyhow!("the workflow has no github block"))?;
        let (pr, _) = self.pr.clone().ok_or_else(|| anyhow!("no pull request is open"))?;
        let head = self.head_sha.clone().ok_or_else(|| anyhow!("no commit to wait on"))?;
        let started = Instant::now();
        let wait = Duration::from_secs(settings.wait_minutes * 60);
        let seconds_from = |name: &str, default: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
        let poll = Duration::from_secs(seconds_from("FACTORY_POLL_SECONDS", 15));
        let settle = Duration::from_secs(seconds_from("FACTORY_SETTLE_SECONDS", 30));
        let mut shown = String::new();
        loop {
            let checks = self.patiently("github", || github::checks(&self.repo, &head))?;
            let review = match settings.review_check {
                Some(_) => self.patiently("github", || github::review_for(&self.repo, pr, &head))?,
                None => None,
            };
            let settled = self.pushed.is_none_or(|at| at.elapsed() >= settle);
            match github::judge(&settings, &checks, review.as_ref(), settled) {
                github::Standing::Waiting(what) => {
                    if what != shown {
                        println!("  github: waiting on {}, {what}", &head[..head.len().min(10)]);
                        shown = what.clone();
                    }
                    if started.elapsed() >= wait {
                        self.engine_step("github", "timeout", started)?;
                        return Ok(Outcome::Stop(format!(
                            "GitHub's checks on {head} did not finish in {} minutes: {what}",
                            settings.wait_minutes
                        )));
                    }
                    std::thread::sleep(poll);
                }
                github::Standing::Green => {
                    println!("  github: green on {} after {}", &head[..head.len().min(10)], seconds(started.elapsed()));
                    self.engine_step("github", "green", started)?;
                    return Ok(Outcome::Pass);
                }
                github::Standing::NoVerdict(why) => {
                    self.engine_step("github", "no-verdict", started)?;
                    return Ok(Outcome::Stop(why));
                }
                github::Standing::Failed { checks, review } => {
                    let mut text = format!("GitHub did not pass commit `{head}`, in pull request #{pr}.");
                    for check in &checks {
                        let log = github::job_log(&self.repo, check.id);
                        let file = self.run_dir.join(format!("github-{}{}.log", check.name.replace('/', "_"), self.round_tag()));
                        let _ = std::fs::write(&file, &log);
                        text.push_str(&format!(
                            "\n\n## The check `{}` ended as {}\n\n{}\n\nThe end of its log:\n\n```\n{}\n```",
                            check.name,
                            check.conclusion.as_deref().unwrap_or("unknown"),
                            check.url,
                            tail(&file)
                        ));
                    }
                    if let Some(review) = &review {
                        let items: Vec<String> = review.items.iter().enumerate().map(|(i, item)| format!("R{}: {}", i + 1, item.trim())).collect();
                        text.push_str(&format!(
                            "\n\n## The GitHub review asked for changes\n\n{}\n\nFix each of these:\n\n{}",
                            review.summary.trim(),
                            bullets(&items, false)
                        ));
                    }
                    println!("  github: failed on {}", &head[..head.len().min(10)]);
                    self.engine_step("github", "failed", started)?;
                    return Ok(Outcome::Rework(text));
                }
            }
        }
    }

    /// Merges the pull request, at the commit everything was judged on.
    fn merge(&mut self, index: usize) -> Result<Outcome> {
        // One merge at a time per repository. Without this, two issues can
        // both see an unmoved base branch and both merge, and the second
        // lands on code it was never verified with. It covers this machine's
        // runs. A person or another machine merging in that moment is only
        // stopped by a GitHub rule that branches be up to date.
        // A run in the merge queue holds the lock already, since its full run.
        let _turn = match self.merge_turn {
            Some(_) => None,
            None => Some(lock::acquire(&self.home, &format!("merge-{}", util::repo_dir_name(&self.repo)), &|| println!("  merge: waiting for another issue's merge to finish"))?),
        };
        // The base branch may have moved while GitHub was checking.
        match self.sync(index, "merge")? {
            Outcome::Pass => {}
            other => return Ok(other),
        }
        let started = Instant::now();
        let settings = self.github.clone().ok_or_else(|| anyhow!("the workflow has no github block"))?;
        let (pr, url) = self.pr.clone().ok_or_else(|| anyhow!("no pull request is open"))?;
        let head = self.head_sha.clone().ok_or_else(|| anyhow!("no commit to merge"))?;
        let title = format!("{} (#{pr})", self.dev_subject.clone().unwrap_or_else(|| self.issue.title.clone()));
        let message = format!("Closes #{}", self.issue.number);
        // A run interrupted right after merging finds the work already done.
        if github::is_merged(&self.repo, pr).unwrap_or(false) {
            println!("  merge: {url} was already merged");
            self.merged = true;
            self.engine_step("merge", "merged", started)?;
            return Ok(Outcome::Pass);
        }
        // A try GitHub took but never answered may have merged it.
        let mut tries = 0;
        let merged = self.patiently("merge", || {
            tries += 1;
            if tries > 1 && github::is_merged(&self.repo, pr)? {
                return Ok(());
            }
            github::merge(&self.repo, pr, &head, &settings.merge, &title, &message)
        });
        if let Err(e) = merged {
            self.engine_step("merge", "refused", started)?;
            return Ok(Outcome::Stop(format!("GitHub refused to merge #{pr} at {head}: {e:#}")));
        }
        println!("  merge: {url} merged into {} at {}", self.base, &head[..head.len().min(10)]);
        self.merged = true;
        self.engine_step("merge", "merged", started)?;
        Ok(Outcome::Pass)
    }

    /// Asks the judgment module what should happen to a stuck issue. The
    /// answer is one action from a fixed menu, checked by code. Also says
    /// whether the judgment found the acceptance flows are not part of the
    /// problem.
    #[allow(clippy::too_many_arguments)]
    fn judge(&mut self, index: usize, step: &Step, attempt: u32, failed: &str, failure: &str, earlier: &[String], menu: &judgment::Menu) -> Result<(judgment::Action, String, bool)> {
        let mut history: Vec<String> = self
            .store
            .steps(&self.repo, self.issue.number, &self.run_id)?
            .iter()
            .map(|ran| {
                let who = ran.vendor.as_deref().map(|v| format!(" ({v})")).unwrap_or_default();
                let code = ran.exit_code.map(|c| format!(", exit {c}")).unwrap_or_default();
                format!("pass {}: {}{who}: {}{code}, {:.0} s", ran.round + 1, ran.step, ran.verdict, ran.duration_ms as f64 / 1000.0)
            })
            .collect();
        // Flows that failed, then passed on a rerun, after the steps.
        history.extend(self.flaky.iter().cloned());
        let review = match &self.review {
            Some((vendor, verdict)) => format!(
                "{} by {vendor}, on `{}`: {}\n{}{}{}",
                verdict.verdict,
                verdict.head_sha.trim(),
                verdict.summary.trim(),
                bullets(&verdict.lines(), false),
                self.follow_ups_note(),
                self.shipped_note()
            ),
            None => "No review ran.".to_string(),
        };
        let mut values = self.issue_values();
        values.extend([
            ("attempt", attempt.to_string()),
            ("failed_step", failed.to_string()),
            ("history", bullets(&history, false)),
            ("dev_report", self.dev_report().unwrap_or_else(|_| "The developer gave no usable report.".to_string())),
            ("review", review),
            ("earlier", bullets(earlier, false)),
            ("available", menu.describe()),
            // Untrusted text, such as a log, goes last.
            ("failure", failure.to_string()),
        ]);
        let pairs: Vec<(&str, &str)> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let prompt = render(step.prompt.as_deref().unwrap_or(""), &pairs);
        self.store.set_stage(&self.repo, self.issue.number, "judgment", "running", None)?;
        let ask = Ask { name: "judgment", prompt: Prompt::Text(&prompt), schema: step.schema.as_deref(), resume: None };
        let reply = self.ask::<judgment::Decision>(index, step, &ask, |d| d.action.clone())?.map(|(decision, _, _)| decision);
        let keep_flows = reply.as_ref().is_ok_and(|decision| decision.keep_flows);
        let (action, reason) = judgment::settle(reply, menu);
        Ok((action, reason, keep_flows))
    }

    /// Turns a proposed split into a plan file on its own branch and opens a
    /// pull request for it into `main`, where plans are reviewed. Nothing is
    /// created from it until a person merges that pull request. Returns the
    /// pull request's URL, or what the plan validator found wrong.
    fn propose_split(&self, issues: &[judgment::SplitIssue], reason: &str) -> Result<std::result::Result<String, String>> {
        let plan_id = judgment::split_plan_id(&self.issue.plan, self.issue.number);
        let milestone = self.issue.milestone.as_ref().map(|m| m.title.as_str());
        // The smaller issues run on the device this one runs on.
        let device = self.issue.labels.iter().find(|label| label.starts_with(workflow::DEVICE_LABEL)).map(String::as_str);
        let text = match judgment::split_plan(&plan_id, self.issue.number, &self.issue.title, reason, issues, milestone, device) {
            Ok(text) => text,
            Err(problem) => return Ok(Err(problem)),
        };
        let branch = format!("plan/{plan_id}");
        let dir = self.worktree.with_file_name(format!("split-{}", self.issue.number));
        let shown = dir.display().to_string();
        let _git = self.git_lock()?;
        let _ = git::git(&self.repo_dir, &["worktree", "remove", "--force", &shown]);
        if git::git(&self.repo_dir, &["rev-parse", "--verify", "--quiet", "origin/main"]).is_err() {
            return Ok(Err("this repository has no `main` branch to propose a plan into".to_string()));
        }
        git::git(&self.repo_dir, &["worktree", "add", "--quiet", "-B", &branch, &shown, "origin/main"])?;
        let finish = |result: Result<std::result::Result<String, String>>| {
            let _ = git::git(&self.repo_dir, &["worktree", "remove", "--force", &shown]);
            result
        };
        std::fs::create_dir_all(dir.join("plans"))?;
        let file = dir.join("plans").join(format!("{plan_id}.yaml"));
        std::fs::write(&file, &text)?;
        // The same checks a plan written by a person goes through, against
        // the devices main's factory.yaml lists. Only the new plan counts as
        // changed, as in its pull request.
        let set = crate::plan::model::load(&[dir.join("plans")])?;
        let opts = match crate::plan::validate::Options::read(dir.join(".maestro"), &dir.join("factory.yaml")) {
            Ok(opts) => crate::plan::validate::Options { changed: Some([file.display().to_string()].into()), ..opts },
            Err(e) => return finish(Err(e)),
        };
        let report = crate::plan::validate::validate(&set, &opts);
        let mut problems: Vec<String> = report.file_errors.iter().map(|d| format!("{}: {}", d.subject, d.message)).collect();
        problems.extend(report.plans.iter().flat_map(|p| p.errors.iter().map(|d| format!("{}: {}", d.subject, d.message))));
        if !problems.is_empty() {
            return finish(Ok(Err(bullets(&problems, false))));
        }
        let subject = format!("plan: split #{} into {} issues", self.issue.number, issues.len());
        git::commit_all(&dir, &subject, &format!("Proposed by the judgment step. Issue #{}", self.issue.number))?;
        if let Err(e) = git::git(&dir, &["push", "--quiet", "--force-with-lease", "-u", "origin", &branch]) {
            return finish(Ok(Err(format!("could not push the plan branch: {e:#}"))));
        }
        let body = format!(
            "Issue #{} could not be finished, and the judgment step proposes to split it.\n\n{}\n\nMerging this creates the new issues through `plan create`. Close issue #{} afterwards, or close this pull request to keep the issue as it is.",
            self.issue.number,
            reason.trim(),
            self.issue.number
        );
        let opened = match github::find_pr(&self.repo, &branch)? {
            Some(found) => Ok(found),
            None => github::open_pr(&self.repo, "main", &branch, &subject, &body),
        };
        finish(match opened {
            Ok((_, url)) => Ok(Ok(url)),
            Err(e) => Ok(Err(format!("could not open the plan pull request: {e:#}"))),
        })
    }

    fn pr_body(&self) -> String {
        let head = self.head_sha.as_deref().unwrap_or("?");
        let mut out = format!("Closes #{}\n\n", self.issue.number);
        match (&self.summary, &self.dev) {
            (Some(summary), _) => {
                out.push_str(&format!("## Summary\n\n{}\n\n{}\n\n", summary.what_changed.trim(), summary.how_it_went.trim()));
            }
            (None, Some(dev)) => out.push_str(&format!("## What changed\n\n{}\n\n", dev.summary.trim())),
            (None, None) => {}
        }
        if let Some(research) = &self.research {
            out.push_str(&format!(
                "## Research\n\n- Notes by {} in `{}`, commit `{}`: {}\n\n",
                research.vendor,
                self.research_file(),
                research.sha,
                research.report.summary.trim()
            ));
        }
        if let Some(acceptance) = &self.acceptance {
            out.push_str("## Acceptance flows\n\n");
            out.push_str(&format!(
                "- Written before development by {}, commit `{}`: {}\n",
                acceptance.vendor,
                acceptance.sha,
                self.flow_paths(true).iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ")
            ));
            out.push_str(&format!("- {}\n", acceptance.report.summary.trim()));
            if let Some(red) = &self.red {
                out.push_str(&format!("- Check that the new flows fail before development: {red}\n"));
            }
            if !acceptance.report.added_ids.is_empty() {
                out.push_str(&format!("- IDs added beyond the plan's list: `{}`\n", acceptance.report.added_ids.join("`, `")));
            }
            if let Some((ruling, Some(sha))) = &self.ruling {
                out.push_str(&format!("- Flow change accepted after development, commit `{sha}`: {}\n", ruling.reason.trim()));
            }
            out.push('\n');
        }
        out.push_str("## Verification\n\n");
        out.push_str(&format!("- Commit verified: `{head}`\n"));
        out.push_str(&format!("- Device: {}, flows in `{}/`\n", self.device.name, self.device.folder));
        // Older flows the developer changed, as an accepted request let it.
        let older = self.flow_edit.as_ref().and_then(|edit| edit.commit.as_ref().map(|sha| (edit, sha)));
        match older {
            None => out.push_str("- Scope gate: passed, every changed file is inside the issue's scope\n"),
            Some(_) => out.push_str("- Scope gate: passed, every changed file is inside the issue's scope, apart from the flows under Locked flows\n"),
        }
        if let Some(conflict) = self.conflict.as_ref().filter(|c| c.merged.is_some()) {
            let outside = outside_scope(&conflict.files, &self.issue.marker.scope);
            if !outside.is_empty() {
                out.push_str(&format!("- Conflict round: the developer also resolved conflicts with `{}` in {}, outside the scope, and changed nothing else\n", self.base, outside.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ")));
            }
        }
        match older {
            None => out.push_str("- Locked flows: the developer's change touches no file in `.maestro/`\n"),
            Some((edit, sha)) => out.push_str(&format!(
                "- Locked flows: the developer's change touches no file in `.maestro/` but {}, already on `{}`, which it changed in `{}` after the acceptance writer accepted its request: {}\n",
                older_named(&edit.files),
                self.base,
                &sha[..sha.len().min(10)],
                edit.reason
            )),
        }
        out.push_str(&format!("- `./verify.sh`, run by the engine on this commit: {}\n", self.verify.as_deref().unwrap_or("not run")));
        if let Some((vendor, verdict)) = &self.review {
            let shipped = match self.shipped.as_ref().filter(|_| self.shipped_on(&verdict.head_sha)) {
                Some(shipping) if shipping.items.len() == 1 => ", shipped by the judgment with its 1 blocking item as a follow-up, see below".to_string(),
                Some(shipping) => format!(", shipped by the judgment with its {} blocking items as follow-ups, see below", shipping.items.len()),
                None => String::new(),
            };
            out.push_str(&format!("- Review ({vendor}): {} on `{}`{shipped}\n", verdict.verdict, verdict.head_sha.trim()));
            for criterion in verdict.criteria.iter().map(|c| c.trim()).filter(|c| !c.is_empty()) {
                out.push_str(&format!("  - {criterion}\n"));
            }
        }
        if !self.fixes.is_empty() {
            out.push_str("\n## Fix rounds\n\n");
            for fix in &self.fixes {
                out.push_str(&format!(
                    "{}. `{}` failed: {}\n   Fixed in `{}` \"{}\"\n",
                    fix.round,
                    fix.from,
                    fix.why.replace('`', "'"),
                    &fix.commit[..fix.commit.len().min(10)],
                    fix.subject
                ));
            }
        }
        out.push_str(&follow_ups::pr_section(&self.follow_ups, &self.base));
        out.push_str(&follow_ups::shipped_section(self.shipped.as_ref()));
        if let Some(suggestions) = self.review.as_ref().map(|(_, verdict)| verdict.of(ItemKind::Suggestion)).filter(|list| !list.is_empty()) {
            out.push_str(&format!(
                "\n## Suggestions\n\nThe review's notes beyond the acceptance criteria, for a person to weigh. None of them held this change back.\n\n{}\n",
                bullets(&suggestions, false)
            ));
        }
        out.push_str("\n## For a human to check\n\n");
        let mut notes: Vec<String> = Vec::new();
        if let Some(summary) = &self.summary {
            notes.extend(summary.for_a_human.iter().map(|item| item.trim().to_string()));
        }
        if let Some(research) = &self.research {
            notes.extend(research.report.open_questions.iter().map(|q| format!("Open question from research: {}", q.trim())));
        }
        if let Some(dev) = &self.dev {
            if !dev.notes.trim().is_empty() {
                notes.push(format!("Developer: {}", dev.notes.trim()));
            }
            if let Some(request) = dev.flow_change_request.as_deref().filter(|r| !r.trim().is_empty()) {
                let outcome = match &self.ruling {
                    Some((ruling, _)) => format!("{}ed by the acceptance writer", ruling.decision),
                    None => "not ruled on".to_string(),
                };
                notes.push(format!("Flow change requested ({outcome}): {}", request.trim()));
            }
        }
        if let Some(acceptance) = &self.acceptance {
            if !acceptance.report.notes.trim().is_empty() {
                notes.push(format!("Acceptance writer: {}", acceptance.report.notes.trim()));
            }
        }
        if let Some((_, verdict)) = &self.review {
            notes.push(format!("Reviewer: {}", verdict.summary.trim()));
            notes.extend(verdict.of(ItemKind::PersonCheck));
        }
        if let Some((conflict, sha)) = self.conflict.as_ref().and_then(|c| c.merged.as_ref().map(|sha| (c, sha))) {
            let mut note = format!(
                "Conflict with `{}`: merging it in at `{}` conflicted in {}. The developer resolved it in `{}`: {}",
                self.base,
                &conflict.theirs[..conflict.theirs.len().min(10)],
                conflict.files.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", "),
                &sha[..sha.len().min(10)],
                conflict.summary
            );
            if !conflict.notes.is_empty() {
                note.push_str(&format!(" Its notes: {}", conflict.notes));
            }
            notes.push(note);
        }
        notes.extend(self.flaky.iter().map(|line| format!("Flaky flow in {line}")));
        out.push_str(&bullets(&notes, false));
        out.push_str(&format!(
            "\n\n---\nOpened by `factory run`, run `{}`. Developer: {}. Every verdict above is for the commit named.\n",
            self.run_id,
            self.dev_vendor.as_deref().unwrap_or("?")
        ));
        out
    }
}

pub fn run(opts: &RunOptions) -> Result<bool> {
    let repo_dir = opts.repo_dir.canonicalize().with_context(|| format!("{} does not exist", opts.repo_dir.display()))?;
    let repo = repo_name(&repo_dir)?;
    let home = util::home()?;
    let store = Store::open(&home)?;
    let machine = config::Config::load(&home)?;
    // Who may do what on this machine. A file with mistakes stops the run:
    // guessing which subscription to spend would be worse.
    let provider_set = providers::Providers::load(&home)?;
    if let Some(set) = &provider_set {
        let problems = set.problems();
        if !problems.is_empty() {
            bail!("{} has problems, `factory providers` lists them:\n  {}", providers::Providers::file(&home).display(), problems.join("\n  "));
        }
    }
    let checks = qualify::load(&home);
    // Families a judgment ruled out for the developer, for the next attempt.
    let mut avoid_dev: Vec<String> = Vec::new();

    let issue = issue::load(&repo, opts.issue)?;
    println!("run {repo}#{} {}/{}: {}", issue.number, issue.plan, issue.key, issue.title);
    let name = util::repo_dir_name(&repo);
    // One process per issue. The system drops the lock if this process dies.
    let lock_name = issue_lock(&repo, issue.number);
    let Some(mut held_issue) = lock::try_acquire(&home, &lock_name)? else {
        bail!("issue #{} {ALREADY_RUNNING}", issue.number);
    };
    // Says which process this is, so `factory stop` can find it. A marker
    // an earlier stop left behind is not about this run.
    if let Err(e) = lock::note_pid(&home, &lock_name, &mut held_issue) {
        eprintln!("warning: `factory stop` won't find this run: {e:#}");
    }
    let _ = std::fs::remove_file(lock::note_path(&home, &lock_name, "stopping"));
    // Other runs share this checkout's refs and worktree list.
    let git_lock = lock::acquire(&home, &format!("git-{name}"), &|| {})?;

    git::git(&repo_dir, &["fetch", "--quiet", "origin"])?;
    let base = git::git(&repo_dir, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .context("could not find the default branch; run `git remote set-head origin --auto`")?
        .trim_start_matches("origin/")
        .to_string();
    let base_ref = format!("origin/{base}");
    // Where an attempt starts. A later attempt starts from the base branch as
    // it is then, which may have moved.
    let mut base_sha = git::git(&repo_dir, &["rev-parse", &base_ref])?;

    // The workflow and any repo modules are read from the base branch, never
    // from a working copy, so a run always uses reviewed files.
    let read_base = |path: &str| git::git(&repo_dir, &["show", &format!("{base_ref}:{path}")]).ok();
    let workflow_text = match &opts.workflow_file {
        Some(file) => std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?,
        None => read_base("factory.yaml").ok_or_else(|| anyhow!("{base_ref} has no factory.yaml"))?,
    };
    let read_module = |module: &str, file: &str| {
        read_base(&format!("modules/{module}/{file}")).or_else(|| workflow::builtin(module, file))
    };
    let workflow = workflow::parse(&workflow_text, &read_module)?;
    // The issue's device label picks the steps it runs and where its flows
    // are. A label the project can't follow stops it before anything is made.
    let picked = match workflow.device_for(&issue.labels) {
        Ok(device) => device.clone(),
        Err(reason) => {
            println!("FAILED before any step: {reason}");
            label(&repo, issue.number, Some("blocked"), Some("in-progress"));
            return Ok(false);
        }
    };
    let devices: Vec<String> = workflow.devices.iter().map(|device| device.info.name.clone()).collect();
    // The device's steps stand in for the workflow's.
    let Workflow { steps: _, mut on_fail, fix_rounds, github_fix_rounds, github, judgment, judgments, finishing, summary, export: _, devices: _ } = workflow;
    let workflow::Device { info: device, mut steps } = picked;
    println!("  device: {}", device_line(&device));
    let can_research = steps.iter().any(|s| s.def.role == Some(Role::Research));
    let has_acceptance = steps.iter().any(|s| s.def.role == Some(Role::Acceptance));

    // Flow names end up in file paths and in a shell command.
    if let Some(flow) = issue.marker.flows.iter().find(|f| !flows::safe_name(&f.file)) {
        bail!("issue #{} names the flow '{}', which is not a plain .yaml file name", issue.number, flow.file);
    }
    if has_acceptance {
        for flow in &issue.marker.flows {
            let path = flows::path_in(&device.folder, &flow.file);
            let exists = read_base(&path).is_some();
            if flow.new && exists {
                bail!("issue #{} says it adds {path}, but {base_ref} already has that file", issue.number);
            }
            if !flow.new && !exists {
                bail!("issue #{} relies on {path}, but {base_ref} does not have that file", issue.number);
            }
        }
    }

    let dev_index = steps
        .iter()
        .position(|s| s.def.role == Some(Role::Dev))
        .ok_or_else(|| anyhow!("the workflow has no dev step"))?;
    // The check that the new flows fail, between writing them and developing.
    let acceptance_index = steps.iter().position(|s| s.def.role == Some(Role::Acceptance));
    let red_index = acceptance_index.and_then(|first| {
        (first + 1..dev_index).find(|&i| steps[i].def.kind == Kind::Check && steps[i].def.run.as_deref().unwrap_or("").contains("{{new_flows}}"))
    });
    // After the workflow's own steps come the engine's: take in a moved base
    // branch, push and open the pull request, wait on GitHub, merge. A repo
    // with no `github` block stops with the pull request open.
    let mut names: Vec<String> = steps.iter().map(|s| s.name.clone()).collect();
    if !opts.no_pr {
        names.extend(["sync".to_string(), "pr".to_string()]);
    }
    let github_from = names.len();
    let follows = github.is_some() && !opts.no_pr;
    if follows {
        names.push("github".to_string());
        on_fail.insert("github".to_string(), steps[dev_index].name.clone());
        if !opts.no_merge {
            names.push("merge".to_string());
        }
    }

    let branch = format!("factory/issue-{}-{}", issue.number, issue.key);
    let worktree = home.join("worktrees").join(&name).join(format!("issue-{}", issue.number));
    let runs = home.join("runs").join(&name).join(format!("issue-{}", issue.number));
    // A person's retry keeps the acceptance flows of the issue's latest run
    // when they still apply, and says so before it takes anything down. Read
    // before this run's own row replaces that run's.
    let mut kept_flows: Option<KeptFlows> = None;
    let mut flows_refused: Option<String> = None;
    // Where the attempt before stopped, for the next attempt's prompts. A
    // person's retry takes it from the issue's latest run.
    let mut last_attempt: Option<LastAttempt> = None;
    if opts.retry {
        let latest = store.issue(&repo, issue.number)?.map(|row| row.run_id);
        if has_acceptance && issue.marker.flows.iter().any(|flow| flow.new) {
            let plan = retry_flows(&repo_dir, &runs, issue.number, latest.as_deref(), opts.fresh, &|| Ok(issue.marker.clone()));
            println!("  retry: {}", plan.said);
            kept_flows = plan.kept;
            flows_refused = plan.refused;
        }
        last_attempt = latest.as_deref().and_then(|run_id| ended_in(&runs, run_id));
        if let Some(last) = &last_attempt {
            let judged = last.action.as_deref().map(|action| format!(", and the judgment's `{action}` and its reason")).unwrap_or_default();
            println!("  retry: the agents are told where run {} stopped, at `{}`{judged}", last.run.as_deref().unwrap_or("?"), last.step);
        }
    }
    // One pass through this loop is one attempt at the issue. A judgment may
    // ask for another, which starts from nothing, except for the acceptance
    // flows when they were not the problem.
    let mut attempt = 1u32;
    let mut earlier: Vec<String> = Vec::new();
    let mut research_question: Option<String> = None;
    let mut git_lock = Some(git_lock);
    'attempts: loop {
    // An earlier run that was cut off, or stopped by hand, picks up where it
    // was. This process holds the issue's lock, so nothing else is running it.
    let interrupted = match store.issue(&repo, issue.number)? {
        Some(row) if attempt == 1 && !opts.restart && matches!(row.status.as_str(), "running" | "waiting" | "stopped") => {
            let dir = runs.join(&row.run_id);
            let saved = std::fs::read_to_string(dir.join("progress.json")).ok().and_then(|text| serde_json::from_str::<Progress>(&text).ok());
            saved.filter(|_| worktree.exists()).map(|progress| (row.run_id, dir, progress, row.device))
        }
        _ => None,
    };
    if let Some((run_id, _, progress, started_on)) = &interrupted {
        // Its work was done for the device it started on, with that device's
        // flows. A row from before devices names none, and resumes.
        if let Some(started_on) = started_on.as_deref().filter(|name| *name != device.name) {
            println!(
                "FAILED before any step: issue #{} was started on device {started_on} and its labels now pick {}. Restart it with factory retry, or put the label back",
                issue.number, device.name
            );
            label(&repo, issue.number, Some("blocked"), Some("in-progress"));
            return Ok(false);
        }
        if progress.names != names {
            bail!("run {run_id} of issue #{} was interrupted, and the workflow's steps have changed since. Use --restart to start over", issue.number);
        }
    }
    let held = match git_lock.take() {
        Some(held) => held,
        None => lock::acquire(&home, &format!("git-{name}"), &|| {})?,
    };
    let (run_id, run_dir) = match &interrupted {
        Some((run_id, dir, _, _)) => (run_id.clone(), dir.clone()),
        None => {
            if git::remote_branch_exists(&repo_dir, &branch)? {
                if attempt == 1 && !opts.take_over {
                    bail!("branch {branch} is already on GitHub from an earlier run. Use `factory retry {}` to close its pull request, delete the branch and start over", issue.number);
                }
                // What an earlier attempt left on GitHub is the engine's own.
                if let Some((number, url)) = github::find_pr(&repo, &branch)? {
                    println!("  closing {url}, which an earlier attempt opened");
                    github::close_pr(&repo, number, "Closed by `factory`: a new attempt at this issue is starting from nothing.")?;
                }
                github::delete_branch(&repo, &branch)?;
                git::git(&repo_dir, &["fetch", "--quiet", "--prune", "origin"])?;
            }
            // Named by the second it starts. Two runs of one issue in the
            // same second still get their own files.
            let stamp = util::run_id();
            let run_id = (1..).map(|n| if n == 1 { stamp.clone() } else { format!("{stamp}-{n}") }).find(|id| !runs.join(id).exists()).unwrap_or(stamp.clone());
            let run_dir = runs.join(&run_id);
            std::fs::create_dir_all(&run_dir)?;
            git::fresh_worktree(&repo_dir, &worktree, &branch, &base_ref)?;
            base_sha = git::head(&worktree)?;
            if attempt > 1 {
                println!("  attempt {attempt}, from nothing");
            }
            println!("  worktree {} on {branch}, from {base} at {}", worktree.display(), &base_sha[..10]);
            println!("  files for this run: {}", run_dir.display());
            store.start_issue(&repo, issue.number, &issue.plan, &issue.key, &issue.title, &run_id, &branch, &worktree.display().to_string(), &base_sha)?;
            (run_id, run_dir)
        }
    };
    drop(held);
    store.set_device(&repo, issue.number, &device.name)?;
    label(&repo, issue.number, Some("in-progress"), Some("blocked"));
    let acceptance_step = steps.iter().find(|s| s.def.role == Some(Role::Acceptance));

    let mut run = Run {
        store: &store,
        home: home.clone(),
        config: machine.clone(),
        providers: provider_set.as_ref(),
        checks: &checks,
        avoid_dev: avoid_dev.clone(),
        dev_step: steps.get(dev_index).cloned(),
        verify_plan: workflow::verify_plan(&steps),
        scoped_rounds: steps.iter().any(|s| s.def.runs_issue_flows()),
        self_check_step: steps.iter().find(|s| s.def.runs_issue_flows()).cloned(),
        device: device.clone(),
        devices: devices.clone(),
        repo: repo.clone(),
        issue: &issue,
        run_id: run_id.clone(),
        run_dir,
        worktree: worktree.clone(),
        repo_dir: repo_dir.clone(),
        base: base.clone(),
        base_ref: base_ref.clone(),
        branch: branch.clone(),
        expected: base_sha.clone(),
        base_sha: base_sha.clone(),
        head_sha: None,
        research: None,
        research_question: research_question.clone(),
        summary: None,
        acceptance: None,
        red: None,
        ids: issue.marker.accessibility_ids.clone(),
        round: 0,
        fixes: Vec::new(),
        pr: None,
        github: github.clone(),
        pushed: None,
        merged: false,
        dev: None,
        dev_vendor: None,
        dev_family: None,
        dev_by: None,
        dev_plugins: Vec::new(),
        acceptance_family: None,
        dev_subject: None,
        first_subject: None,
        dev_session: None,
        earlier_review: None,
        ruling: None,
        flow_edit: None,
        dev_changed: false,
        can_rule: acceptance_step.is_some_and(|s| s.ruling_prompt.is_some()),
        rejection: None,
        merge_turn: None,
        merges: follows && !opts.no_merge,
        verify: None,
        review: None,
        follow_ups: Vec::new(),
        approved_patch: None,
        carried: Vec::new(),
        flaky: Vec::new(),
        keep: kept_flows.take(),
        red_stands: None,
        flows_refused: flows_refused.take(),
        acceptance_step: acceptance_index.map(|i| steps[i].name.clone()),
        red_step: red_index.map(|i| steps[i].name.clone()),
        conflict: None,
        conflict_left: None,
        verified: None,
        extended: 0,
        shipped: None,
        last_attempt: last_attempt.clone(),
    };

    let mut start = match interrupted {
        Some((_, _, progress, _)) => {
            let start = run.restore(progress)?;
            println!(
                "  resuming run {run_id} at '{}', on commit {}",
                names.get(start.index).map(String::as_str).unwrap_or("the end"),
                &run.expected[..run.expected.len().min(10)]
            );
            Some(start)
        }
        None => None,
    };
    // The workflow's review step: a judgment may give it one more round, or
    // ship past it, when the rounds run out there.
    let review_name = steps.iter().find(|s| s.def.role == Some(Role::Review)).map(|s| s.name.clone());
    // One pass of this loop drives the steps to an end. A judgment's
    // `extend` or `ship-with-follow-up` sends it round again, in the same
    // attempt, from where the action says.
    loop {
    // The extra round a judgment granted raises the attempt's local budget.
    let limits = Limits { local: fix_rounds + run.extended, github: github_fix_rounds, github_from };
    let (end, used) = rounds::drive(&names, dev_index, &on_fail, limits, start.take(), &mut |index, turn| {
        let name = &names[index];
        run.round = turn.pass;
        run.save(&names, index, turn.used, turn.pending)?;
        #[cfg(debug_assertions)]
        test_crash(name);
        if let Some(feedback) = turn.feedback {
            println!("  fix round {} of {}: back to {name} after {} failed", feedback.round, feedback.limit, feedback.from);
        }
        store.set_stage(&repo, issue.number, name, "running", None)?;
        let result = match steps.get(index) {
            None => match name.as_str() {
                "sync" => run.sync(index, "sync"),
                "pr" => run.publish(index, summary.as_ref()),
                "github" => run.github(),
                "merge" => run.merge(index),
                other => Err(anyhow!("'{other}' is not a step the engine knows")),
            },
            Some(step) => match (step.def.kind, step.def.role) {
                (Kind::Agent, Some(Role::Research)) => run.research(index, step),
                (Kind::Agent, Some(Role::Acceptance)) => run.acceptance(index, step, red_index.map(|i| &steps[i])),
                (Kind::Agent, Some(Role::Dev)) => run.develop(index, step, turn.feedback).and_then(|outcome| {
                    // A flow change request is ruled on before anything judges the code.
                    let request = run.dev.as_ref().and_then(|d| d.flow_change_request.clone()).filter(|r| !r.trim().is_empty());
                    match (outcome, request, acceptance_step.filter(|s| s.ruling_prompt.is_some())) {
                        (Outcome::Pass, Some(request), Some(writer)) => run.rule(index, writer, &request),
                        (outcome, _, _) => Ok(outcome),
                    }
                }),
                (Kind::Agent, Some(Role::Review)) => run.review(index, step),
                (Kind::Check, _) if Some(index) == red_index && run.red_stands.is_some() => run.reuse_red(step),
                (Kind::Check, _) => run.check(index, step),
                _ => Err(anyhow!("step '{}' has a kind the engine can't run yet", step.name)),
            },
        };
        // The merge queue holds only while every step passes, up to the
        // merge. Any other outcome, and the merge itself, lets the next
        // issue of the project in.
        if name.as_str() == "merge" || !matches!(result, Ok(Outcome::Pass)) {
            run.merge_turn = None;
        }
        match result {
            // Parked is not a failure of the step: it ends this process and
            // the issue continues later, at this step.
            Err(e) if e.is::<Parked>() => Err(e),
            // An engine error stops the run like any failure no fix round can help.
            other => Ok(other.unwrap_or_else(|e| Outcome::Stop(format!("engine error: {e:#}")))),
        }
    })?;
    let fix_rounds_used = used.local + used.github;
    let review_ran_out = matches!(&end, End::OutOfRounds { step, github: false, .. } if review_name.as_ref() == Some(step));
    // The step, what a person and the judgment read, and the failure as the
    // step gave it, which an extra round passes on to the developer.
    let stopped = match end {
        End::Passed => None,
        End::Blocked { step, reason } => Some((step, reason.clone(), reason)),
        End::OutOfRounds { step, reason, limit, github } => {
            let kind = if github { "GitHub fix round" } else { "fix round" };
            let rounds = if limit == 1 { format!("1 {kind} was") } else { format!("{limit} {kind}s were") };
            let extra = match (github, run.extended, limit) {
                (false, 1.., 2..) => ", the last of them the judgment's extra round,",
                (false, 1.., _) => ", the judgment's extra round,",
                _ => "",
            };
            Some((step.clone(), format!("{rounds} used{extra} and '{step}' still fails. The last failure:\n{reason}"), reason))
        }
    };
    if let Some((step, mut failure, last)) = stopped {
        // A stuck issue goes to the judgment module, when the workflow has
        // one. It may ask for a new attempt, or finish this one. Anything
        // else ends with a person.
        if let Some(judge) = &judgment {
            let (extend, ship) = judgment::offers(&run.standing(review_ran_out), finishing);
            let menu = judgment::Menu {
                attempts_left: judgments.saturating_sub(attempt - 1),
                research: can_research,
                extend,
                ship,
                switch_vendor: judgment::switch_vendor(run.dev_family.is_some()),
            };
            let mut notes = earlier.clone();
            let mut decided = (judgment::Action::Escalate, String::new(), false);
            for round in 0..2 {
                let (action, reason, keep_flows) = run.judge(names.len(), judge, attempt, &step, &failure, &notes, &menu)?;
                let judgment::Action::Split(list) = &action else {
                    decided = (action, reason, keep_flows);
                    break;
                };
                match run.propose_split(list, &reason)? {
                    Ok(url) => {
                        decided = (action, format!("{reason}\nThe split is proposed as a plan in {url}. Nothing is created until a person merges it."), keep_flows);
                        break;
                    }
                    Err(problems) if round == 0 => {
                        println!("  judgment: the proposed split is not a valid plan, asking once more");
                        notes.push(format!("You proposed a split, and it is not a valid plan:\n{problems}\nPropose a valid one, or choose another action."));
                    }
                    Err(problems) => {
                        decided = (judgment::Action::Escalate, format!("The judgment proposed a split twice, and neither was a valid plan:\n{problems}"), false);
                    }
                }
            }
            let (action, reason, keep_flows) = decided;
            match action {
                // One more fix round in this attempt: the developer continues
                // its session with the review's items, then verify and review
                // run again. If that fails too, the judgment runs again,
                // without `extend`.
                judgment::Action::Extend => {
                    let items = match run.blocking().len() {
                        1 => "1 item".to_string(),
                        count => format!("{count} items"),
                    };
                    println!("  judgment: extend. one more round for the review's {items}. {}", first_line(&reason));
                    earlier.push(format!("Attempt {attempt} used its fix rounds at `{step}`. The judgment chose `extend`, one more round: {}", first_line(&reason)));
                    run.extended += 1;
                    run.engine_step("extend", "granted", Instant::now())?;
                    let round = used.local + 1;
                    let limit = (fix_rounds + run.extended).max(round);
                    start = Some(Start { index: dev_index, used: Used { local: round, ..used }, feedback: Some(Feedback { from: step, reason: last, round, limit }) });
                    continue;
                }
                // Finish as if the review approved, with what it asked for
                // filed as follow-ups. Every step after review still runs.
                judgment::Action::ShipWithFollowUp => {
                    let filed = match run.blocking().len() {
                        1 => "the review's 1 item goes to a follow-up issue".to_string(),
                        count => format!("the review's {count} items go to follow-up issues"),
                    };
                    println!("  judgment: ship-with-follow-up. {filed}, and the run goes on as if the review approved. {}", first_line(&reason));
                    earlier.push(format!("Attempt {attempt} used its fix rounds at `{step}`. The judgment chose `ship-with-follow-up`: {}", first_line(&reason)));
                    run.ship(&reason)?;
                    let next = names.iter().position(|name| *name == step).map_or(names.len(), |i| i + 1);
                    start = Some(Start { index: next, used, feedback: None });
                    continue;
                }
                _ => {}
            }
            println!("  judgment: {}. {}", action.name(), first_line(&reason));
            // This attempt is over. Where it stopped, and why the judgment
            // chose what it did, goes to the next one, or to a person's retry.
            let ended = LastAttempt::new(attempt, &step, &failure, Some((action.name(), &reason)));
            run.save_ending(&ended);
            if matches!(action, judgment::Action::Retry | judgment::Action::SwitchVendor | judgment::Action::Research) {
                if action == judgment::Action::Research {
                    research_question = Some(reason.clone());
                }
                last_attempt = Some(ended);
                earlier.push(format!("Attempt {attempt} stopped at `{step}`: {} The judgment chose `{}`: {}", first_line(&failure), action.name(), first_line(&reason)));
                if action == judgment::Action::SwitchVendor {
                    let listed = provider_set.as_ref().is_some_and(|set| set.roles.contains_key("develop"));
                    match (run.dev_family.clone(), listed) {
                        // This machine lists who may develop: the next
                        // attempt takes the first from another family.
                        (Some(family), true) => {
                            println!("  the next attempt's developer comes from another family than {family}");
                            avoid_dev.push(family);
                        }
                        (None, true) => println!("  nobody had developed yet, so there is no family to switch from"),
                        (_, false) => {
                            for step in steps.iter_mut() {
                                step.vendor = step.vendor.map(|v| if v == Vendor::Codex { Vendor::Claude } else { Vendor::Codex });
                            }
                            println!("  the vendors are swapped for the next attempt");
                        }
                    }
                }
                // The flows go on to the next attempt when nothing the engine
                // knows says they were the problem.
                let (asked, accepted) = run.flow_requests();
                let acceptance_name = acceptance_index.map(|i| steps[i].name.clone()).unwrap_or_default();
                let red_name = red_index.map(|i| steps[i].name.clone());
                let ending = Ending { stopped_at: &step, acceptance: &acceptance_name, red: red_name.as_deref(), keep_flows, asked, accepted };
                kept_flows = match run.flows_for_next(attempt, &ending, &steps[dev_index], &avoid_dev) {
                    Some(Ok(kept)) => {
                        println!("  the next attempt keeps the acceptance flows of this one");
                        Some(kept)
                    }
                    Some(Err(why)) => {
                        println!("  the next attempt writes its acceptance flows again: {why}");
                        None
                    }
                    None => None,
                };
                attempt += 1;
                continue 'attempts;
            }
            failure = format!("{failure}\n\nJudgment: {}. {reason}", action.name());
        } else {
            run.save_ending(&LastAttempt::new(attempt, &step, &failure, None));
        }
        store.set_stage(&repo, issue.number, &step, "failed", Some(&failure))?;
        label(&repo, issue.number, Some("blocked"), Some("in-progress"));
        println!("FAILED at {step}, in attempt {attempt}, after {fix_rounds_used} fix round(s): {failure}");
        if let Some((_, url)) = &run.pr {
            println!("  the pull request stays open: {url}");
        }
        println!("  a person decides from here. Worktree kept at {}", worktree.display());
        return Ok(false);
    }
    if fix_rounds_used > 0 {
        println!("  passed after {fix_rounds_used} fix round(s)");
    }
    if used.syncs > 0 {
        println!("  {base} moved {} time(s) during the run and was merged in", used.syncs);
    }

    let Some((_, url)) = run.pr.clone() else {
        store.set_stage(&repo, issue.number, "reviewed", "passed", None)?;
        println!("PASSED every step. No pull request opened (--no-pr)");
        return Ok(true);
    };
    if !run.merged {
        let (stage, status, note) = if follows {
            ("github", "green", "\n  GitHub's checks and review are green. Not merged (--no-merge)")
        } else {
            ("pr", "open", "")
        };
        store.set_stage(&repo, issue.number, stage, status, None)?;
        println!("PASSED every step. Pull request: {url}{note}");
        return Ok(true);
    }

    // Merged. The branch, the worktree and the label have done their work.
    // The run's files stay.
    store.set_stage(&repo, issue.number, "merged", "done", None)?;
    label(&repo, issue.number, None, Some("in-progress"));
    if let Err(e) = github::delete_branch(&repo, &branch) {
        eprintln!("warning: could not delete the branch {branch} on GitHub: {e}");
    }
    let cleanup = run.git_lock().and_then(|_held| {
        let removed = git::git(&run.repo_dir, &["worktree", "remove", "--force", &worktree.display().to_string()])
            .and_then(|_| git::git(&run.repo_dir, &["branch", "-D", &branch]));
        // No retry follows a merge, so its saved flows go too.
        forget_flows(&run.repo_dir, issue.number)?;
        removed
    });
    if let Err(e) = cleanup {
        eprintln!("warning: could not remove the worktree, its branch or its saved flows: {e:#}");
    }
    println!("MERGED into {base}: {url}");
    return Ok(true);
    }
    }
}

/// What a row should say, given where its pull request stands on GitHub.
/// `None` means the row is already right, or is not the engine's to change.
pub(crate) fn reconciled(stage: &str, status: &str, pr: &str) -> Option<(&'static str, &'static str)> {
    // Only rows that ended with a pull request waiting. A run in progress is
    // left to the process that is running it.
    let waiting = matches!(status, "open" | "green" | "failed" | "stopped");
    match (waiting, pr) {
        (true, "merged") if stage != "merged" => Some(("merged", "done")),
        (true, "closed") if matches!(status, "open" | "green") => Some(("pr", "dropped")),
        _ => None,
    }
}

/// Whether a row waits for a person only because nobody told the engine
/// its issue was closed: it failed or was stopped before any pull request,
/// and a person has since closed the issue, for example after splitting it.
/// A row with a pull request follows `reconciled` instead.
pub(crate) fn closed_by_a_person(status: &str, has_pr: bool, issue_closed: bool) -> bool {
    issue_closed && !has_pr && matches!(status, "failed" | "stopped")
}

/// Marks the row of an issue that is closed on GitHub as dropped, when
/// `closed_by_a_person` says so. Returns whether it changed the row.
pub(crate) fn drop_closed(store: &Store, repo: &str, number: u64) -> Result<bool> {
    let Some(row) = store.issue(repo, number)? else { return Ok(false) };
    if !closed_by_a_person(&row.status, row.pr_url.is_some(), true) {
        return Ok(false);
    }
    store.set_stage(repo, number, &row.stage, "dropped", Some("the issue is closed on GitHub"))?;
    Ok(true)
}

/// Brings the state database in line with GitHub for pull requests that a
/// person merged or closed by hand, and for issues a person closed before
/// they had one. Returns how many rows changed.
pub fn reconcile() -> Result<usize> {
    let home = util::home()?;
    let store = Store::open(&home)?;
    let mut changed = 0;
    for row in store.issues()? {
        if row.pr_url.is_none() && closed_by_a_person(&row.status, false, true) {
            match issue::is_closed(&row.repo, row.number) {
                Ok(true) if drop_closed(&store, &row.repo, row.number)? => {
                    println!("{}#{} {}: the issue is closed on GitHub, was recorded as {} ({})", row.repo, row.number, row.key, row.stage, row.status);
                    changed += 1;
                }
                Ok(_) => {}
                Err(e) => eprintln!("warning: could not read {}#{}: {e:#}", row.repo, row.number),
            }
            continue;
        }
        let Some(number) = row.pr_url.as_deref().and_then(|url| url.rsplit('/').next()).and_then(|n| n.parse::<u64>().ok()) else { continue };
        if !matches!(row.status.as_str(), "open" | "green" | "failed" | "stopped") {
            continue;
        }
        let state = match github::pr_state(&row.repo, number) {
            Ok(state) => state,
            Err(e) => {
                eprintln!("warning: could not read {}: {e}", row.pr_url.as_deref().unwrap_or(""));
                continue;
            }
        };
        if let Some((stage, status)) = reconciled(&row.stage, &row.status, state) {
            let note = if state == "merged" { None } else { Some("its pull request was closed without merging") };
            store.set_stage(&row.repo, row.number, stage, status, note)?;
            println!("{}#{} {}: its pull request is {state} on GitHub, was recorded as {} ({})", row.repo, row.number, row.key, row.stage, row.status);
            changed += 1;
        }
    }
    Ok(changed)
}

/// The issues waiting for a person: every run that ended blocked, with why.
pub fn blocked() -> Result<()> {
    let home = util::home()?;
    let store = Store::open(&home)?;
    let waiting: Vec<_> = store.issues()?.into_iter().filter(|row| matches!(row.status.as_str(), "failed" | "stopped")).collect();
    if waiting.is_empty() {
        println!("no issue is waiting for a person");
        return Ok(());
    }
    for row in waiting {
        println!("{}#{} {}  {}", row.repo, row.number, row.key, row.title);
        if row.status == "stopped" {
            println!("  stopped by hand at {}, {}", row.stage, row.updated_at);
            println!(
                "  next: `factory run {n}` picks it up at {}, `factory retry {n}` starts it over, `factory drop {n}` takes it off the queue",
                row.stage,
                n = row.number
            );
            continue;
        }
        println!("  stopped at {}, {}", row.stage, row.updated_at);
        let failure = row.failure.unwrap_or_default();
        // The judgment's answer is what a person reads first.
        match failure.split_once("\n\nJudgment: ") {
            Some((what, judgment)) => {
                println!("  what failed: {}", first_line(what));
                println!("  judgment: {}", judgment.trim().replace('\n', "\n    "));
            }
            None => println!("  what failed: {}", first_line(&failure)),
        }
        if let Some(url) = &row.pr_url {
            println!("  pull request: {url}");
        }
        println!("  files: {}", home.join("runs").join(util::repo_dir_name(&row.repo)).join(format!("issue-{}", row.number)).join(&row.run_id).display());
        println!("  next: `factory retry {}` starts it over, `factory drop {}` takes it off the queue", row.number, row.number);
    }
    Ok(())
}

/// Takes an issue off the queue: closes what the engine opened for it on
/// GitHub, removes its worktree, and removes the labels that would have it
/// picked again. The issue itself stays open.
pub fn drop_issue(repo_dir: &Path, number: u64) -> Result<bool> {
    let repo_dir = repo_dir.canonicalize().with_context(|| format!("{} does not exist", repo_dir.display()))?;
    let repo = repo_name(&repo_dir)?;
    let home = util::home()?;
    let store = Store::open(&home)?;
    let name = util::repo_dir_name(&repo);
    let Some(_issue_lock) = lock::try_acquire(&home, &issue_lock(&repo, number))? else {
        bail!("issue #{number} is being run by another process");
    };
    let Some(row) = store.issue(&repo, number)? else {
        bail!("issue #{number} of {repo} has never been run, so there is nothing to drop");
    };
    let branch = format!("factory/issue-{number}-{}", row.key);
    let _git = lock::acquire(&home, &format!("git-{name}"), &|| {})?;
    if let Some((pr, url)) = github::find_pr(&repo, &branch)? {
        github::close_pr(&repo, pr, "Closed by `factory drop`: this issue was taken off the queue.")?;
        println!("closed {url}");
    }
    if git::remote_branch_exists(&repo_dir, &branch)? {
        github::delete_branch(&repo, &branch)?;
        println!("deleted the branch {branch} on GitHub");
    }
    let worktree = home.join("worktrees").join(&name).join(format!("issue-{number}"));
    if worktree.exists() {
        git::git(&repo_dir, &["worktree", "remove", "--force", &worktree.display().to_string()])?;
        println!("removed the worktree {}", worktree.display());
    }
    let _ = git::git(&repo_dir, &["branch", "-D", &branch]);
    // A retry after a drop writes its flows again.
    if forget_flows(&repo_dir, number)? {
        println!("removed the saved acceptance flows {}", flows_ref(number));
    }
    for label_name in ["today", "in-progress", "blocked"] {
        label(&repo, number, None, Some(label_name));
    }
    let said = gh::api(
        "POST",
        &format!("repos/{repo}/issues/{number}/comments"),
        Some(&json!({ "body": "Taken off the queue with `factory drop`. The pull request and branch from the last attempt are gone. The issue stays open." })),
    );
    if let Err(e) = said {
        eprintln!("warning: could not comment on the issue: {e}");
    }
    store.set_stage(&repo, number, &row.stage, "dropped", row.failure.as_deref())?;
    println!("issue #{number} is off the queue. Its run files are kept");
    Ok(true)
}

/// Lets a test cut a run off at a chosen step, once. Not in release builds.
#[cfg(debug_assertions)]
fn test_crash(step: &str) {
    let (Ok(at), Ok(mark)) = (std::env::var("FACTORY_TEST_CRASH_AT"), std::env::var("FACTORY_TEST_CRASH_MARK")) else {
        return;
    };
    if at == step && !Path::new(&mark).exists() {
        let _ = std::fs::write(&mark, "cut off here");
        std::process::exit(86);
    }
}

pub fn status() -> Result<()> {
    let home = util::home()?;
    let store = Store::open(&home)?;
    let issues = store.issues()?;
    if issues.is_empty() {
        println!("no issues have been run yet ({})", home.display());
        return Ok(());
    }
    for row in issues {
        println!("{}#{} {}  {}", row.repo, row.number, row.key, row.title);
        println!("  stage {} ({}), run {}, updated {}", row.stage, row.status, row.run_id, row.updated_at);
        if let Some(sha) = &row.head_sha {
            println!("  commit {sha}");
        }
        if let Some(url) = &row.pr_url {
            println!("  pull request {url}");
        }
        let mut shown_round = 0;
        for state::Ran { step, vendor, attempt, verdict, exit_code, duration_ms, round, plugins, .. } in store.steps(&row.repo, row.number, &row.run_id)? {
            if round != shown_round {
                println!("    back for pass {}", round + 1);
                shown_round = round;
            }
            let who = vendor.map(|v| format!(" [{v}{}]", providers::with_plugins(&plugins))).unwrap_or_default();
            let code = exit_code.map(|c| c.to_string()).unwrap_or_else(|| "-".into());
            println!("    {step}{who} attempt {attempt}: {verdict}, exit {code}, {:.1} s", duration_ms as f64 / 1000.0);
        }
        if let Some(failure) = &row.failure {
            println!("  failure: {}", first_line(failure));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flow_change_request_written_as_null_text_is_no_request() {
        let request = |value: &str| {
            let json = format!(r#"{{"summary":"s","commit_subject":"c","files_changed":[],"verify_ran":"not_run","notes":"","flow_change_request":{value}}}"#);
            serde_json::from_str::<DevReport>(&json).unwrap().flow_change_request
        };
        for none in ["null", r#""null""#, r#""NULL""#, r#"" None ""#, r#""n/a""#, r#""""#, r#""  ""#] {
            assert_eq!(request(none), None, "{none}");
        }
        assert_eq!(request(r#""a.yaml: drop the last assertion""#).as_deref(), Some("a.yaml: drop the last assertion"));
        assert_eq!(request(r#""None of the flows can see the color""#).as_deref(), Some("None of the flows can see the color"));
    }

    #[test]
    fn scope_gate_matches_whole_path_parts() {
        let scope = vec!["Sources/App/".to_string(), "./Sources/UI/List".to_string(), "README.md".to_string()];
        let files: Vec<String> = [
            "Sources/App/TodoApp.swift",
            "Sources/UI/List/Row/RowView.swift",
            "README.md",
            "Sources/UI/ListDetail/Detail.swift",
            "Sources/Application.swift",
            ".maestro/add.yaml",
            "TodoTrial.xcodeproj/project.pbxproj",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            outside_scope(&files, &scope),
            vec![
                "Sources/UI/ListDetail/Detail.swift",
                "Sources/Application.swift",
                ".maestro/add.yaml",
                "TodoTrial.xcodeproj/project.pbxproj"
            ]
        );
    }

    #[test]
    fn a_round_reruns_only_flows_the_base_branch_has() {
        let paths = |list: &[&str]| list.iter().map(|flow| format!(".maestro/{flow}.yaml")).collect::<Vec<_>>();
        let new = paths(&["new"]);
        // A flaky flow the base branch has runs once more.
        assert_eq!(worth_rerunning(paths(&["kept", "carried"]), &new), paths(&["kept", "carried"]));
        // The issue's new flow fails on purpose during development, alone or not.
        assert!(worth_rerunning(paths(&["new"]), &new).is_empty());
        assert!(worth_rerunning(paths(&["kept", "new"]), &new).is_empty());
    }

    #[test]
    fn log_tails_keep_the_end() {
        let dir = std::env::temp_dir().join(format!("factory-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("log.txt");
        let text: String = (1..=500).map(|n| format!("line {n}\n")).collect();
        std::fs::write(&file, text).unwrap();
        let shown = tail(&file);
        assert!(shown.ends_with("line 500"), "{shown}");
        assert_eq!(shown.lines().count(), LOG_TAIL_LINES);
        assert!(!shown.contains("line 380\n"));

        // One very long line is cut from the front, on a character boundary.
        std::fs::write(&file, "é".repeat(LOG_TAIL_CHARS)).unwrap();
        assert!(tail(&file).len() <= LOG_TAIL_CHARS);
        assert_eq!(tail(&dir.join("missing.txt")), "");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(first_line("\n\n  scope gate: x\nmore"), "scope gate: x");
        assert_eq!(first_line(&"a".repeat(200)).chars().count(), 163);
    }

    #[test]
    fn a_check_that_could_not_run_is_known_by_its_last_line() {
        let dir = std::env::temp_dir().join(format!("factory-last-line-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (stdout, stderr) = (dir.join("stdout.log"), dir.join("stderr.log"));
        std::fs::write(&stdout, "building\n  no iPad simulator  \n\n").unwrap();
        std::fs::write(&stderr, "from stderr\n").unwrap();
        assert_eq!(last_line(&[&stdout, &stderr]), "no iPad simulator");
        // Nothing on stdout: stderr's last line, then a stand-in.
        std::fs::write(&stdout, "\n  \n").unwrap();
        assert_eq!(last_line(&[&stdout, &stderr]), "from stderr");
        std::fs::write(&stderr, "").unwrap();
        assert_eq!(last_line(&[&stdout, &dir.join("missing.log")]), "no reason given");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_row_follows_what_a_person_did_on_github() {
        // Merged by hand while the engine thought the pull request was open, or stuck.
        assert_eq!(reconciled("pr", "open", "merged"), Some(("merged", "done")));
        assert_eq!(reconciled("github", "green", "merged"), Some(("merged", "done")));
        assert_eq!(reconciled("github", "failed", "merged"), Some(("merged", "done")));
        // Closed without merging: off the list of open pull requests, but a stuck issue stays stuck.
        assert_eq!(reconciled("pr", "open", "closed"), Some(("pr", "dropped")));
        assert_eq!(reconciled("verify", "failed", "closed"), None);
    }

    #[test]
    fn an_issue_closed_before_its_pull_request_no_longer_waits_for_a_person() {
        // Failed or stopped with no pull request, then closed on GitHub: off the list.
        assert!(closed_by_a_person("failed", false, true));
        assert!(closed_by_a_person("stopped", false, true));
        // Still open, it still waits for a person.
        assert!(!closed_by_a_person("failed", false, false));
        // A row with a pull request keeps the pull request's own rules.
        assert!(!closed_by_a_person("failed", true, true));
        // Running, finished or already dropped rows are not this rule's to change.
        for status in ["running", "waiting", "done", "dropped", "open", "green"] {
            assert!(!closed_by_a_person(status, false, true), "{status}");
        }
        // Stopped while it waited on GitHub, then merged by a person.
        assert_eq!(reconciled("github", "stopped", "merged"), Some(("merged", "done")));
        assert_eq!(reconciled("github", "stopped", "closed"), None);
        // Nothing to change, and a run in progress is never touched.
        assert_eq!(reconciled("pr", "open", "open"), None);
        assert_eq!(reconciled("merged", "done", "merged"), None);
        assert_eq!(reconciled("github", "running", "merged"), None);
        assert_eq!(reconciled("develop", "waiting", "closed"), None);
    }

    #[test]
    fn flows_go_on_only_when_nothing_says_they_were_the_problem() {
        let ending = |stopped_at, keep_flows, asked, accepted| Ending { stopped_at, acceptance: "acceptance", red: Some("red"), keep_flows, asked, accepted };
        // As BLNK-Tracker-Water #98 and #101: the developer's approach failed review.
        assert_eq!(flows_stand(&ending("review", true, false, false)), Ok(()));
        assert_eq!(flows_stand(&ending("github", true, false, false)), Ok(()));
        // The judgment did not clear them, which is also what a reply without the field says.
        assert!(flows_stand(&ending("review", false, false, false)).unwrap_err().contains("the judgment did not say"));
        // A flow change request, asked or accepted, whatever the judgment says.
        assert!(flows_stand(&ending("verify", true, true, false)).unwrap_err().contains("asked for a flow change"));
        assert!(flows_stand(&ending("verify", true, true, true)).unwrap_err().contains("accepted flow change request"));
        // The attempt failed writing them or checking that they fail.
        assert_eq!(flows_stand(&ending("acceptance", true, false, false)), Err("the attempt stopped at `acceptance`".to_string()));
        assert_eq!(flows_stand(&ending("red", true, false, false)), Err("the attempt stopped at `red`".to_string()));
        // A workflow without a red check has no step of that name to stop at.
        assert_eq!(flows_stand(&Ending { red: None, ..ending("red", true, false, false) }), Ok(()));
    }

    #[test]
    fn a_progress_file_from_before_kept_flows_still_resumes() {
        // As this version of the engine wrote it, before `keep` and `red_stands`.
        let old = r#"{
            "names": ["acceptance", "red", "develop", "verify", "review"], "index": 3,
            "used": {"local": 0, "github": 0, "syncs": 0}, "feedback": null,
            "base_sha": "aaa", "expected": "bbb", "head_sha": "bbb",
            "acceptance": {"vendor": "claude", "sha": "ccc", "report": {"summary": "s", "flows": [".maestro/a.yaml"], "added_ids": [], "notes": ""}},
            "red": "passed (exit 0, 3 s)", "ids": ["a.b"], "fixes": [], "pr": null, "merged": false,
            "dev": null, "dev_vendor": "codex", "dev_subject": null, "first_subject": null, "dev_session": null,
            "earlier_review": null, "ruling": null, "verify": null, "review": null
        }"#;
        let progress: Progress = serde_json::from_str(old).unwrap();
        assert!(progress.keep.is_none() && progress.red_stands.is_none());
        // Nor does it name its flow steps, or the contract its flows were written for.
        assert!(progress.acceptance_step.is_none() && progress.red_step.is_none());
        assert!(progress.acceptance.as_ref().is_some_and(|a| a.contract.is_none()));
        assert_eq!(progress.acceptance.map(|a| a.sha), Some("ccc".to_string()));

        // What this version writes comes back whole.
        let mut value: Value = serde_json::from_str(old).unwrap();
        let kept = json!({"attempt": 1, "acceptance": value["acceptance"].clone(), "family": "anthropic", "ids": ["a.b"], "red": ["aaa", "passed (exit 0, 3 s)"]});
        value["keep"] = kept;
        value["red_stands"] = json!("the kept flows failed on this same base in attempt 1");
        let progress: Progress = serde_json::from_value(value).unwrap();
        let kept = progress.keep.unwrap();
        assert!(kept.run.is_none(), "flows kept within one run come from an attempt");
        assert_eq!(kept.source(), "attempt 1");
        assert_eq!((kept.attempt, kept.family.as_deref(), kept.red), (1, Some("anthropic"), Some(("aaa".to_string(), "passed (exit 0, 3 s)".to_string()))));
        assert!(progress.red_stands.unwrap().contains("same base"));
    }

    #[test]
    fn a_progress_file_from_before_extend_and_ship_still_resumes() {
        // As BLNK-Tracker-Water #101's second attempt left it: at review, with
        // every fix round used.
        let mut value = json!({
            "names": ["develop", "verify", "review"], "index": 2, "used": {"local": 3, "github": 0, "syncs": 0}, "feedback": null,
            "base_sha": "8efbfacbea", "expected": "402908d260", "head_sha": "402908d260", "acceptance": null, "red": null,
            "ids": [], "fixes": [], "pr": null, "merged": false, "dev": null, "dev_vendor": "claude", "dev_subject": null,
            "first_subject": null, "dev_session": null, "earlier_review": null, "ruling": null, "verify": "passed (exit 0, 197 s)", "review": null
        });
        let progress: Progress = serde_json::from_value(value.clone()).unwrap();
        // Nothing was granted, and nothing says verify passed on a commit, so
        // neither way to finish is offered on what it can't show.
        assert_eq!((progress.verified, progress.extended), (None, 0));
        assert!(progress.shipped.is_none());

        // What this version writes comes back whole: a grant stays granted.
        value["verified"] = json!("402908d260");
        value["extended"] = json!(1);
        value["shipped"] = json!({"commit": "402908d260", "reason": "A small regression.", "items": [{"title": "Regression from #101: Reserve space", "text": "Reserve space.", "tie": "regression: overlap", "issue": [124, "https://example.invalid/124"], "error": null}]});
        let progress: Progress = serde_json::from_value(value).unwrap();
        assert_eq!((progress.verified.as_deref(), progress.extended), (Some("402908d260"), 1));
        let shipped = progress.shipped.unwrap();
        assert_eq!((shipped.commit.as_str(), shipped.items[0].issue.as_ref().map(|(n, _)| *n)), ("402908d260", Some(124)));
    }

    /// As BLNK-Tracker-Water #150's first attempt ended.
    fn flow_ids_gate() -> LastAttempt {
        LastAttempt::new(
            1,
            "acceptance",
            "flow-ids gate: flows use IDs that are neither listed for this issue nor in the code: ^Days$, ^BackButton$",
            Some(("retry", "The writer found the Days title by id. Find system-drawn elements by their text.")),
        )
    }

    #[test]
    fn research_acceptance_and_develop_are_told_where_the_last_attempt_stopped() {
        let told = last_attempt_text(Some(&flow_ids_gate()));
        assert_eq!(
            told,
            "Attempt 1 stopped at the `acceptance` step:\n\nflow-ids gate: flows use IDs that are neither listed for this issue nor in the code: ^Days$, ^BackButton$\n\nThe judgment chose `retry`: The writer found the Days title by id. Find system-drawn elements by their text.\n\nDon't repeat what stopped it."
        );
        for module in ["agent/research", "agent/acceptance", "agent/dev"] {
            let template = workflow::builtin(module, "prompt.md").unwrap();
            let prompt = render(&template, &[("last_attempt", &told)]);
            assert!(prompt.contains(&format!("## What the last attempt ran into\n\n{told}\n")), "{module}: {prompt}");
            let first = render(&template, &[("last_attempt", &last_attempt_text(None))]);
            assert!(first.contains("## What the last attempt ran into\n\nNone. This is the first attempt at this issue.\n"), "{module}: {first}");
        }
        // A person's retry says it came from the run before, and a run with no
        // judgment says only where it stopped.
        let retried = LastAttempt { run: Some("20261218T000501Z".into()), action: None, reason: None, ..flow_ids_gate() };
        let told = last_attempt_text(Some(&retried));
        assert!(told.starts_with("The run before this one stopped at the `acceptance` step:"), "{told}");
        assert!(told.ends_with("^BackButton$\n\nA person then started the issue over.\n\nDon't repeat what stopped it."), "{told}");
        // A long log is cut, a judgment's few sentences are not.
        let long = LastAttempt::new(2, "verify", &"x".repeat(5000), Some(("retry", "Short.")));
        assert_eq!(long.failure.chars().count(), BRIEF_FAILURE + 3);
        assert_eq!(long.reason.as_deref(), Some("Short."));
    }

    #[test]
    fn the_developer_s_prompts_show_the_briefs_of_the_plugins_its_call_loads() {
        let plugin = |name: &str, brief: Option<&str>| agent::Plugin { name: name.into(), dir: format!("/p/{name}").into(), brief: brief.map(str::to_string) };
        let sp = plugin("sp", Some("Load `sp:debugging` with the Skill tool when a test fails.\n"));
        let other = plugin("other", Some("  Use `other:plan` first.  "));
        let plain = plugin("plain", None);
        // A title that names the value is the issue's text, not a place for briefs.
        let values = [("number", "7".to_string()), ("title", "Shows {{plugin_briefs}}".to_string()), ("conflicts", "- `a.swift`".to_string())];
        // Each opens with its paragraphs, then the section, then its own first one.
        for (file, opens, first) in [("prompt.md", "You are the developer", "# Issue #7: "), ("fix.md", "Your work on issue #7", "# What failed"), ("conflict.md", "While your work on issue #7", "# The conflicts")] {
            let template = workflow::builtin("agent/dev", file).unwrap();
            let shown = render_for(&template, &[sp.clone(), plain.clone(), other.clone()], &values);
            let section = "# Skills in this session\n\nLoad `sp:debugging` with the Skill tool when a test fails.\n\nUse `other:plan` first.\n\n";
            assert!(shown.starts_with(opens) && shown.contains(&format!(".\n\n{section}{first}")), "{file}: {shown}");
            assert_eq!(shown.matches("# Skills in this session").count(), 1, "{file}");
            // Without a brief there is no section, and no gap where it was.
            let none = render_for(&template, &[], &values);
            assert_eq!(render_for(&template, std::slice::from_ref(&plain), &values), none, "{file}");
            assert!(!none.contains("Skills in this session") && !none.contains("\n\n\n"), "{file}: {none}");
            assert!(none.contains(&format!(".\n\n{first}")), "{file}: {none}");
            assert_eq!(none, shown.replace(section, ""), "{file}");
            if file == "prompt.md" {
                assert!(shown.contains("# Issue #7: Shows {{plugin_briefs}}\n") && none.contains("# Issue #7: Shows {{plugin_briefs}}\n"), "{shown}");
            }
        }
        assert_eq!(plugin_briefs(&[plugin("blank", Some(" \n "))]), "");
    }

    #[test]
    fn only_the_older_flows_an_accepted_request_named_may_change() {
        let paths = |list: &[&str]| list.iter().map(|path| path.to_string()).collect::<Vec<_>>();
        let older = ".maestro/0.2.0_edit_screenshots.yaml";
        let changed = paths(&["Sources/UI/Edit/EditView.swift", older, ".maestro/other.yaml"]);
        let there = |_: &str| true;
        // Without a leave, every flow is locked, as before.
        assert_eq!(locked_flows(&changed, &[], &there), paths(&[older, ".maestro/other.yaml"]));
        // With one, the flow it names may change, and no other.
        let open = paths(&[older]);
        assert_eq!(locked_flows(&changed, &open, &there), paths(&[".maestro/other.yaml"]));
        // It may not go.
        assert_eq!(locked_flows(&changed, &open, &|f| f != older), paths(&[older, ".maestro/other.yaml"]));

        // The developer's rule says so, and is as before without one.
        assert_eq!(flow_rule(&[]), "Never create or edit a file in `.maestro/`.");
        let rule = flow_rule(&open);
        assert!(rule.starts_with(&format!("Never create or edit a file in `.maestro/`, apart from the older flow `{older}`.")), "{rule}");
        assert!(rule.contains("Keep every assertion: drop or weaken none, and delete no flow"), "{rule}");
        assert!(flow_rule(&paths(&[older, ".maestro/b.yaml"])).contains(&format!("apart from the older flows `{older}`, `.maestro/b.yaml`.")));
        let told = older_flows_told(&open, "Centering the card before tapping keeps every assertion.");
        assert!(told.starts_with("The acceptance writer accepted your flow change request. Its reason: Centering the card"), "{told}");
        assert!(told.contains(&format!("You may edit `{older}` and no other file in `.maestro/`, even outside the scope.")), "{told}");
        // The built-in fix prompt has the rule where it said never to edit a flow.
        let fix = workflow::builtin("agent/dev", "fix.md").unwrap();
        assert!(fix.contains("\n- {{flow_rule}}\n") && !fix.contains("Never create or edit"), "{fix}");
    }

    #[test]
    fn the_flow_ruling_rules_on_an_older_flow_and_keeps_its_assertions() {
        // BLNK-Swipe #231's writer accepted, then found no flow it could
        // change. #230's rejected for the same reason.
        let brief = workflow::builtin("agent/acceptance", "ruling.md").unwrap();
        assert!(brief.contains("That the list above leaves it out, or is empty, is no reason to reject."), "{brief}");
        assert!(brief.contains("reject a change that drops or weakens any of its assertions"), "{brief}");
        assert!(brief.contains("If you accept, edit nothing: the engine lets the developer make the change you accepted, in that file only, in its next round."), "{brief}");
        // The issue's own flows go as before.
        assert!(brief.contains("If you accept, change only files in the list above."), "{brief}");
    }

    #[test]
    fn a_progress_file_keeps_the_leave_to_edit_an_older_flow() {
        let mut value = json!({
            "names": ["develop", "verify", "review", "full"], "index": 0, "used": {"local": 2, "github": 0, "syncs": 0}, "feedback": null,
            "base_sha": "16ba0ba6d6", "expected": "3c862fe14c", "head_sha": "3c862fe14c", "acceptance": null, "red": null,
            "ids": [], "fixes": [], "pr": null, "merged": false, "dev": null, "dev_vendor": "claude", "dev_subject": null,
            "first_subject": null, "dev_session": null, "earlier_review": null, "ruling": null, "verify": null, "review": null
        });
        // A file from before has none.
        let progress: Progress = serde_json::from_value(value.clone()).unwrap();
        assert!(progress.flow_edit.is_none());
        // A run cut off before the round that may edit the flow keeps the leave.
        value["ruling"] = json!([{"decision": "accept", "reason": "r"}, null]);
        value["flow_edit"] = json!({"files": [".maestro/0.2.0_edit_screenshots.yaml"], "reason": "r", "commit": null});
        let progress: Progress = serde_json::from_value(value).unwrap();
        let edit = FlowEdit { files: vec![".maestro/0.2.0_edit_screenshots.yaml".to_string()], reason: "r".to_string(), commit: None };
        assert_eq!(progress.flow_edit, Some(edit));
    }

    #[test]
    fn the_acceptance_writer_finds_system_elements_by_text() {
        let brief = workflow::builtin("agent/acceptance", "prompt.md").unwrap();
        assert!(!brief.contains("Use `text` only to check content the flow typed itself"), "{brief}");
        assert!(brief.contains("Find the app's own elements by `id`"), "{brief}");
        assert!(brief.contains("Find elements the system draws by their exact visible `text`, anchored, such as `text: \"^Days$\"`"), "{brief}");
        // The flow-ids gate reads only `id`, so such a flow passes it.
        let flow = flows::read("appId: a.b\n---\n- launchApp\n- tapOn:\n    text: \"^Days$\"\n- assertVisible:\n    id: \"days.sheet.root\"\n- tapOn: \"^Back$\"\n").unwrap();
        assert_eq!(flow.ids, vec!["days.sheet.root"]);
    }

    #[test]
    fn a_progress_file_from_before_endings_still_resumes() {
        let mut value = json!({
            "names": ["acceptance", "develop"], "index": 1, "used": {"local": 0, "github": 0, "syncs": 0}, "feedback": null,
            "base_sha": "8efbfacbea", "expected": "6044dddd8c", "head_sha": null, "acceptance": null, "red": null,
            "ids": [], "fixes": [], "pr": null, "merged": false, "dev": null, "dev_vendor": null, "dev_subject": null,
            "first_subject": null, "dev_session": null, "earlier_review": null, "ruling": null, "verify": null, "review": null
        });
        let progress: Progress = serde_json::from_value(value.clone()).unwrap();
        assert_eq!((progress.last_attempt, progress.ended), (None, None));
        // What this version writes comes back whole.
        value["last_attempt"] = serde_json::to_value(flow_ids_gate()).unwrap();
        value["ended"] = serde_json::to_value(LastAttempt { attempt: 2, ..flow_ids_gate() }).unwrap();
        let progress: Progress = serde_json::from_value(value).unwrap();
        assert_eq!(progress.last_attempt, Some(flow_ids_gate()));
        assert_eq!(progress.ended.map(|ended| ended.attempt), Some(2));
    }

    const MARKED: &str = r#"<!-- factory:issue {"v":1,"plan":"trial","key":"a","scope":["Sources/"],"accept":["The element can be tapped"],"flows":[{"file":"a.yaml","new":true}],"accessibility_ids":["a.b"]} -->"#;

    #[test]
    fn the_contract_hash_is_stable_and_follows_only_what_the_flows_are_written_from() {
        let marker = parse_marker(MARKED).unwrap();
        // Pinned: a change to the hash makes every retry after it write its flows again.
        assert_eq!(contract_hash(&marker), "9fefff182adec4a8");
        let edited = |edit: &dyn Fn(&mut Marker)| {
            let mut copy = marker.clone();
            edit(&mut copy);
            contract_hash(&copy)
        };
        let edits: [&dyn Fn(&mut Marker); 7] = [
            &|m| m.plan = "trial-2".into(),
            &|m| m.key = Some("b".into()),
            &|m| m.scope.push("Shared/".into()),
            &|m| m.accept[0] = "The element can be tapped twice".into(),
            &|m| m.flows[0].file = "b.yaml".into(),
            &|m| m.flows[0].new = false,
            &|m| m.accessibility_ids.push("a.c".into()),
        ];
        for (n, edit) in edits.iter().enumerate() {
            assert_ne!(edited(*edit), contract_hash(&marker), "edit {n} changes the contract");
        }
        // What the flows are not written from leaves it as it was.
        assert_eq!(edited(&|m| m.depends_on.push("#3".into())), contract_hash(&marker));
        assert_eq!(edited(&|m| m.v = 2), contract_hash(&marker));
    }

    #[test]
    fn a_retry_keeps_the_last_runs_flows_only_when_nothing_rules_them_out() {
        let dir = std::env::temp_dir().join(format!("factory-retry-flows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| git::git(&repo, &["-c", "user.name=T", "-c", "user.email=t@example.invalid"].iter().chain(args).copied().collect::<Vec<_>>()).unwrap();
        run(&["init", "--quiet", "-b", "dev"]);
        std::fs::write(repo.join("a.yaml"), "- launchApp\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "--quiet", "-m", "test(acceptance): flows for #7"]);
        let flows = git::head(&repo).unwrap();
        let marker = parse_marker(MARKED).unwrap();
        let runs = dir.join("runs");
        std::fs::create_dir_all(runs.join("run1")).unwrap();
        // The latest run: its flows passed red on base `aaa`, and review failed.
        let base = json!({
            "names": ["acceptance", "red", "develop", "verify", "review"], "index": 4,
            "used": {"local": 0, "github": 0, "syncs": 0}, "feedback": null,
            "base_sha": "aaa", "expected": "bbb", "head_sha": "bbb",
            "acceptance": {"vendor": "claude", "sha": flows, "contract": contract_hash(&marker), "report": {"summary": "s", "flows": [".maestro/a.yaml"], "added_ids": [], "notes": "n"}},
            "acceptance_family": "anthropic", "acceptance_step": "acceptance", "red_step": "red",
            "red": "passed (exit 0, 3 s)", "ids": ["a.b"], "fixes": [], "pr": null, "merged": false,
            "dev": null, "dev_vendor": "codex", "dev_subject": null, "first_subject": null, "dev_session": null,
            "earlier_review": null, "ruling": null, "verify": null, "review": null
        });
        let with = |edit: &dyn Fn(&mut Value)| {
            let mut progress = base.clone();
            edit(&mut progress);
            std::fs::write(runs.join("run1/progress.json"), progress.to_string()).unwrap();
        };
        let now = marker.clone();
        let plan = |fresh: bool| retry_flows(&repo, &runs, 7, Some("run1"), fresh, &|| Ok(now.clone()));
        // Anything that refuses before the contract is read never asks GitHub.
        let unasked = |fresh: bool| retry_flows(&repo, &runs, 7, Some("run1"), fresh, &|| panic!("the contract was read"));
        let refused = |flows: RetryFlows| {
            assert!(flows.kept.is_none(), "{}", flows.said);
            assert!(flows.said.starts_with("writes the acceptance flows again, not those of run run1: "), "{}", flows.said);
            flows.refused.unwrap()
        };

        // Nothing to keep: no run, or a run that committed no flows.
        assert_eq!(retry_flows(&repo, &runs, 7, None, false, &|| panic!()).said, "no acceptance flows to keep: the last run committed none");
        with(&|p| p["acceptance"] = Value::Null);
        assert!(unasked(false).said.starts_with("no acceptance flows to keep"));

        // No saved commit, as after `factory drop`.
        with(&|_| {});
        assert_eq!(refused(unasked(false)), "their saved commit refs/factory/flows/7 is missing");
        run(&["update-ref", "refs/factory/flows/7", &flows]);

        // Kept, with what the next attempt needs.
        let kept = plan(false);
        assert!(kept.refused.is_none());
        assert_eq!(kept.said, "keeps the acceptance flows of run run1 (contract unchanged), unless they no longer apply on the new base");
        let kept = kept.kept.unwrap();
        assert_eq!((kept.run.as_deref(), kept.source()), (Some("run1"), "the run before the retry".to_string()));
        assert_eq!((kept.acceptance.sha.as_str(), kept.family.as_deref(), kept.ids), (flows.as_str(), Some("anthropic"), vec!["a.b".to_string()]));
        assert_eq!(kept.red, Some(("aaa".to_string(), "passed (exit 0, 3 s)".to_string())));

        // --fresh, whatever else holds.
        let fresh = unasked(true);
        assert_eq!((fresh.said.as_str(), fresh.kept.is_none(), fresh.refused), ("writes the acceptance flows again (--fresh)", true, None));

        // The rule of flows_stand, which a person's retry needs no judgment for.
        with(&|p| p["index"] = json!(1));
        assert_eq!(refused(unasked(false)), "the attempt stopped at `red`");
        with(&|p| p["dev"] = json!({"summary": "s", "commit_subject": "c", "files_changed": [], "verify_ran": "not_run", "notes": "", "flow_change_request": "a.yaml: drop it"}));
        assert_eq!(refused(unasked(false)), "the developer asked for a flow change");
        with(&|p| p["ruling"] = json!([{"decision": "accept", "reason": "r"}, "ddd"]));
        assert_eq!(refused(unasked(false)), "an accepted flow change request changed them");

        // A run from before the contract was recorded.
        with(&|p| p["acceptance"]["contract"] = Value::Null);
        assert_eq!(refused(unasked(false)), "that run recorded no contract to compare the issue with");
        // The saved commit is another run's.
        with(&|p| p["acceptance"]["sha"] = json!("0".repeat(40)));
        assert_eq!(refused(unasked(false)), "refs/factory/flows/7 holds another commit than theirs");

        // The issue changed, or could not be read.
        with(&|_| {});
        let mut changed = marker.clone();
        changed.accept.push("It shows a checkmark".into());
        assert_eq!(refused(retry_flows(&repo, &runs, 7, Some("run1"), false, &|| Ok(changed.clone()))), "the issue changed since they were written");
        let unread = retry_flows(&repo, &runs, 7, Some("run1"), false, &|| Err(anyhow!("HTTP 502")));
        assert_eq!(refused(unread), "the issue could not be read: HTTP 502");

        // Flows an earlier attempt handed the latest one, which stopped
        // before its acceptance step, as at research.
        with(&|p| {
            let kept = json!({"attempt": 1, "acceptance": p["acceptance"].clone(), "family": "anthropic", "ids": ["a.b"], "red": ["aaa", "passed"]});
            p["keep"] = kept;
            p["acceptance"] = Value::Null;
            p["index"] = json!(0);
            p["names"] = json!(["research", "acceptance", "red", "develop", "verify", "review"]);
        });
        let kept = plan(false).kept.unwrap();
        assert_eq!((kept.attempt, kept.run.as_deref()), (1, Some("run1")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_review_from_before_follow_ups_still_parses() {
        // As BLNK-Tracker-Water #101's reviewer answered, and as a reviewer
        // module of a project's own still answers.
        let old = r#"{"verdict":"changes","head_sha":"350965b7de","criteria":["Tap-only permissions unmet: Shared/Health/HealthSync.swift:112"],"summary":"s","items":["Shared/Health/HealthSync.swift:103-121: require a local opt-in"]}"#;
        let verdict: Verdict = serde_json::from_str(old).unwrap();
        assert!(verdict.follow_ups.is_empty());
        // Its plain items count as change requests, as they always did.
        assert_eq!(verdict.of(ItemKind::Change), vec!["Shared/Health/HealthSync.swift:103-121: require a local opt-in"]);
        let older: Verdict = serde_json::from_str(r#"{"verdict":"approve","head_sha":"abc1234","summary":"s","items":[]}"#).unwrap();
        assert!(older.criteria.is_empty() && older.follow_ups.is_empty());

        let new = r#"{"verdict":"approve","head_sha":"abc1234","criteria":[],"summary":"s","items":[{"kind":"person_check","text":"A person should look on an iPad","tie":""}],"follow_ups":[{"title":"Opt in to Health locally","files":[{"path":"Shared/Health/HealthSync.swift","lines":"103-121"}],"problem":"p","fix":"f"}]}"#;
        let verdict: Verdict = serde_json::from_str(new).unwrap();
        assert_eq!(verdict.follow_ups[0].paths(), vec!["Shared/Health/HealthSync.swift"]);
        assert_eq!(verdict.of(ItemKind::PersonCheck), vec!["A person should look on an iPad"]);
        // A misspelt field is still refused, so the reviewer is asked again.
        assert!(serde_json::from_str::<Verdict>(&new.replace("follow_ups", "followups")).is_err());

        // A run interrupted by an engine from before follow-ups picks up.
        let progress = json!({
            "names": ["develop", "verify", "review"], "index": 2, "used": {"local": 1, "github": 0, "syncs": 0}, "feedback": null,
            "base_sha": "2f812dfe0a", "expected": "350965b7de", "head_sha": "350965b7de", "acceptance": null, "red": null,
            "ids": [], "fixes": [], "pr": null, "merged": false, "dev": null, "dev_vendor": "claude", "dev_subject": null,
            "first_subject": null, "dev_session": null, "earlier_review": serde_json::from_str::<Value>(old).unwrap(),
            "ruling": null, "verify": "passed", "review": ["chatgpt", serde_json::from_str::<Value>(old).unwrap()]
        });
        let progress: Progress = serde_json::from_value(progress).unwrap();
        assert!(progress.follow_ups.is_empty());
        assert!(progress.review.unwrap().1.follow_ups.is_empty());
    }

    #[test]
    fn templates_are_filled() {
        let out = render("#{{number}} {{title}} / {{number}}", &[("number", "4"), ("title", "Shell")]);
        assert_eq!(out, "#4 Shell / 4");
    }

    #[test]
    fn a_command_is_told_which_slots_it_holds() {
        let env = |name: &str, slots: &[u32]| slot_env(name, slots).into_iter().map(|(key, value)| format!("{key}={value}")).collect::<Vec<_>>();
        assert_eq!(env("simulator", &[2]), ["FACTORY_SLOT_SIMULATORS=2", "FACTORY_SLOT_SIMULATOR=2"]);
        assert_eq!(env("simulator", &[1, 3]), ["FACTORY_SLOT_SIMULATORS=1,3", "FACTORY_SLOT_SIMULATOR=1"]);
        assert_eq!(env("ios-device", &[1]), ["FACTORY_SLOT_IOS_DEVICE=1"]);
    }

    #[test]
    fn only_a_verify_sh_with_the_marker_line_splits_red() {
        let dir = std::env::temp_dir().join(format!("factory-red-shards-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // No verify.sh at all.
        assert!(!splits_red(&dir));
        let says = |text: &str| {
            std::fs::write(dir.join("verify.sh"), text).unwrap();
            splits_red(&dir)
        };
        assert!(says("#!/usr/bin/env bash\n# factory: red shards\ndevices=\"$udid\"\n"));
        assert!(says("if true; then\n  # factory: red shards  \nfi\n"));
        // Today's template, and the words inside another line.
        assert!(!says("#!/usr/bin/env bash\nshards=1\n"));
        assert!(!says("echo \"# factory: red shards\"\n"));
        assert!(!says("# factory: red shards later\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
