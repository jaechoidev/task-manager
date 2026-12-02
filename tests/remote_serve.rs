//! `factory remote serve`: the forced command of the Studio's key on a lent
//! Mac. Every tool it calls is a stub, first on a `PATH` like the forced
//! command's, and its temporary folders go to a `TMPDIR` of the test's own.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// Lists the devices in the file `STUB_DEVICES`. Logs every call.
const XCRUN: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_LOG/xcrun"
if [ "$*" = "simctl list devices available -j" ]; then
  cat "$STUB_DEVICES"
fi
exit 0
"#;

/// The devices unless a test says otherwise: `factory-sim-1` to `-3` on
/// iOS 27.2, with a newer iOS 27.3 installed that the pool isn't on.
const DEVICES: &str = r#"{"devices":{
  "com.apple.CoreSimulator.SimRuntime.iOS-27-2":[
    {"name":"factory-sim-1","udid":"UDID-1","state":"Shutdown","isAvailable":true},
    {"name":"factory-sim-2","udid":"UDID-2","state":"Shutdown","isAvailable":true},
    {"name":"factory-sim-3","udid":"UDID-3","state":"Shutdown","isAvailable":true},
    {"name":"iPhone 17","udid":"PHONE","state":"Shutdown","isAvailable":true}],
  "com.apple.CoreSimulator.SimRuntime.iOS-27-3":[{"name":"iPhone 18","udid":"NEWER","state":"Shutdown","isAvailable":true}]}}"#;

/// `factory-sim-1` only on iOS 26.5, and `-2` and `-3` on 27.2.
const ONE_OLDER: &str = r#"{"devices":{
  "com.apple.CoreSimulator.SimRuntime.iOS-26-5":[{"name":"factory-sim-1","udid":"OLD-1","state":"Shutdown","isAvailable":true}],
  "com.apple.CoreSimulator.SimRuntime.iOS-27-2":[
    {"name":"factory-sim-2","udid":"UDID-2","state":"Shutdown","isAvailable":true},
    {"name":"factory-sim-3","udid":"UDID-3","state":"Shutdown","isAvailable":true}]}}"#;

/// Says its version, or writes a JUnit report for the flows it's given,
/// which must be there in its working folder. Its pid and its parent's go
/// to `maestro-pids` when it starts. `STUB_SLEEP` makes it wait first.
const MAESTRO: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo 2.12.1
  exit 0
fi
echo "$$ $PPID" >> "$STUB_LOG/maestro-pids"
printf '%s\n' "$*" >> "$STUB_LOG/maestro"
device=""; out=""; debug=""; flows=""
while [ $# -gt 0 ]; do
  case "$1" in
    --device) device="$2"; shift 2 ;;
    --output) out="$2"; shift 2 ;;
    --debug-output) debug="$2"; shift 2 ;;
    --format) shift 2 ;;
    test) shift ;;
    *) flows="$flows $1"; shift ;;
  esac
done
if [ -n "${STUB_SLEEP:-}" ]; then
  sleep "$STUB_SLEEP"
fi
for f in $flows; do
  [ -f "$f" ] || { echo "no flow $f in $(pwd)" >&2; exit 1; }
done
mkdir -p "$debug"
echo "ran on $device" > "$debug/maestro.log"
{
  echo "<?xml version='1.0' encoding='UTF-8'?>"
  echo '<testsuites><testsuite name="Test Suite">'
  for f in $flows; do
    stem=$(basename "$f" .yaml)
    echo "<testcase id=\"$stem\" name=\"$stem\" file=\"$f\" time=\"1.0\" status=\"SUCCESS\"/>"
  done
  echo '</testsuite></testsuites>'
} > "$out"
echo "ran$flows on $device"
"#;

const XCODEBUILD: &str = "#!/bin/sh\necho 'Xcode 27.2'\necho 'Build version 27B52'\n";

