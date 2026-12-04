//! Turns validated plans into GitHub issues, parent links and blocked-by links,
//! then closes the person-made issues named in `from:`.
//!
//! Safe to rerun: every issue carries a marker with its plan ID and key, and
//! an issue or link that already exists is left alone. Existing factory issues
//! are never edited. A person-made issue is only commented on and closed, and
//! only while it is open.

use super::model::{Dep, IssueSpec, PlanSet};
use super::validate::Report;
use crate::engine::workflow::DEVICE_LABEL;
use crate::gh;
use crate::labels::{device_description, DEVICE_COLOR, FACTORY, LABELS};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::time::Duration;

const MARKER_PREFIX: &str = "<!-- factory:issue ";
const MARKER_SUFFIX: &str = " -->";

/// First line of the PR comment that lists the created issues.
pub const COMMENT_MARKER: &str = "<!-- factory:plan-create -->";

/// The machine-readable first line of every issue body. The task manager
/// reads scope, acceptance criteria, flows and IDs from here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub v: u32,
    pub plan: String,
    /// Absent on the plan's parent issue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accept: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flows: Vec<MarkerFlow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accessibility_ids: Vec<String>,
    /// `plan-id/key` or `#42`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkerFlow {
    pub file: String,
    #[serde(default)]
    pub new: bool,
}

pub fn marker_line(marker: &Marker) -> String {
    // Escaped so no text inside the JSON can end the HTML comment early.
    let json = serde_json::to_string(marker)
        .unwrap_or_default()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace("--", "-\\u002d");
    format!("{MARKER_PREFIX}{json}{MARKER_SUFFIX}")
}

pub fn parse_marker(body: &str) -> Option<Marker> {
    let start = body.find(MARKER_PREFIX)? + MARKER_PREFIX.len();
    let end = start + body[start..].find(MARKER_SUFFIX)?;
    serde_json::from_str(&body[start..end]).ok()
}

#[derive(Debug, Clone)]
pub struct RemoteIssue {
    /// Database ID, which the link endpoints want.
    pub id: u64,
    pub number: u64,
    pub body: String,
    pub url: String,
    pub open: bool,
}

/// What a number names in the repository.
#[derive(Debug, Clone)]
pub enum Lookup {
    Missing,
    PullRequest,
    Issue(RemoteIssue),
}

pub trait Github {
    /// Every issue in the repo, open or closed, without pull requests.
    fn list_issues(&self) -> Result<Vec<RemoteIssue>>;
    fn get_issue(&self, number: u64) -> Result<Option<RemoteIssue>>;
    /// Creates the label when it is missing. An existing label is left as it is.
    fn ensure_label(&self, name: &str, color: &str, description: &str) -> Result<()>;
    /// The number of the milestone with this title, open or closed. Created when missing.
    fn milestone(&self, title: &str) -> Result<u64>;
    fn create_issue(&self, title: &str, body: &str, labels: &[String], milestone: Option<u64>) -> Result<RemoteIssue>;
    fn sub_issue_numbers(&self, parent: u64) -> Result<Vec<u64>>;
    fn add_sub_issue(&self, parent: u64, child_id: u64) -> Result<()>;
    fn blocked_by_numbers(&self, number: u64) -> Result<Vec<u64>>;
    fn add_blocked_by(&self, number: u64, blocker_id: u64) -> Result<()>;
    /// An issue or a pull request, open or closed.
    fn issue_or_pr(&self, number: u64) -> Result<Lookup>;
    fn comment(&self, number: u64, body: &str) -> Result<()>;
    /// Closes the issue as completed.
    fn close(&self, number: u64) -> Result<()>;
}

#[derive(Debug, Clone, Serialize)]
pub struct IssueOutcome {
    /// Empty for the parent issue.
    pub key: String,
    pub title: String,
    /// `None` in a dry run for an issue that does not exist yet.
    pub number: Option<u64>,
    pub url: Option<String>,
    pub created: bool,
    pub blocked_by: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanOutcome {
    pub id: String,
    pub path: String,
    pub parent: IssueOutcome,
    pub issues: Vec<IssueOutcome>,
    pub links_added: usize,
}

/// A person-made issue closed because the plans it was collected into now
/// have their issues.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Closed {
    pub number: u64,
    /// The IDs of the plans that name it in `from:`, joined with ", ".
    pub plan: String,
    /// The issues it became.
    pub into: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub dry_run: bool,
    pub warnings: Vec<String>,
    pub plans: Vec<PlanOutcome>,
    pub closed: Vec<Closed>,
}

type Key = (String, Option<String>);

