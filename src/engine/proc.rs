//! Runs one child process with a time limit.
//!
//! Each child gets its own process group, so a hung agent is killed together
//! with everything it started. A keeper ends that group too when this
//! process dies first, however it dies: see `Keeper`.
//!
//! A child's limit can grow while it runs, by the time it spends waiting on
//! something that is not its own work: see `Extra`.

use anyhow::{Context, Result};
use std::fs::File;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct Spec<'a> {
    pub program: &'a str,
    pub args: Vec<String>,
    pub cwd: &'a Path,
    pub stdin: Option<&'a str>,
    pub stdout: &'a Path,
    pub stderr: &'a Path,
    pub timeout: Duration,
    /// Added to the child's environment.
    pub env: Vec<(String, String)>,
    /// Taken out of the child's environment, before `env` is added.
    pub unset: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Outcome {
    /// `None` when the process was killed by a signal.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration: Duration,
}

impl Outcome {
    pub fn ok(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out
    }
}

/// Time added to a child's limit while it runs: the time it spends waiting
/// on something that is not its own work, such as a check the engine runs
/// for it. The clock of its limit stops while it waits. In all, at most
/// `most` is added, so a child can't run forever.
#[derive(Debug, Default)]
pub struct Extra {
    most: Duration,
    waits: Mutex<Waits>,
}

#[derive(Debug, Default)]
struct Waits {
    /// The waits that ended, together.
    ended: Duration,
    /// When the wait under way began.
    since: Option<Instant>,
}

impl Extra {
    /// Adds at most `most` in all.
    pub fn up_to(most: Duration) -> Extra {
        Extra { most, waits: Mutex::default() }
    }

    pub fn most(&self) -> Duration {
        self.most
    }

    /// The clock stops: from now, the time is added. A wait already under
    /// way goes on as it was.
    pub fn wait(&self) {
        self.wait_at(Instant::now());
    }

    /// The clock runs again. Returns the time this wait added, and the time
    /// added in all.
    pub fn done(&self) -> (Duration, Duration) {
        self.done_at(Instant::now())
    }

    /// The time added so far, the wait under way too, at most `most`.
    pub fn added(&self) -> Duration {
        self.added_at(Instant::now())
    }

    fn wait_at(&self, now: Instant) {
        if let Ok(mut waits) = self.waits.lock() {
            waits.since.get_or_insert(now);
        }
    }

    fn done_at(&self, now: Instant) -> (Duration, Duration) {
        // What the waits before this one added.
        let mut before = Duration::ZERO;
        if let Ok(mut waits) = self.waits.lock() {
            before = waits.ended.min(self.most);
            if let Some(since) = waits.since.take() {
                waits.ended += now.saturating_duration_since(since);
            }
        }
        let all = self.added_at(now);
        (all.saturating_sub(before), all)
    }

    fn added_at(&self, now: Instant) -> Duration {
        let Ok(waits) = self.waits.lock() else { return Duration::ZERO };
        let under_way = waits.since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        (waits.ended + under_way).min(self.most)
    }
}

/// What a keeper runs, with the child's process group as `$1`. It waits on
/// its pipe. `done` means the child ended while the engine lived, and it
/// leaves. The pipe closing without it means the engine died, and it ends
/// the group: TERM, then KILL if anything of it is left after 5 s.
const KEEP: &str = r#"read -r said
[ "$said" = done ] && exit 0
kill -TERM -- "-$1" 2>/dev/null || exit 0
n=0
while [ "$n" -lt 10 ]; do
  sleep 0.5
  kill -0 -- "-$1" 2>/dev/null || exit 0
  n=$((n + 1))
done
kill -KILL -- "-$1" 2>/dev/null
exit 0"#;

/// Ends a child's process group if this process dies while the child runs.
///
/// The child's own group lets its timeout end all of it, and also keeps it
/// out of reach of what ends this process: launchd ending the service's
/// group on a restart, Ctrl-C in a terminal, a SIGKILL or a crash. Left
/// alone, a check's `verify.sh` and the Maestro under it would go on driving
/// a simulator another run now holds. The keeper is a shell in a group of
/// its own, so it outlives this process, reading a pipe only this process
/// holds open. The system closes that pipe when this process dies, and the
/// keeper ends the group. Nothing has to run in this process for that.
struct Keeper {
    shell: Option<Child>,
    pipe: Option<ChildStdin>,
}

