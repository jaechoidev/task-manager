//! Lending a Mac's simulators to another Mac's full runs.
//!
//! The Mac that runs the engine asks the other over SSH what it has, the
//! probe, and lends it a share of a full run's flows only when both run the
//! same tools and it is quiet. This holds those checks, the files the two
//! exchange, both ends of the `ssh`, and how a lent Mac's failures are told
//! from the app's.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::config::{Config, RemoteHost};
use super::{capacity, lock};

/// The version of what the two Macs say to each other. Both must have the same.
pub const PROTOCOL: u32 = 1;

/// The key this Mac logs in to lent Macs with, in `<home>/remote/`.
const KEY: &str = "id_ed25519";

/// The host keys of the lent Macs, in `<home>/remote/`.
const KNOWN_HOSTS: &str = "known_hosts";

/// What a lent Mac's key file puts before this Mac's key: the key can run
/// `serve` and nothing else, with no forwarding and no terminal.
const FORCED: &str = r#"restrict,command="/usr/local/bin/factory remote serve""#;

/// The lock a lent Mac holds while it runs a share.
const SHARE_LOCK: &str = "remote-share";

/// The lowest idle share of the CPU, in percent, at which a Mac is quiet.
const QUIET_IDLE: u32 = 50;

/// What the iOS of some simulators reads as when they are on more than one.
const MIXED: &str = "mixed";

/// Why, when the lent Mac didn't answer in time or its name didn't resolve.
const NO_ANSWER: &str = "no answer in 5 s";

/// Homebrew's folders, where `maestro` and the Java it runs on are.
const HOMEBREW: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

/// The system's own folders. The forced command's `PATH` has only these.
const SYSTEM: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

/// How often a share looks whether the other Mac is still there.
const WATCH_EVERY: Duration = Duration::from_secs(2);

/// How long the probe may take, from the Mac that asks. Then its `ssh` is killed.
const PROBE_DEADLINE: Duration = Duration::from_secs(15);

/// How long an `ssh`'s output may go on after the `ssh` ended: only as long
/// as something it started still holds the pipe.
const AFTER_SSH: Duration = Duration::from_secs(2);

/// How long unpacking a share's results may go on after its `ssh` ended.
const UNPACKING: Duration = Duration::from_secs(30);

/// The length of each CPU sample a share takes while it runs, in seconds.
const SAMPLE_SECONDS: u32 = 10;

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

/// A Mac's answer to the probe, one JSON line. A tool that is missing or
/// fails leaves its version empty. A failed `top` gives `cpu_idle` 0, and a
/// failed `sysctl` gives `memory` `unknown`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Probe {
    pub protocol: u32,
    /// Xcode's build, as `27B52`.
    pub xcode: String,
    /// The iOS its pool simulators are on, as `27.2`: `mixed` when they are
    /// on more than one, and empty when it has none. The Mac that borrows
    /// reads it from the simulators its run was given instead.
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

/// `status.json`, in a share's result. Its times are seconds since the
/// lent Mac's `serve` started. One on an older factory sends none.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Status {
    pub slots: Vec<SlotStatus>,
    /// Seconds the lent Mac's CPU spent below 50% idle during the share.
    pub busy_seconds: u32,
    /// Its lowest idle share during the share, in percent.
    pub min_idle: u32,
    /// When the payload was unpacked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpacked: Option<f64>,
    /// When it began to send the results back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub results_started: Option<f64>,
}

/// How one simulator of the lent Mac ended its flows, and when each of
/// its phases ended, as far as it got.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct SlotStatus {
    pub slot: u32,
    /// Maestro's exit code, or `killed`. When Maestro never ran, why:
    /// `no simulator` (no `factory-sim-<n>` on the share's iOS), `did not
    /// boot`, `install failed` or `did not start`.
    pub exit: String,
    /// Whether it left `slot-<n>/report.xml`.
    pub report: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub booted: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maestro_started: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maestro_ended: Option<f64>,
}

/// Seconds since `began`, to the millisecond.
fn since(began: Instant) -> f64 {
    (began.elapsed().as_secs_f64() * 1000.0).round() / 1000.0
}

impl Probe {
    /// What differs between the Mac that answered this probe, there, and
    /// this Mac, which answered `here`: the protocol, Xcode, iOS or Maestro.
    fn differs(&self, here: &Probe) -> Option<String> {
        mismatch((self.protocol, here.protocol), &[("Xcode", &self.xcode, &here.xcode), ("iOS", &self.runtime, &here.runtime), ("Maestro", &self.maestro, &here.maestro)])
    }
}

impl Manifest {
    /// What differs between the Mac this share was made on, there, and
    /// this Mac, which answered `here`: the protocol, Xcode or Maestro. Not
    /// iOS: each slot runs on a simulator of the share's iOS, or on none.
    fn differs(&self, here: &Probe) -> Option<String> {
        mismatch((self.protocol, here.protocol), &[("Xcode", &self.xcode, &here.xcode), ("Maestro", &self.maestro, &here.maestro)])
    }
}

/// The first version that differs between the other Mac, there, and this
/// one, here, in words: the `protocol` of each, then each of the `tools`, as
/// its name and both its versions. `None` when they all match. A version
/// that couldn't be read, or simulators on more than one iOS, match nothing.
fn mismatch(protocol: (u32, u32), tools: &[(&str, &str, &str)]) -> Option<String> {
    let (there, here) = protocol;
    if there != here {
        return Some(format!("protocol {there} there, {here} here"));
    }
    tools
        .iter()
        .find(|(_, theirs, ours)| !one_version(theirs) || !one_version(ours) || theirs != ours)
        .map(|(tool, theirs, ours)| format!("{tool} {} there, {} here", or_unknown(theirs), or_unknown(ours)))
}

/// Whether a version was read, and is one version, not `mixed`.
fn one_version(version: &str) -> bool {
    !version.is_empty() && version != MIXED
}

/// A version in words: `unknown` when it couldn't be read.
fn or_unknown(version: &str) -> &str {
    if version.is_empty() {
        "unknown"
    } else {
        version
    }
}

/// Why `serve` would not do what it was asked. It exits 2 with `refused: <why>`.
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