/// Two samples, a second apart, like `top -l 2` but quicker.
const TOP: &str = "#!/bin/sh\necho 'CPU usage: 10.0% user, 8.0% sys, 82.0% idle'\nsleep 1\necho 'CPU usage: 10.0% user, 8.0% sys, 82.0% idle'\n";

/// Memory pressure level 1, normal.
const SYSCTL: &str = "#!/bin/sh\necho 1\n";

/// The probe's answer from the stubs above.
const PROBE: &str = r#"{"protocol":1,"xcode":"27B52","runtime":"27.2","maestro":"2.12.1","simulators":3,"busy":false,"cpu_idle":82,"memory":"normal"}"#;

/// `remote::Probe`, which the binary doesn't export.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Probe {
    protocol: u32,
    xcode: String,
    runtime: String,
    maestro: String,
    simulators: u32,
    busy: bool,
    cpu_idle: u32,
    memory: String,
}

#[derive(Deserialize, Debug, PartialEq)]
struct SlotStatus {
    slot: u32,
    exit: String,
    report: bool,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct Status {
    slots: Vec<SlotStatus>,
    busy_seconds: u32,
    min_idle: u32,
}

/// A manifest for slots 1 and 2: `a` and `c` on the first, `b` on the second.
fn manifest(protocol: u32, xcode: &str) -> String {
    format!(
        r#"{{"protocol":{protocol},"xcode":"{xcode}","runtime":"27.2","maestro":"2.12.1","app":"T.app","slots":[{{"slot":1,"flows":[".maestro/a.yaml",".maestro/c.yaml"]}},{{"slot":2,"flows":[".maestro/b.yaml"]}}]}}"#
    )
}

struct Bench {
    dir: PathBuf,
}

impl Bench {
    /// Stub tools, the devices in `DEVICES`, an empty home, a log folder
    /// and a temporary folder.
    fn new(name: &str) -> Bench {
        let dir = std::env::temp_dir().join(format!("factory-remote-serve-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["bin", "log", "home", "tmp"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for (tool, script) in [("xcrun", XCRUN), ("maestro", MAESTRO), ("xcodebuild", XCODEBUILD), ("top", TOP), ("sysctl", SYSCTL)] {
            let file = dir.join("bin").join(tool);
            fs::write(&file, script).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let bench = Bench { dir };
        bench.devices(DEVICES);
        bench
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }

    /// What `simctl` lists from now on.
    fn devices(&self, json: &str) {
        fs::write(self.path("devices.json"), json).unwrap();
    }

    /// A payload tar: the manifest, `T.app` and the flows `a` to `c`.
    fn payload(&self, manifest: &str) -> PathBuf {
        let root = self.path("payload");
        fs::create_dir_all(root.join("T.app")).unwrap();
        fs::create_dir_all(root.join(".maestro")).unwrap();
        fs::write(root.join("manifest.json"), manifest).unwrap();
        fs::write(root.join("T.app/Info.plist"), "<plist/>").unwrap();
        for flow in ["a", "b", "c"] {
            fs::write(root.join(format!(".maestro/{flow}.yaml")), "appId: t\n---\n- launchApp\n").unwrap();
        }
        let tar = self.path("payload.tar");
        let status = Command::new("/usr/bin/tar").arg("-cf").arg(&tar).arg("-C").arg(&root).arg(".").status().unwrap();
        assert!(status.success());
        tar
    }

    /// The environment sshd would give `factory remote serve` for
    /// `ssh_command`, with the forced command's `PATH` behind the stubs.
    fn environment(&self, command: &mut Command, ssh_command: &str) {
        command
            .env("PATH", format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.path("bin").display()))
            .env("FACTORY_HOME", self.path("home"))
            .env("TMPDIR", self.path("tmp"))
            .env("STUB_LOG", self.path("log"))
            .env("STUB_DEVICES", self.path("devices.json"))
            .env("SSH_ORIGINAL_COMMAND", ssh_command)
            .env_remove("STUB_SLEEP");
    }

    fn serve(&self, ssh_command: &str, stdin: Option<&Path>) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_factory"));
        command.args(["remote", "serve"]);
        self.environment(&mut command, ssh_command);
        command.stdin(match stdin {
            Some(file) => Stdio::from(fs::File::open(file).unwrap()),
            None => Stdio::null(),
        });
        command.output().unwrap()
    }

