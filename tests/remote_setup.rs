//! The setup commands of lending: `factory remote key`, `add` and `check`.
//! `ssh-keygen`, `ssh-keyscan` and the tools the probe reads are stubs,
//! first on `PATH`, so no real key is ever made. The lent Mac, `m`, is
//! `factory remote serve` behind a stub `ssh`, with a home and stub tools of
//! its own.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde::Deserialize;

/// Logs each call with every argument in brackets, so an empty one shows.
/// `-lf -` prints a fingerprint for the known_hosts line on stdin.
/// Otherwise it makes a dummy key pair at `-f`, the private half with the
/// mode it gets by default, and says what ssh-keygen says on stdout.
const SSH_KEYGEN: &str = r#"#!/bin/sh
for arg; do printf '[%s]' "$arg"; done >> "$STUB_LOG/ssh-keygen"
echo >> "$STUB_LOG/ssh-keygen"
if [ "$*" = "-lf -" ]; then
  read -r host type key
  echo "256 SHA256:StubHostKeyPrint $host (ED25519)"
  exit 0
fi
file=""; comment=""
while [ $# -gt 0 ]; do
  case "$1" in
    -f) file="$2"; shift 2 ;;
    -C) comment="$2"; shift 2 ;;
    *) shift ;;
  esac
done
printf '%s\n' '-----BEGIN OPENSSH PRIVATE KEY-----' 'c3R1YiBrZXk=' '-----END OPENSSH PRIVATE KEY-----' > "$file"
echo "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIStudioStubKey $comment" > "$file.pub"
echo "Generating public/private ed25519 key pair."
echo "Your identification has been saved in $file"
"#;

/// Answers with the host's key, as `ssh-keyscan` does, and its comment on stderr.
const SSH_KEYSCAN: &str = r##"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_LOG/ssh-keyscan"
for host; do :; done
echo "# $host:22 SSH-2.0-OpenSSH_9.9" >&2
echo "$host ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMacStubHostKey"
"##;

/// Stands in for `ssh` to the lent Mac, and logs its arguments. It runs
/// `factory remote serve` there for the command in its last argument, as
/// the forced command would, with the Mac's home, stubs, log and temporary
/// folder. `STUB_SSH=refused` fails as `ssh` does when Remote Login is off.
const SSH: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_LOG/ssh"
for last; do :; done
if [ "${STUB_SSH:-}" = refused ]; then
  echo "ssh: connect to host m port 22: Connection refused" >&2
  exit 255
fi
env SSH_ORIGINAL_COMMAND="$last" FACTORY_HOME="$STUB_MAC_HOME" PATH="$STUB_MAC_PATH" STUB_LOG="$STUB_MAC_LOG" TMPDIR="$STUB_MAC_TMP" \
  "$STUB_FACTORY" remote serve
"#;

/// Lists `factory-sim-1` to `-3` on iOS 27.2. Logs every call.
const XCRUN: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_LOG/xcrun"
if [ "$*" = "simctl list devices available -j" ]; then
  cat <<'EOF'
{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-27-2":[
  {"name":"factory-sim-1","udid":"UDID-1","state":"Shutdown","isAvailable":true},
  {"name":"factory-sim-2","udid":"UDID-2","state":"Shutdown","isAvailable":true},
  {"name":"factory-sim-3","udid":"UDID-3","state":"Shutdown","isAvailable":true}]}}
EOF
fi
exit 0
"#;

/// Says its version. Anything else is logged, and fails: nothing here may run flows.
const MAESTRO: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo 2.12.1
  exit 0
fi
printf '%s\n' "$*" >> "$STUB_LOG/maestro"
exit 1
"#;

/// The Studio's Xcode.
const XCODEBUILD: &str = "#!/bin/sh\necho 'Xcode 27.2'\necho 'Build version 27B52'\n";

