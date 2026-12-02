//! Lending a Mac's simulators to another Mac's full runs.
//!
//! The Mac that runs the engine asks the other over SSH what it has, the
//! probe, and lends it a share of a full run's flows only when both run the
//! same tools and it is quiet. This holds those checks, the files the two
//! exchange, and how a lent Mac's failures are told from the app's.

// `factory remote serve` and the full run's share are what call these. Until
// both are in, the tests are their only users.
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{capacity, lock};

/// The version of what the two Macs say to each other. Both must have the same.
pub const PROTOCOL: u32 = 1;

/// The lock a lent Mac holds while it runs a share.
const SHARE_LOCK: &str = "remote-share";

/// The lowest idle share of the CPU, in percent, at which a Mac is quiet.
const QUIET_IDLE: u32 = 50;

/// Why, when the lent Mac didn't answer in time or its name didn't resolve.
const NO_ANSWER: &str = "no answer in 5 s";

/// Failures that are Maestro losing the lent Mac's simulator, not the app
/// failing. They are the words of Maestro 2.12.1's iOS driver.
const DRIVER_FAILURES: &[&str] = &[
    "Device unreachable while processing",
    "Device became unreachable while processing",
    "Transport unreachable while processing",
    "Maestro driver timed out during",
    "XCTestDriver request failed",
    "iOS driver not ready in time",
];

/// A Mac's answer to the probe, one JSON line. A tool that is missing
/// leaves its field empty.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Probe {
    pub protocol: u32,
    /// Xcode's build, as `27B52`.
    pub xcode: String,
    /// The newest iOS simulator runtime, as `27.2`.
    pub runtime: String,
    /// Maestro's version, as `2.12.1`.
    pub maestro: String,
    /// How many pool simulators, `factory-sim-<n>`, it has.
    pub simulators: u32,
    /// Whether it is running a share now.
    pub busy: bool,
    /// The CPU's idle share over two seconds, in percent.
    pub cpu_idle: u32,
    /// Memory pressure: `normal`, `warn`, `critical` or `unknown`.
    pub memory: String,
}

/// `manifest.json`, in a share's payload: what the lent Mac must match,
/// where the app is, and the flows each of its simulators runs.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Manifest {
    pub protocol: u32,
    pub xcode: String,
    pub runtime: String,
    pub maestro: String,
    /// The `.app`'s path in the payload, as in the repository.
    pub app: String,
    pub slots: Vec<SlotFlows>,
}

/// The flows one simulator of the lent Mac runs, by their paths in the repository.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SlotFlows {
    pub slot: u32,
    pub flows: Vec<String>,
}

/// `status.json`, in a share's result.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Status {
    pub slots: Vec<SlotStatus>,
    /// Seconds the lent Mac's CPU spent below 50% idle during the share.
    pub busy_seconds: u32,
    /// Its lowest idle share during the share, in percent.
    pub min_idle: u32,
}

/// How one simulator of the lent Mac ended its flows.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SlotStatus {
    pub slot: u32,
    /// Maestro's exit code, or `killed`.
    pub exit: String,
    /// Whether it left `slot-<n>/report.xml`.
    pub report: bool,
}

/// What a command printed when it ran and succeeded. Empty otherwise.
fn stdout(program: &str, args: &[&str]) -> String {
    match Command::new(program).args(args).output() {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        _ => String::new(),
    }
}

/// The build in `xcodebuild -version`'s answer: the word after `Build version `.
fn xcode_build(text: &str) -> String {
    text.lines().find_map(|line| line.trim().strip_prefix("Build version ")).and_then(|rest| rest.split_whitespace().next()).unwrap_or("").to_string()
}

/// The last line with something on it.
fn last_line(text: &str) -> String {
    text.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or("").to_string()
}