    /// Unpacks a result tar into a fresh folder `name`.
    fn unpack(&self, tar: &[u8], name: &str) -> PathBuf {
        let into = self.path(name);
        fs::create_dir_all(&into).unwrap();
        let mut untar = Command::new("/usr/bin/tar").arg("-xf").arg("-").arg("-C").arg(&into).stdin(Stdio::piped()).spawn().unwrap();
        std::io::Write::write_all(untar.stdin.as_mut().unwrap(), tar).unwrap();
        drop(untar.stdin.take());
        assert!(untar.wait().unwrap().success());
        into
    }

    fn log(&self, name: &str) -> String {
        fs::read_to_string(self.path(&format!("log/{name}"))).unwrap_or_default()
    }

    /// The share folders in the temporary folder.
    fn share_folders(&self) -> Vec<String> {
        fs::read_dir(self.path("tmp")).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).filter(|name| name.starts_with("factory-share-")).collect()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn running(pid: &str) -> bool {
    Command::new("/bin/kill").args(["-0", pid]).stderr(Stdio::null()).status().unwrap().success()
}

/// Waits up to `limit` for `done`, checking every 100 ms.
fn within(limit: Duration, done: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < limit {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    done()
}

#[test]
fn probe_prints_one_json_line() {
    let bench = Bench::new("probe");
    let output = bench.serve("probe", None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "{stdout}");
    let probe: Probe = serde_json::from_str(lines[0]).unwrap();
    assert_eq!((probe.xcode.as_str(), probe.simulators, probe.busy), ("27B52", 3, false));
    // Its iOS is the one its pool is on, not the newest installed.
    assert_eq!(lines[0], PROBE);

    // A pool on two iOS versions answers `mixed`.
    bench.devices(ONE_OLDER);
    let output = bench.serve("probe", None);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let probe: Probe = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!((probe.runtime.as_str(), probe.simulators), ("mixed", 3));
}

#[test]
fn anything_else_is_refused() {
    let bench = Bench::new("refused");
    let output = bench.serve("sh -c id", None);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr(&output), "refused: sh -c id\n");
    assert!(output.stdout.is_empty());
    assert!(bench.log("xcrun").is_empty() && bench.log("maestro").is_empty());
}

#[test]
fn run_records_each_phase() {
    let bench = Bench::new("phases");
    let payload = bench.payload(&manifest(1, "27B52"));
    let output = bench.serve("run", Some(&payload));
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));

