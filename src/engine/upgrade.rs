//! `factory upgrade check`: does the data the last release saved still load
//! in `dev`'s build? It installs the release on a temporary simulator, saves
//! data with the release's seed flow, installs `dev`'s build over it, and
//! looks for that data with `dev`'s check flow.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;
use serde_json::Value;

use super::capacity;
use super::util;
use super::workflow::SimulatorKind;

/// Where each version's seed and check flows are, relative to the repository.
const SEED: &str = ".maestro/upgrade/seed.yaml";
const CHECK: &str = ".maestro/upgrade/check.yaml";

/// The newest release among these tags: the highest `v<major>.<minor>.<patch>`
/// by number. A tag of any other shape, a pre-release included, is not a
/// release.
pub fn newest_release(tags: &[String]) -> Option<String> {
    let version = |tag: &str| -> Option<(u64, u64, u64)> {
        let mut parts = tag.strip_prefix('v')?.split('.').map(|part| part.parse::<u64>().ok());
        let found = (parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(found)
    };
    tags.iter().filter_map(|tag| Some((version(tag)?, tag))).max_by_key(|(version, _)| *version).map(|(_, tag)| tag.clone())
}

/// The project to build and its scheme: the only `.xcodeproj` at `root`, and
/// the only shared scheme in it. Anything else is why the check couldn't run.
pub fn project_and_scheme(root: &Path) -> Result<(String, String), String> {
    let names = |dir: &Path, suffix: &str| -> Vec<String> {
        let mut found: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|entry| entry.file_name().to_str().map(str::to_string)).filter(|name| name.ends_with(suffix)).collect();
        found.sort();
        found
    };
    let projects = names(root, ".xcodeproj");
    let project = match projects.as_slice() {
        [one] => one.clone(),
        [] => return Err("there is no .xcodeproj at the root".to_string()),
        many => return Err(format!("there is more than one .xcodeproj at the root: {}", many.join(", "))),
    };
    let schemes: Vec<String> = names(&root.join(&project).join("xcshareddata/xcschemes"), ".xcscheme").into_iter().map(|name| name.trim_end_matches(".xcscheme").to_string()).collect();
    match schemes.as_slice() {
        [one] => Ok((project, one.clone())),
        [] => Err(format!("{project} has no shared scheme")),
        many => Err(format!("{project} has more than one shared scheme: {}", many.join(", "))),
    }
}

/// Whether a flow clears the app's state or keychain, which would wipe the
/// data a check flow is there to find: `clearState` or `clearKeychain` as a
/// command, or as an option set to true.
pub fn clears_state(flow: &str) -> bool {
    const CLEARS: [&str; 2] = ["clearState", "clearKeychain"];
    fn walk(value: &Value) -> bool {
        match value {
            Value::Array(items) => items.iter().any(|item| matches!(item, Value::String(command) if CLEARS.contains(&command.as_str())) || walk(item)),
            Value::Object(map) => map.iter().any(|(key, value)| (CLEARS.contains(&key.as_str()) && value != &Value::Bool(false)) || walk(value)),
            _ => false,
        }
    }
    crate::yaml::documents(flow).map(|documents| documents.iter().any(walk)).unwrap_or(false)
}

/// Whether a flow launches the app with arguments, as a test mode such as
/// fixtures or an in-memory store does. A check flow launched that way may
/// not read what the release saved.
pub fn launches_with_arguments(flow: &str) -> bool {
    fn given(arguments: &Value) -> bool {
        match arguments {
            Value::Null => false,
            Value::Object(map) => !map.is_empty(),
            Value::Array(items) => !items.is_empty(),
            _ => true,
        }
    }
    fn walk(value: &Value) -> bool {
        match value {
            Value::Array(items) => items.iter().any(walk),
            Value::Object(map) => map.iter().any(|(key, value)| (key == "launchApp" && value.get("arguments").is_some_and(given)) || walk(value)),
            _ => false,
        }
    }
    crate::yaml::documents(flow).map(|documents| documents.iter().any(walk)).unwrap_or(false)
}

/// Where the seed flow comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedFrom {
    /// The release tag's own seed, which matches its screens.
    Tag,
    /// The newer version's seed, tried on the release when it has none.
    To,
}

/// The release's seed when it has one, else the newer version's, else none.
pub fn seed_from(tag_has_seed: bool, to_has_seed: bool) -> Option<SeedFrom> {
    match (tag_has_seed, to_has_seed) {
        (true, _) => Some(SeedFrom::Tag),
        (false, true) => Some(SeedFrom::To),
        (false, false) => None,
    }
}