/// `selected` holds indexes into `set.plans`. All plans must have passed
/// validation, because a selected plan may refer to any of them.
// A lookup below can fail between the check and the insert, so the entry
// API does not fit.
#[allow(clippy::map_entry)]
pub fn create(
    set: &PlanSet,
    report: &Report,
    selected: &[usize],
    github: &dyn Github,
    dry_run: bool,
) -> Result<Outcome> {
    if !report.ok {
        bail!("plans did not pass validation; nothing was created");
    }

    let mut warnings = Vec::new();
    let mut known: HashMap<Key, RemoteIssue> = HashMap::new();
    for issue in github.list_issues()? {
        let Some(marker) = parse_marker(&issue.body) else { continue };
        let name = match &marker.key {
            Some(key) => format!("{}/{key}", marker.plan),
            None => marker.plan.clone(),
        };
        let slot = (marker.plan, marker.key);
        match known.get(&slot) {
            Some(first) => {
                let (keep, extra) = (first.number.min(issue.number), first.number.max(issue.number));
                warnings.push(format!("{name} exists twice, as #{keep} and #{extra}; using #{keep}"));
                if issue.number < first.number {
                    known.insert(slot, issue);
                }
            }
            None => {
                known.insert(slot, issue);
            }
        }
    }

    let selected_ids: HashSet<&str> = selected.iter().map(|&pi| report.plans[pi].id.as_str()).collect();

    // Everything outside the selected plans must already be on GitHub.
    // Checked before the first write so a bad reference creates nothing.
    let mut by_number: HashMap<u64, RemoteIssue> = HashMap::new();
    for &pi in selected {
        let id = &report.plans[pi].id;
        for spec in &set.plans[pi].file.issues {
            for raw in &spec.depends_on {
                match raw.parse().map_err(|e| anyhow!(e))? {
                    Dep::Issue(n) => {
                        if !by_number.contains_key(&n) {
                            let found = github
                                .get_issue(n)?
                                .ok_or_else(|| anyhow!("{id}: depends_on #{n} is not an issue in this repository"))?;
                            by_number.insert(n, found);
                        }
                    }
                    Dep::Cross { plan, key } if plan != *id && !selected_ids.contains(plan.as_str()) => {
                        if !known.contains_key(&(plan.clone(), Some(key.clone()))) {
                            bail!("{id}: depends_on {plan}/{key} has no issue yet; create plan {plan} first");
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // Pass 1: issues. Parents first, then children in dependency order.
    let mut created: HashSet<Key> = HashSet::new();
    let mut maker = IssueMaker::new(github);
    for &pi in selected {
        let plan = &report.plans[pi];
        let file = &set.plans[pi].file;
        let milestone = file.milestone.as_deref();
        let parent_slot: Key = (plan.id.clone(), None);
        if !known.contains_key(&parent_slot) {
            created.insert(parent_slot.clone());
            if !dry_run {
                let body = parent_body(&plan.id, &plan.path, file.summary.as_deref(), &plan.batches);
                let issue = maker.create(&plan.title, &body, &[], milestone, &mut warnings)?;
                known.insert(parent_slot, issue);
            }
        }
        for key in plan.batches.iter().flatten() {
            let slot: Key = (plan.id.clone(), Some(key.clone()));
            if known.contains_key(&slot) {
                continue;
            }
            created.insert(slot.clone());
            if dry_run {
                continue;
            }
            let spec = spec_for(file.issues.as_slice(), key)?;
            let deps = resolve_deps(&plan.id, spec)?;
            let body = issue_body(&plan.id, &plan.path, spec, &deps, &known);
            let title = spec.title.as_deref().unwrap_or(key).trim();
            let issue = maker.create(title, &body, &spec.labels, milestone, &mut warnings)?;
            known.insert(slot, issue);
        }
    }

    // Pass 2: links. An issue created in this run has none yet, so its
    // current links are only read for issues that already existed.
    let mut plans = Vec::new();
    for &pi in selected {
        let plan = &report.plans[pi];
        let file = &set.plans[pi].file;
        let parent_slot: Key = (plan.id.clone(), None);
        let parent = known.get(&parent_slot);
        let mut links_added = 0;

        let current_children: Vec<u64> = match parent {
            Some(p) if !created.contains(&parent_slot) => github.sub_issue_numbers(p.number)?,
            _ => Vec::new(),
        };

        let mut issues = Vec::new();
        for key in plan.batches.iter().flatten() {
            let slot: Key = (plan.id.clone(), Some(key.clone()));
            let spec = spec_for(file.issues.as_slice(), key)?;
            let deps = resolve_deps(&plan.id, spec)?;
            let issue = known.get(&slot);

            if let (Some(parent), Some(issue)) = (parent, issue) {
                if !dry_run && !current_children.contains(&issue.number) {
                    github.add_sub_issue(parent.number, issue.id)?;
                    links_added += 1;
                }
            }

            let mut blocked_by = Vec::new();
            let current: Vec<u64> = match issue {
                Some(i) if !dry_run && !deps.is_empty() && !created.contains(&slot) => {
                    github.blocked_by_numbers(i.number)?
                }
                _ => Vec::new(),
            };
            for dep in &deps {
                let blocker = match dep {
                    ResolvedDep::Planned { plan, key } => known.get(&(plan.clone(), Some(key.clone()))),
                    ResolvedDep::Number(n) => by_number.get(n),
                };
                match blocker {
                    Some(blocker) => {
                        blocked_by.push(format!("#{}", blocker.number));
                        if let (Some(issue), false) = (issue, dry_run) {
                            if !current.contains(&blocker.number) {
                                github.add_blocked_by(issue.number, blocker.id)?;
                                links_added += 1;
                            }
                        }
                    }
                    None if dry_run => blocked_by.push(dep.name()),
                    None => bail!("{}/{key}: {} has no issue to link to", plan.id, dep.name()),
                }
            }

            issues.push(IssueOutcome {
                key: key.clone(),
                title: spec.title.clone().unwrap_or_default().trim().to_string(),
                number: issue.map(|i| i.number),
                url: issue.map(|i| i.url.clone()),
                created: created.contains(&slot),
                blocked_by,
            });
        }

        plans.push(PlanOutcome {
            id: plan.id.clone(),
            path: plan.path.clone(),
            parent: IssueOutcome {
                key: String::new(),
                title: plan.title.clone(),
                number: parent.map(|p| p.number),
                url: parent.map(|p| p.url.clone()),
                created: created.contains(&parent_slot),
                blocked_by: Vec::new(),
            },
            issues,
            links_added,
        });
    }

    // Pass 3: person-made issues. Only now does every selected plan have its
    // issues, so a failed create above leaves them open. An entry in a plan
    // that wasn't selected and has no issue yet leaves them open too.
    let closed = if dry_run {
        Vec::new()
    } else {
        close_collected(set, report, selected, github, &known, &mut warnings)?
    };

    Ok(Outcome { dry_run, warnings, plans, closed })
}

/// Closes each open person-made issue named in `from:` by a selected plan,
/// once every entry that names it has an issue, after commenting which issues
/// it became. Entries count from every plan in the set, so a plan that wasn't
/// selected and has no issues yet keeps the issue open.
fn close_collected(
    set: &PlanSet,
    report: &Report,
    selected: &[usize],
    github: &dyn Github,
    known: &HashMap<Key, RemoteIssue>,
    warnings: &mut Vec<String>,
) -> Result<Vec<Closed>> {
    // Each number with every entry that names it, as plan ID and the issue
    // the entry became, in plan order.
    let mut named: BTreeMap<u64, Vec<(&str, Option<u64>)>> = BTreeMap::new();
    for (pi, plan) in report.plans.iter().enumerate() {
        for key in plan.batches.iter().flatten() {
            let spec = spec_for(&set.plans[pi].file.issues, key)?;
            let made = known.get(&(plan.id.clone(), Some(key.clone()))).map(|i| i.number);
            for &number in &spec.from {
                named.entry(number).or_default().push((plan.id.as_str(), made));
            }
        }
    }
    // Only the numbers this run's plans name are looked at.
    let wanted: HashSet<u64> = selected
        .iter()
        .flat_map(|&pi| set.plans[pi].file.issues.iter().flat_map(|spec| spec.from.iter().copied()))
        .collect();

    let mut closed = Vec::new();
    for (number, entries) in named {
        if !wanted.contains(&number) {
            continue;
        }
        let Some(entries) = entries.into_iter().map(|(id, made)| made.map(|n| (id, n))).collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        // The plans in plan order, each with the issues it made.
        let mut by_plan: Vec<(&str, Vec<u64>)> = Vec::new();
        for (id, made) in entries {
            match by_plan.iter_mut().find(|(p, _)| *p == id) {
                Some((_, numbers)) => numbers.push(made),
                None => by_plan.push((id, vec![made])),
            }
        }
        for (_, numbers) in &mut by_plan {
            numbers.sort_unstable();
            numbers.dedup();
        }
        let plans = by_plan.iter().map(|(id, _)| *id).collect::<Vec<_>>().join(", ");

        let issue = match github.issue_or_pr(number)? {
            Lookup::Issue(issue) => issue,
            Lookup::PullRequest => {
                warnings.push(format!("{plans}: from #{number} is a pull request, so it was not closed"));
                continue;
            }
            Lookup::Missing => {
                warnings.push(format!("{plans}: from #{number} does not exist, so nothing was closed"));
                continue;
            }
        };
        if parse_marker(&issue.body).is_some() {
            warnings.push(format!("{plans}: from #{number} is a factory issue, so it was not closed"));
            continue;
        }
        if !issue.open {
            continue;
        }

        github.comment(number, &planned_comment(&by_plan))?;
        github.close(number)?;
        closed.push(Closed {
            number,
            plan: plans,
            into: by_plan.into_iter().flat_map(|(_, numbers)| numbers).collect(),
        });
    }
    Ok(closed)
}

/// "Planned in `a-v1` as #31, #32." With more plans, each gets its own
/// clause: "Planned in `a-v1` as #31, and in `b-v1` as #40."
fn planned_comment(by_plan: &[(&str, Vec<u64>)]) -> String {
    let clauses: Vec<String> = by_plan
        .iter()
        .map(|(id, numbers)| format!("in `{id}` as {}", issue_list(numbers)))
        .collect();
    let joined = match clauses.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{}, and {last}", rest.join(", ")),
        _ => clauses.join(""),
    };
    format!("Planned {joined}.")
}

fn issue_list(numbers: &[u64]) -> String {
    numbers.iter().map(|n| format!("#{n}")).collect::<Vec<_>>().join(", ")
}

/// Creates issues with the `factory` label and their plan's milestone. The
/// labels and each milestone are looked up at the first issue that needs
/// them, so a run that creates nothing leaves them alone.
struct IssueMaker<'a> {
    github: &'a dyn Github,
    /// Whether new issues get `factory`, once the label has been checked.
    labelled: Option<bool>,
    /// The `device:` labels already made, or tried, in this run.
    devices: BTreeSet<String>,
    /// Milestone numbers by title.
    milestones: HashMap<String, u64>,
}

impl<'a> IssueMaker<'a> {
    fn new(github: &'a dyn Github) -> Self {
        IssueMaker { github, labelled: None, devices: BTreeSet::new(), milestones: HashMap::new() }
    }

    /// `labels` are the plan's own. `factory` goes after them.
    fn create(
        &mut self,
        title: &str,
        body: &str,
        labels: &[String],
        milestone: Option<&str>,
        warnings: &mut Vec<String>,
    ) -> Result<RemoteIssue> {
        let github = self.github;
        // Labels are best-effort. A label that can't be made never stops a plan.
        let labelled = *self.labelled.get_or_insert_with(|| {
            let made = LABELS
                .iter()
                .find(|l| l.name == FACTORY)
                .ok_or_else(|| anyhow!("it is not in the label set"))
                .and_then(|l| github.ensure_label(l.name, l.color, l.description));
            if let Err(e) = &made {
                warnings.push(format!("the {FACTORY} label could not be made, so new issues go without it: {e}"));
            }
            made.is_ok()
        });
        // A device label stays on its issue even when it can't be made here,
        // since it picks what the issue runs on.
        for label in labels.iter().filter(|label| label.starts_with(DEVICE_LABEL)) {
            if self.devices.insert(label.clone()) {
                let device = &label[DEVICE_LABEL.len()..];
                if let Err(e) = github.ensure_label(label, DEVICE_COLOR, &device_description(device)) {
                    warnings.push(format!("the {label} label could not be made: {e}"));
                }
            }
        }
        let mut labels = labels.to_vec();
        if labelled {
            labels.push(FACTORY.to_string());
        }
        let milestone = milestone.map(|m| self.milestone_number(m.trim())).transpose()?;
        github.create_issue(title, body, &labels, milestone)
    }

    fn milestone_number(&mut self, title: &str) -> Result<u64> {
        if let Some(&number) = self.milestones.get(title) {
            return Ok(number);
        }
        let number = self.github.milestone(title)?;
        self.milestones.insert(title.to_string(), number);
        Ok(number)
    }
}

enum ResolvedDep {
    Planned { plan: String, key: String },
    Number(u64),
}

impl ResolvedDep {
    fn name(&self) -> String {
        match self {
            ResolvedDep::Planned { plan, key } => format!("{plan}/{key}"),
            ResolvedDep::Number(n) => format!("#{n}"),
        }
    }
}

fn spec_for<'a>(issues: &'a [IssueSpec], key: &str) -> Result<&'a IssueSpec> {
    issues
        .iter()
        .find(|i| i.key.as_deref().map(str::trim) == Some(key))
        .ok_or_else(|| anyhow!("issue '{key}' is missing from its plan file"))
}

fn resolve_deps(plan_id: &str, spec: &IssueSpec) -> Result<Vec<ResolvedDep>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw in &spec.depends_on {
        let dep = match raw.parse().map_err(|e| anyhow!(e))? {
            Dep::Local(key) => ResolvedDep::Planned { plan: plan_id.to_string(), key },
            Dep::Cross { plan, key } => ResolvedDep::Planned { plan, key },
            Dep::Issue(n) => ResolvedDep::Number(n),
        };
        if seen.insert(dep.name()) {
            out.push(dep);
        }
    }
    Ok(out)
}

fn bullet_list(out: &mut String, heading: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    let _ = writeln!(out, "## {heading}\n");
    for item in items {
        let _ = writeln!(out, "- {item}");
    }
    out.push('\n');
}

fn issue_body(
    plan_id: &str,
    path: &str,
    spec: &IssueSpec,
    deps: &[ResolvedDep],
    known: &HashMap<Key, RemoteIssue>,
) -> String {
    let key = spec.key.clone().unwrap_or_default().trim().to_string();
    let marker = Marker {
        v: 1,
        plan: plan_id.to_string(),
        key: Some(key.clone()),
        scope: spec.scope.iter().map(|s| s.trim().to_string()).collect(),
        accept: spec.accept.iter().map(|s| s.trim().to_string()).collect(),
        flows: spec
            .flows
            .iter()
            .map(|f| MarkerFlow { file: f.file().trim().to_string(), new: f.is_new() })
            .collect(),
        accessibility_ids: spec.accessibility_ids.clone(),
        depends_on: deps.iter().map(ResolvedDep::name).collect(),
    };

    let mut out = marker_line(&marker);
    out.push_str("\n\n");
    if let Some(summary) = spec.summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let _ = writeln!(out, "{summary}\n");
    }
    if !spec.from.is_empty() {
        let _ = writeln!(out, "From {}\n", issue_list(&spec.from));
    }
    let code = |s: &String| format!("`{}`", s.trim());
    bullet_list(&mut out, "Scope", &spec.scope.iter().map(code).collect::<Vec<_>>());
    bullet_list(
        &mut out,
        "Acceptance criteria",
        &spec.accept.iter().map(|a| format!("[ ] {}", a.trim())).collect::<Vec<_>>(),
    );
    bullet_list(
        &mut out,
        "Maestro flows",
        &spec
            .flows
            .iter()
            .map(|f| format!("`{}`{}", f.file().trim(), if f.is_new() { " (new, written before development)" } else { "" }))
            .collect::<Vec<_>>(),
    );
    bullet_list(&mut out, "Accessibility IDs", &spec.accessibility_ids.iter().map(code).collect::<Vec<_>>());
    bullet_list(
        &mut out,
        "Depends on",
        &deps
            .iter()
            .map(|dep| match dep {
                ResolvedDep::Number(n) => format!("#{n}"),
                ResolvedDep::Planned { plan, key } => match known.get(&(plan.clone(), Some(key.clone()))) {
                    Some(issue) => format!("#{} (`{plan}/{key}`)", issue.number),
                    None => format!("`{plan}/{key}`"),
                },
            })
            .collect::<Vec<_>>(),
    );
    let _ = writeln!(out, "---");
    let _ = writeln!(
        out,
        "Plan `{plan_id}`, key `{key}`, created from `{path}`. The first line of this issue is read by `factory`, so leave it as it is."
    );
    out
}

