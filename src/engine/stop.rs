//! Stops an issue the engine is running, and keeps it for a person.
//!
//! A run leaves its process id next to its issue lock. Stopping freezes that
//! process so it starts nothing new, lists everything under it, and kills
//! it. Then it ends every process group the run started: the agent or check,
//! and what they started, such as Maestro under `verify.sh`. The issue keeps
//! its worktree, branch and pull request. It carries the `blocked` label, so
//! no scheduler picks it up, and `factory run` picks it up where it stopped.

use super::state::{IssueRow, Store};
use super::{git, label, lock, repo_name, util};
use crate::gh;
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// One line of the process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    /// Ended, and only waiting for its parent to read how.
    pub zombie: bool,
}

/// What to end under the run `root`: every process group under it other
/// than its own, which it shares with whoever started it, and the processes
/// under it that are in its own group. Both in order.
pub fn targets(table: &[Proc], root: u32) -> (Vec<u32>, Vec<u32>) {
    let Some(own) = table.iter().find(|p| p.pid == root).map(|p| p.pgid) else {
        return (Vec::new(), Vec::new());
    };
    let under = under(table, root);
    let groups: BTreeSet<u32> = under.iter().map(|p| p.pgid).filter(|group| *group != own).collect();
    let loose: BTreeSet<u32> = under.iter().filter(|p| p.pgid == own && !p.zombie).map(|p| p.pid).collect();
    (groups.into_iter().collect(), loose.into_iter().collect())
}

/// Every process under `root`, at any depth.
fn under(table: &[Proc], root: u32) -> Vec<&Proc> {
    let mut found: Vec<&Proc> = Vec::new();
    let mut seen = BTreeSet::from([root]);
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for child in table.iter().filter(|p| p.ppid == parent) {
            if seen.insert(child.pid) {
                found.push(child);
                parents.push(child.pid);
            }
        }
    }
    found
}

/// Whether `pid` is under the process `root`.
pub fn is_under(table: &[Proc], root: u32, pid: u32) -> bool {
    under(table, root).iter().any(|p| p.pid == pid)
}

/// Every process on the machine, with its parent and group.
fn table() -> Result<Vec<Proc>> {
    let output = Command::new("/bin/ps").args(["-axo", "pid=,ppid=,pgid=,stat="]).stdin(Stdio::null()).output().context("running ps")?;
    if !output.status.success() {
        bail!("ps failed: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let mut number = || fields.next().and_then(|f| f.parse::<u32>().ok());
            let (pid, ppid, pgid) = (number()?, number()?, number()?);
            let zombie = fields.next().is_some_and(|stat| stat.starts_with('Z'));
            Some(Proc { pid, ppid, pgid, zombie })
        })
        .collect())
}

