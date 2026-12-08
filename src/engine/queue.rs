//! The scheduler: which issues are ready, in what order, and how many at
//! once, across one project or several. Each issue runs as its own
//! `factory run` process, so one that dies takes nothing else with it and
//! can be picked up again later.
//!
//! `factory queue` is the scheduler with one project. `factory schedule`
//! works on every project this machine has registered, with one set of
//! places for all of them. The simulators and the agent subscriptions are
//! already shared, through the pools. What this adds is who gets the next
//! free place.

use super::board::{self, Board, Entry, ProjectBoard};
use super::issue;
use super::util;
use crate::gh;
use crate::plan::create::parse_marker;
use crate::plan::validate::scopes_overlap;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// One project the scheduler works on.
pub struct Project {
    /// A checkout of the project repository.
    pub repo_dir: PathBuf,
    /// Only issues with this label are picked. `today` is how work is chosen.
    pub label: String,
    /// At most this many of its issues at once.
    pub max_parallel: Option<usize>,
}

pub struct Options {
    pub projects: Vec<Project>,
    /// How many issues may run at once, over all projects.
    pub parallel: usize,
    /// Finish one project's work before starting the next one's. Otherwise
    /// the next free place goes to the project with the fewest issues running.
    pub in_order: bool,
    /// Never end: keep looking for issues that became ready.
    pub watch: bool,
    /// Passed on to every run.
    pub no_merge: bool,
    /// Start a further issue only while the machine has room for it.
    pub guard: bool,
    /// One project, worded as `factory queue` always was.
    pub single: bool,
    /// The projects are this machine's registered ones. With `watch`, the
    /// list is read again at each look, so `factory project add` and
    /// `remove` take effect without starting the scheduler again.
    pub registered: bool,
}

/// The projects registered on this machine, in the order they were added.
pub fn registered(home: &Path) -> Result<Vec<Project>> {
    let config = super::config::Config::load(home)?;
    Ok(config.projects.iter().map(|entry| Project { repo_dir: entry.path(), label: entry.label().to_string(), max_parallel: entry.max_parallel }).collect())
}

/// What a project list read again means for the projects being worked on.
/// Positions are into `listed` for `new`, and into `known` for the others.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Follow {
    /// Listed now and not known before.
    pub new: Vec<usize>,
    /// Known and worked on, no longer listed. Its runs finish, nothing new starts.
    pub gone: Vec<usize>,
    /// Known but set aside earlier, listed again.
    pub back: Vec<usize>,
}

/// Compares the projects known, each with whether it was set aside, with the
/// list as it reads now. A known project is never forgotten, only set aside,
/// so what runs keeps its place.
pub fn follow(known: &[(PathBuf, bool)], listed: &[PathBuf]) -> Follow {
    let mut out = Follow::default();
    for (at, path) in listed.iter().enumerate() {
        if !known.iter().any(|(dir, _)| dir == path) {
            out.new.push(at);
        }
    }
    for (at, (dir, aside)) in known.iter().enumerate() {
        match (listed.contains(dir), aside) {
            (false, false) => out.gone.push(at),
            (true, true) => out.back.push(at),
            _ => {}
        }
    }
    out
}

/// How an issue is named in the output: `#7`, or `todo-trial#7` when there
/// are several projects.
struct Names {
    single: bool,
    short: Vec<String>,
}

impl Names {
    fn tag(&self, project: usize, number: u64) -> String {
        if self.single {
            format!("#{number}")
        } else {
            format!("{}#{number}", self.short[project])
        }
    }

    fn push(&mut self, repo: &str) {
        self.short.push(repo.rsplit('/').next().unwrap_or(repo).to_string());
    }
}

/// What the scheduler knows about a project when it hands out a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Load {
    /// Its issues running now. A parked issue is not running.
    pub running: usize,
    /// Its issues that could start now.
    pub startable: usize,
    pub max: Option<usize>,
}

/// Which project gets the next free place, if any.
///
/// In order: the first project with anything running or startable is the
/// one being worked on, and nobody else starts until it has neither. A
/// project with only parked issues is not in the way.
///
/// In parallel: the project with the fewest issues running, and the earlier
/// one when two have the same.
pub fn next_project(in_order: bool, loads: &[Load]) -> Option<usize> {
    let may = |load: &Load| load.startable > 0 && load.max.is_none_or(|max| load.running < max);
    if in_order {
        let current = loads.iter().position(|load| load.running > 0 || load.startable > 0)?;
        return may(&loads[current]).then_some(current);
    }
    loads.iter().enumerate().filter(|(_, load)| may(load)).min_by_key(|(index, load)| (load.running, *index)).map(|(index, _)| index)
}

/// An open issue the queue may run.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub number: u64,
    pub key: String,
    pub title: String,
    pub scope: Vec<String>,
    /// 0 runs first.
    pub priority: u8,
    /// Open issues this one is blocked by.
    pub blockers: Vec<u64>,
    /// Carries the `blocked` label: an earlier run needs a person.
    pub held: bool,
}

/// `priority:high` runs before unlabelled and `priority:normal`, which run
/// before `priority:low`.
pub fn priority_of(labels: &[String]) -> u8 {
    if labels.iter().any(|l| l == "priority:high") {
        0
    } else if labels.iter().any(|l| l == "priority:low") {
        2
    } else {
        1
    }
}