/// The lent Mac's Xcode: the Studio's, unless `STUB_MAC_XCODE` says another.
const MAC_XCODEBUILD: &str = "#!/bin/sh\necho 'Xcode 27.2'\necho \"Build version ${STUB_MAC_XCODE:-27B52}\"\n";

/// 82% idle, in two samples a second apart, like `top -l 2` but quicker.
const TOP: &str = "#!/bin/sh\necho 'CPU usage: 10.0% user, 8.0% sys, 82.0% idle'\nsleep 1\necho 'CPU usage: 10.0% user, 8.0% sys, 82.0% idle'\n";

/// Memory pressure level 1, normal.
const SYSCTL: &str = "#!/bin/sh\necho 1\n";

/// What `remote key` prints before the public key.
const FORCED: &str = r#"restrict,command="/usr/local/bin/factory remote serve" "#;

/// The line the stub `ssh-keyscan` gives for `m`.
const HOST_KEY: &str = "m ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMacStubHostKey";

/// The folders a system's `PATH` has after the stubs.
const SYSTEM_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

#[derive(Deserialize, Debug, PartialEq)]
struct RemoteHost {
    host: String,
    user: String,
    slots: u32,
}

#[derive(Deserialize, Default)]
struct Config {
    #[serde(default)]
    remote_simulators: Vec<RemoteHost>,
}

fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

struct Bench {
    dir: PathBuf,
}