impl Keeper {
    /// Starts a keeper for the group `pgid`. None when it could not start:
    /// the child then runs as it did before keepers.
    fn watch(pgid: u32) -> Option<Keeper> {
        let mut shell = Command::new("/bin/sh")
            .args(["-c", KEEP, "factory-keeper", &pgid.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .ok()?;
        let pipe = shell.stdin.take();
        Some(Keeper { shell: Some(shell), pipe })
    }

    /// The child has ended here, and the keeper leaves its group alone.
    fn release(mut self) {
        if let Some(mut pipe) = self.pipe.take() {
            let _ = pipe.write_all(b"done\n");
        }
        if let Some(mut shell) = self.shell.take() {
            let _ = shell.wait();
        }
    }
}

impl Drop for Keeper {
    /// Dropped without `release`, as when waiting on the child failed, the
    /// child is left to the keeper, which ends its group.
    fn drop(&mut self) {
        drop(self.pipe.take());
        if let Some(mut shell) = self.shell.take() {
            std::thread::spawn(move || {
                let _ = shell.wait();
            });
        }
    }
}

fn signal_group(pgid: u32, signal: &str) {
    // `kill -TERM -- -<pgid>` signals every process in the group. The kill
    // after the grace finds an empty group when everything ended on TERM,
    // and says so: that is no news.
    let _ = Command::new("/bin/kill").args([signal, "--", &format!("-{pgid}")]).stderr(Stdio::null()).status();
}

pub fn run(spec: &Spec) -> Result<Outcome> {
    run_until(spec, &|| false)
}

/// As `run`, and the child is also ended, with all it started, once `stop`
/// says so. Such a child ends without an exit code, and not timed out.
pub fn run_until(spec: &Spec, stop: &dyn Fn() -> bool) -> Result<Outcome> {
    run_with(spec, stop, &Extra::default())
}

/// As `run_until`, with `extra` added to the child's limit while it runs.
/// The limit is `spec.timeout` and what `extra` has added at each moment.
pub fn run_with(spec: &Spec, stop: &dyn Fn() -> bool, extra: &Extra) -> Result<Outcome> {
    let stdout = File::create(spec.stdout).with_context(|| format!("creating {}", spec.stdout.display()))?;
    let stderr = File::create(spec.stderr).with_context(|| format!("creating {}", spec.stderr.display()))?;

    let mut command = Command::new(spec.program);
    for name in &spec.unset {
        command.env_remove(name);
    }
    command
        .args(&spec.args)
        .envs(spec.env.iter().map(|(key, value)| (key, value)))
        .current_dir(spec.cwd)
        .stdin(if spec.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(stdout)
        .stderr(stderr)
        .process_group(0);

    let started = Instant::now();
    let mut child = command.spawn().with_context(|| format!("starting {}", spec.program))?;
    let pgid = child.id();
    let keeper = Keeper::watch(pgid);

    // Written from a thread so a child that reads slowly can't block the timer.
    let writer = spec.stdin.map(|text| {
        let text = text.to_string();
        let mut pipe = child.stdin.take();
        std::thread::spawn(move || {
            if let Some(pipe) = pipe.as_mut() {
                let _ = pipe.write_all(text.as_bytes());
            }
        })
    });

    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let late = started.elapsed() >= spec.timeout + extra.added();
        if late || stop() {
            timed_out = late;
            signal_group(pgid, "-TERM");
            let grace = Instant::now();
            while child.try_wait()?.is_none() && grace.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(100));
            }
            signal_group(pgid, "-KILL");
            break child.wait()?;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    // Ended while this process lives: what is left of the group, if
    // anything, stays as it did before keepers.
    if let Some(keeper) = keeper {
        keeper.release();
    }

    Ok(Outcome { exit_code: status.code(), timed_out, duration: started.elapsed() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec<'a>(dir: &'a Path, args: &[&str], stdin: Option<&'a str>, out: &'a Path, err: &'a Path, secs: u64) -> Spec<'a> {
        Spec {
            program: "/bin/sh",
            args: args.iter().map(|s| s.to_string()).collect(),
            cwd: dir,
            stdin,
            stdout: out,
            stderr: err,
            timeout: Duration::from_secs(secs),
            env: vec![("FACTORY_TEST_VALUE".to_string(), "from the engine".to_string())],
            unset: vec!["HOME".to_string()],
        }
    }

    #[test]
    fn a_child_sees_what_the_engine_adds_to_its_environment() {
        let dir = std::env::temp_dir().join(format!("factory-proc-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (out, err) = (dir.join("out"), dir.join("err"));
        let outcome = run(&spec(&dir, &["-c", "echo \"$FACTORY_TEST_VALUE, home ${HOME:-taken out}\""], None, &out, &err, 5)).unwrap();
        assert!(outcome.ok());
        // And it does not see what the engine takes out.
        assert_eq!(std::fs::read_to_string(&out).unwrap().trim(), "from the engine, home taken out");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn captures_output_and_exit_code() {
        let dir = std::env::temp_dir();
        let out = dir.join(format!("factory-proc-{}-a.out", std::process::id()));
        let err = dir.join(format!("factory-proc-{}-a.err", std::process::id()));
        let result = run(&spec(&dir, &["-c", "cat; exit 3"], Some("hello"), &out, &err, 10)).unwrap();
        assert_eq!(result.exit_code, Some(3));
        assert!(!result.timed_out && !result.ok());
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "hello");
    }

    #[test]
    fn kills_the_whole_group_on_timeout() {
        let dir = std::env::temp_dir();
        let out = dir.join(format!("factory-proc-{}-b.out", std::process::id()));
        let err = dir.join(format!("factory-proc-{}-b.err", std::process::id()));
        // The shell starts a child of its own. Both must be gone afterwards.
        let result = run(&spec(&dir, &["-c", "sleep 60 & echo $!; wait"], None, &out, &err, 1)).unwrap();
        assert!(result.timed_out);
        assert!(result.duration < Duration::from_secs(10));
        let grandchild = std::fs::read_to_string(&out).unwrap().trim().to_string();
        std::thread::sleep(Duration::from_millis(300));
        let alive = Command::new("/bin/kill").args(["-0", &grandchild]).stderr(Stdio::null()).status().unwrap();
        assert!(!alive.success(), "process {grandchild} outlived its group");
    }

    #[test]
    fn time_spent_waiting_is_added_to_the_limit_up_to_a_most() {
        let secs = Duration::from_secs;
        let start = Instant::now();
        let at = |s: u64| start + secs(s);
        let extra = Extra::up_to(secs(100));
        assert_eq!((extra.most(), extra.added_at(at(0))), (secs(100), Duration::ZERO));
        // A wait counts while it is under way, and stays counted once it ends.
        extra.wait_at(at(10));
        assert_eq!(extra.added_at(at(40)), secs(30));
        assert_eq!(extra.done_at(at(50)), (secs(40), secs(40)));
        // The clock runs again: nothing more is added.
        assert_eq!(extra.added_at(at(55)), secs(40));
        // A second wait adds to the first. Asking to wait while waiting
        // starts nothing new.
        extra.wait_at(at(60));
        extra.wait_at(at(70));
        assert_eq!(extra.done_at(at(80)), (secs(20), secs(60)));
        // In all, never more than the most: this wait adds only what was left.
        extra.wait_at(at(100));
        assert_eq!(extra.added_at(at(200)), secs(100));
        assert_eq!(extra.done_at(at(300)), (secs(40), secs(100)));
        // Done with no wait under way adds nothing.
        assert_eq!(extra.done_at(at(400)), (Duration::ZERO, secs(100)));
        // Nothing to add, nothing added.
        let none = Extra::default();
        none.wait_at(at(0));
        assert_eq!(none.added_at(at(50)), Duration::ZERO);
    }

    #[test]
    fn a_child_s_limit_grows_while_it_waits_and_stops_at_the_most() {
        let dir = std::env::temp_dir();
        let out = dir.join(format!("factory-proc-{}-d.out", std::process::id()));
        let err = dir.join(format!("factory-proc-{}-d.err", std::process::id()));
        // A limit of 1 s, and a child that takes 2 s, 1.5 s of it waiting.
        let extra = Extra::up_to(Duration::from_secs(10));
        extra.wait();
        let outcome = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(1500));
                extra.done();
            });
            run_with(&spec(&dir, &["-c", "sleep 2"], None, &out, &err, 1), &|| false, &extra).unwrap()
        });
        assert!(outcome.ok() && outcome.duration >= Duration::from_secs(2), "{outcome:?}");
        // Without the wait, the same child is stopped at its limit.
        assert!(run(&spec(&dir, &["-c", "sleep 2"], None, &out, &err, 1)).unwrap().timed_out);
        // A child that waits past the most is stopped there.
        let most = Extra::up_to(Duration::from_millis(500));
        most.wait();
        let outcome = run_with(&spec(&dir, &["-c", "sleep 30"], None, &out, &err, 1), &|| false, &most).unwrap();
        assert!(outcome.timed_out && outcome.duration < Duration::from_secs(10), "{outcome:?}");
    }

    /// Whether a process is still at work: it exists and has not ended.
    fn at_work(pid: &str) -> bool {
        let output = Command::new("/bin/ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
        let stat = String::from_utf8_lossy(&output.stdout).trim().to_string();
        !stat.is_empty() && !stat.starts_with('Z')
    }

    /// The engine that `a_dead_engine_leaves_no_child_behind` kills: it runs
    /// a child that starts one of its own and waits. With
    /// `FACTORY_PROC_KILLED_STUBBORN`, both ignore TERM. Does nothing when
    /// run as a test of its own.
    #[test]
    fn engine_that_gets_killed() {
        let Some(dir) = std::env::var_os("FACTORY_PROC_KILLED_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        let (out, err) = (dir.join("out"), dir.join("err"));
        let trap = if std::env::var_os("FACTORY_PROC_KILLED_STUBBORN").is_some() { "trap '' TERM; " } else { "" };
        let script = format!("{trap}sleep 120 & echo $! > pid.part && mv pid.part pid; wait");
        let _ = run(&spec(&dir, &["-c", &script], None, &out, &err, 120));
    }

    #[test]
    fn a_dead_engine_leaves_no_child_behind() {
        // SIGTERM is how launchd ends the service, SIGKILL how `factory stop`
        // ends a run. Neither gives this process a chance to clean up. A child
        // that ignores TERM is killed once the grace is over.
        for (signal, stubborn) in [("-TERM", false), ("-KILL", false), ("-KILL", true)] {
            let dir = std::env::temp_dir().join(format!("factory-proc-killed{signal}-{stubborn}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut engine = Command::new(std::env::current_exe().unwrap());
            if stubborn {
                engine.env("FACTORY_PROC_KILLED_STUBBORN", "1");
            }
            let mut engine = engine
                .args(["--exact", "engine::proc::tests::engine_that_gets_killed", "--test-threads=1"])
                .env("FACTORY_PROC_KILLED_DIR", &dir)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let pid = dir.join("pid");
            let started = Instant::now();
            while !pid.exists() && started.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(50));
            }
            let grandchild = std::fs::read_to_string(&pid).unwrap_or_default().trim().to_string();
            assert!(!grandchild.is_empty() && at_work(&grandchild), "the child never started its own ({signal}, stubborn: {stubborn})");
            Command::new("/bin/kill").args([signal, &engine.id().to_string()]).status().unwrap();
            engine.wait().unwrap();
            // The keeper ends the group as soon as the engine is gone.
            let ended = Instant::now();
            while at_work(&grandchild) && ended.elapsed() < Duration::from_secs(15) {
                std::thread::sleep(Duration::from_millis(100));
            }
            let alive = at_work(&grandchild);
            if alive {
                let _ = Command::new("/bin/kill").args(["-KILL", &grandchild]).status();
            }
            assert!(!alive, "process {grandchild} outlived an engine ended with {signal} (stubborn: {stubborn})");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_child_that_ends_while_the_engine_lives_keeps_what_it_left_running() {
        let dir = std::env::temp_dir();
        let out = dir.join(format!("factory-proc-{}-e.out", std::process::id()));
        let err = dir.join(format!("factory-proc-{}-e.err", std::process::id()));
        // Its keeper is told the child ended, and leaves its group alone, as
        // before keepers.
        assert!(run(&spec(&dir, &["-c", "sleep 30 > /dev/null 2>&1 & echo $!"], None, &out, &err, 5)).unwrap().ok());
        let left = std::fs::read_to_string(&out).unwrap().trim().to_string();
        std::thread::sleep(Duration::from_millis(1500));
        let alive = at_work(&left);
        let _ = Command::new("/bin/kill").args(["-KILL", &left]).status();
        assert!(alive, "process {left} was ended though the engine lives");
    }

    #[test]
    fn a_child_is_ended_when_told_to_stop() {
        let dir = std::env::temp_dir();
        let out = dir.join(format!("factory-proc-{}-c.out", std::process::id()));
        let err = dir.join(format!("factory-proc-{}-c.err", std::process::id()));
        let started = std::time::Instant::now();
        let stop = || started.elapsed() >= Duration::from_millis(500);
        let result = run_until(&spec(&dir, &["-c", "sleep 60 & echo $!; wait"], None, &out, &err, 60), &stop).unwrap();
        // Stopped, not timed out, and not an exit of its own.
        assert!(!result.timed_out && result.exit_code.is_none(), "{result:?}");
        assert!(result.duration < Duration::from_secs(10));
        let grandchild = std::fs::read_to_string(&out).unwrap().trim().to_string();
        std::thread::sleep(Duration::from_millis(300));
        let alive = Command::new("/bin/kill").args(["-0", &grandchild]).stderr(Stdio::null()).status().unwrap();
        assert!(!alive.success(), "process {grandchild} outlived its group");
        // A child that is never told to stop runs to its end.
        assert!(run_until(&spec(&dir, &["-c", "exit 0"], None, &out, &err, 5), &|| false).unwrap().ok());
    }
}
