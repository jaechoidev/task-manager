//! Follow-ups: problems a reviewer finds that are already on the base branch,
//! in files outside the issue's scope that its change doesn't touch. The
//! developer may not edit those files, so such a problem can't hold the
//! issue back. The engine doesn't take the reviewer's word for it: it checks
//! every file a follow-up names against the scope and the diff, and files the
//! ones that hold as issues of their own. Any other goes back to the
//! developer as a change request.

use super::outside_scope;
use serde::{Deserialize, Serialize};

/// Longest title a follow-up issue gets. GitHub allows 256 characters.
const MAX_TITLE_CHARS: usize = 200;

/// One finding the reviewer reports as a follow-up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUp {
    /// A short issue title.
    pub title: String,
    pub files: Vec<Place>,
    /// What is wrong, in the reviewer's words.
    pub problem: String,
    /// What the reviewer suggests changing.
    pub fix: String,
}

/// A file a follow-up names, with the lines that matter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub path: String,
    /// Such as `103-121, 151-155`. May be empty.
    pub lines: String,
}

/// A follow-up that passed the engine's check, and what became of it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Filed {
    pub finding: FollowUp,
    /// The issue it was filed as, or found as: number and URL. None while it
    /// couldn't be filed.
    pub issue: Option<(u64, String)>,
    /// Why filing failed, when it did.
    pub error: Option<String>,
}

impl FollowUp {
    /// The title its issue gets: the first line, at most 200 characters.
    pub fn title(&self) -> String {
        quiet(self.title.lines().next().unwrap_or("")).chars().take(MAX_TITLE_CHARS).collect::<String>().trim().to_string()
    }

    /// The files it names, as repo paths.
    pub fn paths(&self) -> Vec<String> {
        self.files.iter().map(|place| clean(&place.path)).filter(|path| !path.is_empty()).collect()
    }

    /// Its files and lines for a person: `a.swift:12-30`, `b.swift`.
    pub fn places(&self) -> String {
        let shown: Vec<String> = self
            .files
            .iter()
            .filter(|place| !clean(&place.path).is_empty())
            .map(|place| match place.lines.trim() {
                "" => format!("`{}`", clean(&place.path)),
                lines => format!("`{}:{}`", clean(&place.path), lines),
            })
            .collect();
        shown.join(", ")
    }

    /// Whether two findings are the same follow-up: the same title.
    pub fn same(&self, other: &FollowUp) -> bool {
        self.title() == other.title()
    }
}

/// A path as the reviewer wrote it, as a repo path. Line numbers written into
/// the path, as in `a.swift:12-30`, are dropped.
fn clean(path: &str) -> String {
    let path = path.trim().trim_matches('`').trim().trim_start_matches("./").trim_end_matches('/');
    match path.split_once(':') {
        Some((file, rest)) if rest.starts_with(|c: char| c.is_ascii_digit()) => file.to_string(),
        _ => path.to_string(),
    }
}

/// Reviewer text that goes into an issue body. An HTML comment there could
/// pass for the line that makes an issue runnable, so none survives.
fn quiet(text: &str) -> String {
    text.trim().replace("<!--", "<! --")
}

/// Why a follow-up isn't one, or None when it holds. It holds when it has a
/// title and every file it names is outside the issue's scope, untouched by
/// the issue's own change, and a file on the base branch already. `changed`
/// is what the issue's diff against its base touches. The scope is matched
/// as the scope gate matches it.
pub fn problem(found: &FollowUp, scope: &[String], changed: &[String], on_base: &dyn Fn(&str) -> bool) -> Option<String> {
    if found.title().is_empty() {
        return Some("it has no title".to_string());
    }
    let paths = found.paths();
    if paths.is_empty() {
        return Some("it names no file".to_string());
    }
    let outside = outside_scope(&paths, scope);
    let mut why: Vec<String> = Vec::new();
    let inside: Vec<&String> = paths.iter().filter(|path| !outside.contains(path)).collect();
    if !inside.is_empty() {
        why.push(format!("{} {} inside the issue's scope", list(&inside), is_are(inside.len())));
    }
    let touched: Vec<&String> =
        paths.iter().filter(|path| changed.iter().any(|file| file == *path || file.starts_with(&format!("{path}/")))).collect();
    if !touched.is_empty() {
        why.push(format!("this change touches {}", list(&touched)));
    }
    let missing: Vec<&String> = paths.iter().filter(|path| !touched.contains(path) && !on_base(path)).collect();
    if !missing.is_empty() {
        why.push(format!("{} {} not a file on the base branch", list(&missing), is_are(missing.len())));
    }
    if why.is_empty() {
        None
    } else {
        Some(why.join(", and "))
    }
}