/// Issues that could start now, most urgent first.
pub fn ready(candidates: &[Candidate], tried: &BTreeSet<u64>) -> Vec<Candidate> {
    let mut found: Vec<Candidate> =
        candidates.iter().filter(|c| c.blockers.is_empty() && !c.held && !tried.contains(&c.number)).cloned().collect();
    found.sort_by_key(|c| (c.priority, c.number));
    found
}

/// Which stopped issues a person has let go again. A stopped issue carries
/// the `blocked` label, and GitHub's list may not show it at once, so one
/// comes back only after a list showed it with the label and a later one
/// without. `stopped` says for each whether it was seen with the label.
pub fn readmit(stopped: &mut BTreeMap<u64, bool>, listed: &[Candidate]) -> Vec<u64> {
    let mut back = Vec::new();
    stopped.retain(|number, seen| match listed.iter().find(|candidate| candidate.number == *number) {
        Some(candidate) if candidate.held => {
            *seen = true;
            true
        }
        Some(_) if *seen => {
            back.push(*number);
            false
        }
        _ => true,
    });
    back
}

/// Whether a run that ended without success was stopped by a person: a stop
/// is under way, or the issue says it was stopped since the run began. A row
/// stopped earlier, by a run that failed before it wrote anything, is not.
pub fn stopped_by_hand(stopping: bool, row: Option<&super::state::IssueRow>, started_at: u64) -> bool {
    stopping || row.is_some_and(|row| row.status == "stopped" && row.updated_at >= util::stamp(started_at))
}

/// Which ready issues to start, given what is running and how many more may
/// run. Two issues whose scopes overlap never run together, whatever the
/// plan said: their developers would edit the same files.
pub fn pick(ready: &[Candidate], running: &[Candidate], slots: usize) -> Vec<Candidate> {
    let mut busy: Vec<&Candidate> = running.iter().collect();
    let mut picked: Vec<Candidate> = Vec::new();
    for candidate in ready {
        if picked.len() >= slots {
            break;
        }
        if busy.iter().any(|other| scopes_overlap(&candidate.scope, &other.scope).is_some()) {
            continue;
        }
        picked.push(candidate.clone());
        busy.push(candidate);
    }
    picked
}

/// What a labelled issue that has not started waits on, for a person
/// looking at the scheduler. `busy` is what runs or is parked in its
/// project, `limit` the project's own cap when it is reached, `held_back`
/// why the machine takes no further issue, and `behind` whether a project
/// ahead of it has to finish first.
pub fn waits_on(candidate: &Candidate, busy: &[Candidate], limit: Option<usize>, held_back: Option<&str>, behind: bool) -> String {
    if candidate.held {
        return "a person: it carries the 'blocked' label".to_string();
    }
    if !candidate.blockers.is_empty() {
        let blockers: Vec<String> = candidate.blockers.iter().map(|n| format!("#{n}")).collect();
        return format!("{} to be closed", blockers.join(", "));
    }
    if let Some(other) = busy.iter().find(|other| scopes_overlap(&candidate.scope, &other.scope).is_some()) {
        return format!("#{}, which changes the same files", other.number);
    }
    if let Some(reason) = held_back {
        return format!("the machine: {reason}");
    }
    if let Some(limit) = limit {
        return format!("this project's limit of {limit} at once");
    }
    if behind {
        return "the project ahead of it".to_string();
    }
    "a free place".to_string()
}

fn labels_of(value: &Value) -> Vec<String> {
    value
        .get("labels")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(|l| l.get("name").and_then(Value::as_str)).map(str::to_string).collect())
        .unwrap_or_default()
}

/// Reads the open issues that carry the label and were made by `plan create`.
fn candidates(repo: &str, label: &str) -> Result<Vec<Candidate>> {
    let listed = gh::api_list(&format!("repos/{repo}/issues?state=open&labels={}", gh::encode(label)))?;
    let mut found = Vec::new();
    for value in listed {
        if value.get("pull_request").is_some() {
            continue;
        }
        let Some(number) = value.get("number").and_then(Value::as_u64) else { continue };
        let body = value.get("body").and_then(Value::as_str).unwrap_or("");
        // A plan's parent issue has no key. It is never run.
        let Some((marker, key)) = parse_marker(body).and_then(|m| m.key.clone().map(|key| (m, key))) else { continue };
        let labels = labels_of(&value);
        found.push(Candidate {
            number,
            key,
            title: value.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
            scope: marker.scope.clone(),
            priority: priority_of(&labels),
            blockers: issue::open_blockers(repo, number)?,
            held: labels.iter().any(|l| l == "blocked"),
        });
    }
    Ok(found)
}

struct Running {
    /// Which project it belongs to, by position.
    project: usize,
    candidate: Candidate,
    child: Child,
    log: PathBuf,
    started: Instant,
    /// The same moment in seconds since 1970, for the board.
    started_at: u64,
}

fn last_line(log: &Path) -> String {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .rev()
        .find(|line| line.starts_with("MERGED") || line.starts_with("PASSED") || line.starts_with("FAILED") || line.starts_with("error"))
        .unwrap_or("no result line")
        .to_string()
}

/// Takes out of `failed` each issue that is closed on GitHub, so it no
/// longer waits for a person. An issue still in `listed`, the open issues
/// just listed, is open, so GitHub isn't asked about it. Returns what was
/// taken out.
fn forget_closed(failed: &mut Vec<u64>, listed: &[u64], closed: &mut dyn FnMut(u64) -> bool) -> Vec<u64> {
    let mut forgotten = Vec::new();
    failed.retain(|&number| {
        if listed.contains(&number) || !closed(number) {
            return true;
        }
        forgotten.push(number);
        false
    });
    forgotten
}

