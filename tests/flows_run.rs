//! `factory flows run`: one Maestro per simulator, by past flow times, with
//! one report at the end. Maestro is a stub that writes a JUnit report for
//! the flows it's given. A lent "MacBook" is `factory remote serve` behind a
//! stub `ssh`, with a home and stub tools of its own.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const MAESTRO: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo 2.12.1
  exit 0
fi
printf '%s\n' "$*" >> "$STUB_LOG/maestro"
device=""; out=""; debug=""; flows=""
while [ $# -gt 0 ]; do
  case "$1" in
    --device) device="$2"; shift 2 ;;
    --output) out="$2"; shift 2 ;;
    --debug-output) debug="$2"; shift 2 ;;
    --format|--shard-split) shift 2 ;;
    test) shift ;;
    *) flows="$flows $1"; shift ;;
  esac
done
# What Maestro leaves under its debug output: the run's own log, and a
# folder for each flow with its log and a screenshot. With STUB_VIDEO, a
# recording too.
if [ -n "$debug" ]; then
  run="$debug/.maestro/tests/2026-12-20_201304"
  mkdir -p "$run"
  echo "maestro on $device" > "$run/maestro.log"
  for f in $flows; do
    case "$f" in *.yaml) ;; *) continue ;; esac
    stem=$(basename "$f" .yaml)
    mkdir -p "$run/$stem/logs" "$run/$stem/screenshots" "$run/$stem/screen-hierarchy"
    echo "$stem on $device" > "$run/$stem/logs/maestro.log"
    echo "png" > "$run/$stem/screenshots/step-1-tap.png"
    echo "{}" > "$run/$stem/screen-hierarchy/step-1-tap.json"
    if [ -n "${STUB_VIDEO:-}" ]; then echo "video" > "$run/$stem/recording.mp4"; fi
  done
fi
# With STUB_WATCH, each call notes whether that file exists as it starts.
if [ -n "${STUB_WATCH:-}" ]; then
  if [ -e "$STUB_WATCH" ]; then seen=present; else seen=absent; fi
  printf '%s %s\n' "$out" "$seen" >> "$STUB_LOG/watch"
fi
if [ -n "${STUB_NO_REPORT:-}" ] && [ "$device" = "$STUB_NO_REPORT" ]; then
  echo "the device went away" >&2
  exit 1
fi
code=0
{
  echo "<?xml version='1.0' encoding='UTF-8'?>"
  echo '<testsuites><testsuite name="Test Suite">'
  for f in $flows; do
    case "$f" in *.yaml) ;; *) continue ;; esac
    stem=$(basename "$f" .yaml)
    t=$(grep "^$f " "$STUB_LOG/times" 2>/dev/null | cut -d' ' -f2)
    [ -n "$t" ] || t=1.0
    status=SUCCESS
    case " ${STUB_FAIL:-} " in *" $f "*) status=ERROR; code=1 ;; esac
    # A flow in STUB_FLAKY fails the first time it runs, and only then.
    case " ${STUB_FLAKY:-} " in *" $f "*)
      if [ ! -e "$STUB_LOG/flaky.$stem" ]; then touch "$STUB_LOG/flaky.$stem"; status=ERROR; code=1; fi ;;
    esac
    echo "<testcase id=\"$stem\" name=\"$stem\" file=\"$f\" time=\"$t\" status=\"$status\"/>"
  done
  echo '</testsuite></testsuites>'
} > "$out"
echo "ran$flows on $device"
exit $code
"#;

/// The Studio's simulators: its pool, the `--devices` `U1` and `U2`, on
/// iOS 27.2, and `U-OLD` on 26.5. Logs every call.
const XCRUN: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_LOG/xcrun"
if [ "$*" = "simctl list devices available -j" ]; then
  cat <<'EOF'
{"devices":{
  "com.apple.CoreSimulator.SimRuntime.iOS-26-5":[{"name":"iPhone 16","udid":"U-OLD","state":"Shutdown","isAvailable":true}],
  "com.apple.CoreSimulator.SimRuntime.iOS-27-2":[
  {"name":"factory-sim-1","udid":"U1","state":"Shutdown","isAvailable":true},
  {"name":"factory-sim-2","udid":"U2","state":"Shutdown","isAvailable":true}]}}
EOF
fi
exit 0
"#;

/// The MacBook's simulators: `factory-sim-1` to `-3` on iOS 27.2, or what
/// `STUB_MAC_DEVICES` lists. Logs every call.
const MAC_XCRUN: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_LOG/xcrun"
if [ "$*" = "simctl list devices available -j" ]; then
  if [ -n "${STUB_MAC_DEVICES:-}" ]; then
    printf '%s\n' "$STUB_MAC_DEVICES"
  else
    cat <<'EOF'
{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-27-2":[
  {"name":"factory-sim-1","udid":"UDID-1","state":"Shutdown","isAvailable":true},
  {"name":"factory-sim-2","udid":"UDID-2","state":"Shutdown","isAvailable":true},
  {"name":"factory-sim-3","udid":"UDID-3","state":"Shutdown","isAvailable":true}]}}
EOF
  fi
fi
exit 0
"#;

/// The Studio's Xcode.
const XCODEBUILD: &str = "#!/bin/sh\necho 'Xcode 27.2'\necho 'Build version 27B52'\n";

/// The MacBook's Xcode: the Studio's, unless `STUB_MAC_XCODE` says another.
const MAC_XCODEBUILD: &str = "#!/bin/sh\necho 'Xcode 27.2'\necho \"Build version ${STUB_MAC_XCODE:-27B52}\"\n";

/// 82% idle, in two samples a second apart, like `top -l 2` but quicker.
const TOP: &str = "#!/bin/sh\necho 'CPU usage: 10.0% user, 8.0% sys, 82.0% idle'\nsleep 1\necho 'CPU usage: 10.0% user, 8.0% sys, 82.0% idle'\n";

/// Memory pressure level 1, normal.
const SYSCTL: &str = "#!/bin/sh\necho 1\n";

/// The MacBook's Maestro: says its version, or runs the flows it's given,
/// which must be in its working folder, the share's payload. It fails
/// `STUB_MAC_FAIL` with the text `STUB_MAC_FAIL_TEXT`. `STUB_MAC_SLEEP`
/// makes it wait first. On the device `STUB_MAC_NO_REPORT` it dies with no
/// report, and its report leaves out the flows in `STUB_MAC_LEAVE_OUT`.
const MAC_MAESTRO: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo 2.12.1
  exit 0