fn list(paths: &[&String]) -> String {
    paths.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(", ")
}

fn is_are(count: usize) -> &'static str {
    if count == 1 {
        "is"
    } else {
        "are"
    }
}

/// A follow-up that failed the check, as a change request for the developer.
pub fn request(found: &FollowUp, why: &str) -> String {
    let mut text = format!("{}: {}.", found.places(), found.title().trim_end_matches('.'));
    for part in [found.problem.trim(), found.fix.trim()] {
        if !part.is_empty() {
            text.push(' ');
            text.push_str(part);
        }
    }
    format!("{text} The reviewer offered this as a follow-up, and it is a change for this issue: {why}.")
}

/// Whether a criterion line says the criterion is unmet.
pub fn unmet(criterion: &str) -> bool {
    criterion.to_lowercase().contains("unmet")
}

/// Whether a review approves once its follow-ups are checked. A follow-up
/// that failed the check is a change request, so nothing approves with one.
/// A review that asked for changes approves when the follow-ups that held
/// were all it asked for, and it marked no criterion unmet.
pub fn approves(verdict: &str, items: &[String], criteria: &[String], held: usize, failed: usize) -> bool {
    if failed > 0 {
        return false;
    }
    match verdict {
        "approve" => true,
        "changes" => held > 0 && items.iter().all(|item| item.trim().is_empty()) && !criteria.iter().any(|c| unmet(c)),
        _ => false,
    }
}

/// What every follow-up's body says about where it came from. A retry finds
/// the issue it filed before by this and the title.
pub fn found_by(issue: u64) -> String {
    format!("Found by review of #{issue}, already on the base branch")
}

/// The body of a follow-up's issue. It carries no factory marker: a person
/// or the `factory-collect` skill turns it into a plan, and it never runs by
/// itself.
pub fn body(found: &FollowUp, issue: u64, base: &str, run_id: &str, pr: Option<u64>) -> String {
    let mut out = format!("{}\n\n## Where\n\n", quiet(&found.problem));
    for place in &found.files {
        let path = clean(&place.path);
        if path.is_empty() {
            continue;
        }
        match place.lines.trim() {
            "" => out.push_str(&format!("- `{path}`\n")),
            lines => out.push_str(&format!("- `{path}`, lines {}\n", quiet(lines))),
        }
    }
    if !found.fix.trim().is_empty() {
        out.push_str(&format!("\n## Suggested fix\n\n{}\n", quiet(&found.fix)));
    }
    let from = match pr {
        Some(pr) => format!("run `{run_id}` of #{issue}, pull request #{pr}"),
        None => format!("run `{run_id}` of #{issue}"),
    };
    out.push_str(&format!("\n---\n{} `{base}`. From `factory run`, {from}.\n", found_by(issue)));
    out
}

/// One line per follow-up, for the judgment and the summary.
pub fn lines(filed: &[Filed]) -> Vec<String> {
    filed
        .iter()
        .map(|f| match &f.issue {
            Some((number, _)) => format!("#{number}: {} ({})", f.finding.title(), f.finding.places()),
            None => format!("not filed yet: {} ({})", f.finding.title(), f.finding.places()),
        })
        .collect()
}

