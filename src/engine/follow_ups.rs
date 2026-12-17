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

/// What a judgment's `ship-with-follow-up` left behind: the review's
/// blocking items, each filed as a follow-up issue, and why the issue
/// shipped with them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Shipping {
    /// The commit the review judged.
    pub commit: String,
    /// The judgment's reason.
    pub reason: String,
    pub items: Vec<Shipped>,
}

/// One blocking item the issue shipped with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shipped {
    /// The title of its issue, made from the item.
    pub title: String,
    /// The item as the reviewer wrote it, and the regression that ties it.
    pub text: String,
    pub tie: String,
    /// The issue it was filed as, or found as: number and URL. None while it
    /// couldn't be filed.
    pub issue: Option<(u64, String)>,
    /// Why filing failed, when it did.
    pub error: Option<String>,
}

impl Shipped {
    /// An item of the review of issue `issue`, not filed yet. Its title is
    /// the item's first sentence, after what it is: `Regression from #7: ...`.
    pub fn new(text: &str, tie: &str, issue: u64) -> Shipped {
        let text = text.trim();
        let first = text.lines().next().unwrap_or("");
        let first = first.split_once(". ").map_or(first, |(sentence, _)| sentence).trim().trim_end_matches('.');
        let title: String = quiet(&format!("Regression from #{issue}: {first}")).chars().take(MAX_TITLE_CHARS).collect();
        Shipped { title: title.trim().to_string(), text: text.to_string(), tie: tie.trim().to_string(), issue: None, error: None }
    }
}

/// What every shipped item's body says about where it came from. A retry
/// finds the issue it filed before by this and the title.
pub fn left_by(issue: u64) -> String {
    format!("Left by #{issue}, which shipped with it as a follow-up")
}

/// The body of a shipped item's issue. Like a follow-up's, it carries no
/// factory marker.
pub fn shipped_body(item: &Shipped, issue: u64, base: &str, commit: &str, run_id: &str) -> String {
    let mut out = format!("The review of #{issue} asked for this change, and the issue's fix rounds ran out. It is tied only to a regression, so the judgment shipped #{issue} and filed this to fix after it.\n\n## What to change\n\n{}\n", quiet(&item.text));
    if !item.tie.is_empty() {
        out.push_str(&format!("\n## The regression\n\n{}\n", quiet(&item.tie)));
    }
    let short = &commit[..commit.len().min(10)];
    out.push_str(&format!("\n---\n{}. Reviewed on `{short}`, for `{base}`. From `factory run`, run `{run_id}` of #{issue}.\n", left_by(issue)));
    out
}

/// One line per shipped item, for the log and the judgment.
pub fn shipped_line(item: &Shipped) -> String {
    match &item.issue {
        Some((number, _)) => format!("#{number}: {}", item.title),
        None => format!("not filed yet: {}", item.title),
    }
}

