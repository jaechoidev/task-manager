//! Stops an issue the engine is running, and keeps it for a person.
//!
//! A run leaves its process id next to its issue lock. Stopping freezes that
//! process so it starts nothing new, lists everything under it, and kills
//! it. Then it ends every process group the run started: the agent or check,
//! and what they started, such as Maestro under `verify.sh`. The issue keeps
//! its worktree, branch and pull request. It carries the `blocked` label, so
//! no scheduler picks it up, and `factory run` picks it up where it stopped.

use super::state::{IssueRow, Store};
use super::{api, git, label, lock, repo_name, util};
use crate::gh;
use anyhow::{anyhow, bail, Context, Result};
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
    let mut under: Vec<&Proc> = Vec::new();
    let mut seen = BTreeSet::from([root]);
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for child in table.iter().filter(|p| p.ppid == parent) {
            if seen.insert(child.pid) {
                under.push(child);
                parents.push(child.pid);
            }
        }
    }
    let groups: BTreeSet<u32> = under.iter().map(|p| p.pgid).filter(|group| *group != own).collect();
    let loose: BTreeSet<u32> = under.iter().filter(|p| p.pgid == own && !p.zombie).map(|p| p.pid).collect();
    (groups.into_iter().collect(), loose.into_iter().collect())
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
/// `-<group>`. One that is already gone is not an error.
fn signal(signal: &str, target: &str) {
    let _ = Command::new("/bin/kill").args([signal, "--", target]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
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
    targets.iter().for_each(|target| signal("-TERM", target));
    if !wait_until(Duration::from_secs(5), &|| gone(groups, loose)) {
        targets.iter().for_each(|target| signal("-KILL", target));
        wait_until(Duration::from_secs(2), &|| gone(groups, loose));
    }
}

/// True while a stop of this issue is under way: its run may have ended
/// before the issue says it was stopped.
pub fn stopping(home: &Path, repo: &str, number: u64) -> bool {
    lock::note_path(home, &super::issue_lock(repo, number), "stopping").exists()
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
    if let Some(_held) = lock::try_acquire(&home, &name)? {
        // Nothing runs it. One that was cut off or parked would still pick
        // up by itself, so it is stopped all the same.
        if !matches!(row.status.as_str(), "running" | "waiting") {
            println!("issue #{number} is not running: it is {}", api::describe(&row).0);
            return Ok(false);
        }
        keep(&home, &store, &repo, &row)?;
        println!("stopped issue #{number} at {}: nothing was running it", row.stage);
        next(number, &row.stage);
        return Ok(true);
    }
    // The run notes its id a moment after it takes the lock.
    wait_until(Duration::from_secs(2), &|| lock::noted_pid(&home, &name).is_some_and(util::alive));
    let pid = match lock::noted_pid(&home, &name) {
        Some(pid) if util::alive(pid) => pid,
        Some(pid) => bail!("issue #{number} is held by a process, and the run its note names, {pid}, is gone. Nothing was stopped"),
        None => bail!("issue #{number} is held by a process that left no note, such as `factory drop` or a run of an older factory. Nothing was stopped"),
    };

    // Written first, so a scheduler that sees the run end knows why.
    let marker = lock::note_path(&home, &name, "stopping");
    std::fs::write(&marker, pid.to_string()).with_context(|| format!("writing {}", marker.display()))?;
    // Frozen, it starts nothing new while what is under it is listed.
    signal("-STOP", &pid.to_string());
    let listed = table();
    signal("-KILL", &pid.to_string());
    let (groups, loose) = targets(&listed?, pid);
    // The system lets go of its lock once it has ended.
    let mut held = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while held.is_none() && Instant::now() < deadline {
        held = lock::try_acquire(&home, &name)?;
        if held.is_none() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let _held = held.ok_or_else(|| anyhow!("the run of issue #{number}, process {pid}, was killed but its lock is still held"))?;
    end(&groups, &loose);
    // What the run last wrote, now that it can write nothing more.
    let row = store.issue(&repo, number)?.unwrap_or(row);
    keep(&home, &store, &repo, &row)?;
    let _ = std::fs::remove_file(&marker);
    let count = if groups.len() == 1 { "1 process group".to_string() } else { format!("{} process groups", groups.len()) };
    println!("stopped issue #{number} at {}: ended its run, process {pid}, and the {count} it started", row.stage);
    next(number, &row.stage);
    Ok(true)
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
        // A run that is not in the table has nothing under it.
        assert_eq!(targets(&table, 999), (vec![], vec![]));
    }
}