impl Bench {
    /// Stub tools and an empty home for the Studio, and the same for the lent Mac.
    fn new(name: &str) -> Bench {
        let dir = std::env::temp_dir().join(format!("factory-remote-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["bin", "log", "home", "mac/bin", "mac/log", "mac/home", "mac/tmp"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for (tool, script) in [("ssh-keygen", SSH_KEYGEN), ("ssh-keyscan", SSH_KEYSCAN), ("xcrun", XCRUN), ("maestro", MAESTRO), ("xcodebuild", XCODEBUILD), ("top", TOP), ("sysctl", SYSCTL)] {
            executable(&dir.join("bin").join(tool), script);
        }
        for (tool, script) in [("xcrun", XCRUN), ("maestro", MAESTRO), ("xcodebuild", MAC_XCODEBUILD), ("top", TOP), ("sysctl", SYSCTL)] {
            executable(&dir.join("mac/bin").join(tool), script);
        }
        executable(&dir.join("ssh"), SSH);
        Bench { dir }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }

    /// Lends `m` to the Studio, as `r`, with this many simulators.
    fn lend(&self, slots: u32) {
        fs::write(self.path("home/config.yaml"), format!("remote_simulators: [{{ host: m, user: r, slots: {slots} }}]\n")).unwrap();
    }

    /// Runs `factory` on the Studio with `stdin`, or none.
    fn studio(&self, args: &[&str], stdin: Option<&str>, env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_factory"));
        command
            .args(args)
            .env("PATH", format!("{}:{SYSTEM_PATH}", self.path("bin").display()))
            .env("FACTORY_HOME", self.path("home"))
            .env("STUB_LOG", self.path("log"))
            .env("FACTORY_SSH", self.path("ssh"))
            .env("STUB_FACTORY", env!("CARGO_BIN_EXE_factory"))
            .env("STUB_MAC_HOME", self.path("mac/home"))
            .env("STUB_MAC_PATH", format!("{}:{SYSTEM_PATH}", self.path("mac/bin").display()))
            .env("STUB_MAC_LOG", self.path("mac/log"))
            .env("STUB_MAC_TMP", self.path("mac/tmp"))
            .env_remove("STUB_SSH")
            .env_remove("STUB_MAC_XCODE");
        for (key, value) in env {
            command.env(key, value);
        }
        run(command, stdin)
    }

    /// A copy of the program, at `<name>/factory` with this mode, so the
    /// Mac's check can find its own file writable or not. The one cargo
    /// built is left alone, since the other tests run it at the same time.
    fn factory_copy(&self, name: &str, mode: u32) -> PathBuf {
        fs::create_dir_all(self.path(name)).unwrap();
        let copy = self.path(&format!("{name}/factory"));
        fs::copy(env!("CARGO_BIN_EXE_factory"), &copy).unwrap();
        fs::set_permissions(&copy, fs::Permissions::from_mode(mode)).unwrap();
        copy
    }

    /// Runs `program remote check` on the lent Mac, as the user `runner`,
    /// with `Users/` here for `/Users` and `key` for its key file.
    fn mac_check(&self, program: &Path) -> Output {
        let mut command = Command::new(program);
        command
            .args(["remote", "check"])
            .env("PATH", format!("{}:{SYSTEM_PATH}", self.path("mac/bin").display()))
            .env("FACTORY_HOME", self.path("mac/home"))
            .env("STUB_LOG", self.path("mac/log"))
            .env("USER", "runner")
            .env("FACTORY_TEST_USERS_DIR", self.path("Users"))
            .env("FACTORY_TEST_KEY_FILE", self.path("key"));
        run(command, None)
    }

    fn log(&self, rel: &str) -> Vec<String> {
        fs::read_to_string(self.path(rel)).unwrap_or_default().lines().map(str::to_string).collect()
    }

    fn config(&self) -> Config {
        match fs::read_to_string(self.path("home/config.yaml")) {
            Ok(text) => serde_yaml_ng::from_str(&text).unwrap(),
            Err(_) => Config::default(),
        }
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        // A home made unreadable has to be readable again to be removed.
        let _ = Command::new("/bin/chmod").arg("-R").arg("u+rwx").arg(&self.dir).status();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn run(mut command: Command, stdin: Option<&str>) -> Output {
    command.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    if let Some(text) = stdin {
        child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    }
    child.wait_with_output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn text(output: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

fn host(name: &str, user: &str, slots: u32) -> RemoteHost {
    RemoteHost { host: name.into(), user: user.into(), slots }
}

#[test]
fn add_again_keeps_a_pause() {
    let bench = Bench::new("add-paused");
    fs::write(bench.path("home/config.yaml"), "remote_simulators: [{ host: m, user: r, slots: 3, paused: true }]\n").unwrap();
    let again = bench.studio(&["remote", "add", "m", "--user", "r", "--slots", "2", "--yes"], None, &[]);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again));
    let config = fs::read_to_string(bench.path("home/config.yaml")).unwrap();
    assert!(config.contains("paused: true") && config.contains("slots: 2"), "{config}");
}

#[test]
fn pause_and_resume_from_the_command_line() {
    let bench = Bench::new("pause");
    fs::write(bench.path("home/config.yaml"), "remote_simulators: [{ host: m, user: r, slots: 3 }]\n").unwrap();
    let paused = bench.studio(&["remote", "pause", "m"], None, &[]);
    assert_eq!(paused.status.code(), Some(0), "{}", text(&paused));
    assert!(fs::read_to_string(bench.path("home/config.yaml")).unwrap().contains("paused: true"));
    let resumed = bench.studio(&["remote", "resume", "m"], None, &[]);
    assert_eq!(resumed.status.code(), Some(0), "{}", text(&resumed));
    assert!(!fs::read_to_string(bench.path("home/config.yaml")).unwrap().contains("paused"));
    let unknown = bench.studio(&["remote", "pause", "nope"], None, &[]);
    assert_eq!(unknown.status.code(), Some(2), "{}", text(&unknown));
    assert!(text(&unknown).contains("nope is not in remote_simulators"), "{}", text(&unknown));
}

#[test]
fn pause_and_resume_here_from_the_command_line() {
    let bench = Bench::new("pause-here");
    fs::write(bench.path("home/config.yaml"), "remote_simulators: [{ host: m, user: r, slots: 3 }]\n").unwrap();
    let paused = bench.studio(&["remote", "pause", "--here"], None, &[]);
    assert_eq!(paused.status.code(), Some(0), "{}", text(&paused));
    assert!(fs::read_to_string(bench.path("home/config.yaml")).unwrap().contains("here_paused: true"));
    let resumed = bench.studio(&["remote", "resume", "--here"], None, &[]);
    assert_eq!(resumed.status.code(), Some(0), "{}", text(&resumed));
    assert!(!fs::read_to_string(bench.path("home/config.yaml")).unwrap().contains("here_paused"));
    assert_eq!(bench.studio(&["remote", "pause", "m", "--here"], None, &[]).status.code(), Some(2));
    assert_eq!(bench.studio(&["remote", "pause"], None, &[]).status.code(), Some(2));
}

#[test]
fn key_makes_one_key_and_prints_the_line() {
    let bench = Bench::new("key");
    let name = String::from_utf8(Command::new("hostname").arg("-s").output().unwrap().stdout).unwrap().trim().to_string();
    let key = bench.path("home/remote/id_ed25519");

    let first = bench.studio(&["remote", "key"], None, &[]);
    assert_eq!(first.status.code(), Some(0), "{}", text(&first));
    let printed = stdout(&first);
    let lines: Vec<&str> = printed.lines().collect();
    assert_eq!(lines.len(), 1, "{printed}");
    assert!(lines[0].starts_with(&format!("{FORCED}ssh-ed25519 ")), "{printed}");
    assert_eq!(lines[0], format!("{FORCED}ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIStudioStubKey factory-{name}"));
    assert!(!text(&first).contains("PRIVATE KEY"), "{}", text(&first));
    assert_eq!(bench.log("log/ssh-keygen"), [format!("[-t][ed25519][-N][][-f][{}][-C][factory-{name}]", key.display())]);
    assert_eq!(mode(&key), 0o600);
    assert_eq!(mode(&bench.path("home/remote")), 0o700);

    // The key is there now: it's printed again, not made again.
    let second = bench.studio(&["remote", "key"], None, &[]);
    assert_eq!(second.status.code(), Some(0), "{}", text(&second));
    assert_eq!(stdout(&second), printed);
    assert_eq!(bench.log("log/ssh-keygen").len(), 1);
}

#[test]
fn add_records_the_host_key_only_after_yes() {
    let bench = Bench::new("add");
    let add = ["remote", "add", "m", "--user", "r", "--slots", "3"];

    // No: nothing is written, and the Mac isn't asked anything.
    let no = bench.studio(&add, Some("n\n"), &[]);
    assert_eq!(no.status.code(), Some(1), "{}", text(&no));
    let said = stdout(&no);
    assert!(said.contains("SHA256:StubHostKeyPrint m (ED25519)"), "{said}");
    assert!(said.contains("Trust this host key? [y/N] "), "{said}");
    assert!(!bench.path("home/remote").exists());
    assert!(!bench.path("home/config.yaml").exists());
    assert!(bench.log("log/ssh").is_empty(), "{:?}", bench.log("log/ssh"));
    assert_eq!(bench.log("log/ssh-keyscan"), ["-t ed25519 m"]);
    assert_eq!(bench.log("log/ssh-keygen"), ["[-lf][-]"]);

    // Yes: the host key is kept, the probe answers, and the Mac is in the config.
    let yes = bench.studio(&add, Some("y\n"), &[]);
    assert_eq!(yes.status.code(), Some(0), "{}", text(&yes));
    let said = stdout(&yes);
    assert!(said.contains("SHA256:StubHostKeyPrint m (ED25519)"), "{said}");
    for version in ["xcode: 27B52", "runtime: 27.2", "maestro: 2.12.1"] {
        assert!(said.lines().any(|line| line == version), "{version}: {said}");
    }
    assert_eq!(fs::read_to_string(bench.path("home/remote/known_hosts")).unwrap(), format!("{HOST_KEY}\n"));
    assert_eq!(bench.config().remote_simulators, [host("m", "r", 3)]);
    let ssh = bench.log("log/ssh");
    assert!(ssh.len() == 1 && ssh[0].ends_with(" r@m probe"), "{ssh:?}");

    // --yes skips the question, not the fingerprint. The entry is replaced,
    // and the host key is kept once.
    let again = bench.studio(&["remote", "add", "m", "--user", "r", "--slots", "2", "--yes"], None, &[]);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again));
    let said = stdout(&again);
    assert!(said.contains("SHA256:StubHostKeyPrint m (ED25519)"), "{said}");
    assert!(!said.contains("Trust this host key?"), "{said}");
    assert_eq!(fs::read_to_string(bench.path("home/remote/known_hosts")).unwrap(), format!("{HOST_KEY}\n"));
    assert_eq!(bench.config().remote_simulators, [host("m", "r", 2)]);
    assert!(bench.log("log/ssh").iter().all(|call| call.ends_with(" probe")), "{:?}", bench.log("log/ssh"));

    // No slots would lend nothing.
    let none = bench.studio(&["remote", "add", "m", "--user", "r", "--slots", "0", "--yes"], None, &[]);
    assert_eq!(none.status.code(), Some(2), "{}", text(&none));
    assert_eq!(bench.config().remote_simulators, [host("m", "r", 2)]);
}

#[test]
fn add_keeps_a_mac_that_does_not_answer() {
    // A Mac asleep during setup is normal: its host key and entry stay.
    let bench = Bench::new("add-asleep");
    let output = bench.studio(&["remote", "add", "m", "--user", "r", "--slots", "3", "--yes"], None, &[("STUB_SSH", "refused")]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(stdout(&output).contains("Remote Login off"), "{}", text(&output));
    assert_eq!(fs::read_to_string(bench.path("home/remote/known_hosts")).unwrap(), format!("{HOST_KEY}\n"));
    assert_eq!(bench.config().remote_simulators, [host("m", "r", 3)]);
}

#[test]
fn check_from_the_studio_compares_without_running() {
    let bench = Bench::new("check-studio");
    bench.lend(3);

    let output = bench.studio(&["remote", "check", "m"], None, &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let said = stdout(&output);
    for line in ["protocol: 1", "xcode: 27B52", "runtime: 27.2", "maestro: 2.12.1", "simulators: 3", "busy: false"] {
        assert!(said.lines().any(|printed| printed == line), "{line}: {said}");
    }
    assert_eq!(said.lines().last(), Some("lendable: 3 simulators"), "{said}");

    // Another Xcode there: the probe still prints, with why it isn't lent.
    let output = bench.studio(&["remote", "check", "m"], None, &[("STUB_MAC_XCODE", "27B60")]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let said = stdout(&output);
    assert!(said.lines().any(|line| line == "xcode: 27B60"), "{said}");
    assert_eq!(said.lines().last(), Some("not lendable: Xcode 27B60 there, 27B52 here"), "{said}");

    // No probe at all fails.
    let output = bench.studio(&["remote", "check", "m"], None, &[("STUB_SSH", "refused")]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(stdout(&output).contains("Remote Login off"), "{}", text(&output));

    // It only ever asks for the probe. Nothing ran on the Mac.
    let ssh = bench.log("log/ssh");
    assert_eq!(ssh.len(), 3, "{ssh:?}");
    assert!(ssh.iter().all(|call| call.ends_with(" r@m probe")), "{ssh:?}");
    assert!(bench.log("mac/log/maestro").is_empty(), "{:?}", bench.log("mac/log/maestro"));
    assert!(bench.log("mac/log/xcrun").iter().all(|call| call == "simctl list devices available -j"), "{:?}", bench.log("mac/log/xcrun"));
    assert_eq!(fs::read_dir(bench.path("mac/tmp")).unwrap().count(), 0);

    // A Mac that wasn't added can't be checked.
    let output = bench.studio(&["remote", "check", "other"], None, &[]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    assert!(text(&output).contains("factory remote add"), "{}", text(&output));
}

#[test]
fn check_on_the_mac_fails_on_a_readable_home() {
    let bench = Bench::new("check-mac");
    for home in ["Users/Shared", "Users/runner", "Users/other"] {
        fs::create_dir_all(bench.path(home)).unwrap();
    }
    let key = bench.path("key");
    fs::write(&key, format!("{FORCED}ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIStudioStubKey factory-studio\n")).unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    let users = bench.path("Users");
    let line = |output: &Output, start: &str| stdout(output).lines().find(|line| line.starts_with(start)).map(str::to_string);

    // Another user's home can be read.
    let output = bench.mac_check(&bench.factory_copy("first", 0o755));
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let said = stdout(&output);
    assert!(said.lines().any(|line| line == "xcode: 27B52"), "{said}");
    assert!(said.lines().any(|line| line == "simulators: 3"), "{said}");
    assert_eq!(line(&output, "FAIL: these homes"), Some(format!("FAIL: these homes in {} are readable: other", users.display())), "{said}");

    // Only Shared and the runner's own home: that check passes. This test
    // owns the binary and the key file, so it can write both.
    fs::remove_dir(bench.path("Users/other")).unwrap();
    let writable = bench.factory_copy("second", 0o755);
    let output = bench.mac_check(&writable);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert_eq!(line(&output, "pass: no other home"), Some(format!("pass: no other home in {} is readable", users.display())), "{}", text(&output));
    assert_eq!(line(&output, "FAIL: the binary"), Some(format!("FAIL: the binary {} is writable", writable.display())), "{}", text(&output));
    assert_eq!(line(&output, "FAIL: the key file"), Some(format!("FAIL: the key file {} is writable", key.display())), "{}", text(&output));

    // A binary and a key file that this user can't write, and a home it
    // can't read: every check passes.
    let copy = bench.factory_copy("read-only", 0o555);
    fs::set_permissions(&key, fs::Permissions::from_mode(0o444)).unwrap();
    fs::create_dir(bench.path("Users/other")).unwrap();
    fs::set_permissions(bench.path("Users/other"), fs::Permissions::from_mode(0o000)).unwrap();
    let output = bench.mac_check(&copy);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let checks: Vec<String> = stdout(&output).lines().filter(|line| line.starts_with("pass: ") || line.starts_with("FAIL: ")).map(str::to_string).collect();
    assert_eq!(
        checks,
        [
            format!("pass: no other home in {} is readable", users.display()),
            format!("pass: the binary {} is not writable", copy.display()),
            format!("pass: the key file {} is not writable", key.display()),
        ]
    );

    // A missing key file fails too.
    fs::remove_file(&key).unwrap();
    let output = bench.mac_check(&copy);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert_eq!(line(&output, "FAIL: the key file"), Some(format!("FAIL: the key file {} is missing", key.display())), "{}", text(&output));
}


#[test]
fn checking_a_writable_binary_leaves_it_runnable() {
    // On macOS a program file opened for writing can be killed the next
    // time it starts. The check asks whether it could write the file
    // without opening it, so the same file starts again.
    let bench = Bench::new("check-runnable");
    fs::create_dir_all(bench.path("Users/runner")).unwrap();
    fs::write(bench.path("key"), "k\n").unwrap();
    let writable = bench.factory_copy("writable", 0o755);
    for run in 1..=2 {
        let output = bench.mac_check(&writable);
        assert_eq!(output.status.code(), Some(1), "run {run}: {:?} {}", output.status, text(&output));
        assert!(stdout(&output).contains(&format!("FAIL: the binary {} is writable", writable.display())), "run {run}: {}", text(&output));
    }
    let mut again = Command::new(&writable);
    again.arg("--version");
    let version = run(again, None);
    assert_eq!(version.status.code(), Some(0), "{:?} {}", version.status, text(&version));
}