fi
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
if [ -n "${STUB_MAC_SLEEP:-}" ]; then
  sleep "$STUB_MAC_SLEEP"
fi
if [ -n "${STUB_MAC_NO_REPORT:-}" ] && [ "$device" = "$STUB_MAC_NO_REPORT" ]; then
  echo "the device went away" >&2
  exit 1
fi
for f in $flows; do
  [ -f "$f" ] || { echo "no flow $f in $(pwd)" >&2; exit 1; }
done
mkdir -p "$debug"
echo "ran on $device" > "$debug/maestro.log"
run="$debug/.maestro/tests/2026-12-20_191401"
mkdir -p "$run"
echo "maestro on $device" > "$run/maestro.log"
for f in $flows; do
  stem=$(basename "$f" .yaml)
  mkdir -p "$run/$stem/logs" "$run/$stem/screenshots"
  echo "$stem on $device" > "$run/$stem/logs/maestro.log"
  echo "png" > "$run/$stem/screenshots/step-1-tap.png"
done
code=0
{
  echo "<?xml version='1.0' encoding='UTF-8'?>"
  echo '<testsuites><testsuite name="Test Suite">'
  for f in $flows; do
    case " ${STUB_MAC_LEAVE_OUT:-} " in *" $f "*) continue ;; esac
    stem=$(basename "$f" .yaml)
    if [ "$f" = "${STUB_MAC_FAIL:-}" ]; then
      code=1
      echo "<testcase id=\"$stem\" name=\"$stem\" file=\"$f\" time=\"1.0\" status=\"ERROR\"><failure>$STUB_MAC_FAIL_TEXT</failure></testcase>"
    else
      echo "<testcase id=\"$stem\" name=\"$stem\" file=\"$f\" time=\"1.0\" status=\"SUCCESS\"/>"
    fi
  done
  echo '</testsuite></testsuites>'
} > "$out"
echo "ran$flows on $device"
exit $code
"#;

/// Stands in for `ssh` to the MacBook, and logs its arguments. It runs
/// `factory remote serve` there for the command in its last argument, as
/// the forced command would, with the MacBook's home, its stubs first on a
/// forced command's `PATH`, and its own log and temporary folder. `serve`
/// is its child, so when it is killed, `serve` is left as by a connection
/// that dropped. `STUB_SSH` makes it fail as `ssh` does:
/// `refused`, `hang`, or `drop-after-start`, where the connection drops once
/// the share's first Maestro has started. `silent` fails saying nothing, and
/// `garbled` answers with what isn't a probe.
const SSH: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_LOG/ssh"
for last; do :; done
case "${STUB_SSH:-}" in
  refused)
    echo "ssh: connect to host m port 22: Connection refused" >&2
    exit 255 ;;
  hang)
    exec sleep 60 ;;
  silent)
    exit 3 ;;
  garbled)
    echo "Welcome to m"
    exit 0 ;;
esac
if [ "${STUB_SSH:-}" = "drop-after-start" ] && [ "$last" = run ]; then
  env SSH_ORIGINAL_COMMAND="$last" FACTORY_HOME="$STUB_MAC_HOME" PATH="$STUB_MAC_PATH" STUB_LOG="$STUB_MAC_LOG" TMPDIR="$STUB_MAC_TMP" \
    "$STUB_FACTORY" remote serve <&0 > /dev/null &
  serve=$!
  i=0
  while [ ! -s "$STUB_MAC_LOG/maestro" ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i + 1)); done
  kill $serve
  echo "Connection to m closed by remote host." >&2
  exit 255
fi
# Something left behind keeps the connection's output open after ssh ends.
if [ "${STUB_SSH:-}" = "hold-output" ] && [ "$last" = run ]; then
  sleep 25 < /dev/null 2> /dev/null &
fi
env SSH_ORIGINAL_COMMAND="$last" FACTORY_HOME="$STUB_MAC_HOME" PATH="$STUB_MAC_PATH" STUB_LOG="$STUB_MAC_LOG" TMPDIR="$STUB_MAC_TMP" \
  "$STUB_FACTORY" remote serve
"#;

fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Bench {
    dir: PathBuf,
}

impl Bench {
    /// A repository with flows a to d and a built app, stub tools, an empty
    /// home, and a MacBook that is not lent until `lend` says so.
    fn new(name: &str) -> Bench {
        let dir = std::env::temp_dir().join(format!("factory-flows-run-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["repo/.maestro", "repo/build/T.app", "bin", "log", "home", "mac/bin", "mac/log", "mac/home", "mac/tmp"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for flow in ["a", "b", "c", "d"] {
            fs::write(dir.join(format!("repo/.maestro/{flow}.yaml")), "appId: t\n---\n- launchApp\n").unwrap();
        }
        fs::write(dir.join("repo/build/T.app/Info.plist"), "<plist/>").unwrap();
        for (tool, script) in [("maestro", MAESTRO), ("xcrun", XCRUN), ("xcodebuild", XCODEBUILD), ("top", TOP), ("sysctl", SYSCTL)] {
            executable(&dir.join("bin").join(tool), script);
        }
        for (tool, script) in [("maestro", MAC_MAESTRO), ("xcrun", MAC_XCRUN), ("xcodebuild", MAC_XCODEBUILD), ("top", TOP), ("sysctl", SYSCTL)] {
            executable(&dir.join("mac/bin").join(tool), script);
        }
        executable(&dir.join("ssh"), SSH);
        Bench { dir }
    }

    /// Lends the MacBook, `m`, with three simulators.
    fn lend(&self) {
        self.lend_slots(3);
    }

    /// Lends the MacBook, `m`, with this many simulators.
    fn lend_slots(&self, slots: u32) {
        fs::write(self.dir.join("home/config.yaml"), format!("remote_simulators: [{{ host: m, user: r, slots: {slots} }}]\n")).unwrap();
    }

    fn history(&self, json: &str) {
        fs::create_dir_all(self.dir.join("home/flow-times")).unwrap();
        fs::write(self.dir.join("home/flow-times/o__r.json"), json).unwrap();
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> (Output, String) {
        let path = format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap());
        let mut command = Command::new(env!("CARGO_BIN_EXE_factory"));
        command
            .current_dir(self.dir.join("repo"))
            .env("PATH", path)
            .env("FACTORY_HOME", self.dir.join("home"))
            .env("STUB_LOG", self.dir.join("log"))
            .env("FACTORY_SSH", self.dir.join("ssh"))
            .env("STUB_FACTORY", env!("CARGO_BIN_EXE_factory"))
            .env("STUB_MAC_HOME", self.dir.join("mac/home"))
            .env("STUB_MAC_PATH", format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.dir.join("mac/bin").display()))
            .env("STUB_MAC_LOG", self.dir.join("mac/log"))
            .env("STUB_MAC_TMP", self.dir.join("mac/tmp"))
            .args(["flows", "run", "--app", "build/T.app", "--report", "build/verify/report.xml", "--debug-output", "build/verify/debug"])
            .args(args);
        for (key, value) in env {
            command.env(key, value);
        }
        let output = command.output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        (output, text)
    }

