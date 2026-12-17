//! The vault's files, rendered from the state database and the run files.
//! Pure: no file system, no clock, no network.

use crate::engine::first_line;
use crate::engine::providers::with_plugins;
use crate::engine::state::{IssueRow, Ran};
use crate::engine::Summary;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// The frontmatter line that marks a file as factory's. Only files that start
/// with it are ever replaced or removed.
pub const GENERATED: &str = "generated: factory";

/// The line under every file's frontmatter.
const NOTE: &str = "> Written by factory. Edits here are replaced at the next sync.";

/// How many closed issues the overview shows.
const RECENTLY_CLOSED: usize = 10;

/// One issue of a project, with what its current run recorded.
pub struct Issue {
    pub row: IssueRow,
    pub steps: Vec<Ran>,
    pub summary: Option<Summary>,
}

/// One exporting project.
pub struct Project {
    /// `owner/name`.
    pub repo: String,
    pub issues: Vec<Issue>,
    /// Today's handoff, as `handoff::render` writes it. None when nothing of
    /// the project changed today.
    pub handoff: Option<String>,
}

/// Every file of the vault folder, by its path inside the folder.
pub fn tree(projects: &[Project], today: &str) -> BTreeMap<PathBuf, String> {
    let mut files = BTreeMap::new();
    if projects.is_empty() {
        return files;
    }
    let mut sorted: Vec<&Project> = projects.iter().collect();
    sorted.sort_by(|a, b| a.repo.cmp(&b.repo));
    let mut index = frontmatter(&[]);
    index.push_str("# Factory\n\n");
    for project in sorted {
        let folder = PathBuf::from(folder_of(&project.repo));
        let open = project.issues.iter().filter(|i| !is_closed(&i.row)).count();
        let needs = project.issues.iter().filter(|i| needs_a_person(&i.row)).count();
        let closed = project.issues.len() - open;
        index.push_str(&format!(
            "- [{}]({}/_overview.md): {open} open, {needs} need a person, {closed} closed\n",
            text(&project.repo),
            folder_of(&project.repo)
        ));
        files.insert(folder.join("_overview.md"), overview(project));
        files.insert(folder.join("archive/_index.md"), archive(project));
        for issue in &project.issues {
            files.insert(note_path(&project.repo, &issue.row), note(&project.repo, issue));
        }
        if let Some(handoff) = &project.handoff {
            files.insert(folder.join("handoffs").join(format!("{today}.md")), handoff_file(project, handoff, today));
        }
    }
    files.insert(PathBuf::from("INDEX.md"), index);
    files
}

/// An issue that ended: merged, or dropped.
pub fn is_closed(row: &IssueRow) -> bool {
    row.stage == "merged" || row.status == "dropped"
}

fn needs_a_person(row: &IssueRow) -> bool {
    !is_closed(row) && matches!(row.status.as_str(), "failed" | "stopped")
}

/// A project's folder: the name after `owner/`, made safe.
pub fn folder_of(repo: &str) -> String {
    let name = safe(repo.rsplit('/').next().unwrap_or(repo));
    if name.is_empty() {
        "-".into()
    } else {
        name
    }
}

/// Where an issue's note goes: under `archive/` once it is closed.
pub fn note_path(repo: &str, row: &IssueRow) -> PathBuf {
    let folder = PathBuf::from(folder_of(repo));
    let issues = if is_closed(row) { folder.join("archive/issues") } else { folder.join("issues") };
    issues.join(note_name(row))
}

fn note_name(row: &IssueRow) -> String {
    format!("{}-{}.md", row.number, safe(&row.key))
}

/// ASCII letters, digits, `-` and `_` kept, anything else a `-`, so a name
/// holds no `.`, `/` or `#` and can't climb out of its folder.
fn safe(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect()
}

/// A YAML string: double-quoted, with `\`, `"` and line breaks escaped.
fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r"))
}

/// The frontmatter, `generated` first, then the note line.
fn frontmatter(fields: &[(&str, String)]) -> String {
    let mut out = format!("---\n{GENERATED}\n");
    for (key, value) in fields {
        out.push_str(&format!("{key}: {value}\n"));
    }
    out.push_str(&format!("---\n\n{NOTE}\n\n"));
    out
}

/// Text on one line, safe inside a link's brackets.
fn text(value: &str) -> String {
    value.replace(['\n', '\r'], " ").replace('[', "\\[").replace(']', "\\]")
}

/// `[#7 Title](to)`.
fn issue_link(row: &IssueRow, to: &str) -> String {
    format!("[#{} {}]({to})", row.number, text(&row.title))
}

/// A table cell: one line, no `|`.
fn cell(value: &str) -> String {
    value.replace(['\n', '\r'], " ").replace('|', "/")
}