fn parent_body(plan_id: &str, path: &str, summary: Option<&str>, batches: &[Vec<String>]) -> String {
    let marker = Marker {
        v: 1,
        plan: plan_id.to_string(),
        key: None,
        scope: Vec::new(),
        accept: Vec::new(),
        flows: Vec::new(),
        accessibility_ids: Vec::new(),
        depends_on: Vec::new(),
    };
    let mut out = marker_line(&marker);
    out.push_str("\n\n");
    if let Some(summary) = summary.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = writeln!(out, "{summary}\n");
    }
    let _ = writeln!(out, "## Batches\n");
    for (i, batch) in batches.iter().enumerate() {
        let keys: Vec<String> = batch.iter().map(|k| format!("`{k}`")).collect();
        let _ = writeln!(out, "{}. {}", i + 1, keys.join(", "));
    }
    let _ = writeln!(out, "\n---");
    let _ = writeln!(
        out,
        "Parent issue for plan `{plan_id}`, created from `{path}`. The first line of this issue is read by `factory`, so leave it as it is."
    );
    out
}

fn counts(plan: &PlanOutcome) -> (usize, usize) {
    let all = std::iter::once(&plan.parent).chain(plan.issues.iter());
    let created = all.clone().filter(|i| i.created).count();
    (created, all.count() - created)
}