/// How many pool simulators `simctl`'s JSON lists: devices named
/// `factory-sim-<digits>`, each name once, whatever runtime it is on.
fn pool_simulators(json: &str) -> u32 {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else { return 0 };
    let is_pool = |name: &&str| name.strip_prefix("factory-sim-").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    let names: BTreeSet<&str> = value
        .get("devices")
        .and_then(|devices| devices.as_object())
        .into_iter()
        .flat_map(|lists| lists.values())
        .filter_map(|list| list.as_array())
        .flatten()
        .filter_map(|device| device.get("name")?.as_str())
        .filter(is_pool)
        .collect();
    names.len() as u32
}

/// `kern.memorystatus_vm_pressure_level` in words.
fn memory_pressure(level: &str) -> &'static str {
    match level.trim() {
        "1" => "normal",
        "2" => "warn",
        "4" => "critical",
        _ => "unknown",
    }
}

/// Whether a share runs on this Mac now: `serve`'s lock is held. Taken
/// only to look, the lock is let go at once. One that can't be opened is
/// held by no share, and `serve` says why when it tries.
fn share_running(home: &Path) -> bool {
    matches!(lock::try_acquire(home, SHARE_LOCK), Ok(None))
}

/// This Mac's own answer to the probe. Takes a few seconds: the CPU is
/// sampled for two, and Maestro starts a JVM to say its version.
pub fn local_probe(home: &Path) -> Probe {
    let simctl = stdout("xcrun", &["simctl", "list", "devices", "available", "-j"]);
    Probe {
        protocol: PROTOCOL,
        xcode: xcode_build(&stdout("xcodebuild", &["-version"])),
        runtime: capacity::count_simulators(&simctl).map(|found| found.runtime).unwrap_or_default(),
        maestro: last_line(&stdout("maestro", &["--version"])),
        simulators: pool_simulators(&simctl),
        busy: share_running(home),
        cpu_idle: capacity::cpu_idle(2).unwrap_or(0),
        memory: memory_pressure(&stdout("sysctl", &["-n", "kern.memorystatus_vm_pressure_level"])).to_string(),
    }
}

/// Whether the Mac that answered `theirs` can be lent now, measured against
/// this Mac's `ours`: how many of its simulators to use, at most `slots`, or
/// why not. The first check that fails gives the reason.
pub fn lendable(theirs: &Probe, ours: &Probe, slots: u32) -> Result<u32, String> {
    if theirs.protocol != ours.protocol {
        return Err(format!("protocol {} there, {} here", theirs.protocol, ours.protocol));
    }
    for (tool, there, here) in [("Xcode", &theirs.xcode, &ours.xcode), ("iOS", &theirs.runtime, &ours.runtime), ("Maestro", &theirs.maestro, &ours.maestro)] {
        if there != here {
            return Err(format!("{tool} {there} there, {here} here"));
        }
    }
    if theirs.busy {
        return Err("busy with another full run".to_string());
    }
    if theirs.cpu_idle < QUIET_IDLE {
        return Err(format!("not quiet: CPU {}% idle", theirs.cpu_idle));
    }
    if theirs.memory != "normal" {
        return Err(format!("not quiet: memory pressure {}", theirs.memory));
    }
    match theirs.simulators.min(slots) {
        0 => Err("no pool simulators".to_string()),
        usable => Ok(usable),
    }
}

/// Why a probe got no answer, from what `ssh` wrote to stderr, or from its
/// deadline passing. What isn't recognized is given as its first line.
pub fn unreachable_why(stderr: &str, timed_out: bool) -> String {
    const KNOWN: &[(&[&str], &str)] = &[
        (&["Connection refused"], "Remote Login off"),
        (&["Could not resolve", "timed out"], NO_ANSWER),
        (&["Permission denied"], "the key was refused"),
        (&["Host key verification failed"], "its host key changed"),
    ];
    if timed_out {
        return NO_ANSWER.to_string();
    }
    match KNOWN.iter().find(|(signs, _)| signs.iter().any(|sign| stderr.contains(sign))) {
        Some((_, why)) => why.to_string(),
        None => stderr.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("").to_string(),
    }
}

/// Whether a failed case's text says Maestro couldn't drive the lent Mac's
/// simulator. Such a flow says nothing about the app, and reruns here.
pub fn macbook_own(failure_text: &str) -> bool {
    DRIVER_FAILURES.iter().any(|phrase| failure_text.contains(phrase))
}