fn refuse(why: impl Into<String>) -> anyhow::Error {
    Refused(why.into()).into()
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

/// Whether a simulator's name is a pool's: `factory-sim-<digits>`.
pub fn is_pool(name: &str) -> bool {
    name.strip_prefix("factory-sim-").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// The name a simulator in `simctl`'s JSON has.
fn name_of(device: &serde_json::Value) -> Option<&str> {
    device.get("name")?.as_str()
}

/// How many pool simulators `simctl`'s JSON lists: devices named
/// `factory-sim-<digits>`, each name once, whatever runtime it is on.
fn pool_simulators(json: &str) -> u32 {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else { return 0 };
    let names: BTreeSet<&str> = value
        .get("devices")
        .and_then(|devices| devices.as_object())
        .into_iter()
        .flat_map(|lists| lists.values())
        .filter_map(|list| list.as_array())
        .flatten()
        .filter_map(name_of)
        .filter(|name| is_pool(name))
        .collect();
    names.len() as u32
}

/// Each simulator `simctl`'s JSON lists on an iOS runtime, with its iOS
/// version. Two runtimes of one version, as a device-specific one and
/// the plain one, give the same.
fn ios_devices(value: &serde_json::Value) -> Vec<(Vec<u64>, &serde_json::Value)> {
    value
        .get("devices")
        .and_then(|devices| devices.as_object())
        .into_iter()
        .flatten()
        .filter_map(|(key, list)| Some((capacity::runtime_version(key)?, list.as_array()?)))
        .flat_map(|(version, list)| list.iter().map(move |device| (version.clone(), device)))
        .collect()
}

/// An iOS version as `27.2`.
fn dotted(version: &[u64]) -> String {
    version.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
}

/// The one iOS of these versions, as `27.2`. `mixed` when there is more
/// than one, and empty when there is none.
fn one_ios<'a>(versions: impl IntoIterator<Item = &'a Vec<u64>>) -> String {
    let mut versions = versions.into_iter().collect::<BTreeSet<_>>().into_iter();
    match (versions.next(), versions.next()) {
        (Some(only), None) => dotted(only),
        (Some(_), Some(_)) => MIXED.to_string(),
        (None, _) => String::new(),
    }
}

/// The iOS `simctl`'s JSON lists this Mac's pool simulators on, as `27.2`.
/// `mixed` when they are on more than one, and empty when there are none.
fn pool_runtime(json: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else { return String::new() };
    let devices = ios_devices(&value);
    one_ios(devices.iter().filter(|(_, device)| name_of(device).is_some_and(is_pool)).map(|(version, _)| version))
}

/// The iOS `simctl`'s JSON lists the simulators `udids` on, as `27.2`.
/// `mixed` when they are on more than one, and empty when one of them
/// isn't listed on an iOS runtime.
fn devices_runtime(json: &str, udids: &[String]) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else { return String::new() };
    let devices = ios_devices(&value);
    let version_of = |udid: &String| devices.iter().find(|(_, device)| device.get("udid").and_then(|u| u.as_str()) == Some(udid.as_str())).map(|(version, _)| version);
    match udids.iter().map(version_of).collect::<Option<Vec<_>>>() {
        Some(versions) => one_ios(versions),
        None => String::new(),
    }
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

/// This Mac's own answer to the probe. Its iOS is that of the simulators
/// `devices` names, the ones a run here was given, or of its pool when
/// there are none. Takes a few seconds: the CPU is sampled for two, and
/// Maestro starts a JVM to say its version.
pub fn local_probe(home: &Path, devices: Option<&[String]>) -> Probe {
    let simctl = stdout("xcrun", &["simctl", "list", "devices", "available", "-j"]);
    Probe {
        protocol: PROTOCOL,
        xcode: xcode_build(&stdout("xcodebuild", &["-version"])),
        runtime: match devices {
            Some(udids) => devices_runtime(&simctl, udids),
            None => pool_runtime(&simctl),
        },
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
    if let Some(why) = theirs.differs(ours) {
        return Err(why);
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

/// The `ssh` to a lent Mac that asks it for `what`, `probe` or `run`. It
/// uses the engine's own key and known hosts, and reads no config file,
/// so nothing of the account's `~/.ssh` counts. The program is
/// `$FACTORY_SSH` when that is set, as the tests set it.
fn ssh(home: &Path, host: &RemoteHost, what: &str) -> Command {
    let program = std::env::var_os("FACTORY_SSH").filter(|value| !value.is_empty()).unwrap_or_else(|| "ssh".into());
    let dir = home.join("remote");
    let mut command = Command::new(program);
    command
        .args(["-F", "none", "-i"])
        .arg(dir.join(KEY))
        .args(["-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "-o", "StrictHostKeyChecking=yes", "-o"])
        .arg(format!("UserKnownHostsFile={}", dir.join(KNOWN_HOSTS).display()))
        .args(["-o", "ServerAliveInterval=10", "-o", "ServerAliveCountMax=3"])
        .arg(format!("{}@{}", host.user, host.host))
        .arg(what);
    command
}

/// Asks a lent Mac for its probe. Past 15 s its `ssh` is killed. The error
/// is why the Mac can't be lent, in words.
pub fn probe_host(home: &Path, host: &RemoteHost) -> Result<Probe, String> {
    let mut child = ssh(home, host, "probe").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("ssh did not start: {e}"))?;
    // Both are read as they come, so neither can fill up and stall the other.
    let (answer, said) = (read_all(child.stdout.take()), read_all(child.stderr.take()));
    let Some(status) = wait_until(&mut child, Instant::now() + PROBE_DEADLINE) else {
        return Err(unreachable_why("", true));
    };
    let (answer, said) = (answer.recv_timeout(AFTER_SSH).unwrap_or_default(), said.recv_timeout(AFTER_SSH).unwrap_or_default());
    if !status.success() {
        let why = unreachable_why(&said, false);
        return Err(if why.is_empty() { format!("the probe failed (exit {})", exit_of(status)) } else { why });
    }
    serde_json::from_str(&last_line(&answer)).map_err(|_| "its probe answer couldn't be read".to_string())
}

/// Sends a share to a lent Mac and brings its results back into
/// `results_dir`, which is emptied first and keeps the manifest sent.
///
/// The payload is the manifest, the app and the folders the flows are in,
/// at their paths here: `app` and `flow_dirs` are relative to the working
/// folder. `tar` streams it into the `ssh`, and the results come back
/// through another. What the lent Mac says on stderr goes to stdout after
/// `[<host>] `, as it comes. Past `deadline` the `ssh` is killed. It stays
/// in this process group, so a step's timeout ends it too.
///
/// The error is why the share was lost. The clock says when each part
/// ended on this Mac, either way.
pub fn send_share(home: &Path, host: &RemoteHost, manifest: &Manifest, app: &Path, flow_dirs: &[PathBuf], results_dir: &Path, deadline: Duration) -> (Result<Status, String>, ShareClock) {
    let began = Instant::now();
    let mut clock = ShareClock::default();
    let result = exchange(home, host, manifest, app, flow_dirs, results_dir, began + deadline, began, &mut clock);
    if clock.ssh_exited == 0.0 {
        // It was lost before `ssh` ran.
        clock.ssh_exited = since(began);
    }
    (result, clock)
}

/// When each part of a share ended on this Mac, in seconds since
/// `send_share` started. Never compared with the lent Mac's own times,
/// which start from its own clock.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ShareClock {
    /// When the payload's `tar` had written all of it to `ssh`.
    pub payload_sent: Option<f64>,
    /// When the first byte of the results came from `ssh`.
    pub results_first_byte: Option<f64>,
    /// How many bytes of results this Mac passed on to `tar`.
    pub results_bytes: u64,
    /// When the results' `tar` had unpacked all of them. It stops at the
    /// archive's end, without waiting for `ssh`.
    pub results_unpacked: Option<f64>,
    /// After the lent Mac's cleanup, which shuts its simulators down.
    pub ssh_exited: f64,
}

/// The share's timing line for the step's output, with the parts it can
/// compute: `<label>: <host>'s share took <total> s: payload <a> s, boot
/// and install <b> s, flows <c> s, results back <d> s (<size> over <g> s),
/// cleanup <e> s, lowest CPU idle <i>%, ended <h> s after this Mac's own`,
/// where cleanup is the end of results back, and `<g>` is from the
/// results' first byte to their last unpacked. Each part's two ends come
/// from one Mac's clock, except results back, which is this Mac's total
/// less how long the lent Mac took to start sending them. The lowest CPU
/// idle is the lent Mac's during its flows. The last part compares the
/// share with this Mac's own simulators, which took `here_took`.
pub fn timing_line(label: &str, host: &str, total: f64, clock: &ShareClock, status: Option<&Status>, here_took: Option<f64>) -> String {
    let secs = |seconds: f64| seconds.max(0.0).round() as u64;
    let mut parts: Vec<String> = clock.payload_sent.map(|sent| format!("payload {} s", secs(sent))).into_iter().collect();
    if let Some(status) = status {
        let started: Vec<f64> = status.slots.iter().filter_map(|slot| slot.maestro_started).collect();
        let (first, last) = (started.iter().copied().reduce(f64::min), started.iter().copied().reduce(f64::max));
        let ended = status.slots.iter().filter_map(|slot| slot.maestro_ended).reduce(f64::max);
        if let (Some(unpacked), Some(last)) = (status.unpacked, last) {
            parts.push(format!("boot and install {} s", secs(last - unpacked)));
        }
        if let (Some(first), Some(ended)) = (first, ended) {
            parts.push(format!("flows {} s", secs(ended - first)));
        }
        if let Some(results) = status.results_started {
            let arrival = match (clock.results_first_byte, clock.results_unpacked) {
                (Some(first), Some(unpacked)) => format!(" ({} over {} s)", size(clock.results_bytes), secs(unpacked - first)),
                _ => String::new(),
            };
            parts.push(format!("results back {} s{arrival}", secs(total - results)));
        }
        // The end of results back: from the results arriving here to `ssh`
        // ending, while the lent Mac shuts its simulators down.
        if let Some(unpacked) = clock.results_unpacked {
            parts.push(format!("cleanup {} s", secs(clock.ssh_exited - unpacked)));
        }
        parts.push(format!("lowest CPU idle {}%", status.min_idle));
    }
    if let Some(here) = here_took {
        let (gap, when) = if total >= here { (total - here, "after") } else { (here - total, "before") };
        parts.push(format!("ended {} s {when} this Mac's own", secs(gap)));
    }
    let parts = if parts.is_empty() { String::new() } else { format!(": {}", parts.join(", ")) };
    format!("{label}: {host}'s share took {} s{parts}", secs(total))
}

/// A size in bytes for the timing line: whole kilobytes of 1000 bytes
/// under a megabyte, then megabytes of 1,000,000 bytes to one decimal.
fn size(bytes: u64) -> String {
    if bytes < 1_000_000 {
        format!("{} KB", (bytes as f64 / 1000.0).round() as u64)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    }
}

/// Copies `from` to `to` until `from` ends or either fails, and says when
/// the first byte was read, in seconds since `began`, and how many bytes
/// were passed on. Dropping `from` when done tells `ssh` nobody reads.
fn pass_on<R: Read, W: Write>(mut from: R, mut to: W, began: Instant) -> (Option<f64>, u64) {
    let (mut first, mut bytes) = (None, 0u64);
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        first.get_or_insert_with(|| since(began));
        if to.write_all(&buffer[..read]).is_err() {
            break;
        }
        bytes += read as u64;
    }
    (first, bytes)
}

/// `send_share`'s work, until `ends`.
#[allow(clippy::too_many_arguments)]
fn exchange(home: &Path, host: &RemoteHost, manifest: &Manifest, app: &Path, flow_dirs: &[PathBuf], results_dir: &Path, ends: Instant, began: Instant, clock: &mut ShareClock) -> Result<Status, String> {
    let _ = fs::remove_dir_all(results_dir);
    fs::create_dir_all(results_dir).map_err(|e| format!("creating {}: {e}", results_dir.display()))?;
    let text = serde_json::to_string(manifest).map_err(|e| format!("writing the manifest: {e}"))?;
    fs::write(results_dir.join("manifest.json"), text).map_err(|e| format!("writing the manifest: {e}"))?;

    let not_started = |what: &str, e: io::Error| format!("{what} did not start: {e}");
    let mut connection = Ended(ssh(home, host, "run").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| not_started("ssh", e))?);
    let (to_ssh, from_ssh) = (connection.0.stdin.take(), connection.0.stdout.take());
    let said = relay_last(connection.0.stderr.take(), format!("[{}] ", host.host));
    let (Some(to_ssh), Some(from_ssh)) = (to_ssh, from_ssh) else {
        return Err("ssh gave no pipes".to_string());
    };
    let mut pack = Ended(
        Command::new("/usr/bin/tar")
            .arg("-cf")
            .arg("-")
            .arg(app)
            .args(flow_dirs)
            .arg("-C")
            .arg(results_dir)
            .arg("manifest.json")
            .stdin(Stdio::null())
            .stdout(to_ssh)
            .spawn()
            .map_err(|e| not_started("tar", e))?,
    );
    let mut unpack = Ended(Command::new("/usr/bin/tar").arg("-xf").arg("-").arg("-C").arg(results_dir).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| not_started("tar", e))?);
    let Some(to_tar) = unpack.0.stdin.take() else {
        return Err("tar gave no pipe".to_string());
    };
    // The results pass through this Mac, so their size and first byte are known.
    // It ends when `ssh`'s output ends or `tar` stops reading.
    let (send, passed) = mpsc::channel();
    thread::spawn(move || {
        let _ = send.send(pass_on(from_ssh, to_tar, began));
    });

    let status = watch_until(&mut connection.0, ends, || {
        let ended = |child: &mut Ended, at: &mut Option<f64>| {
            if at.is_none() && matches!(child.0.try_wait(), Ok(Some(_))) {
                *at = Some(since(began));
            }
        };
        ended(&mut pack, &mut clock.payload_sent);
        ended(&mut unpack, &mut clock.results_unpacked);
    });
    clock.ssh_exited = since(began);
    // Whatever came back before the end is unpacked, so a status that came is read.
    if wait_until(&mut unpack.0, Instant::now() + UNPACKING).is_some() && clock.results_unpacked.is_none() {
        clock.results_unpacked = Some(since(began));
    }
    // The copy ends with `ssh`'s output, which something `ssh` left behind
    // may hold open. It isn't waited for past that, and leaves both unset.
    if let Ok((first, bytes)) = passed.recv_timeout(AFTER_SSH) {
        clock.results_first_byte = first;
        clock.results_bytes = bytes;
    }
    let last = said.recv_timeout(AFTER_SSH).unwrap_or_default();
    let Some(status) = status else {
        return Err("no result by its deadline".to_string());
    };
    match fs::read_to_string(results_dir.join("status.json")) {
        Ok(text) => serde_json::from_str(&text).map_err(|_| "its status.json couldn't be read".to_string()),
        // What `ssh` or the lent Mac said last is why it ended early.
        Err(_) if status.success() || last.is_empty() => Err(format!("ssh exit {}, with no status.json", exit_of(status))),
        Err(_) => Err(last),
    }
}

/// A child that is killed and reaped when dropped, so that no way out of
/// `send_share` leaves one running.
struct Ended(Child);

impl Drop for Ended {
    fn drop(&mut self) {
        // Neither does anything to a child that was waited for already.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Waits for a child until `deadline`. Past it, kills the child and gives `None`.
fn wait_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    watch_until(child, deadline, || ())
}

/// `wait_until`, calling `watch` before each look at the child.
fn watch_until(child: &mut Child, deadline: Instant, mut watch: impl FnMut()) -> Option<ExitStatus> {
    loop {
        watch();
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// A child's exit code in words, or `killed`.
fn exit_of(status: ExitStatus) -> String {
    status.code().map_or("killed".to_string(), |code| code.to_string())
}

/// Reads a child's output to its end on a thread. The text comes on the
/// channel then. Nothing comes when there is no output to read.
fn read_all<R: Read + Send + 'static>(from: Option<R>) -> mpsc::Receiver<String> {
    let (send, receive) = mpsc::channel();
    if let Some(mut from) = from {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = from.read_to_end(&mut bytes);
            let _ = send.send(String::from_utf8_lossy(&bytes).into_owned());
        });
    }
    receive
}

/// Prints each line of a child's output to stdout after `prefix`, as it
/// comes. Its last line with something on it comes on the channel at the end.
fn relay_last<R: Read + Send + 'static>(from: Option<R>, prefix: String) -> mpsc::Receiver<String> {
    let (send, receive) = mpsc::channel();
    if let Some(from) = from {
        thread::spawn(move || {
            let mut last = String::new();
            for line in BufReader::new(from).split(b'\n').map_while(std::result::Result::ok) {
                let line = String::from_utf8_lossy(&line);
                println!("{prefix}{line}");
                if !line.trim().is_empty() {
                    last = line.trim().to_string();
                }
            }
            let _ = send.send(last);
        });
    }
    receive
}