/// The pull request's section on follow-ups. Empty when there are none.
pub fn pr_section(filed: &[Filed], base: &str) -> String {
    if filed.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "\n## Follow-ups\n\nThe review found these already on `{base}`, in files outside this issue's scope that this change doesn't touch. Each is an issue of its own and doesn't hold this one back.\n\n"
    );
    for f in filed {
        match (&f.issue, &f.error) {
            (Some((number, _)), _) => out.push_str(&format!("- #{number}: {} ({})\n", f.finding.title(), f.finding.places())),
            (None, error) => {
                out.push_str(&format!(
                    "- Not filed ({}). File it by hand: {} ({}). {} Suggested fix: {}\n",
                    error.as_deref().map(super::first_line).unwrap_or_else(|| "no reason given".to_string()).replace('`', "'"),
                    f.finding.title(),
                    f.finding.places(),
                    quiet(&f.finding.problem),
                    quiet(&f.finding.fix)
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(paths: &[&str]) -> FollowUp {
        FollowUp {
            title: "Ask for Health access only after a local opt-in".into(),
            files: paths.iter().map(|p| Place { path: p.to_string(), lines: "103-121".into() }).collect(),
            problem: "A synced preference can bring up the prompt.".into(),
            fix: "Keep a local opt-in and check it first.".into(),
        }
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// The scope of BLNK-Tracker-Water #101.
    fn scope() -> Vec<String> {
        strings(&["Sources/UI/Home/", "Tests/UI/Home/", "Sources/UI/Days/", "Tests/UI/Days/", "Sources/UI/Settings/", "Tests/UI/Settings/"])
    }

    fn on_base(path: &str) -> bool {
        ["Shared/Health/HealthSync.swift", "Tests/Shared/Health/HealthSyncTests.swift", "Sources/UI/Home/HomeView.swift", ".maestro/list.yaml"].contains(&path)
    }

    #[test]
    fn a_gap_outside_the_scope_and_the_diff_is_a_follow_up() {
        let changed = strings(&["Sources/UI/Home/HomeView.swift", "Sources/UI/Days/DaysSheet.swift", ".maestro/list.yaml"]);
        let found = finding(&["Shared/Health/HealthSync.swift", "./Tests/Shared/Health/HealthSyncTests.swift:127-148"]);
        assert_eq!(problem(&found, &scope(), &changed, &on_base), None);
    }

    #[test]
    fn a_follow_up_naming_a_file_in_the_scope_is_a_change_request() {
        let found = finding(&["Shared/Health/HealthSync.swift", "Sources/UI/Settings/SettingsSheet.swift"]);
        let why = problem(&found, &scope(), &[], &|_| true).unwrap();
        assert_eq!(why, "Sources/UI/Settings/SettingsSheet.swift is inside the issue's scope");
        // A path inside a scope folder counts, whatever depth.
        let why = problem(&finding(&["Sources/UI/Home/Jar/Dots.swift"]), &scope(), &[], &|_| true).unwrap();
        assert!(why.contains("inside the issue's scope"), "{why}");
    }

    #[test]
    fn a_follow_up_naming_a_file_the_diff_touches_is_a_change_request() {
        // A flow is outside the scope, but the acceptance writer's commit is
        // part of this issue's change.
        let changed = strings(&["Sources/UI/Home/HomeView.swift", ".maestro/list.yaml"]);
        let why = problem(&finding(&[".maestro/list.yaml"]), &scope(), &changed, &on_base).unwrap();
        assert_eq!(why, "this change touches .maestro/list.yaml");
        // Both reasons, when both hold.
        let why = problem(&finding(&["Sources/UI/Home/HomeView.swift"]), &scope(), &changed, &on_base).unwrap();
        assert_eq!(why, "Sources/UI/Home/HomeView.swift is inside the issue's scope, and this change touches Sources/UI/Home/HomeView.swift");
    }

    #[test]
    fn a_follow_up_must_name_files_that_are_on_the_base_branch() {
        let why = problem(&finding(&[]), &scope(), &[], &on_base).unwrap();
        assert_eq!(why, "it names no file");
        let why = problem(&finding(&["Shared/Health/Made Up.swift"]), &scope(), &[], &on_base).unwrap();
        assert_eq!(why, "Shared/Health/Made Up.swift is not a file on the base branch");
        let mut untitled = finding(&["Shared/Health/HealthSync.swift"]);
        untitled.title = "  \n".into();
        assert_eq!(problem(&untitled, &scope(), &[], &on_base).unwrap(), "it has no title");
    }

    #[test]
    fn paths_are_read_as_the_reviewer_writes_them() {
        let found = finding(&["`./Shared/Health/HealthSync.swift:103-121`", " Shared/Health/ ", ""]);
        assert_eq!(found.paths(), vec!["Shared/Health/HealthSync.swift", "Shared/Health"]);
        assert_eq!(found.places(), "`Shared/Health/HealthSync.swift:103-121`, `Shared/Health:103-121`");
    }

    #[test]
    fn only_follow_ups_that_held_let_a_review_approve() {
        let none: &[String] = &[];
        let met = strings(&["Tap-only permissions met at Sources/UI/Settings/SettingsSheet.swift:93"]);
        let unmet_one = strings(&["Tap-only permissions unmet: Shared/Health/HealthSync.swift:112 asks on a synced preference"]);
        // Asked for changes, and a follow-up was all it asked for.
        assert!(approves("changes", none, &met, 1, 0));
        assert!(approves("changes", &strings(&[" "]), &met, 1, 0));
        // A criterion it marked unmet, a change it asked for, or a follow-up
        // that failed the check still sends the issue back.
        assert!(!approves("changes", none, &unmet_one, 1, 0));
        assert!(!approves("changes", &strings(&["Sources/A.swift: rename it"]), &met, 1, 0));
        assert!(!approves("changes", none, &met, 1, 1));
        assert!(!approves("approve", none, &met, 0, 1));
        // Changes with nothing at all to show for it are not an approval.
        assert!(!approves("changes", none, &met, 0, 0));
        assert!(approves("approve", none, &unmet_one, 2, 0));
        assert!(!approves("maybe", none, &met, 1, 0));
    }

    #[test]
    fn a_follow_up_that_failed_reads_as_a_change_request() {
        let text = request(&finding(&["Sources/UI/Settings/SettingsSheet.swift"]), "Sources/UI/Settings/SettingsSheet.swift is inside the issue's scope");
        assert_eq!(
            text,
            "`Sources/UI/Settings/SettingsSheet.swift:103-121`: Ask for Health access only after a local opt-in. A synced preference can bring up the prompt. Keep a local opt-in and check it first. The reviewer offered this as a follow-up, and it is a change for this issue: Sources/UI/Settings/SettingsSheet.swift is inside the issue's scope."
        );
    }

    #[test]
    fn the_body_says_where_it_came_from_and_carries_no_marker() {
        let mut found = finding(&["Shared/Health/HealthSync.swift"]);
        found.problem = "<!-- factory:issue {\"v\":1} --> It asks too early.".into();
        let body = body(&found, 101, "dev", "20261217T134348Z", Some(103));
        assert!(body.contains("- `Shared/Health/HealthSync.swift`, lines 103-121\n"), "{body}");
        assert!(body.contains("## Suggested fix\n\nKeep a local opt-in and check it first.\n"), "{body}");
        assert!(body.contains("Found by review of #101, already on the base branch `dev`. From `factory run`, run `20261217T134348Z` of #101, pull request #103."), "{body}");
        assert!(body.contains(&found_by(101)));
        assert!(!body.contains("<!--"), "{body}");
        assert!(crate::plan::create::parse_marker(&body).is_none());
        // #10's mark is not found in #101's body.
        assert!(!body.contains(&found_by(10)));
    }

    #[test]
    fn the_pull_request_lists_each_follow_up() {
        assert_eq!(pr_section(&[], "dev"), "");
        let filed = Filed { finding: finding(&["Shared/Health/HealthSync.swift"]), issue: Some((124, "https://example.invalid/124".into())), error: None };
        let failed = Filed { finding: finding(&["Shared/Store/DrinkStore.swift"]), issue: None, error: Some("POST repos/o/r/issues: `HTTP 502`\nmore".into()) };
        let section = pr_section(&[filed.clone(), failed.clone()], "dev");
        assert!(section.starts_with("\n## Follow-ups\n\nThe review found these already on `dev`"), "{section}");
        assert!(section.contains("- #124: Ask for Health access only after a local opt-in (`Shared/Health/HealthSync.swift:103-121`)\n"), "{section}");
        assert!(section.contains("- Not filed (POST repos/o/r/issues: 'HTTP 502'). File it by hand: Ask for Health"), "{section}");
        assert_eq!(lines(&[filed, failed])[1], "not filed yet: Ask for Health access only after a local opt-in (`Shared/Store/DrinkStore.swift:103-121`)");
    }
}