/// How an upgrade check ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Passed { from: String, to: String, sha: String, fallback: bool },
    Failed { step: &'static str, reason: String },
    Skipped(String),
    CouldNotRun(String),
}

impl Verdict {
    /// The result line, the last thing the command prints.
    pub fn line(&self) -> String {
        match self {
            Verdict::Passed { from, to, sha, fallback } => {
                let seeded = if *fallback { format!(", seeded with {to}'s seed flow") } else { String::new() };
                format!("upgrade check: passed, {from} to {to} ({sha}){seeded}")
            }
            Verdict::Failed { step, reason } => format!("upgrade check: failed at {step}: {reason}"),
            Verdict::Skipped(reason) => format!("upgrade check: skipped: {reason}"),
            Verdict::CouldNotRun(reason) => format!("upgrade check: couldn't run: {reason}"),
        }
    }

    /// 0 passed, 1 failed, 3 skipped, 75 couldn't run.
    pub fn exit_code(&self) -> u8 {
        match self {
            Verdict::Passed { .. } => 0,
            Verdict::Failed { .. } => 1,
            Verdict::Skipped(_) => 3,
            Verdict::CouldNotRun(_) => 75,
        }
    }
}


/// Runs `program` in `dir`, and gives whether it succeeded and its output,
/// both streams. None when it can't be started.
fn run(dir: &Path, program: &str, args: &[&str]) -> Option<(bool, String)> {
    let output = Command::new(program).args(args).current_dir(dir).env("MAESTRO_CLI_NO_ANALYTICS", "1").output().ok()?;
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    Some((output.status.success(), text))
}

/// The last line of a tool's output that says something.
fn last_said(text: &str) -> String {
    text.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or("it said nothing").to_string()
}