/// `factory remote serve`, the forced command of the other Mac's key. It
/// does what `SSH_ORIGINAL_COMMAND` says: `probe` prints this Mac's probe
/// as one JSON line, and `run` runs the share on stdin and writes its
/// results to stdout. Anything else is refused. False when stdout went
/// away, which means the other Mac did.
pub fn serve(home: &Path) -> Result<bool> {
    // Before anything runs a program, and before any thread starts.
    std::env::set_var("PATH", with_homebrew(&std::env::var_os("PATH").unwrap_or_default().to_string_lossy()));
    let command = std::env::var_os("SSH_ORIGINAL_COMMAND").unwrap_or_default();
    match command.to_string_lossy().as_ref() {
        "probe" => {
            let line = serde_json::to_string(&local_probe(home, None))?;
            let mut out = io::stdout().lock();
            Ok(writeln!(out, "{line}").and_then(|()| out.flush()).is_ok())
        }
        "run" => run_share(home),
        other => Err(refuse(other)),
    }
}

/// `path` with Homebrew's folders ahead of the system's own, so its
/// `maestro` and Java are found, and not macOS's `java` stand-in. The
/// forced command's `PATH` is only the system's, so there they go first.
fn with_homebrew(path: &str) -> String {
    let mut dirs: Vec<&str> = path.split(':').filter(|dir| !dir.is_empty()).collect();
    let at = dirs.iter().position(|dir| SYSTEM.contains(dir)).unwrap_or(dirs.len());
    dirs.splice(at..at, HOMEBREW);
    dirs.join(":")
}