/// Sends a signal to a process, or to a process group when `target` is
/// `-<group>`. False when it could not be sent, as to one already gone.
fn signal(signal: &str, target: &str) -> bool {
    Command::new("/bin/kill").args([signal, "--", target]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
}

/// Whether nothing of these groups and processes is still at work.
fn gone(groups: &[u32], loose: &[u32]) -> bool {
    table().map(|all| !all.iter().any(|p| !p.zombie && (groups.contains(&p.pgid) || loose.contains(&p.pid)))).unwrap_or(true)
}

fn wait_until(limit: Duration, done: &dyn Fn() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Asks the groups and processes to end, and makes them after 5 s.
fn end(groups: &[u32], loose: &[u32]) {
    let targets: Vec<String> = groups.iter().map(|group| format!("-{group}")).chain(loose.iter().map(u32::to_string)).collect();
    targets.iter().for_each(|target| {
        signal("-TERM", target);
    });
    if !wait_until(Duration::from_secs(5), &|| gone(groups, loose)) {
        targets.iter().for_each(|target| {
            signal("-KILL", target);
        });
        wait_until(Duration::from_secs(2), &|| gone(groups, loose));
    }
}

/// True while a stop of this issue is under way: its run may have ended
/// before the issue says it was stopped.
pub fn stopping(home: &Path, repo: &str, number: u64) -> bool {
    lock::note_path(home, &super::issue_lock(repo, number), "stopping").exists()
}

/// True while a `factory stop` of this issue is still at work: its marker
/// names a process that is alive. A stop that died leaves its marker behind.
pub fn under_way(home: &Path, repo: &str, number: u64) -> bool {
    let marker = lock::note_path(home, &super::issue_lock(repo, number), "stopping");
    std::fs::read_to_string(marker).ok().and_then(|text| text.trim().parse::<u32>().ok()).is_some_and(util::alive)
}

/// Ends the run of an issue and everything it started, and keeps the issue
/// for a person. `Ok(false)` when nothing was running it.
pub fn stop(repo_dir: &Path, number: u64) -> Result<bool> {
    let repo_dir = repo_dir.canonicalize().with_context(|| format!("{} does not exist", repo_dir.display()))?;
    let repo = repo_name(&repo_dir)?;
    let home = util::home()?;
    let store = Store::open(&home)?;
    let Some(row) = store.issue(&repo, number)? else {
        bail!("issue #{number} of {repo} has never been run, so there is nothing to stop");
    };
    let name = super::issue_lock(&repo, number);
    let note = lock::note_path(&home, &name, "pid");
    if let Some(_held) = lock::try_acquire(&home, &name)? {
        // Nothing runs it, so any note is a killed run's.
        let _ = std::fs::remove_file(&note);
        // One that was cut off or parked would still pick up by itself, so
        // it is stopped all the same.
        if !stoppable(&row) {
            println!("issue #{number} is not running: it is {}", standing(&row));
            return Ok(false);
        }
        keep(&home, &store, &repo, &row)?;
        println!("stopped issue #{number} at {}: nothing was running it", row.stage);
        next(number, &row.stage);
        return Ok(true);
    }
    let marker = lock::note_path(&home, &name, "stopping");
    let me = std::process::id();
    let other = std::fs::read_to_string(&marker).ok().and_then(|text| text.trim().parse::<u32>().ok());
    if other.is_some_and(|stopper| stopper != me && util::alive(stopper)) {
        println!("issue #{number} is not running: another `factory stop` is ending its run");
        return Ok(false);
    }
    // The run notes who it is a moment after it takes the lock.
    wait_until(Duration::from_secs(2), &|| lock::noted_pid(&home, &name).is_some());
    let Some(pid) = lock::noted_pid(&home, &name) else {
        bail!("issue #{number} is held by a process that left no note naming it, such as `factory drop` or a run of an older factory. Nothing was stopped");
    };

    // Written first, so a scheduler that sees the run end knows why.
    std::fs::write(&marker, me.to_string()).with_context(|| format!("writing {}", marker.display()))?;
    let undo = |why: String| -> Result<bool> {
        signal("-CONT", &pid.to_string());
        let _ = std::fs::remove_file(&marker);
        bail!("{why}. Nothing was stopped")
    };
    // Frozen, it starts nothing new while what is under it is listed.
    if !signal("-STOP", &pid.to_string()) {
        return undo(format!("could not pause the run of issue #{number}, process {pid}"));
    }
    let listed = table();
    if listed.as_ref().is_ok_and(|all| is_under(all, pid, me)) {
        return undo(format!("this `factory stop` was started by the run of issue #{number} it would end"));
    }
    if !signal("-KILL", &pid.to_string()) && util::alive(pid) {
        return undo(format!("could not kill the run of issue #{number}, process {pid}"));
    }
    // What it started ends now, whatever happens next.
    let (groups, loose) = match &listed {
        Ok(all) => targets(all, pid),
        Err(e) => {
            eprintln!("warning: could not list what the run started, so its agent or check may still be running: {e:#}");
            (Vec::new(), Vec::new())
        }
    };
    end(&groups, &loose);
    // The system lets go of the run's lock once it has ended.
    let mut held = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while held.is_none() && Instant::now() < deadline {
        held = lock::try_acquire(&home, &name)?;
        if held.is_none() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let Some(_held) = held else {
        let _ = std::fs::remove_file(&marker);
        bail!("ended the run of issue #{number}, process {pid}, but another process took the issue before it was marked stopped");
    };
    let _ = std::fs::remove_file(&note);
    // What the run last wrote, now that it can write nothing more. A run
    // that had already ended keeps how it ended.
    let row = store.issue(&repo, number)?.unwrap_or(row);
    if !stoppable(&row) {
        let _ = std::fs::remove_file(&marker);
        println!("issue #{number} is not running: it is {}. Its run, process {pid}, was ending and is gone now", standing(&row));
        return Ok(false);
    }
    keep(&home, &store, &repo, &row)?;
    let _ = std::fs::remove_file(&marker);
    let started = match groups.len() {
        0 => String::new(),
        1 => ", and the process group it started".to_string(),
        n => format!(", and the {n} process groups it started"),
    };
    println!("stopped issue #{number} at {}: ended its run, process {pid}{started}", row.stage);
    next(number, &row.stage);
    Ok(true)
}

/// A row that says its run is under way, or was cut off, or is parked.
fn stoppable(row: &IssueRow) -> bool {
    matches!(row.status.as_str(), "running" | "waiting")
}

/// Where an issue stands, after "it is".
pub(crate) fn standing(row: &IssueRow) -> String {
    match (row.stage.as_str(), row.status.as_str()) {
        ("merged", _) => "merged".to_string(),
        (stage, "stopped") => format!("already stopped at {stage}"),
        (stage, "failed") => format!("blocked at {stage}, waiting for a person"),
        (_, "dropped") => "off the queue".to_string(),
        (_, "open" | "green") => "done, with its pull request open".to_string(),
        (_, "passed") => "done".to_string(),
        (stage, status) => format!("{status} at {stage}"),
    }
}

/// Marks the issue stopped where it is, and says so on GitHub.
fn keep(home: &Path, store: &Store, repo: &str, row: &IssueRow) -> Result<()> {
    let number = row.number;
    // A git command the run was in may have left the worktree's index locked.
    let worktree = home.join("worktrees").join(util::repo_dir_name(repo)).join(format!("issue-{number}"));
    if let Ok(dir) = git::git(&worktree, &["rev-parse", "--absolute-git-dir"]) {
        let stale = Path::new(dir.trim()).join("index.lock");
        if stale.exists() {
            std::fs::remove_file(&stale).with_context(|| format!("removing {}", stale.display()))?;
        }
    }
    store.set_stage(repo, number, &row.stage, "stopped", Some("stopped by hand"))?;
    label(repo, number, Some("blocked"), Some("in-progress"));
    let body = format!("Stopped with `factory stop` at {}. `factory run {number}` picks it up there, `factory retry {number}` starts it over.", row.stage);
    if let Err(e) = gh::api("POST", &format!("repos/{repo}/issues/{number}/comments"), Some(&json!({ "body": body }))) {
        eprintln!("warning: could not comment on the issue: {e}");
    }
    Ok(())
}

fn next(number: u64, stage: &str) {
    println!("  `factory run {number}` picks it up at {stage}, `factory retry {number}` starts it over, `factory drop {number}` takes it off the queue");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, ppid: u32, pgid: u32) -> Proc {
        Proc { pid, ppid, pgid, zombie: false }
    }

    #[test]
    fn targets_are_the_groups_under_the_run() {
        let table = vec![
            // The scheduler, and the run it started, in the scheduler's group.
            proc(49, 1, 50),
            proc(100, 49, 50),
            // An agent in its own group, and what it started.
            proc(101, 100, 101),
            proc(103, 101, 101),
            Proc { pid: 105, ppid: 101, pgid: 101, zombie: true },
            // Something the agent's child started in a group of its own.
            proc(104, 103, 104),
            // A `git` call the run made, in the run's own group, and one already ended.
            proc(102, 100, 50),
            Proc { pid: 106, ppid: 100, pgid: 50, zombie: true },
            // Not the run's.
            proc(200, 1, 200),
            proc(201, 200, 200),
        ];
        assert_eq!(targets(&table, 100), (vec![101, 104], vec![102]));
        // What is under the run, at any depth. Not the run, not its parent.
        assert!(is_under(&table, 100, 104) && is_under(&table, 100, 102));
        assert!(!is_under(&table, 100, 100) && !is_under(&table, 100, 49) && !is_under(&table, 100, 201));
        // A run that is not in the table has nothing under it.
        assert_eq!(targets(&table, 999), (vec![], vec![]));
    }
}