/// The pull request's section on what it shipped with. Empty when it
/// shipped with nothing.
pub fn shipped_section(shipping: Option<&Shipping>) -> String {
    let Some(shipping) = shipping.filter(|s| !s.items.is_empty()) else {
        return String::new();
    };
    let short = &shipping.commit[..shipping.commit.len().min(10)];
    let mut out = format!(
        "\n## Shipped with follow-ups\n\nThe review of `{short}` asked for these, and the fix rounds ran out. Each is tied only to a regression, so the judgment shipped this change and filed each as an issue of its own. Every other check still had to pass. The judgment's reason: {}\n\n",
        quiet(&shipping.reason).replace('\n', " ")
    );
    for item in &shipping.items {
        let tie = if item.tie.is_empty() { String::new() } else { format!(" ({})", quiet(&item.tie).replace('\n', " ")) };
        match (&item.issue, &item.error) {
            (Some((number, _)), _) => out.push_str(&format!("- #{number}: {}{tie}\n", item.title)),
            (None, error) => out.push_str(&format!(
                "- Not filed ({}). File it by hand: {}{tie}\n",
                error.as_deref().map(super::first_line).unwrap_or_else(|| "no reason given".to_string()).replace('`', "'"),
                quiet(&item.text).replace('\n', " ")
            )),
        }
    }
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

    /// #101's last review item, which its second attempt could have shipped with.
    fn header() -> Shipped {
        Shipped::new(
            "Reserve space for the Back button in Sources/UI/Days/DaysSheet.swift:58-65 and Sources/UI/Days/SlidePage.swift:122-130. The ZStack centers the full date independently of the leading Days button.",
            "regression: The previous native inline navigation title in Sources/UI/Days/DaysSheet.swift:144-147 on dev reserved space for Back.",
            101,
        )
    }

    #[test]
    fn a_shipped_item_is_titled_by_its_first_sentence() {
        let item = header();
        assert_eq!(item.title, "Regression from #101: Reserve space for the Back button in Sources/UI/Days/DaysSheet.swift:58-65 and Sources/UI/Days/SlidePage.swift:122-130");
        assert_eq!((item.issue.as_ref(), item.error.as_ref()), (None, None));
        let long = Shipped::new(&"word ".repeat(100), "regression: it broke", 7);
        assert!(long.title.chars().count() <= MAX_TITLE_CHARS, "{}", long.title);
        // Reviewer text can't pass for a factory marker.
        assert!(!Shipped::new("<!-- factory:issue --> Fix it.", "", 7).title.contains("<!--"));
    }

    #[test]
    fn a_shipped_items_body_says_what_and_why_and_carries_no_marker() {
        let body = shipped_body(&header(), 101, "dev", "402908d260a7c634963511c5cb2b9204ad7cfef0", "20261217T220244Z");
        assert!(body.contains("## What to change\n\nReserve space for the Back button"), "{body}");
        assert!(body.contains("## The regression\n\nregression: The previous native inline navigation title"), "{body}");
        assert!(body.contains("Left by #101, which shipped with it as a follow-up. Reviewed on `402908d260`, for `dev`. From `factory run`, run `20261217T220244Z` of #101."), "{body}");
        assert!(body.contains(&left_by(101)) && !body.contains(&left_by(10)));
        assert!(crate::plan::create::parse_marker(&body).is_none());
    }

    #[test]
    fn the_pull_request_lists_what_it_shipped_with() {
        assert_eq!(shipped_section(None), "");
        assert_eq!(shipped_section(Some(&Shipping::default())), "");
        let filed = Shipped { issue: Some((124, "https://example.invalid/124".into())), ..header() };
        let failed = Shipped { error: Some("POST repos/o/r/issues: `HTTP 502`\nmore".into()), ..Shipped::new("Fix the total.", "regression: it no longer updates", 101) };
        let shipping = Shipping { commit: "402908d260a7c634963511c5cb2b9204ad7cfef0".into(), reason: "One small layout fix is left.".into(), items: vec![filed.clone(), failed.clone()] };
        let section = shipped_section(Some(&shipping));
        assert!(section.starts_with("\n## Shipped with follow-ups\n\nThe review of `402908d260` asked for these"), "{section}");
        assert!(section.contains("The judgment's reason: One small layout fix is left.\n\n"), "{section}");
        assert!(section.contains("- #124: Regression from #101: Reserve space for the Back button in Sources/UI/Days/DaysSheet.swift:58-65 and Sources/UI/Days/SlidePage.swift:122-130 (regression: The previous native"), "{section}");
        assert!(section.contains("- Not filed (POST repos/o/r/issues: 'HTTP 502'). File it by hand: Fix the total. (regression: it no longer updates)\n"), "{section}");
        assert_eq!(shipped_line(&filed), "#124: Regression from #101: Reserve space for the Back button in Sources/UI/Days/DaysSheet.swift:58-65 and Sources/UI/Days/SlidePage.swift:122-130");
        assert_eq!(shipped_line(&failed), "not filed yet: Regression from #101: Fix the total");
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
