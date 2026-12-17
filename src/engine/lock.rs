//! Locks that hold across processes, so several `factory run` processes can
//! work at once without stepping on each other.
//!
//! Each lock is a file under `<home>/locks/`, locked with the operating
//! system's advisory file lock. The system releases it when the process
//! exits, however it exits, so a crash never leaves a lock behind.

use super::util;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

/// A held lock. Dropping it releases the lock.
pub struct Held {
    _file: File,
    /// The note that says who holds it, when one was left.
    note: Option<PathBuf>,
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(note) = &self.note {
            let _ = std::fs::remove_file(note);
        }
    }
}

/// Who is asking for a slot, so that someone looking on can be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Who {
    /// `owner/name`.
    pub repo: String,
    pub issue: u64,
    /// The step, and for an agent call the model: `verify`, or `review, opus`.
    pub what: String,
}

/// The note next to a held slot: who has it, and since when. The lock is
/// what holds the slot. The note only describes it, and a note whose process
/// is gone is ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub pool: String,
    pub slot: u32,
    pub pid: u32,
    pub repo: String,
    pub issue: u64,
    pub what: String,
    /// Seconds since 1970.
    pub since: u64,
}

/// Every slot that is held now and says by whom, in the order of their names.
pub fn holders(home: &Path) -> Vec<Holder> {
    let mut found: Vec<Holder> = std::fs::read_dir(home.join("locks"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".holder"))
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .filter_map(|text| serde_json::from_str::<Holder>(&text).ok())
        .filter(|holder| util::alive(holder.pid))
        .collect();
    found.sort_by(|a, b| (&a.pool, a.slot).cmp(&(&b.pool, b.slot)));
    found
}

/// A lock's name as its file is named: odd characters become `_`.
pub fn file_stem(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect()
}

fn path(home: &Path, name: &str) -> PathBuf {
    home.join("locks").join(format!("{}.lock", file_stem(name)))
}

/// The lock files under `<home>/locks/` whose stem starts with `prefix`,
/// held or not, by the rest of their stem. `prefix` is given as a lock name.
pub fn files_starting(home: &Path, prefix: &str) -> Vec<String> {
    let prefix = file_stem(prefix);
    let mut found: Vec<String> = std::fs::read_dir(home.join("locks"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().and_then(|name| name.strip_suffix(".lock")?.strip_prefix(prefix.as_str()).map(str::to_string)))
        .collect();
    found.sort();
    found
}

/// Whether a process holds a lock, as another process can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Nobody holds it. A lock file left by a process that ended, and the
    /// note next to it, are this too.
    Free,
    /// A process that is still running holds it: the one its pid note
    /// names, while that note is current. None when it left no note.
    Held(Option<u32>),
}

/// Whether a live process holds the lock `name`. This is the test `factory
/// stop` makes: the lock is taken if it can be, and let go of at once. The
/// system lets go of a lock when its process ends, however it ends, so a
/// lock that can be taken has no live holder, whatever note was left next
/// to it. One that can't be taken is held, and `noted_pid` says by whom.
pub fn hold(home: &Path, name: &str) -> Result<Hold> {
    match try_acquire(home, name)? {
        Some(_free) => Ok(Hold::Free),
        None => Ok(Hold::Held(noted_pid(home, name))),
    }
}

/// Where a note about the lock `name` is kept, with this extension.
pub fn note_path(home: &Path, name: &str, extension: &str) -> PathBuf {
    path(home, name).with_extension(extension)
}

/// Leaves this process's id and start time next to a held lock, for as long
/// as it is held, so another process can tell who holds it.
pub fn note_pid(home: &Path, name: &str, held: &mut Held) -> Result<()> {
    let pid = std::process::id();
    let started = util::started(pid).ok_or_else(|| anyhow!("could not read when process {pid} started"))?;
    let note = note_path(home, name, "pid");
    std::fs::write(&note, format!("{pid} {started}")).with_context(|| format!("writing {}", note.display()))?;
    held.note = Some(note);
    Ok(())
}

/// The process the note next to the lock `name` names, while that process
/// is still the one that wrote it. A killed process leaves its note behind,
/// and its id may belong to another process by now.
pub fn noted_pid(home: &Path, name: &str) -> Option<u32> {
    let text = std::fs::read_to_string(note_path(home, name, "pid")).ok()?;
    let (pid, started) = text.trim().split_once(' ')?;
    let pid: u32 = pid.parse().ok()?;
    let started = started.split_whitespace().collect::<Vec<_>>().join(" ");
    (util::started(pid)? == started).then_some(pid)
}