/// How often the queue looks for newly ready issues while a place is free.
fn look_again() -> Duration {
    Duration::from_secs(std::env::var("FACTORY_QUEUE_LOOK_SECONDS").ok().and_then(|v| v.parse().ok()).unwrap_or(30))
}

fn pause() -> Duration {
    match std::env::var("FACTORY_POLL_SECONDS").ok().and_then(|v| v.parse::<u64>().ok()) {
        Some(0) => Duration::from_millis(100),
        Some(seconds) => Duration::from_secs(seconds.min(5)),
        None => Duration::from_secs(1),
    }
}

/// What the scheduler keeps per project.
struct State {
    repo_dir: PathBuf,
    /// `owner/name`.
    repo: String,
    label: String,
    max: Option<usize>,
    logs: PathBuf,
    /// The latest list of labelled issues.
    all: Vec<Candidate>,
    tried: BTreeSet<u64>,
    /// Issues whose next call nobody has quota for, and when to look again.
    parked: Vec<(Candidate, u64)>,
    merged: Vec<u64>,
    opened: Vec<u64>,
    failed: Vec<u64>,
    /// Issues a person stopped, kept out until they lift the label. See `readmit`.
    stopped: BTreeMap<u64, bool>,
    /// No longer registered. What runs finishes, and nothing new starts.
    aside: bool,
}

fn state_of(home: &Path, project: &Project) -> Result<State> {
    let repo_dir = project.repo_dir.canonicalize().with_context(|| format!("{} does not exist", project.repo_dir.display()))?;
    let repo = super::repo_name(&repo_dir)?;
    let logs = home.join("queue").join(util::repo_dir_name(&repo));
    std::fs::create_dir_all(&logs)?;
    Ok(State {
        repo_dir,
        repo,
        label: project.label.clone(),
        max: project.max_parallel,
        logs,
        all: Vec::new(),
        tried: BTreeSet::new(),
        parked: Vec::new(),
        merged: Vec::new(),
        opened: Vec::new(),
        failed: Vec::new(),
        stopped: BTreeMap::new(),
        aside: false,
    })
}

/// Reads the registered projects again and takes in what changed. Each
/// problem is said once, and the list as it was stands meanwhile.
fn take_in(home: &Path, states: &mut Vec<State>, names: &mut Names, running: &[Running], said: &mut BTreeSet<String>) {
    let mut once = |message: String| {
        if said.insert(message.clone()) {
            eprintln!("warning: {message}");
        }
    };
    let projects = match registered(home) {
        Ok(projects) => projects,
        Err(e) => return once(format!("could not read the registered projects again: {e:#}. Working on the ones read before")),
    };
    let mut listed: Vec<(PathBuf, &Project)> = Vec::new();
    for project in &projects {
        match project.repo_dir.canonicalize() {
            Ok(dir) => listed.push((dir, project)),
            Err(_) => once(format!("{} is registered but does not exist", project.repo_dir.display())),
        }
    }
    let known: Vec<(PathBuf, bool)> = states.iter().map(|state| (state.repo_dir.clone(), state.aside)).collect();
    let paths: Vec<PathBuf> = listed.iter().map(|(dir, _)| dir.clone()).collect();
    let change = follow(&known, &paths);
    for at in change.gone {
        let state = &mut states[at];
        state.aside = true;
        let parked: Vec<String> = state.parked.drain(..).map(|(candidate, _)| format!("#{}", candidate.number)).collect();
        let runs = running.iter().filter(|run| run.project == at).count();
        let left = if parked.is_empty() { String::new() } else { format!(" Parked {} stays where it stopped.", parked.join(", ")) };
        println!("  {} is no longer registered: {runs} run(s) finish, and nothing new of it starts.{left}", state.repo);
    }
    for at in change.back {
        states[at].aside = false;
        println!("  {} is registered again", states[at].repo);
    }
    for at in change.new {
        let project = listed[at].1;
        match state_of(home, project) {
            Ok(state) if states.iter().any(|known| known.repo == state.repo) => {
                once(format!("{} is registered twice, at {}. Only the first is worked on", state.repo, state.repo_dir.display()));
            }
            Ok(state) => {
                let max = state.max.map(|max| format!(", at most {max} at once")).unwrap_or_default();
                println!("  now also {}: issues labelled '{}'{max}", state.repo, state.label);
                names.push(&state.repo);
                states.push(state);
            }
            Err(e) => once(format!("could not take in {}: {e:#}. Trying again at the next look", project.repo_dir.display())),
        }
    }
    // A changed label or limit counts from the next start.
    for (dir, project) in &listed {
        if let Some(state) = states.iter_mut().find(|state| &state.repo_dir == dir) {
            state.label = project.label.clone();
            state.max = project.max_parallel;
        }
    }
}

