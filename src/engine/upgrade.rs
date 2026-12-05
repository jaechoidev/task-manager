//! `factory upgrade check`: does the data the last release saved still load
//! in `dev`'s build? It installs the release on a temporary simulator, saves
//! data with the release's seed flow, installs `dev`'s build over it, and
//! looks for that data with `dev`'s check flow.

use std::path::Path;

use serde_json::Value;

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
