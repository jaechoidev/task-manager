//! `factory upgrade check`: the last release's build is installed on a
//! temporary simulator, seeded, upgraded to dev's build in place, and
//! checked. `xcodebuild`, `xcrun` and `maestro` are stubs that log their
//! calls. The repository is a real git checkout with a bare origin.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Builds `App.app` into the derived data folder, carrying the version in
/// `version.txt` of the folder it builds, or fails for `STUB_BUILD_FAIL`.
const XCODEBUILD: &str = r#"#!/bin/sh
version=$(cat version.txt)
echo "xcodebuild $version" >> "$STUB_LOG/calls"
if [ "$version" = "${STUB_BUILD_FAIL:-}" ]; then
  echo "note: building App"
  echo "/src/App.swift:3:1: error: cannot find 'Foo' in scope"
  echo "** BUILD FAILED **"
  exit 65
fi
derived=""
while [ $# -gt 0 ]; do
  case "$1" in
    -derivedDataPath) derived="$2"; shift 2 ;;
    *) shift ;;
  esac
done
app="$derived/Build/Products/Debug-iphonesimulator/App.app"
mkdir -p "$app"
echo "$version" > "$app/version.txt"
"#;

/// One iPhone 17 on iOS 27.2, and the simulators in `STUB_DEVICES`, none
/// when it isn't set. `simctl create` prints a UDID, and `simctl install`
/// logs which version it installs.
const XCRUN: &str = r#"#!/bin/sh
case "$*" in
  "simctl list devices -j"|"simctl list devices available -j")
    if [ -n "${STUB_DEVICES:-}" ]; then
      printf '%s\n' "$STUB_DEVICES"
    else
      echo '{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-27-2":[]}}'
    fi ;;
  "simctl list devicetypes -j")
    echo '{"devicetypes":[{"name":"iPhone 17","identifier":"com.apple.CoreSimulator.SimDeviceType.iPhone-17","minRuntimeVersion":1703936}]}' ;;
  "simctl list runtimes -j")
    echo '{"runtimes":[{"identifier":"com.apple.CoreSimulator.SimRuntime.iOS-27-2","supportedDeviceTypes":[{"identifier":"com.apple.CoreSimulator.SimDeviceType.iPhone-17","name":"iPhone 17"}]}]}' ;;
  "simctl create "*)
    echo "simctl create $3" >> "$STUB_LOG/calls"
    echo "UDID-UP" ;;
  "simctl install "*)
    echo "simctl install $(cat "$4/version.txt")" >> "$STUB_LOG/calls" ;;
  *)
    echo "$*" >> "$STUB_LOG/calls" ;;
esac
exit 0
"#;

/// Logs the flow it runs with the version of the folder the flow is in,
/// and fails when the flow's file name contains `STUB_MAESTRO_FAIL`.
/// `hierarchy` is logged as it is.
const MAESTRO: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo 2.12.1
  exit 0
fi
case " $* " in *" hierarchy "*)
  echo "maestro hierarchy" >> "$STUB_LOG/calls"
  exit 0 ;;
esac
flow=""
for arg; do flow="$arg"; done
root="${flow%/.maestro/upgrade/*}"
echo "maestro $(basename "$flow") $(cat "$root/version.txt")" >> "$STUB_LOG/calls"
if [ -n "${STUB_MAESTRO_FAIL:-}" ]; then
  case "$(basename "$flow")" in *"$STUB_MAESTRO_FAIL"*) exit 1 ;; esac
fi
exit 0
"#;

const SEED: &str = "appId: com.example.app\n---\n- launchApp\n- tapOn: \"Save\"\n";
const CHECK: &str = "appId: com.example.app\n---\n- launchApp\n- assertVisible: \"Saved\"\n";

struct Bench {
    dir: PathBuf,
}