fn by_number<'a>(issues: impl Iterator<Item = &'a Issue>) -> Vec<&'a Issue> {
    let mut list: Vec<&Issue> = issues.collect();
    list.sort_by_key(|i| i.row.number);
    list
}

/// Closed issues, the latest change first, ties by number.
fn closed_latest_first(project: &Project) -> Vec<&Issue> {
    let mut list = by_number(project.issues.iter().filter(|i| is_closed(&i.row)));
    list.sort_by(|a, b| b.row.updated_at.cmp(&a.row.updated_at));
    list
}

/// How an issue ended, for the lists of closed ones.
fn ended(row: &IssueRow) -> &'static str {
    if row.stage == "merged" {
        "merged"
    } else {
        "dropped"
    }
}

fn overview(project: &Project) -> String {
    let mut out = frontmatter(&[("repo", quoted(&project.repo))]);
    out.push_str(&format!("# {}\n", project.repo));
    let open = |want: &dyn Fn(&IssueRow) -> bool| by_number(project.issues.iter().filter(|i| !is_closed(&i.row) && want(&i.row)));
    let mut section = |title: &str, list: Vec<&Issue>, line: &dyn Fn(&IssueRow) -> String| {
        out.push_str(&format!("\n## {title}\n\n"));
        if list.is_empty() {
            out.push_str("Nothing.\n");
        }
        for issue in list {
            out.push_str(&format!("- {}{}\n", issue_link(&issue.row, &relative(&project.repo, &issue.row, "")), line(&issue.row)));
        }
    };
    section("Needs a person", open(&|row| needs_a_person(row)), &|row| {
        if row.status == "stopped" {
            format!(": stopped by hand at `{}`", row.stage)
        } else {
            format!(": stopped at `{}`", row.stage)
        }
    });
    section("Waiting", open(&|row| row.status == "waiting"), &|row| format!(": at `{}`", row.stage));
    section("Running", open(&|row| !needs_a_person(row) && row.status != "waiting"), &|row| format!(": `{}`, {}", row.stage, row.status));
    let recent: Vec<&Issue> = closed_latest_first(project).into_iter().take(RECENTLY_CLOSED).collect();
    section("Recently closed", recent, &|row| format!(": {}, {}", ended(row), date_of(&row.updated_at)));
    out.push_str("\n[The archive](archive/_index.md)\n");
    out
}

fn archive(project: &Project) -> String {
    let mut out = frontmatter(&[("repo", quoted(&project.repo))]);
    out.push_str(&format!("# {}: the archive\n\n[Overview](../_overview.md)\n\n", project.repo));
    let closed = closed_latest_first(project);
    if closed.is_empty() {
        out.push_str("Nothing.\n");
    }
    for issue in closed {
        out.push_str(&format!("- {}: {}, {}\n", issue_link(&issue.row, &format!("issues/{}", note_name(&issue.row))), ended(&issue.row), date_of(&issue.row.updated_at)));
    }
    out
}

/// The link to an issue's note from a folder `up` levels below the project's
/// (`""` from the project's own folder, `"../"` from `handoffs/`).
fn relative(repo: &str, row: &IssueRow, up: &str) -> String {
    let path = note_path(repo, row);
    let inside = path.strip_prefix(folder_of(repo)).unwrap_or(&path);
    format!("{up}{}", inside.display())
}

fn date_of(stamp: &str) -> &str {
    stamp.get(..10).unwrap_or(stamp)
}