    /// The Studio's Maestro calls.
    fn calls(&self) -> Vec<String> {
        self.log("log/maestro")
    }

    /// The MacBook's Maestro calls.
    fn mac_calls(&self) -> Vec<String> {
        self.log("mac/log/maestro")
    }

    fn log(&self, rel: &str) -> Vec<String> {
        fs::read_to_string(self.dir.join(rel)).unwrap_or_default().lines().map(str::to_string).collect()
    }

    fn report(&self) -> String {
        fs::read_to_string(self.dir.join("repo/build/verify/report.xml")).unwrap_or_default()
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }
}

const PAST: &str = r#"{"flows":{".maestro/a.yaml":[60.0],".maestro/b.yaml":[50.0],".maestro/c.yaml":[40.0],".maestro/d.yaml":[30.0]}}"#;

fn exists(path: &Path) -> bool {
    path.exists()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Whether every flow, a to d, is in these Maestro calls, and no other.
fn all_flows_in(calls: &[String]) -> bool {
    let mut ran: Vec<&str> = calls.iter().flat_map(|call| call.split(' ')).filter(|word| word.ends_with(".yaml")).collect();
    ran.sort();
    ran == [".maestro/a.yaml", ".maestro/b.yaml", ".maestro/c.yaml", ".maestro/d.yaml"]
}

#[test]
fn splits_by_past_times_across_the_devices() {
    let bench = Bench::new("split");
    bench.history(PAST);
    fs::write(bench.path("log/times"), ".maestro/a.yaml 61.0\n").unwrap();
    let (output, text) = bench.run(&["--devices", "U1,U2", "--repo", "o/r", "--step", "full", ".maestro"], &[]);
    assert!(output.status.success(), "{text}");
    let calls = bench.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    let on = |device: &str| calls.iter().find(|call| call.contains(&format!("--device {device} "))).cloned().unwrap_or_default();
    assert!(on("U1").ends_with(".maestro/a.yaml .maestro/d.yaml"), "{calls:?}");
    assert!(on("U2").ends_with(".maestro/b.yaml .maestro/c.yaml"), "{calls:?}");
    let report = bench.report();
    assert_eq!(report.matches("<testcase ").count(), 4, "{report}");
    assert!(text.contains("full: 4 flows, about 90 s each on 2 simulators"), "{text}");
    let history = fs::read_to_string(bench.path("home/flow-times/o__r.json")).unwrap();
    assert!(history.contains("61.0"), "{history}");
}

#[test]
fn a_failing_flow_fails_the_run() {
    let bench = Bench::new("fail");
    bench.history(PAST);
    let (output, text) = bench.run(&["--devices", "U1,U2", "--repo", "o/r", ".maestro"], &[("STUB_FAIL", ".maestro/b.yaml")]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    let report = bench.report();
    assert_eq!(report.matches("<testcase ").count(), 4, "{report}");
    assert_eq!(report.matches("status=\"ERROR\"").count(), 1, "{report}");
    assert!(report.contains("name=\"b\" file=\".maestro/b.yaml\" time=\"1.0\" status=\"ERROR\""), "{report}");
    // It ran once more before it counted, and failed again.
    assert!(stdout(&output).contains("flows: b failed again on a rerun\n"), "{text}");
    let calls = bench.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(calls[2].ends_with(" .maestro/b.yaml"), "{calls:?}");
}

#[test]
fn a_flow_that_fails_once_passes_on_its_rerun_here() {
    let bench = Bench::new("flaky");
    bench.history(PAST);
    let summary = bench.path("summary.log");
    let summary_arg = summary.display().to_string();
    let (output, text) = bench.run(&["--devices", "U1,U2", "--repo", "o/r", "--step", "full", "--summary", &summary_arg, ".maestro"], &[("STUB_FLAKY", ".maestro/b.yaml")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    let line = "full: b failed, then passed on a rerun (flaky)";
    assert!(stdout(&output).contains("full: 1 flow failed, so it runs once more here: .maestro/b.yaml\n"), "{text}");
    assert!(stdout(&output).contains(&format!("{line}\n")), "{text}");
    // The engine copies the summary into its own log.
    assert!(fs::read_to_string(&summary).unwrap().contains(line));
    let report = bench.report();
    assert_eq!(report.matches("<testcase ").count(), 4, "{report}");
    assert_eq!(report.matches("status=\"SUCCESS\"").count(), 4, "{report}");
    // Only b ran again, on the first of the run's own simulators.
    let calls = bench.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(calls[2].starts_with("--device U1 ") && calls[2].ends_with(" .maestro/b.yaml"), "{calls:?}");
    assert!(bench.path("repo/build/verify/shards/again-1.xml").is_file(), "{text}");
    // The history keeps both outcomes.
    let history: serde_json::Value = serde_json::from_str(&fs::read_to_string(bench.path("home/flow-times/o__r.json")).unwrap()).unwrap();
    let passed: Vec<bool> = history["outcomes"][".maestro/b.yaml"].as_array().unwrap().iter().map(|outcome| outcome["passed"].as_bool().unwrap()).collect();
    assert_eq!(passed, [false, true], "{history}");
}

#[test]
fn what_maestro_left_for_each_failed_attempt_is_kept() {
    let bench = Bench::new("keep");
    bench.history(PAST);
    let summary = bench.path("summary.log");
    let keep = bench.path("run/failed-flows/07-full-r1");
    let args = ["--devices", "U1,U2", "--repo", "o/r", "--step", "full", "--summary", &summary.display().to_string(), "--keep-failed", &keep.display().to_string(), ".maestro"];
    // An earlier run's output in a simulator's folder is not this run's.
    let old = bench.path("repo/build/verify/debug/sim-1/.maestro/tests/2026-12-19_090000/a");
    fs::create_dir_all(&old).unwrap();
    // b fails once and passes on its rerun, c fails both times. a and d,
    // on simulator 1, pass. b and c are on simulator 2.
    let env = [("STUB_FLAKY", ".maestro/b.yaml"), ("STUB_FAIL", ".maestro/c.yaml"), ("STUB_VIDEO", "1")];
    let (output, text) = bench.run(&args, &env);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(!old.exists(), "{text}");
    // The first try of each, where both failed, and c's second try.
    let again = if keep.join("again-1/c").is_dir() { "again-1" } else { "again-2" };
    for file in ["sim-2/maestro.log", "sim-2/b/logs/maestro.log", "sim-2/b/screenshots/step-1-tap.png", "sim-2/b/screen-hierarchy/step-1-tap.json", "sim-2/c/logs/maestro.log"] {
        assert!(keep.join(file).is_file(), "{file} was not kept: {text}");
    }
    assert!(keep.join(format!("{again}/c/logs/maestro.log")).is_file() && keep.join(format!("{again}/maestro.log")).is_file(), "{text}");
    // Nothing of what passed: simulator 1, and b's second try.
    assert!(!keep.join("sim-1").exists() && !keep.join("again-1/b").exists() && !keep.join("again-2/b").exists(), "{text}");
    // Videos stay behind, and the list says so.
    assert!(!keep.join("sim-2/b/recording.mp4").exists(), "{text}");
    assert!(fs::read_to_string(keep.join("left-out.txt")).unwrap().contains("sim-2/b/recording.mp4"), "{text}");
    // The summary log, which the engine copies into its own, says where, last.
    let line = format!("full: kept Maestro's output of 3 failed flow attempts in {} ", keep.display());
    let said = fs::read_to_string(&summary).unwrap();
    let last = said.lines().last().unwrap_or_default();
    assert!(last.starts_with(&line) && last.ends_with(". Left out 3 videos"), "{said}");
    assert!(stdout(&output).contains(&line), "{text}");

    // Without --keep-failed nothing is kept, as before.
    let bench = Bench::new("keep-none");
    bench.history(PAST);
    let (output, text) = bench.run(FULL, &[("STUB_FAIL", ".maestro/c.yaml")]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(!text.contains("kept Maestro's output"), "{text}");
}

#[test]
fn a_device_with_no_report_names_its_flows_and_fails_the_run() {
    // Flows that never ran say nothing about the code: they stay out of the
    // report, which the engine carries failures from, and are named instead.
    let bench = Bench::new("lost");
    bench.history(PAST);
    let summary = bench.path("summary.log");
    let summary_arg = summary.display().to_string();
    let (output, text) = bench.run(&["--devices", "U1,U2", "--repo", "o/r", "--step", "full", "--summary", &summary_arg, ".maestro"], &[("STUB_NO_REPORT", "U2")]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    let report = bench.report();
    assert_eq!(report.matches("<testcase ").count(), 2, "{report}");
    assert_eq!(report.matches("status=\"SUCCESS\"").count(), 2, "{report}");
    let line = "full: simulator 2 left no result (maestro exit 1), so 2 flows didn't run: .maestro/b.yaml, .maestro/c.yaml";
    assert!(String::from_utf8_lossy(&output.stdout).trim_end().ends_with(line), "{text}");
    assert!(fs::read_to_string(&summary).unwrap().contains(line));
}

#[test]
fn more_devices_than_flows_calls_maestro_once() {
    let bench = Bench::new("one");
    let (output, text) = bench.run(&["--devices", "U1,U2", ".maestro/a.yaml"], &[]);
    assert!(output.status.success(), "{text}");
    assert_eq!(bench.calls().len(), 1, "{:?}", bench.calls());
}

#[test]
fn a_workspace_config_is_run_whole_as_before() {
    let bench = Bench::new("config");
    fs::write(bench.path("repo/.maestro/config.yaml"), "flows:\n  - '*'\n").unwrap();
    let (output, text) = bench.run(&["--devices", "U1,U2", "--repo", "o/r", ".maestro"], &[]);
    assert!(output.status.success(), "{text}");
    let calls = bench.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains("test --shard-split 2 --device U1,U2 "), "{calls:?}");
    assert!(calls[0].ends_with(" .maestro"), "{calls:?}");
}

#[test]
fn no_repo_means_no_history() {
    let bench = Bench::new("norepo");
    let (output, text) = bench.run(&["--devices", "U1", ".maestro"], &[]);
    assert!(output.status.success(), "{text}");
    assert!(!exists(&bench.path("home/flow-times")), "{text}");
    assert_eq!(bench.report().matches("<testcase ").count(), 4);
}

/// What every lending case runs: flows a to d, on two simulators here.
const FULL: &[&str] = &["--devices", "U1,U2", "--repo", "o/r", "--step", "full", ".maestro"];

/// A bench with the past times and the MacBook lent.
fn lent_bench(name: &str) -> Bench {
    let bench = Bench::new(name);
    bench.history(PAST);
    bench.lend();
    bench
}

#[test]
fn a_lent_host_runs_its_share_and_one_report_comes_back() {
    let bench = lent_bench("lent");
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 60 s each on 4 simulators (2 here, 2 lent by m)"), "{text}");
    let report = bench.report();
    assert_eq!(report.matches("<testcase ").count(), 4, "{report}");
    assert_eq!(report.matches("status=\"SUCCESS\"").count(), 4, "{report}");
    assert!(bench.path("repo/build/verify/shards/m-1.xml").is_file(), "{text}");
    assert!(bench.path("repo/build/verify/debug/m-1/maestro.log").is_file(), "{text}");

    // Ties go to the Studio: a and b ran here, c and d on the MacBook,
    // each from the payload, each on its own pool simulator.
    let (here, there) = (bench.calls(), bench.mac_calls());
    assert_eq!(here.len(), 2, "{here:?}");
    assert!(here.iter().any(|call| call.ends_with(" .maestro/a.yaml")) && here.iter().any(|call| call.ends_with(" .maestro/b.yaml")), "{here:?}");
    assert!(there.iter().any(|call| call.starts_with("--device UDID-1 ") && call.ends_with(" .maestro/c.yaml")), "{there:?}");
    assert!(there.iter().any(|call| call.starts_with("--device UDID-2 ") && call.ends_with(" .maestro/d.yaml")), "{there:?}");
    // The MacBook's progress reaches this run's output under its name.
    assert!(stdout(&output).contains("[m] "), "{text}");

    // Every ssh uses the engine's own key and known hosts, and no config file.
    let home = bench.path("home").display().to_string();
    let options = format!("-F none -i {home}/remote/id_ed25519 -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=5 -o StrictHostKeyChecking=yes -o UserKnownHostsFile={home}/remote/known_hosts -o ServerAliveInterval=10 -o ServerAliveCountMax=3 r@m");
    assert_eq!(bench.log("log/ssh"), [format!("{options} probe"), format!("{options} run")]);

    // The history says which Mac ran each flow.
    let history: serde_json::Value = serde_json::from_str(&fs::read_to_string(bench.path("home/flow-times/o__r.json")).unwrap()).unwrap();
    let host = |flow: &str| history["outcomes"][flow][0]["host"].as_str().unwrap_or_default().to_string();
    assert_eq!([host(".maestro/a.yaml"), host(".maestro/c.yaml")], ["here", "m"], "{history}");
    assert_eq!(history["outcomes"][".maestro/c.yaml"][0]["passed"], true, "{history}");
    // A whole share records one extra time for the Mac, with the 2 simulators it used of the 3 offered.
    assert_eq!(history["extra_counted"]["m"].as_array().map_or(0, Vec::len), 1, "{history}");
    assert_eq!(history["extra_counted"]["m"][0]["slots"], 2, "{history}");
}

#[test]
fn an_ipad_run_lends_nothing() {
    // The lent Mac's simulators are iPhones, so it isn't even asked.
    let bench = lent_bench("ipad");
    let (output, text) = bench.run(FULL, &[("FACTORY_SIMULATOR", "ipad")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
    assert!(bench.log("log/ssh").is_empty(), "{:?}", bench.log("log/ssh"));
}

#[test]
fn a_lent_run_logs_its_share_timing() {
    let bench = lent_bench("timing");
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    let out = stdout(&output);
    let line = out.lines().find(|line| line.starts_with("full: m's share took ")).unwrap_or_else(|| panic!("no timing line in {text}"));
    // The stub Mac's `top` says 82% idle.
    for part in [": payload ", ", boot and install ", ", flows ", ", results back ", " KB over ", ", cleanup ", ", lowest CPU idle 82%", " after this Mac's own"] {
        assert!(line.contains(part), "{line}");
    }
}

#[test]
fn remote_login_off_runs_here_alone() {
    let bench = lent_bench("refused");
    let (output, text) = bench.run(FULL, &[("STUB_SSH", "refused")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: m not lent: Remote Login off"), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 90 s each on 2 simulators\n"), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
    assert!(bench.mac_calls().is_empty(), "{:?}", bench.mac_calls());
}

#[test]
fn a_hung_probe_runs_here_alone_within_the_deadline() {
    let bench = lent_bench("hang");
    let started = Instant::now();
    let (output, text) = bench.run(FULL, &[("STUB_SSH", "hang")]);
    assert!(started.elapsed() < Duration::from_secs(30), "took {:?}: {text}", started.elapsed());
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: m not lent: no answer in 5 s"), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
    assert_eq!(bench.report().matches("status=\"SUCCESS\"").count(), 4);
}

#[test]
fn a_dropped_share_reruns_here() {
    let bench = lent_bench("dropped");
    // The MacBook's Maestros are still running when the connection drops.
    let (output, text) = bench.run(FULL, &[("STUB_SSH", "drop-after-start"), ("STUB_MAC_SLEEP", "3")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: m's share was lost after"), "{text}");
    assert!(stdout(&output).contains("so its 2 flows run here"), "{text}");
    // A lost share still logs its time, with no cleanup, since no results came.
    let out = stdout(&output);
    let line = out.lines().find(|line| line.starts_with("full: m's share took ")).unwrap_or_else(|| panic!("no timing line in {text}"));
    assert!(!line.contains("cleanup"), "{line}");
    let report = bench.report();
    assert_eq!(report.matches("<testcase ").count(), 4, "{report}");
    assert_eq!(report.matches("status=\"SUCCESS\"").count(), 4, "{report}");
    // a and b on the first pass, then c and d again, here.
    let here = bench.calls();
    assert_eq!(here.len(), 4, "{here:?}");
    assert!(all_flows_in(&here), "{here:?}");
    assert!(bench.path("repo/build/verify/shards/rerun-1.xml").is_file(), "{text}");
    // A lost share records no extra time.
    let history: serde_json::Value = serde_json::from_str(&fs::read_to_string(bench.path("home/flow-times/o__r.json")).unwrap()).unwrap();
    assert_eq!(history["extra_counted"]["m"].as_array().map_or(0, Vec::len), 0, "{history}");
}

#[test]
fn output_held_open_after_ssh_ends_does_not_hold_up_the_run() {
    let bench = lent_bench("held");
    let started = Instant::now();
    let (output, text) = bench.run(FULL, &[("STUB_SSH", "hold-output")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    // The share's output stays open for 25 s, and the run doesn't wait for it.
    assert!(started.elapsed() < Duration::from_secs(20), "took {:?}: {text}", started.elapsed());
    // Its results still count: nothing of it ran here again.
    assert_eq!(bench.calls().len(), 2, "{:?}", bench.calls());
}

#[test]
fn a_share_past_its_deadline_reruns_here() {
    let bench = lent_bench("deadline");
    let started = Instant::now();
    let (output, text) = bench.run(FULL, &[("FACTORY_TEST_SHARE_DEADLINE", "3"), ("STUB_MAC_SLEEP", "60")]);
    assert!(started.elapsed() < Duration::from_secs(30), "took {:?}: {text}", started.elapsed());
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: m's share was lost after"), "{text}");
    assert!(stdout(&output).contains("(no result by its deadline), so its 2 flows run here"), "{text}");
    let report = bench.report();
    assert_eq!(report.matches("<testcase ").count(), 4, "{report}");
    assert_eq!(report.matches("status=\"SUCCESS\"").count(), 4, "{report}");
    // The MacBook saw its connection go and cleaned up.
    let left: Vec<_> = fs::read_dir(bench.path("mac/tmp")).unwrap().flatten().map(|entry| entry.file_name()).collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_lent_slot_with_no_report_reruns_its_flows_here() {
    let bench = lent_bench("slot-lost");
    // Slot 1 is factory-sim-1, which ran c.
    let (output, text) = bench.run(FULL, &[("STUB_MAC_NO_REPORT", "UDID-1")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: m's simulator 1 left no result, so its 1 flow runs here\n"), "{text}");
    let report = bench.report();
    assert_eq!(report.matches("<testcase ").count(), 4, "{report}");
    assert_eq!(report.matches("status=\"SUCCESS\"").count(), 4, "{report}");
    let here = bench.calls();
    assert_eq!(here.len(), 3, "{here:?}");
    assert!(here[2].ends_with(" .maestro/c.yaml"), "{here:?}");
    assert!(bench.path("repo/build/verify/shards/m-2.xml").is_file() && !bench.path("repo/build/verify/shards/m-1.xml").exists(), "{text}");
}

#[test]
fn a_lent_slot_missing_a_flow_reruns_it_here() {
    let bench = Bench::new("slot-short");
    bench.history(PAST);
    // With one simulator lent, it gets c and then d, as the least loaded.
    bench.lend_slots(1);
    // The Studio's case for d takes 7.5 s, so it can be told from the MacBook's.
    fs::write(bench.path("log/times"), ".maestro/d.yaml 7.5\n").unwrap();
    let (output, text) = bench.run(FULL, &[("STUB_MAC_LEAVE_OUT", ".maestro/d.yaml")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 70 s each on 3 simulators (2 here, 1 lent by m)"), "{text}");
    assert!(bench.mac_calls().iter().any(|call| call.ends_with(" .maestro/c.yaml .maestro/d.yaml")), "{:?}", bench.mac_calls());
    assert!(stdout(&output).contains("full: m's simulator 1 left no result for 1 flow, so it runs here\n"), "{text}");
    assert!(!text.contains("didn't run"), "{text}");
    let report = bench.report();
    assert_eq!(report.matches("<testcase ").count(), 4, "{report}");
    assert_eq!(report.matches("status=\"SUCCESS\"").count(), 4, "{report}");
    // c from the MacBook's report, and d from the Studio's rerun.
    assert!(report.contains("file=\".maestro/c.yaml\" time=\"1.0\" status=\"SUCCESS\""), "{report}");
    assert!(report.contains("file=\".maestro/d.yaml\" time=\"7.5\" status=\"SUCCESS\""), "{report}");
    // A share that left a flow out took longer than its report says, so it records no extra time.
    let history: serde_json::Value = serde_json::from_str(&fs::read_to_string(bench.path("home/flow-times/o__r.json")).unwrap()).unwrap();
    assert_eq!(history["extra_counted"]["m"].as_array().map_or(0, Vec::len), 0, "{history}");
}

#[test]
fn the_use_mark_goes_when_the_share_ends() {
    // While the Studio reruns what a lost share left, the Mac isn't in use.
    let bench = lent_bench("use-ends");
    let watch = bench.path("home/remote/m.use.json").display().to_string();
    let (output, text) = bench.run(FULL, &[("STUB_SSH", "drop-after-start"), ("STUB_MAC_SLEEP", "3"), ("STUB_WATCH", &watch)]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    let watched = bench.log("log/watch");
    let (reruns, first): (Vec<&String>, Vec<&String>) = watched.iter().partition(|line| line.contains("rerun-"));
    assert!(!reruns.is_empty() && !first.is_empty(), "{watched:?}");
    assert!(first.iter().all(|line| line.ends_with(" present")), "{watched:?}");
    assert!(reruns.iter().all(|line| line.ends_with(" absent")), "{watched:?}");
}

#[test]
fn a_slower_mac_gets_fewer_flows() {
    // Over five flows, the Mac took 1.5 times as long as the Studio.
    let bench = Bench::new("slower");
    let outcomes: Vec<String> = (1..=5).map(|i| format!(r#""x{i}":[{{"host":"here","passed":true,"seconds":10.0}},{{"host":"m","passed":true,"seconds":15.0}}]"#)).collect();
    bench.history(&format!(r#"{{"flows":{{".maestro/a.yaml":[60.0],".maestro/b.yaml":[50.0],".maestro/c.yaml":[40.0],".maestro/d.yaml":[30.0]}},"outcomes":{{{}}}}}"#, outcomes.join(",")));
    bench.lend_slots(1);
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("1 lent by m at 1.5 times the time"), "{text}");
    // At equal speed it would get c and d. At 1.5, d stays here.
    let there = bench.mac_calls();
    assert_eq!(there.len(), 1, "{there:?}");
    assert!(there[0].ends_with(" .maestro/c.yaml"), "{there:?}");
}

/// PAST with these extra times for `m`.
/// PAST with these counted extra times for `m`.
fn past_with_counted(entries: &str) -> String {
    format!(r#"{{"flows":{{".maestro/a.yaml":[60.0],".maestro/b.yaml":[50.0],".maestro/c.yaml":[40.0],".maestro/d.yaml":[30.0]}},"extra_counted":{{"m":{entries}}}}}"#)
}

fn past_with_extra(extra: &str) -> String {
    format!(r#"{{"flows":{{".maestro/a.yaml":[60.0],".maestro/b.yaml":[50.0],".maestro/c.yaml":[40.0],".maestro/d.yaml":[30.0]}},"extra":{{"m":{extra}}}}}"#)
}

#[test]
fn a_learned_extra_time_gives_the_lent_mac_fewer_flows() {
    let bench = Bench::new("extra");
    bench.history(&past_with_extra("[30.0,30.0,30.0]"));
    bench.lend_slots(1);
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 80 s each on 3 simulators (2 here, 1 lent by m, plus 30 s)"), "{text}");
    // With no extra time it would get c and d. Starting 30 s later, d stays here.
    let there = bench.mac_calls();
    assert_eq!(there.len(), 1, "{there:?}");
    assert!(there[0].ends_with(" .maestro/c.yaml"), "{there:?}");
}

#[test]
fn a_large_extra_time_sends_no_share() {
    let bench = Bench::new("extra-large");
    bench.history(&past_with_extra("[180.0,180.0,180.0]"));
    bench.lend_slots(1);
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 90 s each on 2 simulators\n"), "{text}");
    assert!(stdout(&output).contains("full: m not used: the run ends sooner here\n"), "{text}");
    assert!(!bench.log("log/ssh").iter().any(|call| call.ends_with(" run")), "{text}");
}

#[test]
fn each_count_starts_at_its_own_extra_time() {
    // Two lent simulators start 5 s late and three start 100 s late, so the split uses two.
    let bench = Bench::new("extra-per-count");
    let two = r#"{"seconds":5.0,"slots":2}"#;
    let three = r#"{"seconds":100.0,"slots":3}"#;
    bench.history(&past_with_counted(&format!("[{two},{two},{two},{three},{three},{three}]")));
    bench.lend_slots(3);
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 60 s each on 4 simulators (2 here, 2 lent by m, plus 5 s)\n"), "{text}");
    assert!(!text.contains("not used"), "{text}");
}

#[test]
fn a_mac_that_would_end_the_run_later_is_not_used() {
    let bench = Bench::new("extra-counted");
    bench.history(&past_with_counted(r#"[{"seconds":180.0,"slots":1},{"seconds":180.0,"slots":1},{"seconds":180.0,"slots":1}]"#));
    bench.lend_slots(1);
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: m not used: the run ends sooner here\n"), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 90 s each on 2 simulators\n"), "{text}");
    assert!(!bench.log("log/ssh").iter().any(|call| call.ends_with(" run")), "{text}");
}

#[test]
fn a_lent_mac_given_no_flows_is_let_go_before_the_studio_runs() {
    // The split gives the MacBook nothing, so another run may borrow it meanwhile.
    let bench = Bench::new("extra-idle");
    bench.history(&past_with_extra("[180.0,180.0,180.0]"));
    bench.lend_slots(1);
    let watch = bench.path("home/remote/m.use.json").display().to_string();
    let (output, text) = bench.run(FULL, &[("STUB_WATCH", &watch)]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    let watched = bench.log("log/watch");
    assert_eq!(watched.len(), 2, "{watched:?}");
    assert!(watched.iter().all(|line| line.ends_with(" absent")), "{watched:?}");
}

#[test]
fn a_paused_host_is_not_contacted() {
    let bench = Bench::new("paused");
    bench.history(PAST);
    fs::write(bench.path("home/config.yaml"), "remote_simulators: [{ host: m, user: r, slots: 3, paused: true }]\n").unwrap();
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: m not lent: paused"), "{text}");
    assert!(bench.log("log/ssh").is_empty(), "{:?}", bench.log("log/ssh"));
    assert!(bench.mac_calls().is_empty(), "{:?}", bench.mac_calls());
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
}

#[test]
fn a_lent_run_leaves_its_answer_and_no_use() {
    let bench = lent_bench("answer");
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    let answer: serde_json::Value = serde_json::from_str(&fs::read_to_string(bench.path("home/remote/m.json")).unwrap()).unwrap();
    assert_eq!(answer["lendable"], true, "{answer}");
    assert!(!bench.path("home/remote/m.use.json").exists(), "{text}");
}

#[test]
fn a_host_not_lent_leaves_why() {
    let bench = lent_bench("why");
    let (output, text) = bench.run(FULL, &[("STUB_MAC_XCODE", "27B60")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    let answer: serde_json::Value = serde_json::from_str(&fs::read_to_string(bench.path("home/remote/m.json")).unwrap()).unwrap();
    assert_eq!(answer["lendable"], false, "{answer}");
    assert_eq!(answer["why"], "Xcode 27B60 there, 27B52 here", "{answer}");
}

#[test]
fn a_tool_mismatch_runs_here_alone() {
    let bench = lent_bench("mismatch");
    let (output, text) = bench.run(FULL, &[("STUB_MAC_XCODE", "27B60")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: m not lent: Xcode 27B60 there, 27B52 here"), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
    assert!(bench.mac_calls().is_empty(), "{:?}", bench.mac_calls());
}

#[test]
fn a_pool_on_another_ios_runs_here_alone() {
    let bench = lent_bench("pool-ios");
    // The MacBook has the Studio's iOS 27.2 installed, but its pool is on 26.5.
    let older = r#"{"devices":{
      "com.apple.CoreSimulator.SimRuntime.iOS-26-5":[
        {"name":"factory-sim-1","udid":"UDID-1","state":"Shutdown","isAvailable":true},
        {"name":"factory-sim-2","udid":"UDID-2","state":"Shutdown","isAvailable":true},
        {"name":"factory-sim-3","udid":"UDID-3","state":"Shutdown","isAvailable":true}],
      "com.apple.CoreSimulator.SimRuntime.iOS-27-2":[{"name":"iPhone 17","udid":"PHONE","state":"Shutdown","isAvailable":true}]}}"#;
    let (output, text) = bench.run(FULL, &[("STUB_MAC_DEVICES", older)]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: m not lent: iOS 26.5 there, 27.2 here\n"), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 90 s each on 2 simulators\n"), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
    assert!(bench.mac_calls().is_empty(), "{:?}", bench.mac_calls());
}

#[test]
fn devices_here_on_more_than_one_ios_lend_nothing() {
    let bench = lent_bench("devices-mixed");
    // The run is given one simulator on iOS 27.2 and one on 26.5.
    let (output, text) = bench.run(&["--devices", "U1,U-OLD", "--repo", "o/r", "--step", "full", ".maestro"], &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: m not lent: iOS 27.2 there, mixed here\n"), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
    assert!(bench.mac_calls().is_empty(), "{:?}", bench.mac_calls());
}

// The split sends c to the MacBook: a and b, the longest, go to the
// Studio's two simulators, which win ties.

#[test]
fn a_real_failure_on_the_host_counts_once_it_fails_here_too() {
    let bench = lent_bench("real");
    // c fails on the MacBook, then again on its second try here.
    let env = [("STUB_MAC_FAIL", ".maestro/c.yaml"), ("STUB_MAC_FAIL_TEXT", "Element not found: x"), ("STUB_FAIL", ".maestro/c.yaml")];
    let (output, text) = bench.run(FULL, &env);
    assert_eq!(output.status.code(), Some(1), "{text}");
    let report = bench.report();
    assert_eq!(report.matches("<testcase ").count(), 4, "{report}");
    assert_eq!(report.matches("status=\"ERROR\"").count(), 1, "{report}");
    // The second try's result stands.
    assert!(report.contains("name=\"c\" file=\".maestro/c.yaml\" time=\"1.0\" status=\"ERROR\""), "{report}");
    assert!(stdout(&output).contains("full: 1 flow failed, so it runs once more here: .maestro/c.yaml\n"), "{text}");
    assert!(stdout(&output).contains("full: c failed again on a rerun\n"), "{text}");
    // It was never taken for the MacBook's own failure.
    assert!(!text.contains("run here") && !text.contains("runs here"), "{text}");
    let here = bench.calls();
    assert_eq!(here.len(), 3, "{here:?}");
    assert!(here[2].ends_with(" .maestro/c.yaml"), "{here:?}");
}

#[test]
fn a_real_failure_on_the_host_that_passes_here_is_flaky() {
    let bench = lent_bench("real-flaky");
    let keep = bench.path("run/failed-flows/07-full");
    let keep_arg = keep.display().to_string();
    let args = [FULL, &["--keep-failed", &keep_arg]].concat();
    let (output, text) = bench.run(&args, &[("STUB_MAC_FAIL", ".maestro/c.yaml"), ("STUB_MAC_FAIL_TEXT", "Element not found: x")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: c failed, then passed on a rerun (flaky)\n"), "{text}");
    let report = bench.report();
    assert_eq!(report.matches("status=\"SUCCESS\"").count(), 4, "{report}");
    assert!(!report.contains("Element not found"), "{report}");
    // What the MacBook's Maestro left for the failure is kept under its name.
    assert!(keep.join("m-1/c/logs/maestro.log").is_file() && keep.join("m-1/c/screenshots/step-1-tap.png").is_file(), "{text}");
    assert!(keep.join("m-1/maestro.log").is_file() && !keep.join("m-2").exists() && !keep.join("again-1").exists(), "{text}");
    assert!(stdout(&output).contains(&format!("full: kept Maestro's output of 1 failed flow attempt in {} (", keep.display())), "{text}");
}

#[test]
fn a_driver_failure_on_the_host_reruns_here() {
    let bench = lent_bench("driver");
    let failure = "iOS driver not ready in time, consider increasing timeout";
    let (output, text) = bench.run(FULL, &[("STUB_MAC_FAIL", ".maestro/c.yaml"), ("STUB_MAC_FAIL_TEXT", failure)]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: .maestro/c.yaml failed on m because Maestro couldn't drive its simulator, so it runs here"), "{text}");
    let report = bench.report();
    assert_eq!(report.matches("<testcase ").count(), 4, "{report}");
    assert_eq!(report.matches("status=\"SUCCESS\"").count(), 4, "{report}");
    assert!(!report.contains(failure), "{report}");
    let here = bench.calls();
    assert_eq!(here.len(), 3, "{here:?}");
    assert!(here[2].ends_with(" .maestro/c.yaml"), "{here:?}");
    // The history has both: the MacBook's failure, then the Studio's pass.
    let history: serde_json::Value = serde_json::from_str(&fs::read_to_string(bench.path("home/flow-times/o__r.json")).unwrap()).unwrap();
    let outcomes = &history["outcomes"][".maestro/c.yaml"];
    assert_eq!((outcomes[0]["host"].as_str(), &outcomes[0]["passed"]), (Some("m"), &serde_json::Value::Bool(false)), "{history}");
    assert_eq!((outcomes[1]["host"].as_str(), &outcomes[1]["passed"]), (Some("here"), &serde_json::Value::Bool(true)), "{history}");
}

#[test]
fn a_busy_host_is_not_lent() {
    let bench = lent_bench("busy");
    // Held the way `lock::try_acquire` holds it, by another full run.
    fs::create_dir_all(bench.path("home/locks")).unwrap();
    let lock = fs::File::create(bench.path("home/locks/remote-m.lock")).unwrap();
    lock.try_lock().unwrap();
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: m not lent: busy with another full run"), "{text}");
    assert!(bench.log("log/ssh").is_empty(), "{:?}", bench.log("log/ssh"));
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
    drop(lock);
}

#[test]
fn a_probe_that_fails_quietly_or_garbled_says_so() {
    let bench = lent_bench("probe-words");
    for (mode, why) in [("silent", "the probe failed (exit 3)"), ("garbled", "its probe answer couldn't be read")] {
        let (output, text) = bench.run(FULL, &[("STUB_SSH", mode)]);
        assert_eq!(output.status.code(), Some(0), "{text}");
        assert!(stdout(&output).contains(&format!("full: m not lent: {why}\n")), "{mode}: {text}");
    }
    assert!(bench.mac_calls().is_empty(), "{:?}", bench.mac_calls());
}

/// The bench with the past times, the MacBook lent and the Studio paused.
fn paused_bench(name: &str) -> Bench {
    let bench = Bench::new(name);
    bench.history(PAST);
    fs::write(bench.path("home/config.yaml"), "here_paused: true\nremote_simulators: [{ host: m, user: r, slots: 3 }]\n").unwrap();
    bench
}

#[test]
fn a_paused_studio_gives_every_flow_to_the_lent_mac() {
    let bench = paused_bench("here-paused");
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 70 s each on 3 simulators (0 here, 3 lent by m)"), "{text}");
    assert!(bench.calls().is_empty(), "{:?}", bench.calls());
    assert!(all_flows_in(&bench.mac_calls()), "{:?}", bench.mac_calls());
    assert_eq!(bench.report().matches("status=\"SUCCESS\"").count(), 4);
    let history: serde_json::Value = serde_json::from_str(&fs::read_to_string(bench.path("home/flow-times/o__r.json")).unwrap()).unwrap();
    assert_eq!(history["extra"]["m"].as_array().map_or(0, Vec::len), 0, "{history}");
}

#[test]
fn a_paused_studio_asks_even_for_few_flows() {
    let bench = paused_bench("here-few");
    // Two flows on two simulators here: today the run wouldn't ask.
    let (output, text) = bench.run(&["--devices", "U1,U2", "--repo", "o/r", "--step", "full", ".maestro/a.yaml", ".maestro/b.yaml"], &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("(0 here, 2 lent by m)"), "{text}");
    assert!(bench.calls().is_empty(), "{:?}", bench.calls());
}

#[test]
fn a_paused_studio_runs_here_when_no_mac_is_lent() {
    let bench = paused_bench("here-none");
    let (output, text) = bench.run(FULL, &[("STUB_SSH", "refused")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: this Mac is paused, but no Mac was lent, so the flows run here"), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
}

#[test]
fn a_paused_studio_still_reruns_a_lost_share_here() {
    let bench = paused_bench("here-lost");
    let (output, text) = bench.run(FULL, &[("STUB_SSH", "drop-after-start"), ("STUB_MAC_SLEEP", "3")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("so its 4 flows run here"), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
    assert_eq!(bench.report().matches("status=\"SUCCESS\"").count(), 4);
}

#[test]
fn a_paused_studio_runs_an_ipad_run_here() {
    let bench = paused_bench("here-ipad");
    let (output, text) = bench.run(FULL, &[("FACTORY_SIMULATOR", "ipad")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
    assert!(bench.log("log/ssh").is_empty(), "{:?}", bench.log("log/ssh"));
}