/// Runs the share on stdin: checks it was made for this Mac's tools, runs
/// each slot's flows on its simulator, and writes the results to stdout.
/// Whatever it started is undone on the way out, however it goes.
fn run_share(home: &Path) -> Result<bool> {
    let began = Instant::now();
    let Some(_share) = lock::try_acquire(home, SHARE_LOCK)? else {
        return Err(refuse("busy with another full run"));
    };
    let leftovers = Arc::new(Mutex::new(Leftovers::default()));
    // Declared after the lock, so it is dropped first: the lock is let go
    // only once everything is cleaned up.
    let _cleanup = Cleanup(Arc::clone(&leftovers));
    watch_parent(Arc::clone(&leftovers));

    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().subsec_nanos();
    let folder = std::env::temp_dir().join(format!("factory-share-{}-{stamp}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&folder).with_context(|| format!("creating {}", folder.display()))?;
    locked(&leftovers).folder = Some(folder.clone());
    let (payload, results) = (folder.join("payload"), folder.join("results"));
    for dir in [&payload, &results] {
        fs::create_dir(dir).with_context(|| format!("creating {}", dir.display()))?;
    }

    let unpacked = Command::new("/usr/bin/tar").arg("-xf").arg("-").arg("-C").arg(&payload).stdout(Stdio::null()).status().context("starting tar")?;
    if !unpacked.success() {
        bail!("the payload on stdin could not be unpacked");
    }
    let unpacked = since(began);
    let text = fs::read_to_string(payload.join("manifest.json")).context("the payload has no manifest.json")?;
    let manifest: Manifest = serde_json::from_str(&text).context("reading manifest.json")?;
    let here = local_probe(home, None);
    if let Some(why) = manifest.differs(&here) {
        return Err(refuse(why));
    }
    if let Some(path) = std::iter::once(&manifest.app).chain(manifest.slots.iter().flat_map(|slot| &slot.flows)).find(|path| !in_payload(path)) {
        return Err(refuse(format!("{path} is not in the payload")));
    }

    let simctl = stdout("xcrun", &["simctl", "list", "devices", "available", "-j"]);
    let load = Arc::new(Mutex::new(Load { busy_seconds: 0, min_idle: here.cpu_idle }));
    let stop = Arc::new(AtomicBool::new(false));
    sample_cpu(Arc::clone(&load), Arc::clone(&stop));
    let app = payload.join(&manifest.app);
    let slots = thread::scope(|scope| {
        let running: Vec<_> = manifest.slots.iter().map(|slot| scope.spawn(|| run_slot(slot, &simctl, &manifest.runtime, &app, &payload, &results, &leftovers, began))).collect();
        running.into_iter().map(|slot| slot.join().map_err(|_| anyhow!("a slot's thread panicked"))).collect::<Result<Vec<SlotStatus>>>()
    })?;
    // A sample still being taken is left out.
    stop.store(true, Ordering::Relaxed);
    let status = {
        let load = locked(&load);
        Status { slots, busy_seconds: load.busy_seconds, min_idle: load.min_idle, unpacked: Some(unpacked), results_started: Some(since(began)) }
    };
    fs::write(results.join("status.json"), serde_json::to_string(&status)?).context("writing status.json")?;
    send_results(&results)
}

/// Whether a path the manifest names is in the payload: relative, with no
/// `..`, and not something Maestro could take for an option, or for a file
/// of options, which it reads for an argument that starts with `@`.
fn in_payload(path: &str) -> bool {
    !path.is_empty() && !path.starts_with(['-', '@']) && Path::new(path).components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

/// The UDID of the simulator of `slot` in `simctl`'s JSON: the one named
/// `factory-sim-<slot>` on the iOS `runtime`, as `27.2`. None when there
/// is none on that iOS, though there may be on another.
fn pool_device(json: &str, slot: u32, runtime: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let name = capacity::simulator_name(slot);
    ios_devices(&value)
        .into_iter()
        .filter(|(version, device)| dotted(version) == runtime && name_of(device) == Some(name.as_str()))
        .find_map(|(_, device)| Some(device.get("udid")?.as_str()?.to_string()))
}

/// Runs one slot's flows on its simulator in `simctl`'s JSON, the one on
/// the share's iOS, `runtime`, and says how it ended. Its report and debug
/// output go to `slot-<n>/` in `results`.
#[allow(clippy::too_many_arguments)]
fn run_slot(slot: &SlotFlows, simctl: &str, runtime: &str, app: &Path, payload: &Path, results: &Path, leftovers: &Mutex<Leftovers>, began: Instant) -> SlotStatus {
    let n = slot.slot;
    let mut phases = SlotStatus { slot: n, ..SlotStatus::default() };
    let name = capacity::simulator_name(n);
    let out = results.join(format!("slot-{n}"));
    let exit = match pool_device(simctl, n, runtime) {
        None => {
            say(&format!("slot {n}: there is no {name} on iOS {}", or_unknown(runtime)));
            "no simulator".to_string()
        }
        Some(udid) => match start_simulator(&udid, app, leftovers, began, &mut phases.booted) {
            Err((exit, said)) => {
                say(&format!("slot {n}: {name} {exit}: {said}"));
                exit.to_string()
            }
            Ok(()) => {
                phases.installed = Some(since(began));
                say(&format!("slot {n}: {} flow(s) on {name}", slot.flows.len()));
                phases.maestro_started = Some(since(began));
                let exit = run_maestro(&udid, &slot.flows, payload, &out, n, leftovers);
                phases.maestro_ended = Some(since(began));
                say(&format!("slot {n}: maestro exit {exit}"));
                exit
            }
        },
    };
    SlotStatus { exit, report: out.join("report.xml").is_file(), ..phases }
}

/// Boots a simulator and installs the app on it. When it can't, the slot's
/// exit, `did not boot` or `install failed`, and what `simctl` said. When
/// it booted, in seconds since `began`, goes in `booted`.
fn start_simulator(udid: &str, app: &Path, leftovers: &Mutex<Leftovers>, began: Instant, booted: &mut Option<f64>) -> Result<(), (&'static str, String)> {
    {
        let mut left = locked(leftovers);
        if left.cleaned {
            return Err(("killed", "the share stopped first".to_string()));
        }
        left.simulators.push(udid.to_string());
    }
    // One that is booted already fails to boot. `bootstatus` says whether it is up.
    let _ = simctl(&["boot", udid]);
    simctl(&["bootstatus", udid]).map_err(|said| ("did not boot", said))?;
    *booted = Some(since(began));
    simctl(&[OsStr::new("install"), OsStr::new(udid), app.as_os_str()]).map_err(|said| ("install failed", said))
}

/// Runs `xcrun simctl`. The first line it wrote, when it failed.
fn simctl<S: AsRef<OsStr>>(args: &[S]) -> Result<(), String> {
    let out = Command::new("xcrun").arg("simctl").args(args).stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let said = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
    Err(said.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("no reason given").to_string())
}

/// Runs Maestro on one slot's flows from the payload, in a process group
/// of its own so all of it can be killed. Its exit code, or `killed`.
fn run_maestro(udid: &str, flows: &[String], payload: &Path, out: &Path, n: u32, leftovers: &Mutex<Leftovers>) -> String {
    let _ = fs::create_dir_all(out);
    let mut command = Command::new("maestro");
    command
        .args(["--device", udid, "test", "--format", "junit", "--output"])
        .arg(out.join("report.xml"))
        .arg("--debug-output")
        .arg(out.join("debug"))
        .args(flows)
        .current_dir(payload)
        .env("MAESTRO_CLI_NO_ANALYTICS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = {
        let mut left = locked(leftovers);
        if left.cleaned {
            return "killed".to_string();
        }
        match command.spawn() {
            Ok(child) => {
                left.groups.push(child.id());
                child
            }
            Err(e) => {
                say(&format!("slot {n}: maestro did not start: {e}"));
                return "did not start".to_string();
            }
        }
    };
    let pgid = child.id();
    let prefix = format!("[{n}] ");
    relay(child.stdout.take(), prefix.clone());
    relay(child.stderr.take(), prefix);
    let status = child.wait();
    // What it left running in its group goes too, now, before the group's
    // number could be given to another.
    let mut left = locked(leftovers);
    if let Some(at) = left.groups.iter().position(|&group| group == pgid) {
        kill_group(left.groups.remove(at));
    }
    status.ok().and_then(|status| status.code()).map_or("killed".to_string(), |code| code.to_string())
}

/// Writes each line of a child's output to stderr after `prefix`, as it comes.
fn relay<R: Read + Send + 'static>(from: Option<R>, prefix: String) {
    if let Some(from) = from {
        thread::spawn(move || {
            for line in BufReader::new(from).split(b'\n').map_while(std::result::Result::ok) {
                say(&format!("{prefix}{}", String::from_utf8_lossy(&line)));
            }
        });
    }
}

/// A progress line on stderr, which the other Mac puts in its log. A
/// stderr that is gone is no reason to stop.
fn say(line: &str) {
    let _ = writeln!(io::stderr(), "{line}");
}

/// How busy this Mac was during a share.
struct Load {
    busy_seconds: u32,
    min_idle: u32,
}

/// Samples the CPU, ten seconds at a time, until `stop` is set.
fn sample_cpu(load: Arc<Mutex<Load>>, stop: Arc<AtomicBool>) {
    thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let Some(idle) = capacity::cpu_idle(SAMPLE_SECONDS) else {
                thread::sleep(Duration::from_secs(SAMPLE_SECONDS.into()));
                continue;
            };
            let mut load = locked(&load);
            if idle < QUIET_IDLE {
                load.busy_seconds += SAMPLE_SECONDS;
            }
            load.min_idle = load.min_idle.min(idle);
        }
    });
}