fn open(home: &Path, name: &str) -> Result<File> {
    let file = path(home, name);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    OpenOptions::new().create(true).truncate(false).write(true).open(&file).with_context(|| format!("opening {}", file.display()))
}

/// Takes the lock if nobody holds it. `None` means another process does.
pub fn try_acquire(home: &Path, name: &str) -> Result<Option<Held>> {
    let file = open(home, name)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Held { _file: file, note: None })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e).with_context(|| format!("locking {name}")),
    }
}

/// Takes the lock, waiting for as long as another process holds it.
/// `on_wait` is called once if there is a wait.
pub fn acquire(home: &Path, name: &str, on_wait: &dyn Fn()) -> Result<Held> {
    if let Some(held) = try_acquire(home, name)? {
        return Ok(held);
    }
    on_wait();
    let file = open(home, name)?;
    file.lock().with_context(|| format!("locking {name}"))?;
    Ok(Held { _file: file, note: None })
}

/// Takes one slot of a pool of `size`, waiting while every slot is in use.
/// Returns the slot's number, from 1, with its lock. Whoever holds slot 2 of
/// `simulator` is the only one using the second simulator.
///
/// With `who`, a note is left next to the slot for as long as it is held.
pub fn acquire_slot(home: &Path, name: &str, size: u32, who: Option<&Who>, on_wait: &dyn Fn()) -> Result<(Held, u32)> {
    let mut waited = false;
    loop {
        if let Some(found) = try_slot(home, name, size, who, &[])? {
            return Ok(found);
        }
        if !waited {
            on_wait();
            waited = true;
        }
        // The system has no way to wait on several files at once.
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}

/// As `acquire_slot`, but waits only until `deadline`, and no longer once
/// `give_up` says so. `None` when no slot came free by then.
pub fn acquire_slot_until(home: &Path, name: &str, size: u32, who: Option<&Who>, deadline: std::time::Instant, give_up: &dyn Fn() -> bool, on_wait: &dyn Fn()) -> Result<Option<(Held, u32)>> {
    let mut waited = false;
    loop {
        if let Some(found) = try_slot(home, name, size, who, &[])? {
            return Ok(Some(found));
        }
        if std::time::Instant::now() >= deadline || give_up() {
            return Ok(None);
        }
        if !waited {
            on_wait();
            waited = true;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}

/// Takes one free slot of a pool of `size` that is not in `taken`, the slots
/// this caller already holds. `None` at once when there is none.
///
/// With `who`, a note is left next to the slot for as long as it is held.
pub fn try_slot(home: &Path, name: &str, size: u32, who: Option<&Who>, taken: &[u32]) -> Result<Option<(Held, u32)>> {
    for slot in (1..=size.max(1)).filter(|slot| !taken.contains(slot)) {
        if let Some(mut held) = try_acquire(home, &format!("{name}-{slot}"))? {
            if let Some(who) = who {
                let holder = Holder { pool: name.to_string(), slot, pid: std::process::id(), repo: who.repo.clone(), issue: who.issue, what: who.what.clone(), since: util::now_secs() };
                let note = path(home, &format!("{name}-{slot}")).with_extension("holder");
                // A slot that can't say who has it is still a held slot.
                if std::fs::write(&note, serde_json::to_string(&holder)?).is_ok() {
                    held.note = Some(note);
                }
            }
            return Ok(Some((held, slot)));
        }
    }
    Ok(None)
}

/// Asks until the answer is `want`, for up to a second. Another test may be
/// starting a child process at this instant, and for a moment that child
/// holds a copy of a lock this process let go of.
#[cfg(test)]
pub(crate) fn settles<T: PartialEq + std::fmt::Debug>(want: T, ask: impl Fn() -> T) {
    let mut answer = ask();
    for _ in 0..50 {
        if answer == want {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        answer = ask();
    }
    assert_eq!(answer, want);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The process id of a program that has already ended.
    fn ended_pid() -> u32 {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    #[test]
    fn a_pool_hands_out_each_slot_once() {
        let home = std::env::temp_dir().join(format!("factory-lock-pool-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let who = Who { repo: "o/r".into(), issue: 7, what: "verify".into() };
        let (first, a) = acquire_slot(&home, "simulator", 2, Some(&who), &|| panic!("a free pool should not wait")).unwrap();
        let (second, b) = acquire_slot(&home, "simulator", 2, None, &|| panic!("one slot is still free")).unwrap();
        assert_eq!((a, b), (1, 2));
        // The first says who has it. The second was taken without a word.
        let known = holders(&home);
        assert_eq!(known.len(), 1);
        assert_eq!((known[0].pool.as_str(), known[0].slot, known[0].repo.as_str(), known[0].issue, known[0].what.as_str()), ("simulator", 1, "o/r", 7, "verify"));
        assert_eq!(known[0].pid, std::process::id());
        // Both are taken. A third taker waits, and gets whichever is released.
        let waited = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let third = scope.spawn(|| acquire_slot(&home, "simulator", 2, None, &|| waited.store(true, std::sync::atomic::Ordering::SeqCst)).map(|(_, slot)| slot).unwrap());
            std::thread::sleep(std::time::Duration::from_millis(500));
            drop(second);
            assert_eq!(third.join().unwrap(), 2);
        });
        assert!(waited.load(std::sync::atomic::Ordering::SeqCst));
        // Another pool is not affected, and a size of zero still gives one slot.
        assert_eq!(acquire_slot(&home, "codex", 0, None, &|| {}).unwrap().1, 1);
        drop(first);
        // Letting go takes the note away, and a note of a process that is
        // gone counts for nothing.
        assert!(holders(&home).is_empty());
        let gone = Holder { pool: "simulator".into(), slot: 2, pid: ended_pid(), repo: "o/r".into(), issue: 8, what: "verify".into(), since: 1 };
        std::fs::write(home.join("locks/simulator-2.holder"), serde_json::to_string(&gone).unwrap()).unwrap();
        assert!(holders(&home).is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn try_slot_takes_a_free_slot_and_never_waits() {
        let home = std::env::temp_dir().join(format!("factory-lock-try-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let who = Who { repo: "o/r".into(), issue: 7, what: "full".into() };
        let (_first, one) = acquire_slot(&home, "simulator", 3, Some(&who), &|| panic!("a free pool should not wait")).unwrap();
        assert_eq!(one, 1);
        let (_second, two) = try_slot(&home, "simulator", 3, Some(&who), &[1]).unwrap().expect("slot 2 is free");
        let (_third, three) = try_slot(&home, "simulator", 3, Some(&who), &[1, 2]).unwrap().expect("slot 3 is free");
        assert_eq!((two, three), (2, 3));
        // Every slot is held now, and asking again answers at once.
        assert!(try_slot(&home, "simulator", 3, Some(&who), &[1, 2, 3]).unwrap().is_none());
        // Each extra slot says who has it, like the first.
        let slots: Vec<u32> = holders(&home).iter().map(|h| h.slot).collect();
        assert_eq!(slots, vec![1, 2, 3]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_wait_with_a_deadline_gives_up_and_takes_a_slot_that_comes_free() {
        let home = std::env::temp_dir().join(format!("factory-lock-until-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let soon = || std::time::Instant::now() + std::time::Duration::from_millis(400);
        // A free slot is taken at once, deadline or not.
        let (first, one) = acquire_slot_until(&home, "simulator", 1, None, std::time::Instant::now(), &|| true, &|| panic!("a free pool should not wait")).unwrap().unwrap();
        assert_eq!(one, 1);
        // While it is held, the wait ends at the deadline, or sooner when told to give up.
        let started = std::time::Instant::now();
        assert!(acquire_slot_until(&home, "simulator", 1, None, soon(), &|| false, &|| {}).unwrap().is_none());
        assert!(started.elapsed() >= std::time::Duration::from_millis(400));
        let started = std::time::Instant::now();
        assert!(acquire_slot_until(&home, "simulator", 1, None, started + std::time::Duration::from_secs(30), &|| true, &|| {}).unwrap().is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        // A slot let go during the wait is taken.
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| acquire_slot_until(&home, "simulator", 1, None, std::time::Instant::now() + std::time::Duration::from_secs(30), &|| false, &|| {}).unwrap().map(|(_, slot)| slot));
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(first);
            assert_eq!(waiter.join().unwrap(), Some(1));
        });
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_pid_note_lasts_as_long_as_the_lock() {
        let home = std::env::temp_dir().join(format!("factory-lock-pid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(noted_pid(&home, "issue o/r#7"), None);
        let mut held = try_acquire(&home, "issue o/r#7").unwrap().unwrap();
        note_pid(&home, "issue o/r#7", &mut held).unwrap();
        assert_eq!(noted_pid(&home, "issue o/r#7"), Some(std::process::id()));
        assert!(note_path(&home, "issue o/r#7", "pid").exists());
        // It is not a slot's note, so nobody looking at the slots sees it.
        assert!(holders(&home).is_empty());
        drop(held);
        assert_eq!(noted_pid(&home, "issue o/r#7"), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_pid_note_names_a_process_only_while_it_is_the_one_that_wrote_it() {
        let home = std::env::temp_dir().join(format!("factory-lock-who-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut held = try_acquire(&home, "issue o/r#8").unwrap().unwrap();
        note_pid(&home, "issue o/r#8", &mut held).unwrap();
        assert_eq!(noted_pid(&home, "issue o/r#8"), Some(std::process::id()));
        let note = note_path(&home, "issue o/r#8", "pid");
        // A process that has ended names nobody.
        std::fs::write(&note, format!("{} Mon Jan  1 00:00:00 2001", ended_pid())).unwrap();
        assert_eq!(noted_pid(&home, "issue o/r#8"), None);
        // Nor does an id another process has now.
        std::fs::write(&note, format!("{} Mon Jan  1 00:00:00 2001", std::process::id())).unwrap();
        assert_eq!(noted_pid(&home, "issue o/r#8"), None);
        std::fs::write(&note, std::process::id().to_string()).unwrap();
        assert_eq!(noted_pid(&home, "issue o/r#8"), None);
        drop(held);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_lock_is_held_only_while_a_live_process_has_it_whatever_its_note_says() {
        let home = std::env::temp_dir().join(format!("factory-lock-hold-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let name = "issue-o__r-7";
        let look = || hold(&home, name).unwrap();
        // No file at all, and a file nobody holds.
        settles(Hold::Free, look);
        settles(Hold::Free, look);
        // A run that was killed left its note: its process is gone, and the
        // system let go of its lock. Nothing holds the issue.
        std::fs::write(note_path(&home, name, "pid"), format!("{} Mon Jan  1 00:00:00 2001", ended_pid())).unwrap();
        settles(Hold::Free, look);
        // Looking took nothing: the lock can still be taken.
        let taken = (0..50).find_map(|_| try_acquire(&home, name).unwrap().or_else(|| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            None
        }));
        let mut held = taken.expect("a look must let go of the lock");
        // Held, and the old note names nobody.
        assert_eq!(look(), Hold::Held(None));
        // Held with a current note, as a run holds its issue.
        note_pid(&home, name, &mut held).unwrap();
        assert_eq!(look(), Hold::Held(Some(std::process::id())));
        drop(held);
        settles(Hold::Free, look);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn lock_files_are_found_by_the_start_of_their_name() {
        let home = std::env::temp_dir().join(format!("factory-lock-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert!(files_starting(&home, "issue-o__r-").is_empty());
        for name in ["issue-o__r-7", "issue-o__r-12", "issue-o__r-2-5", "issue-o__x-3", "merge-o__r", "simulator-1"] {
            drop(try_acquire(&home, name).unwrap());
        }
        std::fs::write(note_path(&home, "issue-o__r-7", "pid"), "1 x").unwrap();
        // Only lock files, and every one with the start, whatever follows it.
        assert_eq!(files_starting(&home, "issue-o__r-"), ["12", "2-5", "7"]);
        assert_eq!(files_starting(&home, "issue o/x#"), Vec::<String>::new());
        assert_eq!(files_starting(&home, "issue-o__x-"), ["3"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_lock_is_exclusive_until_dropped() {
        let home = std::env::temp_dir().join(format!("factory-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let first = try_acquire(&home, "simulator").unwrap();
        assert!(first.is_some());
        // The same name can't be taken twice, even by this process.
        assert!(try_acquire(&home, "simulator").unwrap().is_none());
        // Another name is another lock, and odd characters make a safe file name.
        assert!(try_acquire(&home, "issue o/r#7").unwrap().is_some());
        assert!(home.join("locks/issue_o_r_7.lock").exists());
        drop(first);
        // Another test may be starting a child process at this instant, and
        // for a moment that child holds a copy of the file. Allow for it.
        let again = (0..50).find_map(|_| {
            let held = try_acquire(&home, "simulator").unwrap();
            if held.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            held
        });
        assert!(again.is_some());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn waiting_ends_when_the_holder_lets_go() {
        let home = std::env::temp_dir().join(format!("factory-lock-wait-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let held = try_acquire(&home, "git").unwrap().unwrap();
        let waited = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| acquire(&home, "git", &|| waited.store(true, std::sync::atomic::Ordering::SeqCst)).is_ok());
            std::thread::sleep(std::time::Duration::from_millis(150));
            drop(held);
            assert!(waiter.join().unwrap());
        });
        assert!(waited.load(std::sync::atomic::Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&home);
    }
}