impl Bench {
    /// main has v0.1.0 with `version.txt` and, when `seed_on_main`, the seed
    /// flow. dev adds the check flow, and the seed when it isn't on main.
    fn new(name: &str, seed_on_main: bool, check: Option<&str>) -> Bench {
        let dir = std::env::temp_dir().join(format!("factory-upgrade-check-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["bin", "log", "tmp", "repo"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for (tool, script) in [("xcodebuild", XCODEBUILD), ("xcrun", XCRUN), ("maestro", MAESTRO)] {
            let path = dir.join("bin").join(tool);
            fs::write(&path, script).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let bench = Bench { dir };
        let repo = bench.dir.join("repo");
        bench.git(&bench.dir, &["init", "--quiet", "--bare", "-b", "main", "origin.git"]);
        bench.git(&repo, &["init", "--quiet", "-b", "main"]);
        bench.git(&repo, &["remote", "add", "origin", bench.dir.join("origin.git").to_str().unwrap()]);
        fs::create_dir_all(repo.join("App.xcodeproj/xcshareddata/xcschemes")).unwrap();
        fs::write(repo.join("App.xcodeproj/xcshareddata/xcschemes/App.xcscheme"), "<Scheme/>").unwrap();
        fs::create_dir_all(repo.join(".maestro/upgrade")).unwrap();
        fs::write(repo.join("version.txt"), "v0.1.0\n").unwrap();
        if seed_on_main {
            fs::write(repo.join(".maestro/upgrade/seed.yaml"), SEED).unwrap();
        } else {
            fs::write(repo.join(".maestro/keep"), "").unwrap();
        }
        bench.commit(&repo, "v0.1.0");
        bench.git(&repo, &["tag", "v0.1.0"]);
        bench.git(&repo, &["push", "--quiet", "origin", "main", "v0.1.0"]);
        bench.git(&repo, &["switch", "--quiet", "-c", "dev"]);
        fs::write(repo.join("version.txt"), "dev\n").unwrap();
        if !seed_on_main {
            fs::write(repo.join(".maestro/upgrade/seed.yaml"), SEED).unwrap();
        }
        if let Some(check) = check {
            fs::write(repo.join(".maestro/upgrade/check.yaml"), check).unwrap();
        }
        bench.commit(&repo, "dev");
        bench.git(&repo, &["push", "--quiet", "origin", "dev"]);
        bench
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = Command::new("git").args(["-c", "user.name=Bench", "-c", "user.email=bench@example.invalid"]).args(args).current_dir(cwd).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn commit(&self, repo: &Path, message: &str) {
        self.git(repo, &["add", "-A"]);
        self.git(repo, &["commit", "--quiet", "-m", message]);
    }

    fn run(&self, env: &[(&str, &str)]) -> (Output, String) {
        let path = format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap_or_default());
        let output = Command::new(env!("CARGO_BIN_EXE_factory"))
            .args(["upgrade", "check", "--repo-dir"])
            .arg(self.dir.join("repo"))
            .env("PATH", path)
            .env("STUB_LOG", self.dir.join("log"))
            .env("TMPDIR", self.dir.join("tmp"))
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        (output, text)
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.dir.join("log/calls")).unwrap_or_default().lines().map(str::to_string).collect()
    }

    fn last_line(output: &Output) -> String {
        String::from_utf8_lossy(&output.stdout).lines().rfind(|line| !line.trim().is_empty()).unwrap_or("").to_string()
    }

    fn dev_sha(&self) -> String {
        self.git(&self.dir.join("repo"), &["rev-parse", "--short=7", "origin/dev"])
    }

    /// Only the checkout itself is left in `git worktree list`.
    fn worktrees_cleaned(&self) -> bool {
        self.git(&self.dir.join("repo"), &["worktree", "list"]).lines().count() == 1
    }
}

#[test]
fn a_passing_check_runs_in_order() {
    let bench = Bench::new("pass", true, Some(CHECK));
    let (output, text) = bench.run(&[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert_eq!(Bench::last_line(&output), format!("upgrade check: passed, v0.1.0 to dev ({})", bench.dev_sha()));
    let calls = bench.calls();
    let expected = ["xcodebuild v0.1.0", "xcodebuild dev", "simctl create factory-upgrade-", "simctl boot UDID-UP", "maestro hierarchy", "simctl install v0.1.0", "maestro seed.yaml v0.1.0", "simctl install dev", "maestro check.yaml dev", "simctl delete UDID-UP"];
    let mut at = 0;
    for call in &calls {
        if at < expected.len() && call.starts_with(expected[at]) {
            at += 1;
        }
    }
    assert_eq!(at, expected.len(), "{calls:#?}");
    assert!(!calls.iter().any(|call| call.contains("uninstall")), "{calls:#?}");
    assert!(bench.worktrees_cleaned(), "{text}");
}

#[test]
fn a_failed_check_fails_and_names_its_report() {
    let bench = Bench::new("fail", true, Some(CHECK));
    let (output, text) = bench.run(&[("STUB_MAESTRO_FAIL", "check")]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    let line = Bench::last_line(&output);
    assert!(line.starts_with("upgrade check: failed at the check:"), "{line}");
    assert!(line.contains("build/upgrade/check"), "{line}");
}

#[test]
fn the_simulator_goes_whatever_happens() {
    for (name, env, code) in [("seed", ("STUB_MAESTRO_FAIL", "seed"), 1), ("check", ("STUB_MAESTRO_FAIL", "check"), 1), ("build", ("STUB_BUILD_FAIL", "dev"), 75)] {
        let bench = Bench::new(&format!("goes-{name}"), true, Some(CHECK));
        let (output, text) = bench.run(&[env]);
        assert_eq!(output.status.code(), Some(code), "{name}: {text}");
        let calls = bench.calls();
        if calls.iter().any(|call| call.starts_with("simctl create")) {
            assert_eq!(calls.last().map(String::as_str), Some("simctl delete UDID-UP"), "{name}: {calls:#?}");
        }
        assert!(bench.worktrees_cleaned(), "{name}: {text}");
    }
    let bench = Bench::new("goes-couldnt", true, Some(CHECK));
    let (output, _) = bench.run(&[("STUB_BUILD_FAIL", "dev")]);
    assert!(Bench::last_line(&output).starts_with("upgrade check: couldn't run:"), "{}", Bench::last_line(&output));
}

#[test]
fn no_check_flow_skips_before_building() {
    let bench = Bench::new("no-check", true, None);
    let (output, text) = bench.run(&[]);
    assert_eq!(output.status.code(), Some(3), "{text}");
    assert_eq!(Bench::last_line(&output), "upgrade check: skipped: dev has no .maestro/upgrade/check.yaml");
    assert!(!bench.calls().iter().any(|call| call.starts_with("xcodebuild") || call.starts_with("simctl create")), "{:#?}", bench.calls());
}

#[test]
fn the_dev_seed_stands_in_for_a_missing_tag_seed() {
    let bench = Bench::new("fallback", false, Some(CHECK));
    let (output, text) = bench.run(&[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(Bench::last_line(&output).ends_with(", seeded with dev's seed flow"), "{}", Bench::last_line(&output));
    assert!(bench.calls().iter().any(|call| call == "maestro seed.yaml dev"), "{:#?}", bench.calls());

    let failing = Bench::new("fallback-fails", false, Some(CHECK));
    let (output, text) = failing.run(&[("STUB_MAESTRO_FAIL", "seed")]);
    assert_eq!(output.status.code(), Some(3), "{text}");
    assert!(Bench::last_line(&output).starts_with("upgrade check: skipped:"), "{}", Bench::last_line(&output));
}

#[test]
fn a_check_flow_that_clears_state_fails() {
    let bench = Bench::new("clears", true, Some("appId: com.example.app\n---\n- launchApp:\n    clearState: true\n"));
    let (output, text) = bench.run(&[]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert_eq!(Bench::last_line(&output), "upgrade check: failed at the check flow: it clears the app's state");
    assert!(!bench.calls().iter().any(|call| call.starts_with("xcodebuild")), "{:#?}", bench.calls());
}

#[test]
fn no_release_skips() {
    let bench = Bench::new("no-release", true, Some(CHECK));
    bench.git(&bench.dir.join("repo"), &["push", "--quiet", "origin", ":refs/tags/v0.1.0"]);
    bench.git(&bench.dir.join("repo"), &["tag", "-d", "v0.1.0"]);
    let (output, text) = bench.run(&[]);
    assert_eq!(output.status.code(), Some(3), "{text}");
    assert!(Bench::last_line(&output).starts_with("upgrade check: skipped:"), "{}", Bench::last_line(&output));
}

#[test]
fn a_check_flow_with_launch_arguments_fails() {
    let bench = Bench::new("arguments", true, Some("appId: com.example.app\n---\n- launchApp:\n    arguments:\n      store: memory\n- assertVisible: \"Saved\"\n"));
    let (output, text) = bench.run(&[]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert_eq!(Bench::last_line(&output), "upgrade check: failed at the check flow: it launches the app with arguments, so it may not read the app's real data");
    assert!(!bench.calls().iter().any(|call| call.starts_with("xcodebuild")), "{:#?}", bench.calls());
}

#[test]
fn a_failed_build_keeps_its_log() {
    let bench = Bench::new("build-log", true, Some(CHECK));
    let (output, text) = bench.run(&[("STUB_BUILD_FAIL", "dev")]);
    assert_eq!(output.status.code(), Some(75), "{text}");
    let line = Bench::last_line(&output);
    assert!(line.contains("error: cannot find 'Foo' in scope"), "{line}");
    assert!(line.contains("build/upgrade/build-to.log"), "{line}");
    let log = fs::read_to_string(bench.dir.join("repo/build/upgrade/build-to.log")).unwrap_or_default();
    assert!(log.contains("** BUILD FAILED **"), "{log}");
}

#[test]
fn an_interrupted_run_is_swept_up() {
    let bench = Bench::new("sweep", true, Some(CHECK));
    let mut gone = Command::new("true").spawn().unwrap();
    let dead = gone.id();
    gone.wait().unwrap();
    let live = std::process::id();
    let tmp = bench.dir.join("tmp");
    let left = tmp.join(format!("factory-upgrade-{dead}"));
    fs::create_dir_all(left.join("build-from")).unwrap();
    bench.git(&bench.dir.join("repo"), &["worktree", "add", "--quiet", "--detach", left.join("from").to_str().unwrap(), "v0.1.0"]);
    for keep in [format!("factory-upgrade-{live}"), "factory-upgrade-notes".to_string()] {
        fs::create_dir_all(tmp.join(keep)).unwrap();
    }
    let devices = format!(
        r#"{{"devices":{{"com.apple.CoreSimulator.SimRuntime.iOS-27-2":[{{"name":"factory-upgrade-{dead}","udid":"UDID-OLD","state":"Booted"}},{{"name":"factory-upgrade-{live}","udid":"UDID-LIVE","state":"Booted"}}]}}}}"#
    );
    let (output, text) = bench.run(&[("STUB_DEVICES", devices.as_str())]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    let calls = bench.calls();
    assert!(calls.iter().any(|call| call == "simctl delete UDID-OLD"), "{calls:#?}");
    assert!(!calls.iter().any(|call| call.contains("UDID-LIVE")), "{calls:#?}");
    assert!(!left.exists(), "{text}");
    assert!(tmp.join(format!("factory-upgrade-{live}")).exists() && tmp.join("factory-upgrade-notes").exists(), "{text}");
    assert!(bench.worktrees_cleaned(), "{text}");
}