/// What the scheduler is doing now, for other processes to read.
fn board_of(opts: &Options, states: &[State], running: &[Running], held_back: Option<&str>, started_at: u64) -> Board {
    let entry = |candidate: &Candidate| Entry { number: candidate.number, key: candidate.key.clone(), title: candidate.title.clone(), ..Entry::default() };
    let mut projects = Vec::new();
    for (project, state) in states.iter().enumerate() {
        let mine: Vec<&Running> = running.iter().filter(|run| run.project == project).collect();
        if state.aside && mine.is_empty() {
            continue;
        }
        let busy: Vec<Candidate> = mine.iter().map(|run| run.candidate.clone()).chain(state.parked.iter().map(|(candidate, _)| candidate.clone())).collect();
        let limit = state.max.filter(|max| mine.len() >= *max);
        // In order, a project waits while one ahead of it has work running or ready.
        let behind = opts.in_order && states[..project].iter().enumerate().any(|(ahead, other)| running.iter().any(|run| run.project == ahead) || !ready(&other.all, &other.tried).is_empty());
        let mut waiting: Vec<&Candidate> = state.all.iter().filter(|candidate| !state.tried.contains(&candidate.number)).collect();
        waiting.sort_by_key(|candidate| (candidate.held || !candidate.blockers.is_empty(), candidate.priority, candidate.number));
        projects.push(ProjectBoard {
            repo: state.repo.clone(),
            label: state.label.clone(),
            max_parallel: state.max,
            running: mine.iter().map(|run| Entry { since: Some(run.started_at), ..entry(&run.candidate) }).collect(),
            waiting: waiting.into_iter().map(|candidate| Entry { waits_on: Some(waits_on(candidate, &busy, limit, held_back, behind)), ..entry(candidate) }).collect(),
            parked: state.parked.iter().map(|(candidate, wake)| Entry { until: Some(*wake), ..entry(candidate) }).collect(),
            merged: state.merged.clone(),
            opened: state.opened.clone(),
            failed: state.failed.clone(),
        });
    }
    Board { pid: std::process::id(), started_at, updated_at: util::now_secs(), places: opts.parallel, in_order: opts.in_order, watch: opts.watch, held_back: held_back.map(str::to_string), projects }
}