fn note(repo: &str, issue: &Issue) -> String {
    let row = &issue.row;
    let mut fields = vec![
        ("repo", quoted(repo)),
        ("issue", row.number.to_string()),
        ("key", quoted(&row.key)),
        ("plan", quoted(&row.plan)),
        ("stage", quoted(&row.stage)),
        ("status", quoted(&row.status)),
    ];
    for (key, value) in [("device", &row.device), ("pr", &row.pr_url), ("head", &row.head_sha)] {
        if let Some(value) = value {
            fields.push((key, quoted(value)));
        }
    }
    fields.push(("updated", quoted(&row.updated_at)));
    let mut out = frontmatter(&fields);
    // An archived note sits one folder deeper.
    let up = if is_closed(row) { "../../" } else { "../" };
    out.push_str(&format!("# #{} {}\n\n", row.number, text(&row.title)));
    out.push_str(&format!("[Overview]({up}_overview.md) · [Issue](https://github.com/{repo}/issues/{})", row.number));
    if let Some(url) = &row.pr_url {
        out.push_str(&format!(" · [Pull request]({url})"));
    }
    out.push('\n');

    if needs_a_person(row) {
        out.push_str("\n## Needs a person\n\n");
        if row.status == "stopped" {
            out.push_str(&format!("Stopped by hand at `{}`. `factory run {}` picks it up there.\n", row.stage, row.number));
        } else {
            let failure = row.failure.clone().unwrap_or_default();
            let (what, judgment) = match failure.split_once("\n\nJudgment: ") {
                Some((what, judgment)) => (what.to_string(), Some(judgment.trim().replace('\n', " "))),
                None => (failure.clone(), None),
            };
            out.push_str(&format!("Stopped at `{}`. {}\n", row.stage, first_line(&what)));
            if let Some(judgment) = judgment {
                out.push_str(&format!("\nJudgment: {judgment}\n"));
            }
            out.push_str(&format!("\n`factory retry {}` starts it over. `factory drop {}` takes it off the queue.\n", row.number, row.number));
        }
    }

    if let Some(summary) = &issue.summary {
        out.push_str(&format!("\n## Summary\n\n{}\n\n{}\n", summary.what_changed.trim(), summary.how_it_went.trim()));
        if !summary.for_a_human.is_empty() {
            out.push('\n');
            for item in &summary.for_a_human {
                out.push_str(&format!("- {}\n", item.trim()));
            }
        }
    }

    out.push_str("\n## Steps\n\n");
    if issue.steps.is_empty() {
        out.push_str("No step has run.\n");
    } else {
        out.push_str("| Step | Who | Model | Result | Seconds | Round |\n| --- | --- | --- | --- | --- | --- |\n");
        for ran in &issue.steps {
            let model = ran.answered_model.as_deref().or(ran.model.as_deref()).unwrap_or("");
            out.push_str(&format!(
                "| {} | {} | {} | {} | {:.0} | {} |\n",
                cell(&ran.step),
                cell(&format!("{}{}", ran.vendor.as_deref().unwrap_or("engine"), with_plugins(&ran.plugins))),
                cell(model),
                cell(&ran.verdict),
                ran.duration_ms as f64 / 1000.0,
                ran.round + 1
            ));
        }
    }

    out.push_str("\n## Handoffs\n\n");
    let days: BTreeSet<&str> = issue.steps.iter().map(|ran| date_of(&ran.finished_at)).filter(|day| !day.is_empty()).collect();
    if days.is_empty() {
        out.push_str("Nothing.\n");
    }
    for day in days {
        out.push_str(&format!("- [{day}]({up}handoffs/{day}.md)\n"));
    }
    out
}