    let results = bench.unpack(&output.stdout, "results");
    let status: serde_json::Value = serde_json::from_str(&fs::read_to_string(results.join("status.json")).unwrap()).unwrap();
    let at = |value: &serde_json::Value, key: &str| value[key].as_f64().unwrap_or_else(|| panic!("no {key} in {status}"));
    let (unpacked, results_started) = (at(&status, "unpacked"), at(&status, "results_started"));
    let slots = status["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 2, "{status}");
    for slot in slots {
        let phases = [unpacked, at(slot, "booted"), at(slot, "installed"), at(slot, "maestro_started"), at(slot, "maestro_ended"), results_started];
        assert!(phases.windows(2).all(|pair| pair[0] <= pair[1]), "{status}");
    }
}

#[test]
fn run_returns_each_slots_report() {
    let bench = Bench::new("run");
    let payload = bench.payload(&manifest(1, "27B52"));
    let output = bench.serve("run", Some(&payload));
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));

    let results = bench.unpack(&output.stdout, "results");
    let status: Status = serde_json::from_str(&fs::read_to_string(results.join("status.json")).unwrap()).unwrap();
    assert_eq!(status.slots, vec![SlotStatus { slot: 1, exit: "0".into(), report: true }, SlotStatus { slot: 2, exit: "0".into(), report: true }]);
    assert_eq!((status.busy_seconds, status.min_idle), (0, 82));
    let one = fs::read_to_string(results.join("slot-1/report.xml")).unwrap();
    let two = fs::read_to_string(results.join("slot-2/report.xml")).unwrap();
    assert!(one.contains("file=\".maestro/a.yaml\"") && one.contains("file=\".maestro/c.yaml\""), "{one}");
    assert!(two.contains("file=\".maestro/b.yaml\"") && !two.contains("a.yaml"), "{two}");
    assert!(results.join("slot-1/debug/maestro.log").is_file());
    // Only the results come back, not the payload.
    assert!(!results.join("T.app").exists() && !results.join("manifest.json").exists());

    // Each slot ran on its simulator of the share's iOS.
    let maestro = bench.log("maestro");
    assert!(maestro.lines().any(|call| call.starts_with("--device UDID-1 test ") && call.ends_with(" .maestro/a.yaml .maestro/c.yaml")), "{maestro}");
    assert!(maestro.lines().any(|call| call.starts_with("--device UDID-2 test ") && call.ends_with(" .maestro/b.yaml")), "{maestro}");
    let xcrun = bench.log("xcrun");
    for udid in ["UDID-1", "UDID-2"] {
        assert!(xcrun.lines().any(|call| call.starts_with(&format!("simctl install {udid} ")) && call.ends_with("/T.app")), "{xcrun}");
        assert!(xcrun.lines().any(|call| call == format!("simctl shutdown {udid}")), "{xcrun}");
    }
    assert!(!xcrun.contains("UDID-3") && !xcrun.contains("NEWER"), "{xcrun}");
    assert!(bench.share_folders().is_empty(), "{:?}", bench.share_folders());

    // A slot with no simulator of its own gets no report. The others still run.
    let payload = bench.payload(&manifest(1, "27B52").replace(r#""slot":1"#, r#""slot":4"#));
    let output = bench.serve("run", Some(&payload));
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let results = bench.unpack(&output.stdout, "results-4");
    let status: Status = serde_json::from_str(&fs::read_to_string(results.join("status.json")).unwrap()).unwrap();
    assert_eq!(status.slots, vec![SlotStatus { slot: 4, exit: "no simulator".into(), report: false }, SlotStatus { slot: 2, exit: "0".into(), report: true }]);
    assert!(stderr(&output).contains("slot 4: there is no factory-sim-4"), "{}", stderr(&output));
    assert!(bench.share_folders().is_empty(), "{:?}", bench.share_folders());
}

#[test]
fn a_slot_whose_simulator_is_on_another_ios_has_none() {
    let bench = Bench::new("older");
    // The share is for iOS 27.2, and factory-sim-1 is only on 26.5 here.
    bench.devices(ONE_OLDER);
    let payload = bench.payload(&manifest(1, "27B52"));
    let output = bench.serve("run", Some(&payload));
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let results = bench.unpack(&output.stdout, "results");
    let status: Status = serde_json::from_str(&fs::read_to_string(results.join("status.json")).unwrap()).unwrap();
    assert_eq!(status.slots, vec![SlotStatus { slot: 1, exit: "no simulator".into(), report: false }, SlotStatus { slot: 2, exit: "0".into(), report: true }]);
    assert!(stderr(&output).contains("slot 1: there is no factory-sim-1 on iOS 27.2"), "{}", stderr(&output));
    // Nothing touched the older simulator.
    assert!(!bench.log("xcrun").contains("OLD-1"), "{}", bench.log("xcrun"));
    assert!(!bench.log("maestro").contains("OLD-1"), "{}", bench.log("maestro"));
    assert!(bench.share_folders().is_empty(), "{:?}", bench.share_folders());
}

#[test]
fn a_wrong_protocol_or_tool_is_refused() {
    let bench = Bench::new("mismatch");
    let payload = bench.payload(&manifest(99, "27B52"));
    let output = bench.serve("run", Some(&payload));
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr(&output), "refused: protocol 99 there, 1 here\n");

    let payload = bench.payload(&manifest(1, "27B60"));
    let output = bench.serve("run", Some(&payload));
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr(&output), "refused: Xcode 27B60 there, 27B52 here\n");

    assert!(bench.log("maestro").is_empty(), "{}", bench.log("maestro"));
    assert!(bench.share_folders().is_empty(), "{:?}", bench.share_folders());
}