fn summary_line(outcome: &Outcome, plan: &PlanOutcome) -> String {
    let (created, existing) = counts(plan);
    if outcome.dry_run {
        format!("{created} would be created, {existing} already exist")
    } else {
        format!("{created} created, {existing} already existed, {} links added", plan.links_added)
    }
}

fn number_text(issue: &IssueOutcome) -> String {
    issue.number.map_or_else(|| "(new)".to_string(), |n| format!("#{n}"))
}

fn status_text(outcome: &Outcome, issue: &IssueOutcome) -> &'static str {
    match (issue.created, outcome.dry_run) {
        (true, true) => "would be created",
        (true, false) => "created",
        (false, _) => "already existed",
    }
}

pub fn text(outcome: &Outcome) -> String {
    let mut out = String::new();
    for warning in &outcome.warnings {
        let _ = writeln!(out, "WARN {warning}");
    }
    for plan in &outcome.plans {
        let _ = writeln!(out, "plan {}: {}", plan.id, summary_line(outcome, plan));
        for issue in std::iter::once(&plan.parent).chain(plan.issues.iter()) {
            let key = if issue.key.is_empty() { "(parent)" } else { issue.key.as_str() };
            let blocked = if issue.blocked_by.is_empty() {
                String::new()
            } else {
                format!("   blocked by {}", issue.blocked_by.join(", "))
            };
            let _ = writeln!(
                out,
                "  {:<6} {:<16} {}{}",
                number_text(issue),
                key,
                status_text(outcome, issue),
                blocked
            );
        }
    }
    for closed in &outcome.closed {
        let _ = writeln!(out, "closed #{}: became {} ({})", closed.number, issue_list(&closed.into), closed.plan);
    }
    if outcome.plans.is_empty() {
        out.push_str("no plans to create\n");
    }
    out
}

pub fn markdown(outcome: &Outcome) -> String {
    let mut out = format!("{COMMENT_MARKER}\n");
    for plan in &outcome.plans {
        let _ = writeln!(out, "## Issues for plan `{}`\n", plan.id);
        let _ = writeln!(out, "{}. File: `{}`\n", summary_line(outcome, plan), plan.path);
        out.push_str("| Key | Issue | Title | Status | Blocked by |\n| --- | --- | --- | --- | --- |\n");
        for issue in std::iter::once(&plan.parent).chain(plan.issues.iter()) {
            let key = if issue.key.is_empty() { "(parent)".to_string() } else { format!("`{}`", issue.key) };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} |",
                key,
                number_text(issue),
                issue.title.replace('|', "\\|"),
                status_text(outcome, issue),
                issue.blocked_by.join(", ")
            );
        }
        out.push('\n');
    }
    if !outcome.closed.is_empty() {
        out.push_str("## Closed\n\n| Issue | Became | Plan |\n| --- | --- | --- |\n");
        for closed in &outcome.closed {
            let _ = writeln!(out, "| #{} | {} | {} |", closed.number, issue_list(&closed.into), closed.plan);
        }
        out.push('\n');
    }
    if !outcome.warnings.is_empty() {
        out.push_str("**Warnings**\n\n");
        for warning in &outcome.warnings {
            let _ = writeln!(out, "- {warning}");
        }
    }
    out
}

/// The real GitHub, through `gh api`.
pub struct GhIssues {
    pub repo: String,
}

impl GhIssues {
    fn remote(value: &serde_json::Value) -> Option<RemoteIssue> {
        if value.get("pull_request").is_some() {
            return None;
        }
        Some(RemoteIssue {
            id: value.get("id")?.as_u64()?,
            number: value.get("number")?.as_u64()?,
            body: value.get("body").and_then(|b| b.as_str()).unwrap_or("").to_string(),
            url: value.get("html_url").and_then(|u| u.as_str()).unwrap_or("").to_string(),
            open: value.get("state").and_then(|s| s.as_str()) == Some("open"),
        })
    }

    fn numbers(values: Vec<serde_json::Value>) -> Vec<u64> {
        values.iter().filter_map(|v| v.get("number").and_then(|n| n.as_u64())).collect()
    }

    /// GitHub asks for a pause between writes, or it starts refusing them.
    fn pace() {
        std::thread::sleep(Duration::from_millis(1000));
    }
}

impl Github for GhIssues {
    fn list_issues(&self) -> Result<Vec<RemoteIssue>> {
        let values = gh::api_list(&format!("repos/{}/issues?state=all", self.repo))?;
        Ok(values.iter().filter_map(Self::remote).collect())
    }