fn handoff_file(project: &Project, handoff: &str, today: &str) -> String {
    let mut out = frontmatter(&[("repo", quoted(&project.repo)), ("date", quoted(today))]);
    out.push_str(handoff.trim_end());
    out.push_str("\n\n## Notes\n\n");
    let today_issues = by_number(project.issues.iter().filter(|i| i.row.updated_at.starts_with(today)));
    if today_issues.is_empty() {
        out.push_str("Nothing.\n");
    }
    for issue in today_issues {
        out.push_str(&format!("- {}\n", issue_link(&issue.row, &relative(&project.repo, &issue.row, "../"))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn row(number: u64, key: &str, stage: &str, status: &str, updated_at: &str) -> IssueRow {
        IssueRow {
            repo: "o/r".into(),
            number,
            plan: "0.1".into(),
            key: key.into(),
            title: format!("Issue {number}"),
            run_id: "20261207T100000Z".into(),
            stage: stage.into(),
            status: status.into(),
            head_sha: None,
            pr_url: None,
            failure: None,
            updated_at: updated_at.into(),
            wake_at: None,
            device: None,
        }
    }

    fn issue(number: u64, key: &str, stage: &str, status: &str, updated_at: &str) -> Issue {
        Issue { row: row(number, key, stage, status, updated_at), steps: Vec::new(), summary: None }
    }

    fn project(repo: &str, issues: Vec<Issue>, handoff: Option<String>) -> Project {
        Project { repo: repo.into(), issues, handoff }
    }

    fn ran(step: &str, finished_at: &str) -> Ran {
        Ran {
            step: step.into(),
            vendor: None,
            model: None,
            answered_model: None,
            attempt: 1,
            verdict: "pass".into(),
            exit_code: Some(0),
            duration_ms: 30_000,
            round: 0,
            tokens: None,
            finished_at: finished_at.into(),
            plugins: Vec::new(),
        }
    }

    #[test]
    fn the_same_state_renders_the_same_bytes() {
        let projects = vec![project("o/r", vec![issue(7, "a", "review", "running", "2026-12-07T10:00:00Z")], None)];
        assert_eq!(tree(&projects, "2026-12-07"), tree(&projects, "2026-12-07"));
    }

    #[test]
    fn a_changed_row_changes_only_its_note_its_overview_and_the_index() {
        let before = tree(&[project("o/r", vec![issue(7, "a", "review", "running", "2026-12-06T10:00:00Z"), issue(8, "b", "review", "running", "2026-12-06T10:00:00Z")], None)], "2026-12-07");
        let after = tree(&[project("o/r", vec![issue(7, "a", "review", "failed", "2026-12-06T11:00:00Z"), issue(8, "b", "review", "running", "2026-12-06T10:00:00Z")], None)], "2026-12-07");
        let changed: Vec<&PathBuf> = after.keys().filter(|k| before.get(*k) != after.get(*k)).collect();
        assert_eq!(changed, vec![Path::new("INDEX.md"), Path::new("r/_overview.md"), Path::new("r/issues/7-a.md")]);
    }

    #[test]
    fn a_closed_issue_lives_in_the_archive_and_a_retried_one_comes_back() {
        let merged = tree(&[project("o/r", vec![issue(7, "a", "merged", "passed", "2026-12-07T10:00:00Z")], None)], "2026-12-07");
        assert!(merged.contains_key(Path::new("r/archive/issues/7-a.md")) && !merged.contains_key(Path::new("r/issues/7-a.md")));
        assert!(merged[Path::new("r/archive/_index.md")].contains("[#7 "));
        assert!(merged[Path::new("r/archive/issues/7-a.md")].contains("](../../_overview.md)"));
        let retried = tree(&[project("o/r", vec![issue(7, "a", "develop", "running", "2026-12-07T11:00:00Z")], None)], "2026-12-07");
        assert!(retried.contains_key(Path::new("r/issues/7-a.md")) && !retried.contains_key(Path::new("r/archive/issues/7-a.md")));
    }

    #[test]
    fn every_file_is_marked_and_quoted() {
        let mut odd = issue(7, "a: \"b\"", "review", "running", "2026-12-07T10:00:00Z");
        odd.row.plan = "0.2: \"x\"".into();
        let files = tree(&[project("o/r", vec![odd], Some("# Handoff: o/r, 2026-12-07\n".into()))], "2026-12-07");
        for (path, text) in &files {
            assert!(text.starts_with("---\ngenerated: factory\n"), "{}", path.display());
            assert!(text.contains("---\n\n> Written by factory. Edits here are replaced at the next sync.\n"), "{}", path.display());
            assert!(!path.to_string_lossy().contains('#'), "{}", path.display());
        }
        let note = files.iter().find(|(p, _)| p.starts_with("r/issues")).unwrap().1;
        assert!(note.contains("key: \"a: \\\"b\\\"\"\n") && note.contains("plan: \"0.2: \\\"x\\\"\"\n"), "{note}");
    }

    #[test]
    fn an_unsafe_key_stays_inside_its_project() {
        let files = tree(&[project("o/r", vec![issue(7, "../../x #y", "review", "running", "2026-12-07T10:00:00Z")], None)], "2026-12-07");
        let note = files.keys().find(|p| p.starts_with("r/issues")).unwrap();
        assert_eq!(note, &PathBuf::from(format!("r/issues/7-{}x--y.md", "-".repeat(6))));
    }

    #[test]
    fn todays_handoff_links_the_issues_it_mentions() {
        let files = tree(&[project("o/r", vec![issue(7, "a", "merged", "passed", "2026-12-07T10:00:00Z"), issue(8, "b", "review", "running", "2026-12-06T10:00:00Z")], Some("# Handoff: o/r, 2026-12-07\n".into()))], "2026-12-07");
        let handoff = &files[Path::new("r/handoffs/2026-12-07.md")];
        assert!(handoff.contains("# Handoff: o/r, 2026-12-07\n") && handoff.contains("](../archive/issues/7-a.md)"), "{handoff}");
        assert!(!handoff.contains("8-b.md"), "{handoff}");
    }

    #[test]
    fn an_issue_note_carries_what_needs_a_person_its_steps_and_its_days() {
        let mut stuck = issue(7, "a", "verify", "failed", "2026-12-07T10:00:00Z");
        stuck.row.failure = Some("verify failed: 2 flows\nmore log\n\nJudgment: split it into two".into());
        stuck.steps = vec![ran("develop", "2026-12-06T23:59:00Z"), ran("verify", "2026-12-07T00:10:00Z")];
        let files = tree(&[project("o/r", vec![stuck], None)], "2026-12-07");
        let note = &files[Path::new("r/issues/7-a.md")];
        assert!(note.contains("## Needs a person\n") && note.contains("verify failed: 2 flows") && !note.contains("more log"), "{note}");
        assert!(note.contains("Judgment: split it into two"), "{note}");
        assert!(note.contains("| develop |") && note.contains("](../handoffs/2026-12-06.md)") && note.contains("](../handoffs/2026-12-07.md)"), "{note}");
    }
}