#[test]
fn a_flow_maestro_would_read_options_from_is_refused() {
    let bench = Bench::new("at-file");
    let payload = bench.payload(&manifest(1, "27B52").replace(r#"".maestro/b.yaml""#, r#""@.maestro/b.yaml""#));
    let output = bench.serve("run", Some(&payload));
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr(&output), "refused: @.maestro/b.yaml is not in the payload\n");
    assert!(bench.log("maestro").is_empty(), "{}", bench.log("maestro"));
    assert!(bench.share_folders().is_empty(), "{:?}", bench.share_folders());
}

#[test]
fn a_second_share_is_refused_while_one_runs() {
    let bench = Bench::new("busy");
    // Held the way `lock::try_acquire` holds it, by this other process.
    fs::create_dir_all(bench.path("home/locks")).unwrap();
    let lock = fs::File::create(bench.path("home/locks/remote-share.lock")).unwrap();
    lock.try_lock().unwrap();
    let payload = bench.payload(&manifest(1, "27B52"));
    let output = bench.serve("run", Some(&payload));
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr(&output), "refused: busy with another full run\n");
    assert!(bench.log("maestro").is_empty());
    assert!(bench.share_folders().is_empty());
    drop(lock);
}

#[test]
fn a_dropped_connection_cleans_up() {
    let bench = Bench::new("dropped");
    let payload = bench.payload(&manifest(1, "27B52"));
    // `serve`'s parent is this `sh`. Killed, as sshd's session ends when
    // the connection drops, it leaves `serve` with launchd as its parent.
    let mut sh = Command::new("/bin/sh");
    sh.args(["-c", r#""$0" remote serve < "$1" > "$2" & wait"#, env!("CARGO_BIN_EXE_factory")]).arg(&payload).arg(bench.path("out.tar"));
    bench.environment(&mut sh, "run");
    let mut sh = sh.env("STUB_SLEEP", "30").stderr(fs::File::create(bench.path("log/serve")).unwrap()).spawn().unwrap();

    let started = || bench.log("maestro-pids").lines().count() == 2;
    assert!(within(Duration::from_secs(30), started), "no Maestro started: {}", bench.log("serve"));
    assert_eq!(bench.share_folders().len(), 1, "the share works in TMPDIR");
    sh.kill().unwrap();
    sh.wait().unwrap();

    // Each Maestro stub's pid, and its parent's, which is `serve`'s.
    let pids: Vec<String> = bench.log("maestro-pids").split_whitespace().map(str::to_string).collect();
    let cleaned = || {
        let xcrun = bench.log("xcrun");
        pids.iter().all(|pid| !running(pid)) && ["UDID-1", "UDID-2"].iter().all(|udid| xcrun.lines().any(|call| call == format!("simctl shutdown {udid}"))) && bench.share_folders().is_empty()
    };
    assert!(within(Duration::from_secs(10), cleaned), "pids {pids:?}, folders {:?}, xcrun:\n{}\nserve:\n{}", bench.share_folders(), bench.log("xcrun"), bench.log("serve"));
    assert!(bench.log("serve").contains("the connection dropped, so the share stops"), "{}", bench.log("serve"));
}
