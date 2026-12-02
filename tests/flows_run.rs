//! `factory flows run`: one Maestro per simulator, by past flow times, with
//! one report at the end. Maestro is a stub that writes a JUnit report for
//! the flows it's given.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MAESTRO: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_LOG/maestro"
device=""; out=""; flows=""
while [ $# -gt 0 ]; do
  case "$1" in
    --device) device="$2"; shift 2 ;;
    --output) out="$2"; shift 2 ;;
    --debug-output|--format|--shard-split) shift 2 ;;
    test) shift ;;
    *) flows="$flows $1"; shift ;;
  esac
done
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
    echo "<testcase id=\"$stem\" name=\"$stem\" file=\"$f\" time=\"$t\" status=\"$status\"/>"
  done
  echo '</testsuite></testsuites>'
} > "$out"
echo "ran$flows on $device"
exit $code
"#;

struct Bench {
    dir: PathBuf,
}

impl Bench {
    /// A repository with flows a to d, a stub maestro and an empty home.
    fn new(name: &str) -> Bench {
        let dir = std::env::temp_dir().join(format!("factory-flows-run-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["repo/.maestro", "bin", "log", "home"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for flow in ["a", "b", "c", "d"] {
            fs::write(dir.join(format!("repo/.maestro/{flow}.yaml")), "appId: t\n---\n- launchApp\n").unwrap();
        }
        let maestro = dir.join("bin/maestro");
        fs::write(&maestro, MAESTRO).unwrap();
        fs::set_permissions(&maestro, fs::Permissions::from_mode(0o755)).unwrap();
        Bench { dir }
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
            .args(["flows", "run", "--app", "build/T.app", "--report", "build/verify/report.xml", "--debug-output", "build/verify/debug"])
            .args(args);
        for (key, value) in env {
            command.env(key, value);
        }
        let output = command.output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        (output, text)
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.dir.join("log/maestro")).unwrap_or_default().lines().map(str::to_string).collect()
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