/// Streams the results folder to stdout as a tar. False when stdout went
/// away: the other Mac is gone.
fn send_results(results: &Path) -> Result<bool> {
    let mut tar = Command::new("/usr/bin/tar").arg("-cf").arg("-").arg("-C").arg(results).arg(".").stdin(Stdio::null()).stdout(Stdio::piped()).spawn().context("starting tar")?;
    let mut packed = tar.stdout.take().context("tar gave no output")?;
    let mut out = io::stdout().lock();
    if io::copy(&mut packed, &mut out).and_then(|_| out.flush()).is_err() {
        // With nobody reading, it would wait forever.
        let _ = tar.kill();
        let _ = tar.wait();
        return Ok(false);
    }
    if !tar.wait().context("waiting for tar")?.success() {
        bail!("tar could not pack the results");
    }
    Ok(true)
}

/// What a share has started and must undo: Maestro's process groups, the
/// simulators it booted, and its folder.
#[derive(Default)]
struct Leftovers {
    groups: Vec<u32>,
    simulators: Vec<String>,
    folder: Option<PathBuf>,
    /// Set by `clean`. Nothing new starts after it.
    cleaned: bool,
}

impl Leftovers {
    fn clean(&mut self) {
        self.cleaned = true;
        for pgid in self.groups.drain(..) {
            kill_group(pgid);
        }
        for udid in self.simulators.drain(..) {
            let _ = simctl(&["shutdown", &udid]);
        }
        if let Some(folder) = self.folder.take() {
            // A Maestro just told to stop may still be writing in it.
            for _ in 0..3 {
                if fs::remove_dir_all(&folder).is_ok() || !folder.exists() {
                    break;
                }
                thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

/// Cleans up a share's leftovers when dropped.
struct Cleanup(Arc<Mutex<Leftovers>>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        locked(&self.0).clean();
    }
}

/// `kill -TERM` to every process in a group.
fn kill_group(pgid: u32) {
    let _ = Command::new("/bin/kill").args(["-TERM", "--", &format!("-{pgid}")]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

/// Watches for the other Mac to go. When the connection drops, sshd's
/// session ends and this process is left to launchd, pid 1. Then it cleans
/// up and exits 1, holding the leftovers so nothing new starts meanwhile.
fn watch_parent(leftovers: Arc<Mutex<Leftovers>>) {
    thread::spawn(move || loop {
        thread::sleep(WATCH_EVERY);
        if std::os::unix::process::parent_id() == 1 {
            let mut left = locked(&leftovers);
            if left.cleaned {
                return;
            }
            say("the connection dropped, so the share stops");
            left.clean();
            std::process::exit(1);
        }
    });
}

/// A mutex's value, even when a thread panicked holding it.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The first line with something on it.
fn first_line(text: &str) -> String {
    text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("").to_string()
}

/// `<home>/remote/`, made if it isn't there, and readable by this user alone.
fn remote_folder(home: &Path) -> Result<PathBuf> {
    let dir = home.join("remote");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).with_context(|| format!("creating {}", dir.display()))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).with_context(|| format!("making {} private", dir.display()))?;
    Ok(dir)
}

/// `factory remote key`: the line that lets this Mac in on a lent Mac,
/// forced to `serve`. The key is made the first time, with no passphrase,
/// since the service uses it unattended. Only its public half is read.
pub fn key(home: &Path) -> Result<String> {
    let dir = remote_folder(home)?;
    let key = dir.join(KEY);
    if !key.exists() {
        let name = first_line(&stdout("hostname", &["-s"]));
        if name.is_empty() {
            bail!("`hostname -s` gave no name for the key's comment");
        }
        // What ssh-keygen says is kept off this command's one line.
        let out = Command::new("ssh-keygen")
            .args(["-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .args(["-C", &format!("factory-{name}")])
            .stdin(Stdio::null())
            .output()
            .context("starting ssh-keygen")?;
        if !out.status.success() {
            bail!("ssh-keygen failed: {}", first_line(&String::from_utf8_lossy(&out.stderr)));
        }
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).with_context(|| format!("making {} private", key.display()))?;
    }
    let public = dir.join(format!("{KEY}.pub"));
    let text = fs::read_to_string(&public).with_context(|| format!("reading {}", public.display()))?;
    Ok(format!("{FORCED} {}", text.trim()))
}

/// `factory remote add`: shows a Mac's host key and trusts it once the
/// person says so, or at once when `trusted`. Then it asks the Mac for its
/// probe and lends it to this Mac's full runs from now on, replacing what
/// the config said of it before. False, with nothing written, when the key
/// isn't trusted. A Mac that doesn't answer the probe is added all the
/// same: one asleep during setup is normal.
pub fn add(home: &Path, host: RemoteHost, trusted: bool) -> Result<bool> {
    // Read first, so a config that can't be read stops it before anything is written.
    let mut config = Config::load(home)?;
    let line = host_key(&host.host)?;
    println!("{}'s host key: {}", host.host, fingerprint(&line)?);
    if !trusted && !confirmed("Trust this host key? [y/N] ")? {
        println!("not trusted, so nothing was written");
        return Ok(false);
    }
    trust(home, &line)?;
    match probe_host(home, &host) {
        Ok(probe) => print!("{}", probe_lines(&probe)),
        Err(why) => println!("the probe failed: {why}. `factory remote check {}` asks again", host.host),
    }
    let said = format!("{} as {}, at most {} simulator(s)", host.host, host.user, host.slots);
    let new = match config.remote_simulators.iter_mut().find(|known| known.host == host.host) {
        // Adding it again changes how it's reached, not whether it's paused.
        Some(known) => {
            *known = RemoteHost { paused: known.paused, ..host };
            false
        }
        None => {
            config.remote_simulators.push(host);
            true
        }
    };
    config.save(home)?;
    println!("{} {said}, in {}", if new { "added" } else { "updated" }, home.join("config.yaml").display());
    Ok(true)
}

/// A Mac's ed25519 host key as `ssh-keyscan` gives it: one known_hosts line.
fn host_key(host: &str) -> Result<String> {
    let out = Command::new("ssh-keyscan").args(["-t", "ed25519", host]).stdin(Stdio::null()).output().context("starting ssh-keyscan")?;
    let text = String::from_utf8_lossy(&out.stdout);
    if let Some(line) = text.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with('#')) {
        return Ok(line.to_string());
    }
    let said = first_line(&String::from_utf8_lossy(&out.stderr));
    let said = if said.is_empty() { String::new() } else { format!(" ({said})") };
    bail!("{host} gave no ed25519 host key{said}. Is it awake, with Remote Login on?")
}

/// The fingerprint of a known_hosts line, as `ssh-keygen` gives it.
fn fingerprint(line: &str) -> Result<String> {
    let mut child = Command::new("ssh-keygen").args(["-lf", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("starting ssh-keygen")?;
    // Dropped at the end of the block, which ends its input.
    if let Some(mut input) = child.stdin.take() {
        writeln!(input, "{line}").context("writing to ssh-keygen")?;
    }
    let out = child.wait_with_output().context("waiting for ssh-keygen")?;
    let print = last_line(&String::from_utf8_lossy(&out.stdout));
    if !out.status.success() || print.is_empty() {
        bail!("ssh-keygen could not read the host key: {}", first_line(&String::from_utf8_lossy(&out.stderr)));
    }
    Ok(print)
}

/// Asks on stdout and reads one line of answer from stdin. Only `y` or `yes` is yes.
fn confirmed(question: &str) -> Result<bool> {
    print!("{question}");
    io::stdout().flush()?;
    let mut answer = String::new();
    let stdin = io::stdin();
    stdin.lock().read_line(&mut answer)?;
    // A terminal shows the answer already. One from a pipe is shown here,
    // so what follows starts on a line of its own.
    if !stdin.is_terminal() {
        println!("{}", answer.trim());
    }
    Ok(matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

/// Adds a known_hosts line to the engine's own, unless it is there already.
fn trust(home: &Path, line: &str) -> Result<()> {
    let file = remote_folder(home)?.join(KNOWN_HOSTS);
    let known = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
    };
    if known.lines().any(|known| known.trim() == line) {
        return Ok(());
    }
    let start = if known.is_empty() || known.ends_with('\n') { "" } else { "\n" };
    let mut out = fs::OpenOptions::new().create(true).append(true).open(&file).with_context(|| format!("opening {}", file.display()))?;
    writeln!(out, "{start}{line}").with_context(|| format!("writing {}", file.display()))
}

/// A probe as `<field>: <value>` lines.
fn probe_lines(probe: &Probe) -> String {
    format!(
        "protocol: {}\nxcode: {}\nruntime: {}\nmaestro: {}\nsimulators: {}\nbusy: {}\ncpu_idle: {}\nmemory: {}\n",
        probe.protocol,
        or_unknown(&probe.xcode),
        or_unknown(&probe.runtime),
        or_unknown(&probe.maestro),
        probe.simulators,
        probe.busy,
        probe.cpu_idle,
        probe.memory
    )
}

/// `factory remote check <host>`, on the Mac that borrows: asks a Mac of
/// the config for its probe, and says whether a full run would lend it
/// now, measured against this Mac. It runs nothing there and takes no
/// lock. False when the probe failed.
pub fn check_host(home: &Path, name: &str) -> Result<bool> {
    let Some(host) = Config::load(home)?.remote_simulators.into_iter().find(|known| known.host == name) else {
        bail!("{name} is not in {}. `factory remote add` adds it", home.join("config.yaml").display());
    };
    // A run using it now holds it: asking would only disturb the share.
    if let Some(use_) = in_use(home, &host.host) {
        println!("in use by {} #{}", use_.repo, use_.number);
        return Ok(true);
    }
    let answer = check_now(home, &host);
    let Some(theirs) = &answer.probe else {
        println!("the probe failed: {}", answer.why.unwrap_or_default());
        return Ok(false);
    };
    print!("{}", probe_lines(theirs));
    match &answer.why {
        None => match theirs.simulators.min(host.slots) {
            1 => println!("lendable: 1 simulator"),
            slots => println!("lendable: {slots} simulators"),
        },
        Some(why) => println!("not lendable: {why}"),
    }
    Ok(true)
}

/// What a lent Mac last answered, kept so the Schedule screen can show it
/// without asking the Mac on every refresh.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LastAnswer {
    pub at: u64,
    pub lendable: bool,
    pub why: Option<String>,
    pub probe: Option<Probe>,
}

/// The run using a lent Mac, while it does.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct InUse {
    pub repo: String,
    pub number: u64,
    pub since: u64,
    pub pid: u32,
    /// When that process started, so a pid used again by another process
    /// isn't taken for the run.
    #[serde(default)]
    pub started: Option<String>,
}

fn record_file(home: &Path, host: &str, suffix: &str) -> PathBuf {
    home.join("remote").join(format!("{host}{suffix}"))
}

/// Writes a file whole, through a temporary file and a rename, so a reader
/// never sees half of it.
fn write_whole(file: &Path, text: &str) -> Result<()> {
    let dir = file.parent().expect("a record file is in a folder");
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let partial = file.with_extension(format!("{}.partial", std::process::id()));
    std::fs::write(&partial, text).with_context(|| format!("writing {}", partial.display()))?;
    std::fs::rename(&partial, file).with_context(|| format!("renaming {}", partial.display()))
}

pub fn record_answer(home: &Path, host: &str, answer: &LastAnswer) -> Result<()> {
    write_whole(&record_file(home, host, ".json"), &serde_json::to_string_pretty(answer)?)
}

pub fn last_answer(home: &Path, host: &str) -> Option<LastAnswer> {
    std::fs::read_to_string(record_file(home, host, ".json")).ok().and_then(|text| serde_json::from_str(&text).ok())
}

/// While this lives, the run that made it is using the lent Mac.
pub struct InUseMark {
    file: PathBuf,
}

impl Drop for InUseMark {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

pub fn mark_in_use(home: &Path, host: &str, repo: &str, number: u64) -> Result<InUseMark> {
    let file = record_file(home, host, ".use.json");
    let pid = std::process::id();
    let use_ = InUse { repo: repo.to_string(), number, since: super::util::now_secs(), pid, started: super::util::started(pid) };
    write_whole(&file, &serde_json::to_string_pretty(&use_)?)?;
    Ok(InUseMark { file })
}

/// The run using the Mac, if one is. A file whose process is gone, as when
/// a run crashed or was stopped, means nobody, and so does one whose pid
/// another process has taken since.
pub fn in_use(home: &Path, host: &str) -> Option<InUse> {
    let use_: InUse = serde_json::from_str(&std::fs::read_to_string(record_file(home, host, ".use.json")).ok()?).ok()?;
    let same = match &use_.started {
        Some(started) => super::util::started(use_.pid).as_deref() == Some(started.as_str()),
        None => super::util::alive(use_.pid),
    };
    same.then_some(use_)
}

/// Sets or clears a lent Mac's pause in config.yaml. False, writing
/// nothing, for a Mac that isn't there.
pub fn set_paused(home: &Path, host: &str, paused: bool) -> Result<bool> {
    let mut config = Config::load(home)?;
    let Some(entry) = config.remote_simulators.iter_mut().find(|known| known.host == host) else {
        return Ok(false);
    };
    entry.paused = paused;
    config.save(home)?;
    Ok(true)
}

/// Sets or clears this Mac's own pause in config.yaml: while set, iPhone
/// full runs give every flow to a lent Mac while one is lent.
pub fn set_here_paused(home: &Path, paused: bool) -> Result<()> {
    let mut config = Config::load(home)?;
    config.here_paused = paused;
    config.save(home)
}

/// Asks a lent Mac for its probe now, compares it with this Mac's, and
/// records the answer.
pub fn check_now(home: &Path, host: &RemoteHost) -> LastAnswer {
    // This Mac's own probe takes seconds too, so it runs alongside theirs.
    // With no run here, its iOS is its pool's, which its full runs are given.
    let (ours, theirs) = thread::scope(|scope| {
        let ours = scope.spawn(|| local_probe(home, None));
        let theirs = probe_host(home, host);
        (ours.join(), theirs)
    });
    let (decision, probe) = match (theirs, ours) {
        (Ok(theirs), Ok(ours)) => (lendable(&theirs, &ours, host.slots).map(|_| ()), Some(theirs)),
        (Ok(theirs), Err(_)) => (Err("this Mac's probe panicked".to_string()), Some(theirs)),
        (Err(why), _) => (Err(why), None),
    };
    let answer = LastAnswer { at: super::util::now_secs(), lendable: decision.is_ok(), why: decision.err(), probe };
    if let Err(e) = record_answer(home, &host.host, &answer) {
        eprintln!("the answer was not kept: {e:#}");
    }
    answer
}

/// `factory remote check`, on the Mac that lends, as the user the other
/// Mac's key logs in as. It prints the probe `serve` would answer, then
/// checks that this user can read no other user's home, and can't write
/// this program or the key file. False when a check fails.
pub fn check_here(home: &Path) -> Result<bool> {
    // The tools as `serve` finds them. Set before anything runs a program,
    // and before any thread starts.
    std::env::set_var("PATH", with_homebrew(&std::env::var_os("PATH").unwrap_or_default().to_string_lossy()));
    print!("{}", probe_lines(&local_probe(home, None)));
    let user = user_name()?;
    let binary = std::env::current_exe().context("finding this program's file")?;
    let checks = [other_homes(&users_folder(), &user), not_writable("the binary", &binary), not_writable("the key file", &key_file(&user))];
    for (passed, said) in &checks {
        println!("{}: {said}", if *passed { "pass" } else { "FAIL" });
    }
    Ok(checks.iter().all(|(passed, _)| *passed))
}

/// This user's name: `USER`, or what `id -un` says when that isn't set.
fn user_name() -> Result<String> {
    let name = std::env::var("USER").ok().filter(|name| !name.is_empty()).unwrap_or_else(|| first_line(&stdout("id", &["-un"])));
    if name.is_empty() {
        bail!("neither USER nor `id -un` names this user");
    }
    Ok(name)
}

/// Where the users' homes are. A debug build takes `FACTORY_TEST_USERS_DIR`
/// instead when that is set, so a test can make some. Not in release builds.
fn users_folder() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("FACTORY_TEST_USERS_DIR").filter(|value| !value.is_empty()) {
        return PathBuf::from(dir);
    }
    PathBuf::from("/Users")
}

/// The key file sshd reads for `user`, as `AuthorizedKeysFile` names it. A
/// debug build takes `FACTORY_TEST_KEY_FILE` instead when that is set. Not
/// in release builds.
fn key_file(user: &str) -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(file) = std::env::var_os("FACTORY_TEST_KEY_FILE").filter(|value| !value.is_empty()) {
        return PathBuf::from(file);
    }
    Path::new("/etc/ssh/authorized_keys").join(user)
}

/// Whether this user can read no home in `users` but its own and
/// `Shared`: listing each fails. With what was found, in words.
fn other_homes(users: &Path, user: &str) -> (bool, String) {
    let entries = match fs::read_dir(users) {
        Ok(entries) => entries,
        Err(e) => return (false, format!("{} can't be listed: {e}", users.display())),
    };
    let mut readable: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "Shared" && name != user && fs::read_dir(users.join(name)).is_ok())
        .collect();
    readable.sort();
    if readable.is_empty() {
        (true, format!("no other home in {} is readable", users.display()))
    } else {
        (false, format!("these homes in {} are readable: {}", users.display(), readable.join(", ")))
    }
}

/// Whether this user can't write a file, as the system answers it, ACLs
/// included. A missing file fails the check. With what was found, in words.
///
/// It asks with `access`, without opening the file: on macOS, a program
/// file opened for writing can be killed the next time it starts, which
/// would break the forced command on a Mac set up wrong.
fn not_writable(what: &str, path: &Path) -> (bool, String) {
    extern "C" {
        fn access(path: *const std::ffi::c_char, mode: std::ffi::c_int) -> std::ffi::c_int;
    }
    const W_OK: std::ffi::c_int = 2;
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else {
        return (false, format!("{what} {} can't be checked", path.display()));
    };
    // SAFETY: `name` is a valid C string that outlives the call, and `access` keeps no pointer to it.
    if unsafe { access(name.as_ptr(), W_OK) } == 0 {
        return (false, format!("{what} {} is writable", path.display()));
    }
    match io::Error::last_os_error().kind() {
        io::ErrorKind::NotFound => (false, format!("{what} {} is missing", path.display())),
        _ => (true, format!("{what} {} is not writable", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("factory-remote-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_last_answer_round_trips() {
        let home = scratch_home("answer");
        assert_eq!(last_answer(&home, "m"), None);
        let answer = LastAnswer { at: 5, lendable: false, why: Some("not quiet: CPU 41% idle".into()), probe: None };
        record_answer(&home, "m", &answer).unwrap();
        assert_eq!(last_answer(&home, "m"), Some(answer));
    }

    #[test]
    fn in_use_counts_only_while_its_pid_lives() {
        let home = scratch_home("use");
        let mark = mark_in_use(&home, "m", "o/r", 7).unwrap();
        let found = in_use(&home, "m").expect("in use while the mark lives");
        assert_eq!((found.repo.as_str(), found.number, found.pid), ("o/r", 7, std::process::id()));
        drop(mark);
        assert!(in_use(&home, "m").is_none());
        assert!(!home.join("remote/m.use.json").exists());

        // A pid used again by another process isn't the run that wrote it.
        let reused = InUse { repo: "o/r".into(), number: 9, since: 1, pid: std::process::id(), started: Some("Mon Jan  1 00:00:00 1990".into()) };
        std::fs::create_dir_all(home.join("remote")).unwrap();
        std::fs::write(home.join("remote/m.use.json"), serde_json::to_string(&reused).unwrap()).unwrap();
        assert!(in_use(&home, "m").is_none());

        // A run that crashed leaves its file, with a pid that is gone.
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        child.wait().unwrap();
        let dead = InUse { repo: "o/r".into(), number: 8, since: 1, pid: child.id(), started: None };
        std::fs::create_dir_all(home.join("remote")).unwrap();
        std::fs::write(home.join("remote/m.use.json"), serde_json::to_string(&dead).unwrap()).unwrap();
        assert!(in_use(&home, "m").is_none());
    }

    #[test]
    fn pause_and_resume_change_the_config() {
        let home = scratch_home("pause");
        std::fs::write(home.join("config.yaml"), "remote_simulators: [{ host: m, user: r, slots: 3 }]\n").unwrap();
        assert!(set_paused(&home, "m", true).unwrap());
        assert!(Config::load(&home).unwrap().remote_simulators[0].paused);
        assert!(set_paused(&home, "m", false).unwrap());
        assert!(!std::fs::read_to_string(home.join("config.yaml")).unwrap().contains("paused"));
        let before = std::fs::read_to_string(home.join("config.yaml")).unwrap();
        assert!(!set_paused(&home, "nope", true).unwrap());
        assert_eq!(std::fs::read_to_string(home.join("config.yaml")).unwrap(), before);
    }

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
        // A tool that couldn't be read matches nothing, not even another unread one.
        assert_eq!(why(theirs(&|p| p.maestro = String::new())), Err("Maestro unknown there, 2.12.1 here".into()));
        let unread = theirs(&|p| p.xcode = String::new());
        assert_eq!(lendable(&quiet(), &unread, 3), Err("Xcode 27B52 there, unknown here".into()));
        assert_eq!(lendable(&unread, &unread, 3), Err("Xcode unknown there, unknown here".into()));
        // Nor does a pool on more than one iOS, not even another such pool.
        let mixed = theirs(&|p| p.runtime = "mixed".into());
        assert_eq!(why(mixed.clone()), Err("iOS mixed there, 27.2 here".into()));
        assert_eq!(lendable(&quiet(), &mixed, 3), Err("iOS 27.2 there, mixed here".into()));
        assert_eq!(lendable(&mixed, &mixed, 3), Err("iOS mixed there, mixed here".into()));
    }

    #[test]
    fn the_ios_is_that_of_the_simulators_that_run_the_flows() {
        // The pool is on iOS 27.2, two runtimes of it, with a newer iOS beside it.
        let json = r#"{"devices":{
            "com.apple.CoreSimulator.SimRuntime.iOS-27-2":[{"name":"factory-sim-1","udid":"S1"},{"name":"factory-sim-x","udid":"X"},{"name":"iPhone 17","udid":"P"}],
            "com.apple.CoreSimulator.SimRuntime.iOS-27-2-iPhone19-4":[{"name":"factory-sim-2","udid":"S2"}],
            "com.apple.CoreSimulator.SimRuntime.iOS-27-3":[{"name":"iPhone 18","udid":"N"},{"name":"my factory-sim-3","udid":"M"}],
            "com.apple.CoreSimulator.SimRuntime.watchOS-12-0":[{"name":"factory-sim-4","udid":"W"}]}}"#;
        assert_eq!(pool_runtime(json), "27.2");
        // One pool simulator on another iOS makes the pool mixed.
        assert_eq!(pool_runtime(&json.replace(r#""iPhone 18""#, r#""factory-sim-3""#)), "mixed");
        // No pool simulator, or no list, reads as nothing.
        assert_eq!(pool_runtime(r#"{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-27-3":[{"name":"iPhone 18","udid":"N"}]}}"#), "");
        assert_eq!(pool_runtime("not json"), "");

        // The simulators a run was given, by UDID.
        let given = |udids: &[&str]| devices_runtime(json, &udids.iter().map(|udid| udid.to_string()).collect::<Vec<_>>());
        assert_eq!(given(&["S1", "P"]), "27.2");
        assert_eq!(given(&["S1", "S2"]), "27.2");
        assert_eq!(given(&["N"]), "27.3");
        assert_eq!(given(&["S1", "N"]), "mixed");
        // One that isn't listed on an iOS runtime leaves it unread.
        assert_eq!(given(&["S1", "GONE"]), "");
        assert_eq!(given(&["W"]), "");
        assert_eq!(devices_runtime("not json", &["S1".to_string()]), "");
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
        // Looking let the lock go, so it can be taken now. Another test may
        // be starting a child process at this instant, and for a moment that
        // child holds a copy of the lock's file. Allow for it, here and below.
        let held = (0..50)
            .find_map(|_| {
                let held = lock::try_acquire(&home, SHARE_LOCK).unwrap();
                if held.is_none() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                held
            })
            .expect("the lock is free after a look");
        assert!(share_running(&home));
        drop(held);
        let let_go = (0..50).any(|_| {
            let free = !share_running(&home);
            if !free {
                std::thread::sleep(Duration::from_millis(20));
            }
            free
        });
        assert!(let_go);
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
        let status = Status { slots: vec![SlotStatus { slot: 1, exit: "0".into(), report: true, ..SlotStatus::default() }], busy_seconds: 20, min_idle: 41, ..Status::default() };
        let text = serde_json::to_string(&status).unwrap();
        assert_eq!(text, r#"{"slots":[{"slot":1,"exit":"0","report":true}],"busy_seconds":20,"min_idle":41}"#);
        assert_eq!(serde_json::from_str::<Status>(&text).unwrap(), status);
    }

    #[test]
    fn the_timing_line_has_each_part_it_can_compute() {
        let slot = |slot, started: f64, ended| SlotStatus { slot, exit: "0".into(), report: true, booted: Some(started - 4.0), installed: Some(started - 1.0), maestro_started: Some(started), maestro_ended: Some(ended) };
        let status = Status { slots: vec![slot(1, 20.0, 450.0), slot(2, 26.0, 466.0)], busy_seconds: 0, min_idle: 80, unpacked: Some(2.0), results_started: Some(470.0) };
        let clock = ShareClock { payload_sent: Some(9.0), results_first_byte: Some(478.0), results_bytes: 2_100_000, results_unpacked: Some(481.0), ssh_exited: 482.0 };
        assert_eq!(
            timing_line("full", "m", 482.0, &clock, Some(&status), Some(444.0)),
            "full: m's share took 482 s: payload 9 s, boot and install 24 s, flows 446 s, results back 12 s (2.1 MB over 3 s), cleanup 1 s, lowest CPU idle 80%, ended 38 s after this Mac's own"
        );
        assert_eq!(timing_line("full", "m", 482.0, &clock, None, None), "full: m's share took 482 s: payload 9 s");
        // A lent Mac on an older factory sends no phase times, so the line has the Studio's parts and its load.
        let older: Status = serde_json::from_str(r#"{"slots":[{"slot":1,"exit":"0","report":true}],"busy_seconds":20,"min_idle":41}"#).unwrap();
        assert_eq!(timing_line("full", "m", 482.0, &clock, Some(&older), None), "full: m's share took 482 s: payload 9 s, cleanup 1 s, lowest CPU idle 41%");
        let lost = ShareClock { ssh_exited: 3.0, ..ShareClock::default() };
        assert_eq!(timing_line("full", "m", 3.4, &lost, None, None), "full: m's share took 3 s");
        assert_eq!(timing_line("full", "m", 3.4, &lost, None, Some(60.0)), "full: m's share took 3 s: ended 57 s before this Mac's own");
    }

    #[test]
    fn results_are_passed_on_and_counted() {
        let mut out = Vec::new();
        let (first, bytes) = pass_on(&b"results"[..], &mut out, Instant::now());
        assert_eq!((out.as_slice(), bytes), (&b"results"[..], 7));
        assert!(first.is_some_and(|at| at >= 0.0));
        assert_eq!(pass_on(&b""[..], Vec::new(), Instant::now()), (None, 0));
    }

    #[test]
    fn a_size_is_in_kilobytes_or_megabytes() {
        assert_eq!(size(10_240), "10 KB");
        assert_eq!(size(2_100_000), "2.1 MB");
        assert_eq!(size(0), "0 KB");
    }

    #[test]
    fn a_manifest_is_checked_as_a_probe_is_but_for_ios() {
        let mut manifest = Manifest { protocol: PROTOCOL, xcode: "27B52".into(), runtime: "27.2".into(), maestro: "2.12.1".into(), app: "T.app".into(), slots: vec![] };
        assert_eq!(manifest.differs(&quiet()), None);
        // Its iOS is matched by each slot's simulator, not by the pool's.
        manifest.runtime = "27.3".into();
        assert_eq!(manifest.differs(&quiet()), None);
        manifest.maestro = "2.13.0".into();
        assert_eq!(manifest.differs(&quiet()).as_deref(), Some("Maestro 2.13.0 there, 2.12.1 here"));
        manifest.protocol = 99;
        assert_eq!(manifest.differs(&quiet()).as_deref(), Some("protocol 99 there, 1 here"));
    }

    #[test]
    fn homebrew_goes_ahead_of_the_system_folders() {
        assert_eq!(with_homebrew("/usr/bin:/bin:/usr/sbin:/sbin"), "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin");
        // A folder put ahead of the system's on purpose, as a test's stubs are, stays ahead.
        assert_eq!(with_homebrew("/stubs:/usr/bin:/bin"), "/stubs:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin");
        assert_eq!(with_homebrew(""), "/opt/homebrew/bin:/usr/local/bin");
        // An empty entry would mean the working folder, so it goes.
        assert_eq!(with_homebrew("::/usr/bin"), "/opt/homebrew/bin:/usr/local/bin:/usr/bin");
    }

    #[test]
    fn a_slot_runs_on_its_simulator_of_the_shares_ios() {
        let json = r#"{"devices":{
            "com.apple.CoreSimulator.SimRuntime.iOS-26-5":[{"name":"factory-sim-1","udid":"OLD-1"},{"name":"factory-sim-2","udid":"OLD-2"}],
            "com.apple.CoreSimulator.SimRuntime.iOS-27-2":[{"name":"factory-sim-1","udid":"NEW-1"},{"name":"factory-sim-10","udid":"NEW-10"},{"name":"iPhone 17","udid":"PHONE"}],
            "com.apple.CoreSimulator.SimRuntime.watchOS-12-0":[{"name":"factory-sim-3","udid":"WATCH-3"}]}}"#;
        assert_eq!(pool_device(json, 1, "27.2").as_deref(), Some("NEW-1"));
        assert_eq!(pool_device(json, 1, "26.5").as_deref(), Some("OLD-1"));
        assert_eq!(pool_device(json, 10, "27.2").as_deref(), Some("NEW-10"));
        // Only on another iOS, it has none.
        assert_eq!(pool_device(json, 2, "27.2"), None);
        assert_eq!(pool_device(json, 2, "26.5").as_deref(), Some("OLD-2"));
        // Not on an iOS runtime, or not there at all.
        assert_eq!(pool_device(json, 3, "12.0"), None);
        assert_eq!(pool_device(json, 4, "27.2"), None);
        // A share made for no one iOS runs nowhere.
        assert_eq!(pool_device(json, 1, "mixed"), None);
        assert_eq!(pool_device(json, 1, ""), None);
        assert_eq!(pool_device("not json", 1, "27.2"), None);
    }

    #[test]
    fn the_manifest_names_only_paths_in_the_payload() {
        for path in ["T.app", "build/verify/T.app", ".maestro/a.yaml", "./a.yaml", ".maestro/-a.yaml"] {
            assert!(in_payload(path), "{path}");
        }
        // Maestro reads options from a file named after `@`, too.
        for path in ["", "/etc/hosts", "../a.yaml", ".maestro/../../a.yaml", "--output", "-a.yaml", "@opts", "@.maestro/a.yaml"] {
            assert!(!in_payload(path), "{path}");
        }
    }
}