/// Runs every ready issue of every project until none is left, or for ever
/// with `watch`. Returns false when an issue ended blocked.
pub fn run(opts: &Options) -> Result<bool> {
    if opts.parallel == 0 {
        bail!("--parallel must be at least 1");
    }
    if opts.projects.is_empty() {
        bail!("no project to work on. Add one with `factory project add <checkout>`");
    }
    let home = util::home()?;
    let program = std::env::current_exe().context("finding the factory program")?;
    let store = super::state::Store::open(&home)?;
    let mut states: Vec<State> = Vec::new();
    for project in &opts.projects {
        let state = state_of(&home, project)?;
        if states.iter().any(|known| known.repo == state.repo) {
            bail!("{} is listed twice", state.repo);
        }
        states.push(state);
    }
    let single = opts.single && states.len() == 1;
    let mut names = Names { single, short: Vec::new() };
    states.iter().for_each(|state| names.push(&state.repo));
    let follows = opts.watch && opts.registered;
    if single {
        println!("queue {}: issues labelled '{}', up to {} at once", states[0].repo, states[0].label, opts.parallel);
    } else {
        let how = if opts.in_order { "one project after the other" } else { "projects side by side" };
        let watch = match (opts.watch, follows) {
            (true, true) => ", and it keeps looking for new work until stopped, reading the registered projects again at each look",
            (true, false) => ", and it keeps looking for new work until stopped",
            _ => "",
        };
        println!("schedule: {} project(s), up to {} issue(s) at once, {how}{watch}", states.len(), opts.parallel);
        for state in &states {
            let max = state.max.map(|max| format!(", at most {max} at once")).unwrap_or_default();
            println!("  {}: issues labelled '{}'{max}", state.repo, state.label);
        }
    }

    // What this scheduler is doing, written down for `factory serve` each
    // time it changes. Nothing here depends on it having been written.
    board::sweep(&home);
    let began = util::now_secs();
    let warned = std::cell::Cell::new(false);
    let publish = |states: &[State], running: &[Running], held_back: Option<&str>| {
        if let Err(e) = board::write(&home, &board_of(opts, states, running, held_back, began)) {
            if !warned.replace(true) {
                eprintln!("warning: could not write down what the scheduler is doing: {e:#}");
            }
        }
    };

    let mut running: Vec<Running> = Vec::new();
    // Repositories GitHub did not answer for at the last look, and issues
    // already said to be in another process's hands.
    let mut unreachable: BTreeSet<String> = BTreeSet::new();
    let mut left_alone: BTreeSet<String> = BTreeSet::new();
    let mut held_back: Option<String> = None;
    let mut ended_since_handoff = false;
    let mut said: BTreeSet<String> = BTreeSet::new();
    loop {
        if follows {
            take_in(&home, &mut states, &mut names, &running, &mut said);
        }
        for state in states.iter_mut() {
            if state.aside {
                state.all.clear();
                continue;
            }
            match candidates(&state.repo, &state.label) {
                Ok(found) => {
                    state.all = found;
                    // An issue that failed and was then closed, such as one a
                    // judgment split, no longer waits for a person.
                    let listed: Vec<u64> = state.all.iter().map(|candidate| candidate.number).collect();
                    let repo = state.repo.clone();
                    for number in forget_closed(&mut state.failed, &listed, &mut |number| issue::is_closed(&repo, number).unwrap_or(false)) {
                        match super::drop_closed(&store, &repo, number) {
                            Ok(_) => println!("  {repo} #{number} is closed on GitHub, so it no longer waits for a person"),
                            Err(e) => eprintln!("warning: {repo} #{number} is closed on GitHub, but its row could not be updated: {e:#}"),
                        }
                    }
                    if unreachable.remove(&state.repo) {
                        println!("  {} answers again", state.repo);
                    }
                }
                // A scheduler that watches outlives a network that doesn't.
                // Ending here would also cut off every issue at work. What
                // was listed last stands until GitHub answers again.
                Err(e) if opts.watch => {
                    if unreachable.insert(state.repo.clone()) {
                        eprintln!("warning: could not list the issues of {}: {e:#}. Looking again later", state.repo);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        // Watching, a stopped issue is picked up again once a person lifts its label.
        for state in states.iter_mut() {
            for number in readmit(&mut state.stopped, &state.all) {
                state.tried.remove(&number);
            }
        }
        // A parked issue whose time has come goes first: it is half done.
        // One a person stopped meanwhile stays where it is.
        let now = util::now_secs();
        let mut starts: Vec<(usize, Candidate)> = Vec::new();
        for (project, state) in states.iter_mut().enumerate() {
            let mut still = Vec::new();
            for (candidate, wake) in std::mem::take(&mut state.parked) {
                let status = store.issue(&state.repo, candidate.number)?.map(|row| row.status);
                match status.as_deref() {
                    Some("waiting") => {}
                    Some("stopped") => {
                        println!("  {} {} was stopped while parked", names.tag(project, candidate.number), candidate.key);
                        if opts.watch {
                            state.stopped.insert(candidate.number, false);
                        }
                        continue;
                    }
                    // Someone ran or dropped it meanwhile. It is theirs now.
                    other => {
                        println!("  {} {} left the parked list: it is {} now", names.tag(project, candidate.number), candidate.key, other.unwrap_or("gone from the database"));
                        continue;
                    }
                }
                if wake <= now && running.len() + starts.len() < opts.parallel {
                    starts.push((project, candidate));
                } else {
                    still.push((candidate, wake));
                }
            }
            state.parked = still;
        }
        // Then the free places, one at a time: who gets it, and which of
        // that project's issues.
        while running.len() + starts.len() < opts.parallel {
            let mut loads = Vec::new();
            let mut first: Vec<Option<Candidate>> = Vec::new();
            for (project, state) in states.iter().enumerate() {
                let starting: Vec<&Candidate> = starts.iter().filter(|(p, _)| *p == project).map(|(_, c)| c).collect();
                let mine: Vec<&Candidate> = running.iter().filter(|r| r.project == project).map(|r| &r.candidate).collect();
                // A parked issue keeps its files, so nothing that overlaps it may start.
                let busy: Vec<Candidate> = mine.iter().chain(starting.iter()).map(|c| (*c).clone()).chain(state.parked.iter().map(|(c, _)| c.clone())).collect();
                let waiting: Vec<Candidate> = ready(&state.all, &state.tried).into_iter().filter(|c| !starting.iter().any(|s| s.number == c.number)).collect();
                let startable = pick(&waiting, &busy, usize::MAX);
                loads.push(Load { running: mine.len() + starting.len(), startable: startable.len(), max: state.max });
                first.push(startable.into_iter().next());
            }
            let Some(project) = next_project(opts.in_order, &loads) else { break };
            let Some(candidate) = first[project].take() else { break };
            // A busy machine gets no further issue. The first one always starts.
            if opts.guard && running.len() + starts.len() > 0 {
                let room = super::capacity::room();
                if room.simulator_steps == 0 {
                    if held_back.as_deref() != Some(room.reason.as_str()) {
                        println!("  holding back {} {}: {}", names.tag(project, candidate.number), candidate.key, room.reason);
                    }
                    held_back = Some(room.reason);
                    break;
                }
            }
            held_back = None;
            starts.push((project, candidate));
        }
        for (project, candidate) in starts {
            let state = &mut states[project];
            let log = state.logs.join(format!("issue-{}-{}.log", candidate.number, util::run_id()));
            let out = std::fs::File::create(&log).with_context(|| format!("creating {}", log.display()))?;
            let err = out.try_clone()?;
            let mut command = Command::new(&program);
            command.args(["run", &candidate.number.to_string(), "--repo-dir"]).arg(&state.repo_dir);
            if opts.no_merge {
                command.arg("--no-merge");
            }
            let child = command.stdin(Stdio::null()).stdout(out).stderr(err).spawn().context("starting a run")?;
            println!("  {} {} started. Log: {}", names.tag(project, candidate.number), candidate.key, log.display());
            state.tried.insert(candidate.number);
            running.push(Running { project, candidate, child, log, started: Instant::now(), started_at: util::now_secs() });
        }
        publish(&states, &running, held_back.as_deref());

        if running.is_empty() {
            let wake = states.iter().flat_map(|state| state.parked.iter().map(|(_, wake)| *wake)).min();
            if let Some(wake) = wake {
                // Only parked issues are left. Nothing is held while waiting.
                let list: Vec<String> = states.iter().enumerate().flat_map(|(project, state)| state.parked.iter().map(move |(c, _)| (project, c.number))).map(|(project, number)| names.tag(project, number)).collect();
                println!("  waiting until {} for quota: {} parked", util::clock(wake), list.join(", "));
                let wait = Duration::from_secs(wake.saturating_sub(util::now_secs()).max(1));
                // With `watch`, new work may arrive before that.
                std::thread::sleep(if opts.watch { wait.min(look_again()) } else { wait });
                continue;
            }
            if opts.watch {
                if ended_since_handoff {
                    write_handoff();
                    ended_since_handoff = false;
                }
                std::thread::sleep(look_again());
                continue;
            }
            // Nothing runs and nothing can start. Say why for what is left.
            for (project, state) in states.iter().enumerate() {
                for candidate in state.all.iter().filter(|c| !state.tried.contains(&c.number)) {
                    let why = if candidate.held {
                        "carries the 'blocked' label, so a person decides first".to_string()
                    } else {
                        let blockers: Vec<String> = candidate.blockers.iter().map(|n| format!("#{n}")).collect();
                        format!("is blocked by {}, still open", blockers.join(", "))
                    };
                    println!("  {} {} not run: it {why}", names.tag(project, candidate.number), candidate.key);
                }
            }
            break;
        }

        // Wait for one run to end. With a place free, also look again now
        // and then: an issue may have become ready without a run ending,
        // because a person labelled it, or because GitHub's list was a few
        // seconds behind when the queue started.
        let looked = Instant::now();
        let index = loop {
            let mut ended = None;
            for (index, run) in running.iter_mut().enumerate() {
                if run.child.try_wait()?.is_some() {
                    ended = Some(index);
                    break;
                }
            }
            match ended {
                Some(index) => break Some(index),
                None if running.len() < opts.parallel && looked.elapsed() >= look_again() => break None,
                None => std::thread::sleep(Duration::from_millis(200)),
            }
        };
        let Some(index) = index else { continue };
        let mut done = running.remove(index);
        let status = done.child.wait()?;
        let result = last_line(&done.log);
        let number = done.candidate.number;
        let name = names.tag(done.project, number);
        let state = &mut states[done.project];
        if status.code() == Some(i32::from(super::PARKED_EXIT_CODE)) {
            // Out of quota, not failed. It gives its place to other work and
            // comes back at the step it stopped at.
            let wake = store.issue(&state.repo, number)?.and_then(|row| row.wake_at).unwrap_or(util::now_secs() + 60);
            println!("  {name} {} parked after {:.0} s, until {}: {result}", done.candidate.key, done.started.elapsed().as_secs_f64(), util::clock(wake));
            state.parked.push((done.candidate, wake));
            publish(&states, &running, held_back.as_deref());
            continue;
        }
        // Stopped by a person, not failed. It carries the `blocked` label now.
        // A run that found the stop still holding the issue counts the same.
        let row = store.issue(&state.repo, number)?;
        if !status.success() && stopped_by_hand(super::stop::stopping(&home, &state.repo, number), row.as_ref(), done.started_at) {
            let stage = row.map(|row| row.stage).unwrap_or_default();
            println!("  {name} {} stopped by hand at {stage} after {:.0} s", done.candidate.key, done.started.elapsed().as_secs_f64());
            if opts.watch {
                state.stopped.insert(number, false);
            }
            publish(&states, &running, held_back.as_deref());
            continue;
        }
        if !status.success() && result.contains(super::ALREADY_RUNNING) {
            // Someone started it by hand, or another scheduler has it. That
            // is not a failure of the issue, and nobody needs to look.
            if left_alone.insert(name.clone()) {
                println!("  {name} {} left alone: another process is running it", done.candidate.key);
            }
            // A scheduler that watches looks at it again later: the other
            // process may have ended without finishing it.
            if opts.watch {
                state.tried.remove(&number);
            }
            continue;
        }
        println!("  {name} {} ended after {:.0} s: {result}", done.candidate.key, done.started.elapsed().as_secs_f64());
        ended_since_handoff = true;
        if !status.success() {
            state.failed.push(number);
        } else if result.starts_with("MERGED") {
            state.merged.push(number);
        } else {
            state.opened.push(number);
        }
        publish(&states, &running, held_back.as_deref());
        if status.success() && result.starts_with("MERGED") {
            let state = &states[done.project];
            // GitHub closes the issue a moment after the merge. Issues it
            // blocks only become ready once it is closed.
            let deadline = Instant::now() + Duration::from_secs(30);
            while Instant::now() < deadline {
                let issue = match gh::api("GET", &format!("repos/{}/issues/{number}", state.repo), None) {
                    Ok(issue) => issue,
                    // Not worth ending a watching scheduler over.
                    Err(_) if opts.watch => break,
                    Err(e) => return Err(e.into()),
                };
                if issue.get("state").and_then(Value::as_str) == Some("closed") {
                    break;
                }
                std::thread::sleep(pause());
            }
        }
    }
    board::remove(&home, std::process::id());

    let list = |numbers: &[u64]| if numbers.is_empty() { "none".to_string() } else { numbers.iter().map(|n| format!("#{n}")).collect::<Vec<_>>().join(", ") };
    for state in &states {
        let who = if single { "queue done.".to_string() } else { format!("schedule done for {}.", state.repo) };
        println!("{who} Merged: {}. Pull request open: {}. Blocked: {}", list(&state.merged), list(&state.opened), list(&state.failed));
    }
    write_handoff();
    Ok(states.iter().all(|state| state.failed.is_empty()))
}

/// The day's handoff, written again with what just happened, then the
/// vault. Neither can fail a run: each prints one warning line instead.
fn write_handoff() {
    let home = util::home();
    let config = home.as_ref().ok().and_then(|home| super::config::Config::load(home).ok()).unwrap_or_default();
    let exporting = match &home {
        Ok(home) => super::vault::exporting(home, &config),
        Err(_) => super::vault::Exporting::default(),
    };
    // Without a vault, an exporting project's handoff stays where it was.
    let skip = if config.vault.is_some() { exporting.repos.clone() } else { Vec::new() };
    let written = match super::handoff::export(&super::handoff::HandoffOptions { date: None, out: None, skip }) {
        Ok(files) => files,
        Err(e) => {
            eprintln!("warning: could not write the handoff: {e:#}");
            Vec::new()
        }
    };
    written.iter().for_each(|file| println!("handoff: {}", file.display()));
    if config.vault.is_some() {
        if let Some(reason) = super::vault::sync_in_child() {
            // The vault didn't get today's handoff, so it goes where it went before.
            let fallback = if exporting.repos.is_empty() { Ok(Vec::new()) } else { super::handoff::export(&super::handoff::HandoffOptions { date: None, out: None, skip: Vec::new() }) };
            match fallback {
                Ok(files) => {
                    let moved: Vec<&std::path::PathBuf> = files.iter().filter(|file| !written.contains(file)).collect();
                    let note = if moved.is_empty() { String::new() } else { ". The handoff went to the handoffs folder instead".to_string() };
                    eprintln!("warning: could not sync the vault: {reason}{note}");
                    moved.iter().for_each(|file| println!("handoff: {}", file.display()));
                }
                Err(e) => eprintln!("warning: could not sync the vault: {reason}. Nor could its handoff be written: {e:#}"),
            }
        }
    } else if let Ok(home) = &home {
        // Only says that exporting projects have no vault to go to.
        if let Err(e) = super::vault::sync(home, &config, &exporting, false) {
            eprintln!("warning: could not sync the vault: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_issue_closed_on_github_is_forgotten() {
        let mut failed = vec![3, 5, 7];
        let mut asked = Vec::new();
        // 5 is still listed, so GitHub isn't asked about it. 3 is closed, 7 is open.
        let forgotten = forget_closed(&mut failed, &[5, 9], &mut |n| {
            asked.push(n);
            n == 3
        });
        assert_eq!(forgotten, vec![3]);
        assert_eq!(failed, vec![5, 7]);
        assert_eq!(asked, vec![3, 7]);
    }

    #[test]
    fn a_project_list_read_again_adds_sets_aside_and_brings_back() {
        let p = |name: &str| PathBuf::from(format!("/code/{name}"));
        // Nothing changed.
        assert_eq!(follow(&[(p("a"), false)], &[p("a")]), Follow::default());
        // b was added, a was removed, c came back after being removed.
        let change = follow(&[(p("a"), false), (p("c"), true)], &[p("c"), p("b")]);
        assert_eq!(change, Follow { new: vec![1], gone: vec![0], back: vec![1] });
        // One already set aside and still not listed stays as it is.
        assert_eq!(follow(&[(p("a"), true)], &[]), Follow::default());
        // An empty list sets everything aside but forgets nothing.
        assert_eq!(follow(&[(p("a"), false), (p("b"), false)], &[]).gone, vec![0, 1]);
    }

    #[test]
    fn issues_are_named_with_their_project_when_there_are_several() {
        let mut names = Names { single: false, short: Vec::new() };
        names.push("o/todo-trial");
        names.push("o/counter-trial");
        assert_eq!(names.tag(1, 21), "counter-trial#21");
        let alone = Names { single: true, short: vec!["todo-trial".into()] };
        assert_eq!(alone.tag(0, 7), "#7");
    }

    fn candidate(number: u64, scope: &[&str], priority: u8) -> Candidate {
        Candidate {
            number,
            key: format!("k{number}"),
            title: String::new(),
            scope: scope.iter().map(|s| s.to_string()).collect(),
            priority,
            blockers: Vec::new(),
            held: false,
        }
    }

    fn numbers(list: &[Candidate]) -> Vec<u64> {
        list.iter().map(|c| c.number).collect()
    }

    #[test]
    fn side_by_side_the_next_place_goes_to_the_project_with_the_fewest_running() {
        let load = |running, startable| Load { running, startable, max: None };
        // Nobody runs yet: the first project in the list.
        assert_eq!(next_project(false, &[load(0, 2), load(0, 2)]), Some(0));
        // Then the other one, and so on in turn.
        assert_eq!(next_project(false, &[load(1, 1), load(0, 2)]), Some(1));
        assert_eq!(next_project(false, &[load(1, 1), load(1, 1)]), Some(0));
        // A project with nothing to start is passed over, however little it runs.
        assert_eq!(next_project(false, &[load(0, 0), load(3, 1)]), Some(1));
        assert_eq!(next_project(false, &[load(0, 0), load(2, 0)]), None);
        // A project at its own limit is passed over too.
        let capped = Load { running: 1, startable: 4, max: Some(1) };
        assert_eq!(next_project(false, &[capped, load(5, 1)]), Some(1));
        assert_eq!(next_project(false, &[capped]), None);
    }

    #[test]
    fn in_order_nobody_starts_until_the_project_ahead_has_nothing_left() {
        let load = |running, startable| Load { running, startable, max: None };
        assert_eq!(next_project(true, &[load(0, 2), load(0, 2)]), Some(0));
        assert_eq!(next_project(true, &[load(1, 1), load(0, 2)]), Some(0));
        // The first still has an issue running, and what is left of it waits
        // on that one. The second does not jump in.
        assert_eq!(next_project(true, &[load(1, 0), load(0, 2)]), None);
        // Nothing running and nothing startable, parked issues or not: next.
        assert_eq!(next_project(true, &[load(0, 0), load(0, 2)]), Some(1));
        assert_eq!(next_project(true, &[load(0, 0), load(0, 0)]), None);
        // Its own limit holds the first back without letting the second in.
        assert_eq!(next_project(true, &[Load { running: 1, startable: 2, max: Some(1) }, load(0, 2)]), None);
    }

    #[test]
    fn an_issue_that_has_not_started_says_what_it_waits_on() {
        let plain = candidate(8, &["Sources/A/"], 1);
        // The first reason that applies is the one a person can act on.
        assert_eq!(waits_on(&plain, &[], None, None, false), "a free place");
        assert_eq!(waits_on(&plain, &[], None, None, true), "the project ahead of it");
        assert_eq!(waits_on(&plain, &[], Some(1), None, true), "this project's limit of 1 at once");
        assert_eq!(waits_on(&plain, &[], Some(1), Some("memory is short"), true), "the machine: memory is short");
        let running = [candidate(7, &["Sources/"], 1)];
        assert_eq!(waits_on(&plain, &running, Some(1), Some("memory is short"), false), "#7, which changes the same files");
        let mut blocked = plain.clone();
        blocked.blockers = vec![3, 4];
        assert_eq!(waits_on(&blocked, &running, None, None, false), "#3, #4 to be closed");
        blocked.held = true;
        assert_eq!(waits_on(&blocked, &running, None, None, false), "a person: it carries the 'blocked' label");
    }

    #[test]
    fn a_stopped_issue_comes_back_only_once_its_label_was_seen_and_then_lifted() {
        let mut held = candidate(7, &["a/"], 1);
        held.held = true;
        let free = candidate(7, &["a/"], 1);
        let mut stopped = std::collections::BTreeMap::from([(7, false)]);
        // GitHub's list may not show the label yet. It stays out.
        assert!(readmit(&mut stopped, std::slice::from_ref(&free)).is_empty());
        assert!(readmit(&mut stopped, &[]).is_empty());
        // Seen with it, then without it: a person lifted it.
        assert!(readmit(&mut stopped, std::slice::from_ref(&held)).is_empty());
        assert!(readmit(&mut stopped, std::slice::from_ref(&held)).is_empty());
        assert_eq!(readmit(&mut stopped, &[free]), vec![7]);
        assert!(stopped.is_empty());
    }

    #[test]
    fn a_run_was_stopped_by_hand_only_if_the_stop_came_after_it_started() {
        let row = |status: &str, updated_at: &str| super::super::state::IssueRow {
            repo: "o/r".into(),
            number: 7,
            plan: "0.1".into(),
            key: "a".into(),
            title: String::new(),
            run_id: "r".into(),
            stage: "develop".into(),
            status: status.into(),
            head_sha: None,
            pr_url: None,
            failure: None,
            updated_at: updated_at.into(),
            wake_at: None,
            device: None,
        };
        // 2026-12-02T08:00:00Z
        let started = 1_796_198_400;
        assert!(stopped_by_hand(true, None, started));
        assert!(stopped_by_hand(false, Some(&row("stopped", "2026-12-02T08:00:05Z")), started));
        // Stopped before this run began, and the run ended before it said otherwise.
        assert!(!stopped_by_hand(false, Some(&row("stopped", "2026-12-02T07:59:00Z")), started));
        assert!(!stopped_by_hand(false, Some(&row("failed", "2026-12-02T08:00:05Z")), started));
        assert!(!stopped_by_hand(false, None, started));
    }

    #[test]
    fn priority_comes_from_labels() {
        let labels = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(priority_of(&labels(&["today", "priority:high"])), 0);
        assert_eq!(priority_of(&labels(&["today"])), 1);
        assert_eq!(priority_of(&labels(&["priority:normal"])), 1);
        assert_eq!(priority_of(&labels(&["priority:low", "size:S"])), 2);
    }

    #[test]
    fn ready_issues_are_ordered_by_priority_then_number() {
        let mut blocked = candidate(4, &["d/"], 0);
        blocked.blockers = vec![9];
        let mut held = candidate(5, &["e/"], 0);
        held.held = true;
        let all = vec![candidate(8, &["a/"], 1), candidate(3, &["b/"], 2), candidate(7, &["c/"], 0), blocked, held, candidate(6, &["f/"], 1)];
        assert_eq!(numbers(&ready(&all, &BTreeSet::new())), vec![7, 6, 8, 3]);
        // An issue this queue already ran is not started again.
        assert_eq!(numbers(&ready(&all, &BTreeSet::from([7, 6]))), vec![8, 3]);
    }

    #[test]
    fn overlapping_scopes_never_run_together() {
        let list = vec![candidate(1, &["Sources/UI/List/"], 0), candidate(2, &["Sources/UI/"], 0), candidate(3, &["Sources/Model/"], 1)];
        // #2 contains #1's path, so it waits. #3 is elsewhere.
        assert_eq!(numbers(&pick(&list, &[], 3)), vec![1, 3]);
        // With #2 running, #1 has to wait and #3 may start.
        let running = vec![candidate(2, &["Sources/UI/"], 0)];
        assert_eq!(numbers(&pick(&[list[0].clone(), list[2].clone()], &running, 2)), vec![3]);
        // Sibling folders with a common prefix in their names don't overlap.
        let siblings = vec![candidate(1, &["Sources/UI/List/"], 0), candidate(2, &["Sources/UI/ListDetail/"], 0)];
        assert_eq!(numbers(&pick(&siblings, &[], 2)), vec![1, 2]);
    }

    #[test]
    fn only_as_many_start_as_there_are_slots() {
        let list = vec![candidate(1, &["a/"], 0), candidate(2, &["b/"], 0), candidate(3, &["c/"], 0)];
        assert_eq!(numbers(&pick(&list, &[], 2)), vec![1, 2]);
        assert_eq!(numbers(&pick(&list, &[], 0)), Vec::<u64>::new());
        // A scope that can't be read is treated as overlapping everything.
        let odd = vec![candidate(1, &["a/"], 0), candidate(2, &["/absolute"], 0)];
        assert_eq!(numbers(&pick(&odd, &[], 2)), vec![1]);
    }
}