/// What `check` leaves behind and must take away however it ends: the two
/// worktrees and the simulator.
struct Leftovers {
    repo_dir: PathBuf,
    worktrees: Vec<PathBuf>,
    folder: PathBuf,
    simulator: Option<String>,
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        if let Some(udid) = self.simulator.take() {
            let _ = run(&self.repo_dir, "xcrun", &["simctl", "shutdown", &udid]);
            let _ = run(&self.repo_dir, "xcrun", &["simctl", "delete", &udid]);
        }
        for worktree in self.worktrees.drain(..) {
            let _ = run(&self.repo_dir, "git", &["worktree", "remove", "--force", &worktree.display().to_string()]);
        }
        let _ = run(&self.repo_dir, "git", &["worktree", "prune"]);
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// Takes away what an earlier check left when it was stopped before it could
/// clean up, once its process is gone: its simulator and its temporary
/// folder, both named `factory-upgrade-<pid>`. Then forgets the worktrees
/// that were in those folders.
fn sweep(repo_dir: &Path) {
    let gone = |name: &str| name.strip_prefix("factory-upgrade-").and_then(|pid| pid.parse::<u32>().ok()).is_some_and(|pid| pid != std::process::id() && !util::alive(pid));
    if let Ok(devices) = capacity::simctl_json("devices") {
        let lists = devices.get("devices").and_then(Value::as_object).into_iter().flat_map(|lists| lists.values());
        for device in lists.filter_map(Value::as_array).flatten() {
            let (Some(name), Some(udid)) = (device.get("name").and_then(Value::as_str), device.get("udid").and_then(Value::as_str)) else {
                continue;
            };
            if gone(name) {
                let _ = run(repo_dir, "xcrun", &["simctl", "shutdown", udid]);
                let _ = run(repo_dir, "xcrun", &["simctl", "delete", udid]);
            }
        }
    }
    for entry in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(gone) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let _ = run(repo_dir, "git", &["worktree", "prune"]);
}

/// The app a simulator build made, in its derived data folder.
fn built_app(derived: &Path) -> Option<PathBuf> {
    let products = derived.join("Build/Products");
    std::fs::read_dir(&products).ok()?.flatten().filter(|entry| entry.file_name().to_string_lossy().ends_with("-iphonesimulator")).find_map(|entry| {
        std::fs::read_dir(entry.path()).ok()?.flatten().map(|app| app.path()).find(|path| path.extension().is_some_and(|ext| ext == "app"))
    })
}

/// Does the data the last release saved still load in a newer build? See
/// the module's comment. `from` is the release tag, the newest `v*` tag on
/// `origin/main` when not given, and `to` is the newer ref, `origin/dev`
/// when not given. Every outcome is a `Verdict`. An `Err` is a bug or an
/// IO error, never a finding.
pub fn check(repo_dir: &Path, from: Option<&str>, to: Option<&str>) -> Result<Verdict> {
    let git = |args: &[&str]| run(repo_dir, "git", args);
    match git(&["fetch", "--quiet", "--tags", "origin"]) {
        Some((true, _)) => {}
        other => return Ok(Verdict::CouldNotRun(format!("origin couldn't be fetched: {}", last_said(&other.map(|(_, said)| said).unwrap_or_default())))),
    }
    let to_ref = to.unwrap_or("origin/dev");
    let to_name = to_ref.strip_prefix("origin/").unwrap_or(to_ref).to_string();
    let Some((true, sha)) = git(&["rev-parse", "--short=7", &format!("{to_ref}^{{commit}}")]) else {
        return Ok(Verdict::CouldNotRun(format!("{to_ref} isn't a commit here")));
    };
    let sha = sha.trim().to_string();
    let from = match from {
        Some(tag) => tag.to_string(),
        None => {
            let tags: Vec<String> = git(&["tag", "--merged", "origin/main", "--list", "v*"]).map(|(_, out)| out.lines().map(str::to_string).collect()).unwrap_or_default();
            match newest_release(&tags) {
                Some(tag) => tag,
                None => return Ok(Verdict::Skipped("there is no release tag v<major>.<minor>.<patch> on main yet".to_string())),
            }
        }
    };
    let show = |reference: &str, path: &str| git(&["show", &format!("{reference}:{path}")]).filter(|(ok, _)| *ok).map(|(_, text)| text);
    let Some(check_flow) = show(to_ref, CHECK) else {
        return Ok(Verdict::Skipped(format!("{to_name} has no {CHECK}")));
    };
    if clears_state(&check_flow) {
        return Ok(Verdict::Failed { step: "the check flow", reason: "it clears the app's state".to_string() });
    }
    if launches_with_arguments(&check_flow) {
        return Ok(Verdict::Failed { step: "the check flow", reason: "it launches the app with arguments, so it may not read the app's real data".to_string() });
    }
    let Some(seed) = seed_from(show(&from, SEED).is_some(), show(to_ref, SEED).is_some()) else {
        return Ok(Verdict::Skipped(format!("neither {from} nor {to_name} has {SEED}")));
    };
    if !matches!(run(repo_dir, "maestro", &["--version"]), Some((true, _))) {
        return Ok(Verdict::CouldNotRun("maestro isn't installed".to_string()));
    }

    // From here on, whatever is made is taken away by `leftovers` when this
    // returns, and by a later check's sweep when it is stopped first.
    sweep(repo_dir);
    let reports = repo_dir.join("build/upgrade");
    let _ = std::fs::remove_dir_all(&reports);
    let _ = std::fs::create_dir_all(&reports);
    let folder = std::env::temp_dir().join(format!("factory-upgrade-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder)?;
    let mut leftovers = Leftovers { repo_dir: repo_dir.to_path_buf(), worktrees: Vec::new(), folder: folder.clone(), simulator: None };
    let mut apps = Vec::new();
    for (name, reference) in [("from", from.as_str()), ("to", to_ref)] {
        let worktree = folder.join(name);
        match git(&["worktree", "add", "--quiet", "--detach", &worktree.display().to_string(), reference]) {
            Some((true, _)) => leftovers.worktrees.push(worktree.clone()),
            other => return Ok(Verdict::CouldNotRun(format!("{reference} couldn't be checked out: {}", last_said(&other.map(|(_, said)| said).unwrap_or_default())))),
        }
        let (project, scheme) = match project_and_scheme(&worktree) {
            Ok(found) => found,
            Err(why) => return Ok(Verdict::CouldNotRun(format!("{reference}: {why}"))),
        };
        let derived = folder.join(format!("build-{name}"));
        let built = run(&worktree, "xcodebuild", &["-project", &project, "-scheme", &scheme, "-destination", "generic/platform=iOS Simulator", "-derivedDataPath", &derived.display().to_string(), "-quiet", "CODE_SIGNING_ALLOWED=NO", "build"]);
        let log = format!("build/upgrade/build-{name}.log");
        if let Some((_, said)) = &built {
            let _ = std::fs::write(repo_dir.join(&log), said);
        }
        match (built, built_app(&derived)) {
            (Some((true, _)), Some(app)) => apps.push(app),
            (Some((true, _)), None) => return Ok(Verdict::CouldNotRun(format!("the {reference} build made no simulator app. Log: {log}"))),
            (Some((false, said)), _) => {
                let error = said.lines().map(str::trim).find(|line| line.contains("error:")).map_or_else(|| last_said(&said), str::to_string);
                return Ok(Verdict::CouldNotRun(format!("the {reference} build failed: {error}. Log: {log}")));
            }
            (None, _) => return Ok(Verdict::CouldNotRun("xcodebuild isn't installed".to_string())),
        }
    }

    let simulator = (|| -> Result<(String, String)> {
        let runtime = capacity::pool_runtime(&capacity::simctl_json("devices")?)?;
        let types = capacity::simctl_json("devicetypes")?;
        let types: Vec<Value> = types.get("devicetypes").and_then(Value::as_array).cloned().unwrap_or_default();
        let supported = capacity::supported_types(&types, &capacity::simctl_json("runtimes")?, &runtime);
        let device_type = capacity::device_type_for(&supported, SimulatorKind::Iphone).ok_or_else(|| anyhow::anyhow!("no iPhone simulator type for {runtime}"))?;
        Ok((device_type, runtime))
    })();
    let (device_type, runtime) = match simulator {
        Ok(found) => found,
        Err(e) => return Ok(Verdict::CouldNotRun(format!("{e:#}"))),
    };
    let name = format!("factory-upgrade-{}", std::process::id());
    let udid = match run(repo_dir, "xcrun", &["simctl", "create", &name, &device_type, &runtime]) {
        Some((true, out)) => out.trim().to_string(),
        other => return Ok(Verdict::CouldNotRun(format!("no simulator could be made: {}", last_said(&other.map(|(_, said)| said).unwrap_or_default())))),
    };
    leftovers.simulator = Some(udid.clone());
    let _ = run(repo_dir, "xcrun", &["simctl", "boot", &udid]);
    let _ = run(repo_dir, "xcrun", &["simctl", "bootstatus", &udid]);
    // Maestro installs its driver on first contact, which can fail a first
    // flow on a new simulator. Do that now, so the seed doesn't pay for it.
    let _ = run(repo_dir, "maestro", &["--device", &udid, "hierarchy"]);

    let install = |app: &Path| run(repo_dir, "xcrun", &["simctl", "install", &udid, &app.display().to_string()]);
    let flow = |worktree: &str, path: &str, step: &str| {
        let report = reports.join(step);
        let ok = matches!(run(repo_dir, "maestro", &["--device", &udid, "test", "--debug-output", &report.display().to_string(), &folder.join(worktree).join(path).display().to_string()]), Some((true, _)));
        (ok, format!("build/upgrade/{step}"))
    };

    match install(&apps[0]) {
        Some((true, _)) => {}
        other => return Ok(Verdict::CouldNotRun(format!("the {from} build didn't install: {}", last_said(&other.map(|(_, said)| said).unwrap_or_default())))),
    }
    let (seeded, report) = flow(if seed == SeedFrom::Tag { "from" } else { "to" }, SEED, "seed");
    if !seeded {
        return Ok(match seed {
            SeedFrom::Tag => Verdict::Failed { step: "the seed", reason: format!("{from}'s seed flow failed. Report: {report}") },
            SeedFrom::To => Verdict::Skipped(format!("{from} has no seed flow, and {to_name}'s failed on it, maybe for screens {from} doesn't have. Report: {report}")),
        });
    }
    match install(&apps[1]) {
        Some((true, _)) => {}
        other => return Ok(Verdict::Failed { step: "the update install", reason: last_said(&other.map(|(_, said)| said).unwrap_or_default()) }),
    }
    let (checked, report) = flow("to", CHECK, "check");
    if !checked {
        return Ok(Verdict::Failed { step: "the check", reason: format!("{to_name}'s check flow failed after the update. Report: {report}") });
    }
    drop(leftovers);
    Ok(Verdict::Passed { from, to: to_name, sha, fallback: seed == SeedFrom::To })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("factory-upgrade-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_newest_release_is_by_number() {
        let tags = ["v0.1.2", "v0.10.0", "v0.2.1", "nightly", "v1.0.0-beta"].map(String::from);
        assert_eq!(newest_release(&tags).as_deref(), Some("v0.10.0"));
        assert_eq!(newest_release(&[]), None);
    }

    #[test]
    fn the_project_and_scheme_are_the_only_ones() {
        let root = scratch("one");
        std::fs::create_dir_all(root.join("App.xcodeproj/xcshareddata/xcschemes")).unwrap();
        std::fs::write(root.join("App.xcodeproj/xcshareddata/xcschemes/App.xcscheme"), "<Scheme/>").unwrap();
        assert_eq!(project_and_scheme(&root), Ok(("App.xcodeproj".to_string(), "App".to_string())));

        let none = scratch("none");
        assert!(project_and_scheme(&none).unwrap_err().contains("no .xcodeproj"), "{:?}", project_and_scheme(&none));

        let two = scratch("two");
        for name in ["A.xcodeproj", "B.xcodeproj"] {
            std::fs::create_dir_all(two.join(name)).unwrap();
        }
        assert!(project_and_scheme(&two).unwrap_err().contains("A.xcodeproj, B.xcodeproj"), "{:?}", project_and_scheme(&two));

        let schemes = scratch("schemes");
        std::fs::create_dir_all(schemes.join("App.xcodeproj/xcshareddata/xcschemes")).unwrap();
        for name in ["App.xcscheme", "Other.xcscheme"] {
            std::fs::write(schemes.join("App.xcodeproj/xcshareddata/xcschemes").join(name), "<Scheme/>").unwrap();
        }
        assert!(project_and_scheme(&schemes).unwrap_err().contains("App, Other"), "{:?}", project_and_scheme(&schemes));
    }

    #[test]
    fn a_check_flow_that_clears_state_is_refused() {
        assert!(clears_state("appId: a\n---\n- launchApp:\n    clearState: true\n"));
        assert!(clears_state("appId: a\n---\n- launchApp\n- clearKeychain\n"));
        assert!(clears_state("appId: a\n---\n- clearState\n"));
        assert!(!clears_state("appId: a\n---\n- launchApp:\n    clearState: false\n"));
        assert!(!clears_state("appId: a\n---\n- launchApp\n- assertVisible: \"clearState\"\n"));
    }

    #[test]
    fn a_check_flow_that_launches_with_arguments_is_refused() {
        assert!(launches_with_arguments("appId: a\n---\n- launchApp:\n    arguments:\n      store: memory\n"));
        assert!(launches_with_arguments("appId: a\n---\n- repeat:\n    times: 1\n    commands:\n      - launchApp:\n          arguments:\n            fixtures: true\n"));
        assert!(!launches_with_arguments("appId: a\n---\n- launchApp\n"));
        assert!(!launches_with_arguments("appId: a\n---\n- launchApp:\n    stopApp: false\n"));
        assert!(!launches_with_arguments("appId: a\n---\n- launchApp:\n    arguments: {}\n"));
    }

    #[test]
    fn the_seed_comes_from_the_tag_then_from_dev() {
        assert!(matches!(seed_from(true, true), Some(SeedFrom::Tag)));
        assert!(matches!(seed_from(false, true), Some(SeedFrom::To)));
        assert!(seed_from(false, false).is_none());
    }

    #[test]
    fn each_verdict_has_its_line_and_code() {
        let passed = Verdict::Passed { from: "v0.2.1".into(), to: "dev".into(), sha: "abc1234".into(), fallback: false };
        assert_eq!((passed.line(), passed.exit_code()), ("upgrade check: passed, v0.2.1 to dev (abc1234)".to_string(), 0));
        let seeded = Verdict::Passed { from: "v0.2.1".into(), to: "dev".into(), sha: "abc1234".into(), fallback: true };
        assert_eq!(seeded.line(), "upgrade check: passed, v0.2.1 to dev (abc1234), seeded with dev's seed flow");
        let failed = Verdict::Failed { step: "the check", reason: "x".into() };
        assert_eq!((failed.line(), failed.exit_code()), ("upgrade check: failed at the check: x".to_string(), 1));
        assert_eq!(Verdict::Skipped("y".into()).exit_code(), 3);
        assert_eq!(Verdict::CouldNotRun("z".into()).line(), "upgrade check: couldn't run: z");
        assert_eq!(Verdict::CouldNotRun("z".into()).exit_code(), 75);
    }
}