/// How long a share may take, from the time planned for it: twice that,
/// and two minutes more. Past it, the share is lost.
pub fn deadline(planned_seconds: f64) -> Duration {
    Duration::from_secs((2.0 * planned_seconds.max(0.0) + 120.0).ceil() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The probe's answer in the plan, from a Mac that can be lent.
    fn quiet() -> Probe {
        Probe { protocol: PROTOCOL, xcode: "27B52".into(), runtime: "27.2".into(), maestro: "2.12.1".into(), simulators: 3, busy: false, cpu_idle: 82, memory: "normal".into() }
    }

    #[test]
    fn lendable_says_why_in_order() {
        let ours = quiet();
        let theirs = |change: &dyn Fn(&mut Probe)| {
            let mut probe = quiet();
            change(&mut probe);
            probe
        };
        let why = |probe: Probe| lendable(&probe, &ours, 3);
        assert_eq!(lendable(&quiet(), &ours, 3), Ok(3));
        assert_eq!(why(theirs(&|p| p.simulators = 2)), Ok(2));
        assert_eq!(why(theirs(&|p| p.protocol = 2)), Err("protocol 2 there, 1 here".into()));
        assert_eq!(why(theirs(&|p| p.xcode = "27B60".into())), Err("Xcode 27B60 there, 27B52 here".into()));
        assert_eq!(why(theirs(&|p| p.busy = true)), Err("busy with another full run".into()));
        assert_eq!(why(theirs(&|p| p.cpu_idle = 30)), Err("not quiet: CPU 30% idle".into()));
        assert_eq!(why(theirs(&|p| p.memory = "warn".into())), Err("not quiet: memory pressure warn".into()));
        assert_eq!(why(theirs(&|p| p.simulators = 0)), Err("no pool simulators".into()));
        // The first check that fails names the reason.
        assert_eq!(
            why(theirs(&|p| {
                p.protocol = 2;
                p.xcode = "27B60".into();
            })),
            Err("protocol 2 there, 1 here".into())
        );
        assert_eq!(
            why(theirs(&|p| {
                p.busy = true;
                p.cpu_idle = 30;
            })),
            Err("busy with another full run".into())
        );
        // The other versions, the quiet line, and fewer slots than simulators.
        assert_eq!(why(theirs(&|p| p.runtime = "27.3".into())), Err("iOS 27.3 there, 27.2 here".into()));
        assert_eq!(why(theirs(&|p| p.maestro = "2.13.0".into())), Err("Maestro 2.13.0 there, 2.12.1 here".into()));
        assert_eq!(why(theirs(&|p| p.cpu_idle = 50)), Ok(3));
        assert_eq!(lendable(&quiet(), &ours, 1), Ok(1));
        assert_eq!(lendable(&quiet(), &ours, 0), Err("no pool simulators".into()));
    }

    #[test]
    fn ssh_errors_become_reasons() {
        assert_eq!(unreachable_why("ssh: connect to host x port 22: Connection refused", false), "Remote Login off");
        assert_eq!(unreachable_why("Operation timed out", false), "no answer in 5 s");
        assert_eq!(unreachable_why("ssh: Could not resolve hostname x: nodename nor servname provided, or not known", false), "no answer in 5 s");
        assert_eq!(unreachable_why("", true), "no answer in 5 s");
        assert_eq!(unreachable_why("Permission denied (publickey).", false), "the key was refused");
        assert_eq!(unreachable_why("Host key verification failed.", false), "its host key changed");
        assert_eq!(unreachable_why("kex_exchange_identification: read: Connection reset", false), "kex_exchange_identification: read: Connection reset");
        assert_eq!(unreachable_why("\nkex_exchange_identification: read: Connection reset\nsecond line\n", false), "kex_exchange_identification: read: Connection reset");
    }

    #[test]
    fn maestro_driver_failures_are_the_macbooks_own() {
        for phrase in [
            "Device unreachable while processing",
            "Device became unreachable while processing",
            "Transport unreachable while processing",
            "Maestro driver timed out during",
            "XCTestDriver request failed",
            "iOS driver not ready in time",
        ] {
            assert!(macbook_own(&format!("Tap on \"Save\" failed. {phrase} the command (after 3 tries)")), "{phrase}");
        }
        for failure in [
            "Element not found: Id matching regex: a.b",
            "Assertion is false: \"Done\" is visible",
            "The app is not running. It may have crashed or been closed.",
            "Timed out while evaluating UI query",
            "",
        ] {
            assert!(!macbook_own(failure), "{failure}");
        }
    }

    #[test]
    fn the_deadline_is_twice_the_plan_and_two_minutes() {
        assert_eq!(deadline(313.0), Duration::from_secs(746));
        assert_eq!(deadline(0.0), Duration::from_secs(120));
    }

    #[test]
    fn the_probe_is_one_json_line_read_from_the_tools() {
        let line = r#"{"protocol":1,"xcode":"27B52","runtime":"27.2","maestro":"2.12.1","simulators":3,"busy":false,"cpu_idle":82,"memory":"normal"}"#;
        assert_eq!(serde_json::to_string(&quiet()).unwrap(), line);
        assert_eq!(serde_json::from_str::<Probe>(line).unwrap(), quiet());

        assert_eq!(xcode_build("Xcode 27.2\nBuild version 27B52"), "27B52");
        assert_eq!(xcode_build(""), "");
        assert_eq!(last_line("\n2.12.1\n\n"), "2.12.1");
        assert_eq!(last_line("A new version is out\n2.12.1"), "2.12.1");
        assert_eq!(last_line(""), "");
        let json = r#"{"devices":{
            "com.apple.CoreSimulator.SimRuntime.iOS-26-5":[{"name":"factory-sim-1"}],
            "com.apple.CoreSimulator.SimRuntime.iOS-27-2":[{"name":"factory-sim-1"},{"name":"factory-sim-2"},{"name":"factory-sim-x"},{"name":"factory-sim-"},{"name":"iPhone 17"},{"name":"my factory-sim-3"}]}}"#;
        // Each pool name counts once, whatever runtime it is on.
        assert_eq!(pool_simulators(json), 2);
        assert_eq!(pool_simulators("not json"), 0);
        assert_eq!([memory_pressure("1"), memory_pressure("2"), memory_pressure("4"), memory_pressure("0"), memory_pressure("")], ["normal", "warn", "critical", "unknown", "unknown"]);
    }

    #[test]
    fn a_share_running_here_is_seen_and_the_lock_let_go() {
        let home = std::env::temp_dir().join(format!("factory-remote-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert!(!share_running(&home));
        // Looking let the lock go, so it can be taken now.
        let held = lock::try_acquire(&home, SHARE_LOCK).unwrap().expect("the lock is free after a look");
        assert!(share_running(&home));
        drop(held);
        assert!(!share_running(&home));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_share_files_round_trip() {
        let manifest = Manifest {
            protocol: PROTOCOL,
            xcode: "27B52".into(),
            runtime: "27.2".into(),
            maestro: "2.12.1".into(),
            app: "build/verify/App.app".into(),
            slots: vec![SlotFlows { slot: 1, flows: vec![".maestro/a.yaml".into()] }],
        };
        let text = serde_json::to_string(&manifest).unwrap();
        assert_eq!(text, r#"{"protocol":1,"xcode":"27B52","runtime":"27.2","maestro":"2.12.1","app":"build/verify/App.app","slots":[{"slot":1,"flows":[".maestro/a.yaml"]}]}"#);
        assert_eq!(serde_json::from_str::<Manifest>(&text).unwrap(), manifest);
        let status = Status { slots: vec![SlotStatus { slot: 1, exit: "0".into(), report: true }], busy_seconds: 20, min_idle: 41 };
        let text = serde_json::to_string(&status).unwrap();
        assert_eq!(text, r#"{"slots":[{"slot":1,"exit":"0","report":true}],"busy_seconds":20,"min_idle":41}"#);
        assert_eq!(serde_json::from_str::<Status>(&text).unwrap(), status);
    }
}