    fn get_issue(&self, number: u64) -> Result<Option<RemoteIssue>> {
        match gh::api("GET", &format!("repos/{}/issues/{number}", self.repo), None) {
            Ok(value) => Ok(Self::remote(&value)),
            Err(e) if e.is(404) || e.is(410) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn ensure_label(&self, name: &str, color: &str, description: &str) -> Result<()> {
        match gh::api("GET", &format!("repos/{}/labels/{}", self.repo, gh::encode(name)), None) {
            Ok(_) => Ok(()),
            Err(e) if e.is(404) => {
                Self::pace();
                let request = json!({ "name": name, "color": color, "description": description });
                gh::api("POST", &format!("repos/{}/labels", self.repo), Some(&request))?;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }

    fn milestone(&self, title: &str) -> Result<u64> {
        let all = gh::api_list(&format!("repos/{}/milestones?state=all", self.repo))?;
        let found = all
            .iter()
            .find(|m| m.get("title").and_then(|t| t.as_str()) == Some(title))
            .and_then(|m| m.get("number").and_then(|n| n.as_u64()));
        if let Some(number) = found {
            return Ok(number);
        }
        Self::pace();
        let request = json!({ "title": title });
        let value = gh::api("POST", &format!("repos/{}/milestones", self.repo), Some(&request))?;
        value
            .get("number")
            .and_then(|n| n.as_u64())
            .ok_or_else(|| anyhow!("GitHub returned milestone {title} without a number"))
    }

    fn create_issue(&self, title: &str, body: &str, labels: &[String], milestone: Option<u64>) -> Result<RemoteIssue> {
        Self::pace();
        let mut request = json!({ "title": title, "body": body, "labels": labels });
        if let Some(number) = milestone {
            request["milestone"] = json!(number);
        }
        let value = gh::api("POST", &format!("repos/{}/issues", self.repo), Some(&request))?;
        Self::remote(&value).ok_or_else(|| anyhow!("GitHub returned an issue without an id"))
    }

    fn sub_issue_numbers(&self, parent: u64) -> Result<Vec<u64>> {
        Ok(Self::numbers(gh::api_list(&format!("repos/{}/issues/{parent}/sub_issues", self.repo))?))
    }

    fn add_sub_issue(&self, parent: u64, child_id: u64) -> Result<()> {
        Self::pace();
        let request = json!({ "sub_issue_id": child_id });
        gh::api("POST", &format!("repos/{}/issues/{parent}/sub_issues", self.repo), Some(&request))?;
        Ok(())
    }

    fn blocked_by_numbers(&self, number: u64) -> Result<Vec<u64>> {
        let path = format!("repos/{}/issues/{number}/dependencies/blocked_by", self.repo);
        Ok(Self::numbers(gh::api_list(&path)?))
    }

    fn add_blocked_by(&self, number: u64, blocker_id: u64) -> Result<()> {
        Self::pace();
        let request = json!({ "issue_id": blocker_id });
        let path = format!("repos/{}/issues/{number}/dependencies/blocked_by", self.repo);
        gh::api("POST", &path, Some(&request))?;
        Ok(())
    }

    fn issue_or_pr(&self, number: u64) -> Result<Lookup> {
        match gh::api("GET", &format!("repos/{}/issues/{number}", self.repo), None) {
            Ok(value) if value.get("pull_request").is_some() => Ok(Lookup::PullRequest),
            Ok(value) => Self::remote(&value)
                .map(Lookup::Issue)
                .ok_or_else(|| anyhow!("GitHub returned issue #{number} without an id")),
            Err(e) if e.is(404) || e.is(410) => Ok(Lookup::Missing),
            Err(e) => Err(e.into()),
        }
    }

    fn comment(&self, number: u64, body: &str) -> Result<()> {
        Self::pace();
        let request = json!({ "body": body });
        gh::api("POST", &format!("repos/{}/issues/{number}/comments", self.repo), Some(&request))?;
        Ok(())
    }

    fn close(&self, number: u64) -> Result<()> {
        Self::pace();
        let request = json!({ "state": "closed", "state_reason": "completed" });
        gh::api("PATCH", &format!("repos/{}/issues/{number}", self.repo), Some(&request))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::workflow::{device_list, DeviceInfo};
    use crate::plan::model::{parse_str, LoadedPlan};
    use crate::plan::validate::{validate, Options};
    use std::cell::RefCell;
    use std::path::PathBuf;

    #[derive(Default)]
    struct Fake {
        issues: RefCell<Vec<RemoteIssue>>,
        children: RefCell<HashMap<u64, Vec<u64>>>,
        blockers: RefCell<HashMap<u64, Vec<u64>>>,
        writes: RefCell<usize>,
        /// What each issue was created with, by number.
        created_with: RefCell<HashMap<u64, CreatedWith>>,
        /// Every `ensure_label` call, as name, color and description.
        label_calls: RefCell<Vec<(String, String, String)>>,
        /// Makes `ensure_label` fail.
        label_fails: bool,
        /// Milestone titles. A milestone's number is its place in the list, from 1.
        milestones: RefCell<Vec<String>>,
        /// Every title `milestone` was asked for.
        milestone_lookups: RefCell<Vec<String>>,
        /// Numbers that are pull requests.
        pull_requests: Vec<u64>,
        /// Makes `create_issue` fail for the issue with this title.
        create_fails: Option<&'static str>,
        /// Every `comment` call, as number and body.
        comments: RefCell<Vec<(u64, String)>>,
        /// Every number `close` was called with.
        closes: RefCell<Vec<u64>>,
    }

    #[derive(Debug)]
    struct CreatedWith {
        labels: Vec<String>,
        milestone: Option<u64>,
    }

    impl Fake {
        fn number_of(&self, id: u64) -> u64 {
            id - 1000
        }
    }

    impl Github for Fake {
        fn list_issues(&self) -> Result<Vec<RemoteIssue>> {
            Ok(self.issues.borrow().clone())
        }
        fn get_issue(&self, number: u64) -> Result<Option<RemoteIssue>> {
            Ok(self.issues.borrow().iter().find(|i| i.number == number).cloned())
        }
        fn ensure_label(&self, name: &str, color: &str, description: &str) -> Result<()> {
            let exists = self.label_calls.borrow().iter().any(|(n, _, _)| n == name);
            self.label_calls.borrow_mut().push((name.to_string(), color.to_string(), description.to_string()));
            if self.label_fails {
                bail!("HTTP 500");
            }
            if !exists {
                *self.writes.borrow_mut() += 1;
            }
            Ok(())
        }
        fn milestone(&self, title: &str) -> Result<u64> {
            self.milestone_lookups.borrow_mut().push(title.to_string());
            if let Some(i) = self.milestones.borrow().iter().position(|t| t == title) {
                return Ok(i as u64 + 1);
            }
            *self.writes.borrow_mut() += 1;
            self.milestones.borrow_mut().push(title.to_string());
            Ok(self.milestones.borrow().len() as u64)
        }
        fn create_issue(&self, title: &str, body: &str, labels: &[String], milestone: Option<u64>) -> Result<RemoteIssue> {
            if self.create_fails == Some(title) {
                bail!("HTTP 502");
            }
            *self.writes.borrow_mut() += 1;
            let number = self.issues.borrow().iter().map(|i| i.number).max().unwrap_or(0) + 1;
            let issue = RemoteIssue { id: number + 1000, number, body: body.to_string(), url: format!("u/{number}"), open: true };
            self.issues.borrow_mut().push(issue.clone());
            self.created_with.borrow_mut().insert(number, CreatedWith { labels: labels.to_vec(), milestone });
            Ok(issue)
        }
        fn sub_issue_numbers(&self, parent: u64) -> Result<Vec<u64>> {
            Ok(self.children.borrow().get(&parent).cloned().unwrap_or_default())
        }
        fn add_sub_issue(&self, parent: u64, child_id: u64) -> Result<()> {
            *self.writes.borrow_mut() += 1;
            self.children.borrow_mut().entry(parent).or_default().push(self.number_of(child_id));
            Ok(())
        }
        fn blocked_by_numbers(&self, number: u64) -> Result<Vec<u64>> {
            Ok(self.blockers.borrow().get(&number).cloned().unwrap_or_default())
        }
        fn add_blocked_by(&self, number: u64, blocker_id: u64) -> Result<()> {
            *self.writes.borrow_mut() += 1;
            self.blockers.borrow_mut().entry(number).or_default().push(self.number_of(blocker_id));
            Ok(())
        }
        fn issue_or_pr(&self, number: u64) -> Result<Lookup> {
            if self.pull_requests.contains(&number) {
                return Ok(Lookup::PullRequest);
            }
            Ok(self.get_issue(number)?.map_or(Lookup::Missing, Lookup::Issue))
        }
        fn comment(&self, number: u64, body: &str) -> Result<()> {
            *self.writes.borrow_mut() += 1;
            self.comments.borrow_mut().push((number, body.to_string()));
            Ok(())
        }
        fn close(&self, number: u64) -> Result<()> {
            *self.writes.borrow_mut() += 1;
            self.closes.borrow_mut().push(number);
            if let Some(issue) = self.issues.borrow_mut().iter_mut().find(|i| i.number == number) {
                issue.open = false;
            }
            Ok(())
        }
    }

    /// An open issue a person filed by hand, so its body has no marker.
    fn person_made(number: u64) -> RemoteIssue {
        RemoteIssue {
            id: number + 1000,
            number,
            body: "Export would help.".into(),
            url: format!("u/{number}"),
            open: true,
        }
    }

    fn is_open(fake: &Fake, number: u64) -> bool {
        fake.issues.borrow().iter().any(|i| i.number == number && i.open)
    }

    const PLAN: &str = r#"
plan: water-v1
title: Water tracker
issues:
  - {key: entry-ui, title: Entry, scope: [Sources/UI/Entry/], accept: ["Tap --> total changes"], depends_on: [model]}
  - {key: model, title: Model, scope: [Sources/Model/], accept: [x], labels: ["size:S"]}
  - {key: history-ui, title: History, scope: [Sources/UI/History/], accept: [x], depends_on: [model, entry-ui]}
"#;

    fn load(files: &[(&str, &str)]) -> (PlanSet, Report) {
        load_for(files, Vec::new())
    }

    /// Loads plans for a project that lists `devices`.
    fn load_for(files: &[(&str, &str)], devices: Vec<DeviceInfo>) -> (PlanSet, Report) {
        let mut set = PlanSet::default();
        for (name, text) in files {
            let file = parse_str(text).expect("plan parses");
            set.plans.push(LoadedPlan { path: PathBuf::from(format!("plans/{name}.yaml")), file });
        }
        let report = validate(&set, &Options { flows_dir: PathBuf::from("/nonexistent"), devices, changed: None });
        assert!(report.ok, "{:?}", report.plans.iter().map(|p| &p.errors).collect::<Vec<_>>());
        (set, report)
    }

    #[test]
    fn first_run_creates_issues_and_links() {
        let (set, report) = load(&[("water-v1", PLAN)]);
        let fake = Fake::default();
        let outcome = create(&set, &report, &[0], &fake, false).unwrap();
        let plan = &outcome.plans[0];

        // Parent, then model before the two issues that depend on it.
        assert_eq!(plan.parent.number, Some(1));
        let order: Vec<(&str, Option<u64>)> = plan.issues.iter().map(|i| (i.key.as_str(), i.number)).collect();
        assert_eq!(order, vec![("model", Some(2)), ("entry-ui", Some(3)), ("history-ui", Some(4))]);
        assert_eq!(fake.children.borrow()[&1], vec![2, 3, 4]);
        assert_eq!(fake.blockers.borrow()[&3], vec![2]);
        assert_eq!(fake.blockers.borrow()[&4], vec![2, 3]);
        assert_eq!(plan.links_added, 6);
        assert_eq!(counts(plan), (4, 0));
    }

    #[test]
    fn second_run_creates_nothing() {
        let (set, report) = load(&[("water-v1", PLAN)]);
        let fake = Fake::default();
        create(&set, &report, &[0], &fake, false).unwrap();
        let writes = *fake.writes.borrow();

        let outcome = create(&set, &report, &[0], &fake, false).unwrap();
        assert_eq!(*fake.writes.borrow(), writes);
        assert_eq!(fake.label_calls.borrow().len(), 1);
        assert_eq!(counts(&outcome.plans[0]), (0, 4));
        assert_eq!(outcome.plans[0].links_added, 0);
        assert_eq!(outcome.plans[0].issues[2].blocked_by, vec!["#2", "#3"]);
    }

    #[test]
    fn rerun_repairs_a_missing_link() {
        let (set, report) = load(&[("water-v1", PLAN)]);
        let fake = Fake::default();
        create(&set, &report, &[0], &fake, false).unwrap();
        fake.blockers.borrow_mut().insert(4, vec![2]);
        fake.children.borrow_mut().insert(1, vec![2, 4]);

        let outcome = create(&set, &report, &[0], &fake, false).unwrap();
        assert_eq!(outcome.plans[0].links_added, 2);
        assert_eq!(fake.blockers.borrow()[&4], vec![2, 3]);
        assert_eq!(fake.issues.borrow().len(), 4);
    }

    #[test]
    fn dry_run_writes_nothing() {
        let (set, report) = load(&[("water-v1", PLAN)]);
        let fake = Fake::default();
        let outcome = create(&set, &report, &[0], &fake, true).unwrap();
        assert_eq!(*fake.writes.borrow(), 0);
        assert_eq!(counts(&outcome.plans[0]), (4, 0));
        assert_eq!(outcome.plans[0].issues[1].blocked_by, vec!["water-v1/model"]);
    }

    #[test]
    fn cross_plan_and_numbered_dependencies_link_to_existing_issues() {
        let next = r##"
plan: next-v1
title: Next
issues:
  - {key: export, title: Export, scope: [Sources/Export/], accept: [x], depends_on: [water-v1/model, "#3"]}
"##;
        let (set, report) = load(&[("water-v1", PLAN), ("next-v1", next)]);
        let fake = Fake::default();

        let early = create(&set, &report, &[1], &fake, false).unwrap_err().to_string();
        assert!(early.contains("create plan water-v1 first"), "{early}");
        assert_eq!(*fake.writes.borrow(), 0);

        create(&set, &report, &[0], &fake, false).unwrap();
        let outcome = create(&set, &report, &[1], &fake, false).unwrap();
        assert_eq!(outcome.plans[0].issues[0].number, Some(6));
        assert_eq!(fake.blockers.borrow()[&6], vec![2, 3]);
    }

    #[test]
    fn marker_survives_comment_closing_text() {
        let (set, report) = load(&[("water-v1", PLAN)]);
        let fake = Fake::default();
        create(&set, &report, &[0], &fake, false).unwrap();
        let body = fake.issues.borrow()[2].body.clone();
        assert_eq!(body.matches("-->").count(), 2, "{body}");
        let marker = parse_marker(&body).unwrap();
        assert_eq!(marker.key.as_deref(), Some("entry-ui"));
        assert_eq!(marker.accept, vec!["Tap --> total changes"]);
        assert_eq!(marker.depends_on, vec!["water-v1/model"]);
    }

    /// Names the same milestone as `v0.3.0`, with spaces around it.
    const NEXT: &str = r#"
plan: next-v1
title: Next
milestone: " v0.3.0 "
issues:
  - {key: export, title: Export, scope: [Sources/Export/], accept: [x]}
"#;

    #[test]
    fn every_created_issue_carries_the_factory_label() {
        let (set, report) = load(&[("water-v1", PLAN)]);
        let fake = Fake::default();
        create(&set, &report, &[0], &fake, false).unwrap();

        let made = fake.created_with.borrow();
        assert_eq!(made.len(), 4);
        assert_eq!(made[&1].labels, vec!["factory"]);
        assert_eq!(made[&2].labels, vec!["size:S", "factory"]);
        assert!(made.values().all(|m| m.labels.last().map(String::as_str) == Some("factory")), "{made:?}");
        let def = LABELS.iter().find(|l| l.name == FACTORY).unwrap();
        let wanted = (def.name.to_string(), def.color.to_string(), def.description.to_string());
        assert_eq!(*fake.label_calls.borrow(), vec![wanted]);
    }

    #[test]
    fn the_milestone_is_found_or_made_once_and_set_on_every_issue() {
        let water = PLAN.replacen("title: Water tracker\n", "title: Water tracker\nmilestone: v0.3.0\n", 1);
        let (set, report) = load(&[("water-v1", water.as_str()), ("next-v1", NEXT)]);
        let fake = Fake { milestones: RefCell::new(vec!["v0.2.0".into()]), ..Fake::default() };

        create(&set, &report, &[0], &fake, false).unwrap();
        assert_eq!(*fake.milestones.borrow(), vec!["v0.2.0", "v0.3.0"]);
        assert_eq!(*fake.milestone_lookups.borrow(), vec!["v0.3.0"]);
        assert_eq!(fake.created_with.borrow().len(), 4);
        assert!(fake.created_with.borrow().values().all(|m| m.milestone == Some(2)));

        create(&set, &report, &[1], &fake, false).unwrap();
        assert_eq!(*fake.milestones.borrow(), vec!["v0.2.0", "v0.3.0"]);
        assert_eq!(*fake.milestone_lookups.borrow(), vec!["v0.3.0", "v0.3.0"]);
        assert_eq!(fake.created_with.borrow().len(), 6);
        assert!(fake.created_with.borrow().values().all(|m| m.milestone == Some(2)));
    }

    #[test]
    fn a_plan_without_a_milestone_sets_none() {
        let (set, report) = load(&[("water-v1", PLAN)]);
        let fake = Fake::default();
        create(&set, &report, &[0], &fake, false).unwrap();

        assert!(fake.milestone_lookups.borrow().is_empty());
        assert_eq!(fake.created_with.borrow().len(), 4);
        assert!(fake.created_with.borrow().values().all(|m| m.milestone.is_none()));
    }

    #[test]
    fn an_issue_from_person_made_issues_says_so() {
        let text = r#"
plan: collect-v1
title: Collected
issues:
  - {key: export-csv, title: Export CSV, summary: Share every day as CSV., scope: [Sources/Export/], accept: [x], from: [12, 15]}
  - {key: export-button, title: Export button, scope: [Sources/History/], accept: [x], depends_on: [export-csv]}
"#;
        let (set, report) = load(&[("collect-v1", text)]);
        let fake = Fake::default();
        create(&set, &report, &[0], &fake, false).unwrap();

        let issues = fake.issues.borrow();
        let body = &issues[1].body;
        let lines: Vec<&str> = body.lines().collect();
        let summary = lines.iter().position(|l| *l == "Share every day as CSV.");
        let from = lines.iter().position(|l| *l == "From #12, #15");
        let heading = lines.iter().position(|l| l.starts_with("## "));
        assert!(summary.is_some() && from.is_some() && heading.is_some(), "{body}");
        assert!(summary < from && from < heading, "{body}");
        assert!(!issues[2].body.contains("From #"), "{}", issues[2].body);
    }

    #[test]
    fn a_dry_run_makes_no_label_and_no_milestone() {
        let (set, report) = load(&[("next-v1", NEXT)]);
        let fake = Fake::default();
        create(&set, &report, &[0], &fake, true).unwrap();

        assert!(fake.label_calls.borrow().is_empty());
        assert!(fake.milestone_lookups.borrow().is_empty());
        assert!(fake.milestones.borrow().is_empty());
    }

    #[test]
    fn a_failed_label_does_not_stop_the_plan() {
        let (set, report) = load(&[("water-v1", PLAN)]);
        let fake = Fake { label_fails: true, ..Fake::default() };
        let outcome = create(&set, &report, &[0], &fake, false).unwrap();

        assert_eq!(counts(&outcome.plans[0]), (4, 0));
        assert_eq!(fake.label_calls.borrow().len(), 1);
        assert_eq!(fake.created_with.borrow()[&1].labels, Vec::<String>::new());
        assert_eq!(fake.created_with.borrow()[&2].labels, vec!["size:S"]);
        assert_eq!(outcome.warnings.len(), 1, "{:?}", outcome.warnings);
        assert!(outcome.warnings[0].contains("factory label"), "{:?}", outcome.warnings);
    }

    /// Two iPad issues and one iPhone issue, in a project that lists both.
    const DEVICES: &str = r#"
plan: pad-v1
title: Both devices
issues:
  - {key: pad-a, title: Pad A, scope: [a/], accept: [x], labels: ["device:ipad"]}
  - {key: pad-b, title: Pad B, scope: [b/], accept: [x], labels: ["device:ipad", "size:S"]}
  - {key: phone, title: Phone, scope: [c/], accept: [x], labels: ["device:ios"]}
"#;

    fn ios_and_ipad() -> Vec<DeviceInfo> {
        device_list("devices:\n  ios: { acceptance: maestro, simulator: iphone }\n  ipad: { acceptance: maestro, simulator: ipad }\n").unwrap()
    }

    #[test]
    fn a_device_label_is_made_once_before_its_first_issue() {
        let (set, report) = load_for(&[("pad-v1", DEVICES)], ios_and_ipad());
        let fake = Fake::default();
        let outcome = create(&set, &report, &[0], &fake, false).unwrap();

        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        let made = fake.created_with.borrow();
        assert_eq!(made[&2].labels, vec!["device:ipad", "factory"]);
        assert_eq!(made[&3].labels, vec!["device:ipad", "size:S", "factory"]);
        assert_eq!(made[&4].labels, vec!["device:ios", "factory"]);
        let calls = fake.label_calls.borrow();
        let calls: Vec<(&str, &str, &str)> = calls.iter().map(|(n, c, d)| (n.as_str(), c.as_str(), d.as_str())).collect();
        assert_eq!(calls[0].0, "factory");
        assert_eq!(
            calls[1..],
            [("device:ipad", "0052cc", "Runs the ipad device's workflow"), ("device:ios", "0052cc", "Runs the ios device's workflow")]
        );
    }

    #[test]
    fn a_device_label_that_cant_be_made_is_a_warning() {
        let (set, report) = load_for(&[("pad-v1", DEVICES)], ios_and_ipad());
        let fake = Fake { label_fails: true, ..Fake::default() };
        let outcome = create(&set, &report, &[0], &fake, false).unwrap();

        assert_eq!(counts(&outcome.plans[0]), (4, 0));
        // Each label is tried once, and its issues still name their device.
        let tried: Vec<String> = fake.label_calls.borrow().iter().map(|(n, _, _)| n.clone()).collect();
        assert_eq!(tried, ["factory", "device:ipad", "device:ios"]);
        assert_eq!(fake.created_with.borrow()[&3].labels, vec!["device:ipad", "size:S"]);
        assert_eq!(outcome.warnings.len(), 3, "{:?}", outcome.warnings);
        assert!(outcome.warnings[1].starts_with("the device:ipad label could not be made: "), "{:?}", outcome.warnings);
        assert!(outcome.warnings[2].starts_with("the device:ios label could not be made: "), "{:?}", outcome.warnings);
    }

    /// Two entries collected from person-made #12.
    const COLLECTED: &str = r#"
plan: collect-v1
title: Collected
issues:
  - {key: export-csv, title: Export CSV, scope: [Sources/Export/], accept: [x], from: [12]}
  - {key: export-button, title: Export button, scope: [Sources/History/], accept: [x], depends_on: [export-csv], from: [12]}
"#;

    #[test]
    fn a_collected_issue_closes_once_its_issues_exist() {
        let (set, report) = load(&[("collect-v1", COLLECTED)]);
        let fake = Fake { issues: RefCell::new(vec![person_made(12)]), ..Fake::default() };
        let outcome = create(&set, &report, &[0], &fake, false).unwrap();

        // The parent is #13, then the two entries.
        let made: Vec<Option<u64>> = outcome.plans[0].issues.iter().map(|i| i.number).collect();
        assert_eq!(made, vec![Some(14), Some(15)]);
        assert_eq!(*fake.comments.borrow(), vec![(12, "Planned in `collect-v1` as #14, #15.".to_string())]);
        assert_eq!(*fake.closes.borrow(), vec![12]);
        assert!(!is_open(&fake, 12));
        assert_eq!(outcome.closed, vec![Closed { number: 12, plan: "collect-v1".into(), into: vec![14, 15] }]);

        let md = markdown(&outcome);
        assert!(md.contains("## Closed\n\n| Issue | Became | Plan |\n| --- | --- | --- |\n| #12 | #14, #15 | collect-v1 |\n"), "{md}");
        let txt = text(&outcome);
        assert!(txt.contains("closed #12: became #14, #15 (collect-v1)\n"), "{txt}");
    }

    #[test]
    fn an_issue_named_by_two_plans_lists_each() {
        let a = r#"
plan: a-v1
title: A
issues:
  - {key: a, title: A, scope: [a/], accept: [x], from: [12]}
"#;
        let b = r#"
plan: b-v1
title: B
issues:
  - {key: b, title: B, scope: [b/], accept: [x], from: [12]}
"#;
        let (set, report) = load(&[("a-v1", a), ("b-v1", b)]);
        let fake = Fake { issues: RefCell::new(vec![person_made(12)]), ..Fake::default() };
        let outcome = create(&set, &report, &[0, 1], &fake, false).unwrap();

        // a-v1 is #13 and #14, b-v1 is #15 and #16.
        assert_eq!(*fake.comments.borrow(), vec![(12, "Planned in `a-v1` as #14, and in `b-v1` as #16.".to_string())]);
        assert_eq!(outcome.closed, vec![Closed { number: 12, plan: "a-v1, b-v1".into(), into: vec![14, 16] }]);
    }

    #[test]
    fn an_issue_also_named_by_an_unselected_plan_without_issues_stays_open() {
        let a = r#"
plan: a-v1
title: A
issues:
  - {key: a, title: A, scope: [a/], accept: [x], from: [12]}
"#;
        let b = r#"
plan: b-v1
title: B
issues:
  - {key: b, title: B, scope: [b/], accept: [x], from: [12]}
"#;
        let (set, report) = load(&[("a-v1", a), ("b-v1", b)]);
        let fake = Fake { issues: RefCell::new(vec![person_made(12)]), ..Fake::default() };

        // Only b-v1 changed. a-v1 also names #12 but has no issues yet.
        let outcome = create(&set, &report, &[1], &fake, false).unwrap();
        assert_eq!(outcome.plans[0].issues[0].number, Some(14));
        assert!(fake.comments.borrow().is_empty());
        assert!(fake.closes.borrow().is_empty());
        assert!(is_open(&fake, 12));
        assert!(outcome.closed.is_empty());

        // Once a-v1 has its issues too, #12 closes and names both plans.
        let outcome = create(&set, &report, &[0], &fake, false).unwrap();
        assert_eq!(*fake.comments.borrow(), vec![(12, "Planned in `a-v1` as #16, and in `b-v1` as #14.".to_string())]);
        assert_eq!(outcome.closed, vec![Closed { number: 12, plan: "a-v1, b-v1".into(), into: vec![16, 14] }]);
        assert!(!is_open(&fake, 12));
    }

    #[test]
    fn a_run_only_closes_numbers_its_own_plans_name() {
        let other = r#"
plan: other-v1
title: Other
issues:
  - {key: other, title: Other, scope: [Sources/Other/], accept: [x]}
"#;
        let (set, report) = load(&[("collect-v1", COLLECTED), ("other-v1", other)]);
        let fake = Fake { issues: RefCell::new(vec![person_made(12)]), ..Fake::default() };
        create(&set, &report, &[0], &fake, false).unwrap();
        // A person reopens #12, then an unrelated plan merges.
        fake.issues.borrow_mut()[0].open = true;
        let outcome = create(&set, &report, &[1], &fake, false).unwrap();

        assert_eq!(fake.comments.borrow().len(), 1);
        assert_eq!(*fake.closes.borrow(), vec![12]);
        assert!(is_open(&fake, 12));
        assert!(outcome.closed.is_empty());
    }

    #[test]
    fn a_rerun_leaves_a_closed_issue_alone() {
        let (set, report) = load(&[("collect-v1", COLLECTED)]);
        let fake = Fake { issues: RefCell::new(vec![person_made(12)]), ..Fake::default() };
        create(&set, &report, &[0], &fake, false).unwrap();
        let outcome = create(&set, &report, &[0], &fake, false).unwrap();

        assert_eq!(fake.comments.borrow().len(), 1);
        assert_eq!(*fake.closes.borrow(), vec![12]);
        assert!(outcome.closed.is_empty());
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    }

    #[test]
    fn an_issue_named_by_an_entry_that_was_not_created_stays_open() {
        let import = r#"
plan: import-v1
title: Import
issues:
  - {key: import-csv, title: Import CSV, scope: [Sources/Import/], accept: [x], from: [12]}
"#;
        let (set, report) = load(&[("collect-v1", COLLECTED), ("import-v1", import)]);
        let fake = Fake {
            issues: RefCell::new(vec![person_made(12)]),
            create_fails: Some("Import CSV"),
            ..Fake::default()
        };
        let err = create(&set, &report, &[0, 1], &fake, false).unwrap_err().to_string();

        assert!(err.contains("HTTP 502"), "{err}");
        // Both collect-v1 entries and the import-v1 parent exist, but not import-csv.
        assert_eq!(fake.issues.borrow().len(), 5);
        assert!(fake.comments.borrow().is_empty());
        assert!(fake.closes.borrow().is_empty());
        assert!(is_open(&fake, 12));
    }

    #[test]
    fn pull_requests_missing_numbers_and_factory_issues_are_skipped() {
        let plan = r#"
plan: skip-v1
title: Skip
issues:
  - {key: a, title: A, scope: [a/], accept: [x], from: [20, 21, 22]}
"#;
        let marker = Marker {
            v: 1,
            plan: "old-v1".into(),
            key: Some("x".into()),
            scope: Vec::new(),
            accept: Vec::new(),
            flows: Vec::new(),
            accessibility_ids: Vec::new(),
            depends_on: Vec::new(),
        };
        let factory = RemoteIssue { body: marker_line(&marker), ..person_made(22) };
        let (set, report) = load(&[("skip-v1", plan)]);
        let fake = Fake { issues: RefCell::new(vec![factory]), pull_requests: vec![20], ..Fake::default() };
        let outcome = create(&set, &report, &[0], &fake, false).unwrap();

        assert!(fake.comments.borrow().is_empty());
        assert!(fake.closes.borrow().is_empty());
        assert!(is_open(&fake, 22));
        assert!(outcome.closed.is_empty());
        assert_eq!(
            outcome.warnings,
            vec![
                "skip-v1: from #20 is a pull request, so it was not closed",
                "skip-v1: from #21 does not exist, so nothing was closed",
                "skip-v1: from #22 is a factory issue, so it was not closed",
            ]
        );
    }

    #[test]
    fn a_dry_run_closes_nothing() {
        let (set, report) = load(&[("collect-v1", COLLECTED)]);
        let fake = Fake { issues: RefCell::new(vec![person_made(12)]), ..Fake::default() };
        let outcome = create(&set, &report, &[0], &fake, true).unwrap();

        assert_eq!(*fake.writes.borrow(), 0);
        assert!(fake.comments.borrow().is_empty());
        assert!(fake.closes.borrow().is_empty());
        assert!(is_open(&fake, 12));
        assert!(outcome.closed.is_empty());
    }
}
