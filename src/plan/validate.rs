//! Decides whether a set of plan files is acceptable. No LLM, no network.
//!
//! Checks: required fields, unique keys, references, cycles, unordered scope
//! overlap, flow files, labels, fix plans' sizes, the milestone and `from:`
//! numbers. Then it computes the parallel batches.

use super::model::{is_key, is_plan_id, Dep, PlanSet};
use crate::engine::workflow::{device_list, DeviceInfo, DEVICE_LABEL};
use crate::labels;
use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub struct Options {
    /// The repository's `.maestro`, relative to the working directory. Its
    /// parent is the repository root each device's folder is read from.
    pub flows_dir: PathBuf,
    /// The devices `factory.yaml` lists, in its order. Empty when there is no
    /// `factory.yaml`, which checks plans as for the one implicit `ios` device.
    pub devices: Vec<DeviceInfo>,
    /// The plans this check treats as changed, by their path as loaded. None
    /// counts every plan. With two or more devices, an issue with no device
    /// label is an error in a changed plan and a warning in the others: a
    /// plan merged before its project listed a second device runs on the
    /// first one.
    pub changed: Option<BTreeSet<String>>,
}

impl Options {
    /// Options with the devices of the `factory.yaml` at `factory_file`. A
    /// missing file lists none. One that can't be read or parsed is an error.
    /// Every plan counts as changed.
    pub fn read(flows_dir: PathBuf, factory_file: &Path) -> Result<Options> {
        let devices = match std::fs::read_to_string(factory_file) {
            Ok(text) => device_list(&text).with_context(|| format!("reading the devices in {}", factory_file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", factory_file.display())),
        };
        Ok(Options { flows_dir, devices, changed: None })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diag {
    pub subject: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct IssueNode {
    pub key: String,
    pub title: String,
    /// Keys in the same plan this issue depends on.
    pub depends_on: Vec<String>,
    /// Dependencies outside the plan: `other-plan/key` or `#42`.
    pub external: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanReport {
    pub path: String,
    pub id: String,
    pub title: String,
    pub issue_count: usize,
    pub errors: Vec<Diag>,
    pub warnings: Vec<Diag>,
    /// Issues that may run at the same time, in order. Empty when the
    /// dependency graph could not be built.
    pub batches: Vec<Vec<String>>,
    pub nodes: Vec<IssueNode>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub ok: bool,
    pub file_errors: Vec<Diag>,
    pub plans: Vec<PlanReport>,
}

impl Report {
    pub fn error_count(&self) -> usize {
        self.file_errors.len() + self.plans.iter().map(|p| p.errors.len()).sum::<usize>()
    }
}

struct Node {
    plan: usize,
    issue: usize,
    key: String,
    /// The device the issue runs on, as an index into the devices checked
    /// against. None when its labels name no device it can run on.
    device: Option<usize>,
}

/// Top-level paths that belong to people, and why, with a folder's trailing
/// slash. An issue's scope is what its developer may change, so none of
/// them may be in one.
const PEOPLES_PATHS: &[(&str, &str)] = &[
    (".claude/", "it holds the skills people's sessions follow"),
    (".github/", "it holds the workflows that check and review every pull request"),
    ("factory.yaml", "it holds the workflow that judges every issue"),
];

/// What a fix plan's ID holds, as in `0.3.0-fixes` or `0.3.0-fixes-2`.
/// `main`'s CODEOWNERS leaves `plans/*-fixes*.yaml` without an owner, so a
/// fix plan merges once this check passes, with no review. Each of its
/// issues must be `size:S`, so the name can't carry larger work.
pub const FIX_PLAN: &str = "-fixes";
const SMALL: &str = "size:S";

/// A scope path split into components, plus the text as written.
struct ScopePath {
    parts: Vec<String>,
    shown: String,
}

fn parse_scope(raw: &str) -> Result<ScopePath, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err("scope entry is empty".into());
    }
    if text.starts_with('/') {
        return Err(format!("scope '{text}' must be relative to the repo root"));
    }
    if text.contains(['*', '?', '[']) {
        return Err(format!("scope '{text}' must be a path, not a pattern"));
    }
    let trimmed = text.trim_start_matches("./").trim_end_matches('/');
    let parts: Vec<String> = trimmed.split('/').map(str::to_string).collect();
    if trimmed.is_empty() || parts.iter().any(|p| p.is_empty() || p == "." || p == "..") {
        return Err(format!("scope '{text}' must name a path inside the repo"));
    }
    Ok(ScopePath { parts, shown: text.to_string() })
}

/// Returns the narrower of two paths when one contains the other.
fn overlap<'a>(a: &'a ScopePath, b: &'a ScopePath) -> Option<&'a str> {
    let n = a.parts.len().min(b.parts.len());
    if a.parts[..n] != b.parts[..n] {
        return None;
    }
    Some(if a.parts.len() >= b.parts.len() { &a.shown } else { &b.shown })
}

/// The first path on which two scope lists overlap. A scope entry that can't
/// be read as a path counts as overlapping, so callers err on the safe side.
pub fn scopes_overlap(a: &[String], b: &[String]) -> Option<String> {
    for raw_a in a {
        for raw_b in b {
            match (parse_scope(raw_a), parse_scope(raw_b)) {
                (Ok(pa), Ok(pb)) => {
                    if let Some(path) = overlap(&pa, &pb) {
                        return Some(path.to_string());
                    }
                }
                _ => return Some(format!("{raw_a} / {raw_b}")),
            }
        }
    }
    None
}

fn valid_flow_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && !n.starts_with('/')
        && !n.split('/').any(|p| p.is_empty() || p == "..")
        && (n.ends_with(".yaml") || n.ends_with(".yml"))
}

fn valid_accessibility_id(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(char::is_whitespace)
}

pub fn validate(set: &PlanSet, opts: &Options) -> Report {
    let implicit = [DeviceInfo::implicit()];
    let devices: &[DeviceInfo] = if opts.devices.is_empty() { &implicit } else { &opts.devices };
    let root = opts.flows_dir.parent().unwrap_or(Path::new(""));

    let file_errors: Vec<Diag> = set
        .file_errors
        .iter()
        .map(|(path, msg)| Diag { subject: path.display().to_string(), message: msg.clone() })
        .collect();

    let mut reports: Vec<PlanReport> = Vec::new();
    let mut nodes: Vec<Node> = Vec::new();
    let mut by_key: HashMap<(usize, String), usize> = HashMap::new();
    let mut plan_by_id: HashMap<String, usize> = HashMap::new();
    let mut scopes: HashMap<usize, Vec<ScopePath>> = HashMap::new();

    // Pass 1: fields that can be checked one plan at a time.
    for (pi, loaded) in set.plans.iter().enumerate() {
        let file = &loaded.file;
        let path = loaded.path.display().to_string();
        let id = file.plan.clone().unwrap_or_default().trim().to_string();
        let label = if id.is_empty() { path.clone() } else { id.clone() };
        let changed = opts.changed.as_ref().is_none_or(|set| set.contains(&path));
        let mut warnings = Vec::new();
        let mut errors = Vec::new();
        let mut err = |subject: &str, message: String| {
            errors.push(Diag { subject: subject.to_string(), message });
        };

        if id.is_empty() {
            err(&label, "missing 'plan' (the plan ID)".into());
        } else if !is_plan_id(&id) {
            err(&label, format!("plan ID '{id}' may only use a-z, 0-9, '-', '_' and '.'"));
        } else {
            let stem = loaded.path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if stem != id {
                err(&label, format!("file must be named {id}.yaml to match its plan ID"));
            }
            match plan_by_id.get(&id) {
                Some(&other) => err(
                    &label,
                    format!("plan ID is already used by {}", set.plans[other].path.display()),
                ),
                None => {
                    plan_by_id.insert(id.clone(), pi);
                }
            }
        }
        if file.title.as_deref().map(str::trim).unwrap_or("").is_empty() {
            err(&label, "missing 'title' (the parent issue title)".into());
        }
        if file.milestone.as_deref().is_some_and(|m| m.trim().is_empty()) {
            err(&label, "milestone is empty".into());
        }
        if file.issues.is_empty() {
            err(&label, "plan has no issues".into());
        }

        let mut seen: HashMap<String, usize> = HashMap::new();
        for (ii, issue) in file.issues.iter().enumerate() {
            let key = issue.key.clone().unwrap_or_default().trim().to_string();
            let subject = if key.is_empty() {
                format!("{label}/(issue {})", ii + 1)
            } else {
                format!("{label}/{key}")
            };

            let mut is_node = false;
            if key.is_empty() {
                err(&subject, "missing 'key'".into());
            } else if !is_key(&key) {
                err(&subject, format!("key '{key}' may only use a-z, 0-9, '-' and '_'"));
            } else if let Some(first) = seen.get(&key) {
                err(&subject, format!("key '{key}' is defined twice (issues {} and {})", first + 1, ii + 1));
            } else {
                seen.insert(key.clone(), ii);
                is_node = true;
            }

            if issue.title.as_deref().map(str::trim).unwrap_or("").is_empty() {
                err(&subject, "missing 'title'".into());
            }
            if issue.accept.is_empty() {
                err(&subject, "missing 'accept' (acceptance criteria)".into());
            } else if issue.accept.iter().any(|a| a.trim().is_empty()) {
                err(&subject, "an acceptance criterion is empty".into());
            }

            let mut parsed_scopes = Vec::new();
            if issue.scope.is_empty() {
                err(&subject, "missing 'scope' (the paths this issue may change)".into());
            }
            for raw in &issue.scope {
                match parse_scope(raw) {
                    Ok(s) => {
                        if let Some((path, why)) = PEOPLES_PATHS.iter().find(|(path, _)| s.parts[0] == path.trim_end_matches('/')) {
                            err(&subject, format!("scope '{}' is under {path}, which no issue may change: {why}", s.shown));
                        }
                        parsed_scopes.push(s);
                    }
                    Err(message) => err(&subject, message),
                }
            }

            let mut sizes = 0;
            for name in &issue.labels {
                if labels::is_marker_label(name) {
                    err(&subject, format!("label '{name}' is set by factory, not by a plan"));
                } else if labels::is_state_label(name) {
                    err(&subject, format!("label '{name}' tracks state and can't be set in a plan"));
                } else if !labels::is_plan_label(name) {
                    err(
                        &subject,
                        format!("unknown label '{name}' (allowed: {})", labels::plan_label_names().join(", ")),
                    );
                }
                if name.starts_with("size:") {
                    sizes += 1;
                }
            }
            if sizes > 1 {
                err(&subject, "more than one size label".into());
            }
            // Like a missing device label, only a warning in a plan merged before.
            if id.contains(FIX_PLAN) && !issue.labels.iter().any(|label| label == SMALL) {
                let message = format!("is in a fix plan, which merges without the owner's review, so it must be labelled {SMALL}");
                if changed {
                    err(&subject, message);
                } else {
                    warnings.push(Diag { subject: subject.clone(), message });
                }
            }
            let unlabelled = !issue.labels.iter().any(|label| label.starts_with(DEVICE_LABEL));
            let device = match device_of(&issue.labels, devices) {
                Ok(index) => Some(index),
                // The engine runs it on the first device, as it always has.
                Err(_) if unlabelled && !changed => {
                    let message = format!("has no device label, so it runs on the first device, {}", devices[0].name);
                    warnings.push(Diag { subject: subject.clone(), message });
                    Some(0)
                }
                Err(message) => {
                    err(&subject, message);
                    None
                }
            };
            for id in &issue.accessibility_ids {
                if !valid_accessibility_id(id) {
                    err(&subject, format!("accessibility ID '{id}' must be non-empty with no spaces"));
                }
            }
            for flow in &issue.flows {
                if !valid_flow_name(flow.file()) {
                    err(&subject, format!("flow '{}' must be a .yaml file name", flow.file()));
                }
            }
            let mut named = BTreeSet::new();
            for &number in &issue.from {
                if number == 0 {
                    err(&subject, "from: 0 is not an issue number".into());
                } else if !named.insert(number) {
                    err(&subject, format!("from: #{number} is listed twice"));
                }
            }

            if is_node {
                let ni = nodes.len();
                nodes.push(Node { plan: pi, issue: ii, key: key.clone(), device });
                by_key.insert((pi, key), ni);
                scopes.insert(ni, parsed_scopes);
            }
        }

        reports.push(PlanReport {
            path,
            id: label,
            title: file.title.clone().unwrap_or_default().trim().to_string(),
            issue_count: file.issues.len(),
            errors,
            warnings,
            batches: Vec::new(),
            nodes: Vec::new(),
        });
    }

    let subject_of = |ni: usize| format!("{}/{}", reports[nodes[ni].plan].id, nodes[ni].key);
    let subjects: Vec<String> = (0..nodes.len()).map(subject_of).collect();

    // Pass 2: resolve depends_on into graph edges.
    let mut deps: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut external: Vec<Vec<String>> = vec![Vec::new(); nodes.len()];
    for ni in 0..nodes.len() {
        let pi = nodes[ni].plan;
        let issue = &set.plans[pi].file.issues[nodes[ni].issue];
        let mut push_err = |message: String| {
            reports[pi].errors.push(Diag { subject: subjects[ni].clone(), message });
        };
        for raw in &issue.depends_on {
            let shown = raw.display();
            let target = match raw.parse() {
                Err(message) => {
                    push_err(message);
                    continue;
                }
                Ok(Dep::Issue(n)) => {
                    external[ni].push(format!("#{n}"));
                    continue;
                }
                Ok(Dep::Local(key)) => (pi, key, false),
                Ok(Dep::Cross { plan, key }) => match plan_by_id.get(&plan) {
                    Some(&other) => (other, key, other != pi),
                    None => {
                        push_err(format!(
                            "depends_on '{shown}': plan '{plan}' is not in the plans directory. A plan must be merged before another plan refers to it"
                        ));
                        continue;
                    }
                },
            };
            let (target_plan, key, cross) = target;
            match by_key.get(&(target_plan, key)) {
                None => push_err(format!("depends_on '{shown}' does not exist")),
                Some(&t) if t == ni => push_err(format!("depends_on '{shown}' points at itself")),
                Some(&t) => {
                    if deps[ni].contains(&t) {
                        continue;
                    }
                    deps[ni].push(t);
                    if cross {
                        external[ni].push(subjects[t].clone());
                    }
                }
            }
        }
    }

    // Pass 3: cycles.
    let cycles = find_cycles(&deps);
    let mut plans_with_cycle: BTreeSet<usize> = BTreeSet::new();
    for cycle in &cycles {
        let involved: BTreeSet<usize> = cycle.iter().map(|&n| nodes[n].plan).collect();
        let single_plan = involved.len() == 1;
        let name = |n: usize| if single_plan { nodes[n].key.clone() } else { subjects[n].clone() };
        let mut path: Vec<String> = cycle.iter().map(|&n| name(n)).collect();
        path.push(name(cycle[0]));
        for &pi in &involved {
            plans_with_cycle.insert(pi);
            let id = reports[pi].id.clone();
            reports[pi].errors.push(Diag {
                subject: id,
                message: format!("dependency cycle: {}. None of these can ever start", path.join(" → ")),
            });
        }
    }

    // Pass 4: every issue an issue depends on, directly or not.
    let ancestors: Vec<BTreeSet<usize>> = (0..nodes.len()).map(|n| reachable(n, &deps)).collect();
    let ordered = |a: usize, b: usize| ancestors[a].contains(&b) || ancestors[b].contains(&a);

    // Pass 5: two issues with no order between them must not share paths.
    let mut by_plan: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (ni, node) in nodes.iter().enumerate() {
        by_plan.entry(node.plan).or_default().push(ni);
    }
    for (&pi, members) in &by_plan {
        for (i, &a) in members.iter().enumerate() {
            for &b in &members[i + 1..] {
                if ordered(a, b) {
                    continue;
                }
                let mut shared: Vec<&str> = Vec::new();
                for sa in &scopes[&a] {
                    for sb in &scopes[&b] {
                        if let Some(path) = overlap(sa, sb) {
                            if !shared.contains(&path) {
                                shared.push(path);
                            }
                        }
                    }
                }
                if !shared.is_empty() {
                    let id = reports[pi].id.clone();
                    reports[pi].errors.push(Diag {
                        subject: id,
                        message: format!(
                            "{} and {} overlap on {} with no order; add depends_on",
                            nodes[a].key,
                            nodes[b].key,
                            shared.join(", ")
                        ),
                    });
                }
            }
        }
    }

    // Pass 6: flows. A flow is a file in its issue's device folder. It must
    // exist already, or be created there by this issue or by one it depends
    // on. An issue whose device isn't known has its flows left unchecked.
    let folder_of = |node: &Node| node.device.map(|d| devices[d].folder.as_str());
    let mut creators: BTreeMap<(&str, String), Vec<usize>> = BTreeMap::new();
    for (ni, node) in nodes.iter().enumerate() {
        let Some(folder) = folder_of(node) else { continue };
        for flow in &set.plans[node.plan].file.issues[node.issue].flows {
            if flow.is_new() && valid_flow_name(flow.file()) {
                creators.entry((folder, flow.file().trim().to_string())).or_default().push(ni);
            }
        }
    }
    for ((_, name), made_by) in &creators {
        if made_by.len() > 1 {
            let who: Vec<&str> = made_by.iter().map(|&n| subjects[n].as_str()).collect();
            for &pi in &made_by.iter().map(|&n| nodes[n].plan).collect::<BTreeSet<_>>() {
                let id = reports[pi].id.clone();
                reports[pi].errors.push(Diag {
                    subject: id,
                    message: format!("flow '{name}' is marked new by more than one issue: {}", who.join(", ")),
                });
            }
        }
    }
    for (ni, node) in nodes.iter().enumerate() {
        let pi = node.plan;
        let Some(folder) = folder_of(node) else { continue };
        for flow in &set.plans[pi].file.issues[node.issue].flows {
            let name = flow.file().trim();
            if !valid_flow_name(name) {
                continue;
            }
            let on_disk = root.join(folder).join(name).is_file();
            if flow.is_new() {
                if on_disk {
                    reports[pi].warnings.push(Diag {
                        subject: subjects[ni].clone(),
                        message: format!("flow '{name}' is marked new but already exists"),
                    });
                }
                continue;
            }
            if on_disk {
                continue;
            }
            let message = match creators.get(&(folder, name.to_string())).and_then(|c| c.first()) {
                Some(&creator) if ancestors[ni].contains(&creator) => continue,
                Some(&creator) => format!(
                    "flow '{name}' is created by {}; add it to depends_on",
                    subjects[creator]
                ),
                None => format!("flow '{name}' does not exist in {folder} and is not marked new"),
            };
            reports[pi].errors.push(Diag { subject: subjects[ni].clone(), message });
        }
    }

    // Pass 7: node list and batches for the report.
    for (&pi, members) in &by_plan {
        let mut level: HashMap<usize, usize> = HashMap::new();
        let no_cycle = !plans_with_cycle.contains(&pi);
        for &ni in members {
            let local: Vec<usize> = deps[ni].iter().copied().filter(|&d| nodes[d].plan == pi).collect();
            let issue = &set.plans[pi].file.issues[nodes[ni].issue];
            reports[pi].nodes.push(IssueNode {
                key: nodes[ni].key.clone(),
                title: issue.title.clone().unwrap_or_default().trim().to_string(),
                depends_on: local.iter().map(|&d| nodes[d].key.clone()).collect(),
                external: external[ni].clone(),
            });
            if no_cycle {
                let depth = ancestors[ni].iter().filter(|&&a| nodes[a].plan == pi).count();
                level.insert(ni, depth);
            }
        }
        if no_cycle {
            // An issue's batch is one past the latest batch it depends on.
            let mut order: Vec<usize> = members.clone();
            order.sort_by_key(|n| level[n]);
            let mut batch_of: HashMap<usize, usize> = HashMap::new();
            for &ni in &order {
                let b = deps[ni]
                    .iter()
                    .filter(|&&d| nodes[d].plan == pi)
                    .map(|d| batch_of[d] + 1)
                    .max()
                    .unwrap_or(0);
                batch_of.insert(ni, b);
            }
            let count = batch_of.values().copied().max().map_or(0, |m| m + 1);
            let mut batches = vec![Vec::new(); count];
            for &ni in members {
                batches[batch_of[&ni]].push(nodes[ni].key.clone());
            }
            reports[pi].batches = batches;
        }
    }

    let ok = file_errors.is_empty() && reports.iter().all(|r| r.errors.is_empty());
    Report { ok, file_errors, plans: reports }
}

/// The plan files a `git diff --name-status -M --diff-filter=DR` deleted or
/// renamed, as errors. `is_plan` says whether a path, relative to the
/// repository's root, is a plan file. A merged plan stays as it is: its
/// issues link to it. And a fix plan's pull request, which merges with no
/// review, must not take a plan away.
pub fn removed_plans(name_status: &str, is_plan: impl Fn(&str) -> bool) -> Vec<Diag> {
    name_status
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let (status, old) = (fields.next()?, fields.next()?);
            if !is_plan(old) {
                return None;
            }
            let message = match (status.chars().next()?, fields.next()) {
                ('D', _) => "is deleted, but a merged plan stays: its issues link to it".to_string(),
                ('R', Some(new)) => format!("is renamed to {new}, but a merged plan keeps its name: its issues link to it"),
                _ => return None,
            };
            Some(Diag { subject: old.to_string(), message })
        })
        .collect()
}

/// The device an issue's labels pick, as an index into `devices`, which is
/// never empty: the one its `device:` label names, or the first when it has
/// none. With two or more devices an issue must name one. An Err is the
/// problem, for a person to read.
fn device_of(labels: &[String], devices: &[DeviceInfo]) -> Result<usize, String> {
    let named: Vec<&str> = labels.iter().map(String::as_str).filter(|label| label.starts_with(DEVICE_LABEL)).collect();
    match named.as_slice() {
        [] if devices.len() > 1 => {
            let labels: Vec<String> = devices.iter().map(|device| format!("{DEVICE_LABEL}{}", device.name)).collect();
            let (rest, last) = labels.split_at(labels.len() - 1);
            Err(format!("needs one device label ({} or {})", rest.join(", "), last[0]))
        }
        [] => Ok(0),
        [label] => match devices.iter().position(|device| device.name == label[DEVICE_LABEL.len()..]) {
            Some(index) => Ok(index),
            None => {
                let listed: Vec<&str> = devices.iter().map(|device| device.name.as_str()).collect();
                Err(format!("{label} isn't in factory.yaml's devices ({})", listed.join(", ")))
            }
        },
        [first @ .., last] => {
            let count = if named.len() == 2 { "two".to_string() } else { named.len().to_string() };
            Err(format!("has {count} device labels ({} and {last}), but an issue runs on one device", first.join(", ")))
        }
    }
}

/// Each cycle is returned once, as the list of nodes on it.
fn find_cycles(deps: &[Vec<usize>]) -> Vec<Vec<usize>> {
    fn visit(
        u: usize,
        deps: &[Vec<usize>],
        color: &mut [u8],
        stack: &mut Vec<usize>,
        seen: &mut BTreeSet<Vec<usize>>,
        out: &mut Vec<Vec<usize>>,
    ) {
        color[u] = 1;
        stack.push(u);
        for &v in &deps[u] {
            if color[v] == 0 {
                visit(v, deps, color, stack, seen, out);
            } else if color[v] == 1 {
                let start = stack.iter().position(|&x| x == v).unwrap_or(0);
                let cycle = stack[start..].to_vec();
                let mut canon = cycle.clone();
                canon.sort_unstable();
                if seen.insert(canon) {
                    out.push(cycle);
                }
            }
        }
        stack.pop();
        color[u] = 2;
    }

    let mut color = vec![0u8; deps.len()];
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for start in 0..deps.len() {
        if color[start] == 0 {
            visit(start, deps, &mut color, &mut Vec::new(), &mut seen, &mut out);
        }
    }
    out
}

fn reachable(from: usize, deps: &[Vec<usize>]) -> BTreeSet<usize> {
    let mut seen = BTreeSet::new();
    let mut todo: Vec<usize> = deps[from].clone();
    while let Some(n) = todo.pop() {
        if n != from && seen.insert(n) {
            todo.extend(deps[n].iter().copied());
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::model::{parse_str, LoadedPlan};

    fn set(files: &[(&str, &str)]) -> PlanSet {
        let mut set = PlanSet::default();
        for (name, text) in files {
            match parse_str(text) {
                Ok(file) => set.plans.push(LoadedPlan { path: PathBuf::from(format!("plans/{name}.yaml")), file }),
                Err(e) => set.file_errors.push((PathBuf::from(*name), e)),
            }
        }
        set
    }

    fn check(files: &[(&str, &str)]) -> Report {
        validate(&set(files), &Options { flows_dir: PathBuf::from("/nonexistent"), devices: Vec::new(), changed: None })
    }

    fn messages(report: &Report) -> Vec<String> {
        report
            .plans
            .iter()
            .flat_map(|p| p.errors.iter().map(|d| format!("{}: {}", d.subject, d.message)))
            .collect()
    }

    const WATER: &str = r#"
plan: water-v1
title: Water tracker
issues:
  - key: model
    title: Water intake model
    scope: [Sources/Model/]
    accept: ["Unit tests cover add, undo, daily total"]
  - key: entry-ui
    title: Add-water screen
    scope: [Sources/UI/Entry/]
    accept: ["Adding water updates the total"]
    depends_on: [model]
    flows: [{file: add_water.yaml, new: true}]
  - key: history-ui
    title: History screen
    scope: [Sources/UI/History/]
    accept: ["History lists each day"]
    depends_on: [model]
"#;

    #[test]
    fn valid_plan_gets_parallel_batches() {
        let report = check(&[("water-v1", WATER)]);
        assert!(report.ok, "{:?}", messages(&report));
        assert_eq!(report.plans[0].batches, vec![vec!["model"], vec!["entry-ui", "history-ui"]]);
    }

    #[test]
    fn typo_in_depends_on_is_reported() {
        let text = WATER.replace("depends_on: [model]\n    flows", "depends_on: [modle]\n    flows");
        let report = check(&[("water-v1", &text)]);
        assert!(!report.ok);
        assert!(messages(&report).contains(&"water-v1/entry-ui: depends_on 'modle' does not exist".to_string()));
    }

    #[test]
    fn cycle_is_reported_once() {
        let text = r#"
plan: loop-v1
title: Loop
issues:
  - {key: a, title: A, scope: [a/], accept: [x], depends_on: [b]}
  - {key: b, title: B, scope: [b/], accept: [x], depends_on: [a]}
"#;
        let report = check(&[("loop-v1", text)]);
        let found = messages(&report);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("dependency cycle: a → b → a"), "{found:?}");
        assert!(report.plans[0].batches.is_empty());
    }

    #[test]
    fn a_scope_in_a_folder_people_keep_is_refused() {
        let text = r#"
plan: own-v1
title: Own
issues:
  - {key: a, title: A, scope: [.claude/skills/], accept: [x]}
  - {key: b, title: B, scope: [./.github/workflows/review.yml], accept: [x]}
  - {key: c, title: C, scope: [Sources/.claude/], accept: [x]}
"#;
        let found = messages(&check(&[("own-v1", text)]));
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].starts_with("own-v1/a: scope '.claude/skills/' is under .claude/"), "{found:?}");
        assert!(found[1].starts_with("own-v1/b: scope './.github/workflows/review.yml' is under .github/"), "{found:?}");
    }

    #[test]
    fn unordered_scope_overlap_is_reported() {
        let text = r#"
plan: ui-v1
title: UI
issues:
  - {key: entry-ui, title: A, scope: [Sources/UI/Entry/, Sources/UI/Shared/], accept: [x]}
  - {key: settings-ui, title: B, scope: [Sources/UI/Shared/Theme.swift], accept: [x]}
"#;
        let report = check(&[("ui-v1", text)]);
        assert_eq!(
            messages(&report),
            vec!["ui-v1: entry-ui and settings-ui overlap on Sources/UI/Shared/Theme.swift with no order; add depends_on"]
        );
    }

    #[test]
    fn ordered_scope_overlap_is_allowed() {
        let text = r#"
plan: ui-v1
title: UI
issues:
  - {key: a, title: A, scope: [Sources/UI/], accept: [x]}
  - {key: b, title: B, scope: [Sources/], accept: [x], depends_on: [a]}
  - {key: c, title: C, scope: [Sources/UI/Row/], accept: [x], depends_on: [b]}
"#;
        let report = check(&[("ui-v1", text)]);
        assert!(report.ok, "{:?}", messages(&report));
        assert_eq!(report.plans[0].batches, vec![vec!["a"], vec!["b"], vec!["c"]]);
    }

    #[test]
    fn sibling_paths_do_not_overlap() {
        let a = parse_scope("Sources/UI/List/").unwrap();
        let b = parse_scope("Sources/UI/ListDetail/").unwrap();
        assert!(overlap(&a, &b).is_none());
    }

    #[test]
    fn missing_fields_are_all_reported() {
        let text = r#"
plan: thin-v1
title: Thin
issues:
  - key: a
  - {key: a, title: Dup, scope: [x/], accept: [y]}
"#;
        let found = messages(&check(&[("thin-v1", text)]));
        assert!(found.contains(&"thin-v1/a: missing 'title'".to_string()), "{found:?}");
        assert!(found.iter().any(|m| m.contains("missing 'accept'")), "{found:?}");
        assert!(found.iter().any(|m| m.contains("missing 'scope'")), "{found:?}");
        assert!(found.iter().any(|m| m.contains("defined twice")), "{found:?}");
    }

    #[test]
    fn flow_must_exist_or_be_new_or_come_from_a_dependency() {
        let text = r#"
plan: flow-v1
title: Flows
issues:
  - {key: a, title: A, scope: [a/], accept: [x], flows: [{file: a.yaml, new: true}]}
  - {key: b, title: B, scope: [b/], accept: [x], depends_on: [a], flows: [a.yaml]}
  - {key: c, title: C, scope: [c/], accept: [x], flows: [a.yaml, ghost.yaml]}
"#;
        let found = messages(&check(&[("flow-v1", text)]));
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("flow 'a.yaml' is created by flow-v1/a; add it to depends_on"));
        assert!(found[1].contains("flow 'ghost.yaml' does not exist"));
    }

    #[test]
    fn cross_plan_reference_needs_a_loaded_plan() {
        let other = r##"
plan: next-v1
title: Next
issues:
  - {key: export, title: Export, scope: [Sources/Export/], accept: [x], depends_on: [water-v1/model, "#42"]}
  - {key: share, title: Share, scope: [Sources/Share/], accept: [x], depends_on: [gone-v1/thing]}
"##;
        let report = check(&[("water-v1", WATER), ("next-v1", other)]);
        let found = messages(&report);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("plan 'gone-v1' is not in the plans directory"));
        let export = &report.plans[1].nodes[0];
        assert_eq!(export.external, vec!["water-v1/model", "#42"]);
    }

    #[test]
    fn labels_and_file_name_are_checked() {
        let text = r#"
plan: label-v1
title: Labels
issues:
  - {key: a, title: A, scope: [a/], accept: [x], labels: ["size:S", "size:M", today, nope]}
"#;
        let mut plans = set(&[("label-v1", text)]);
        plans.plans[0].path = PathBuf::from("plans/other.yaml");
        let report = validate(&plans, &Options { flows_dir: PathBuf::from("/nonexistent"), devices: Vec::new(), changed: None });
        let found = messages(&report);
        assert!(found.iter().any(|m| m.contains("file must be named label-v1.yaml")), "{found:?}");
        assert!(found.iter().any(|m| m.contains("more than one size label")), "{found:?}");
        assert!(found.iter().any(|m| m.contains("label 'today' tracks state")), "{found:?}");
        assert!(found.iter().any(|m| m.contains("unknown label 'nope'")), "{found:?}");
    }

    #[test]
    fn a_plan_cannot_set_the_factory_or_collected_label() {
        let text = r#"
plan: marker-v1
title: Markers
issues:
  - {key: a, title: A, scope: [a/], accept: [x], labels: [factory]}
  - {key: b, title: B, scope: [b/], accept: [x], labels: [collected]}
"#;
        let found = messages(&check(&[("marker-v1", text)]));
        assert_eq!(
            found,
            vec![
                "marker-v1/a: label 'factory' is set by factory, not by a plan",
                "marker-v1/b: label 'collected' is set by factory, not by a plan",
            ]
        );
    }

    #[test]
    fn a_plan_may_name_its_milestone_and_where_issues_came_from() {
        let text = r#"
plan: collect-v1
title: Collected
milestone: v0.3.0
issues:
  - {key: a, title: A, scope: [a/], accept: [x], from: [12, 15]}
  - {key: b, title: B, scope: [b/], accept: [x], from: [12]}
"#;
        let plans = set(&[("collect-v1", text)]);
        let report = validate(&plans, &Options { flows_dir: PathBuf::from("/nonexistent"), devices: Vec::new(), changed: None });
        assert!(report.ok, "{:?} {:?}", report.file_errors, messages(&report));
        let file = &plans.plans[0].file;
        assert_eq!(file.milestone.as_deref(), Some("v0.3.0"));
        assert_eq!(file.issues[0].from, vec![12, 15]);
        assert_eq!(file.issues[1].from, vec![12]);
    }

    #[test]
    fn an_empty_milestone_is_refused() {
        let text = r#"
plan: empty-v1
title: Empty
milestone: "  "
issues:
  - {key: a, title: A, scope: [a/], accept: [x]}
"#;
        let report = check(&[("empty-v1", text)]);
        assert!(report.file_errors.is_empty(), "{:?}", report.file_errors);
        assert_eq!(messages(&report), vec!["empty-v1: milestone is empty"]);
    }

    #[test]
    fn from_needs_issue_numbers() {
        let text = r#"
plan: from-v1
title: From
issues:
  - {key: a, title: A, scope: [a/], accept: [x], from: [0]}
  - {key: b, title: B, scope: [b/], accept: [x], from: [12, 12]}
"#;
        let report = check(&[("from-v1", text)]);
        assert!(report.file_errors.is_empty(), "{:?}", report.file_errors);
        assert_eq!(
            messages(&report),
            vec!["from-v1/a: from: 0 is not an issue number", "from-v1/b: from: #12 is listed twice"]
        );
    }

    #[test]
    fn a_plan_without_the_new_fields_still_validates() {
        let plans = set(&[("water-v1", WATER)]);
        let report = validate(&plans, &Options { flows_dir: PathBuf::from("/nonexistent"), devices: Vec::new(), changed: None });
        assert!(report.ok, "{:?} {:?}", report.file_errors, messages(&report));
        let file = &plans.plans[0].file;
        assert_eq!(file.milestone, None);
        assert!(file.issues.iter().all(|i| i.from.is_empty()));
    }

    /// A scratch repository with an empty `.maestro/ipad/`, and options that
    /// check plans against it and the devices `ios` (`.maestro`) and `ipad`
    /// (`.maestro/ipad`).
    fn two_devices(name: &str) -> (PathBuf, Options) {
        let root = std::env::temp_dir().join(format!("factory-validate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".maestro/ipad")).unwrap();
        let devices = device_list("devices:\n  ios: { acceptance: maestro, simulator: iphone }\n  ipad: { acceptance: maestro, simulator: ipad }\n").unwrap();
        let folders: Vec<&str> = devices.iter().map(|d| d.folder.as_str()).collect();
        assert_eq!(folders, [".maestro", ".maestro/ipad"]);
        (root.clone(), Options { flows_dir: root.join(".maestro"), devices, changed: None })
    }

    #[test]
    fn each_issue_needs_one_device_label_when_there_are_several() {
        let text = r#"
plan: device-v1
title: Devices
issues:
  - {key: none, title: A, scope: [a/], accept: [x]}
  - {key: both, title: B, scope: [b/], accept: [x], labels: ["device:ios", "device:ipad"]}
  - {key: watch, title: C, scope: [c/], accept: [x], labels: ["device:watchos"]}
  - {key: pad, title: D, scope: [d/], accept: [x], labels: ["device:ipad", "size:S"]}
"#;
        let (_, opts) = two_devices("several");
        assert_eq!(
            messages(&validate(&set(&[("device-v1", text)]), &opts)),
            vec![
                "device-v1/none: needs one device label (device:ios or device:ipad)",
                "device-v1/both: has two device labels (device:ios and device:ipad), but an issue runs on one device",
                "device-v1/watch: device:watchos isn't in factory.yaml's devices (ios, ipad)",
            ]
        );
    }

    fn warnings(report: &Report) -> Vec<String> {
        report.plans.iter().flat_map(|p| p.warnings.iter().map(|d| format!("{}: {}", d.subject, d.message))).collect()
    }

    #[test]
    fn a_missing_device_label_is_only_a_warning_in_an_unchanged_plan() {
        // old-v1 was merged before the project listed the iPad. new-v1 is
        // the plan this check treats as changed.
        let old = r#"
plan: old-v1
title: Old
issues:
  - {key: list, title: A, scope: [a/], accept: [x], flows: [a.yaml]}
  - {key: both, title: B, scope: [b/], accept: [x], labels: ["device:ios", "device:ipad"]}
  - {key: watch, title: C, scope: [c/], accept: [x], labels: ["device:watchos"]}
"#;
        let new = r#"
plan: new-v1
title: New
issues:
  - {key: none, title: A, scope: [d/], accept: [x]}
"#;
        let (root, mut opts) = two_devices("unchanged");
        std::fs::write(root.join(".maestro/a.yaml"), "appId: x\n").unwrap();
        opts.changed = Some(BTreeSet::from(["plans/new-v1.yaml".to_string()]));
        let report = validate(&set(&[("old-v1", old), ("new-v1", new)]), &opts);
        // Two labels, or an unlisted device, stay errors in any plan.
        assert_eq!(
            messages(&report),
            vec![
                "old-v1/both: has two device labels (device:ios and device:ipad), but an issue runs on one device",
                "old-v1/watch: device:watchos isn't in factory.yaml's devices (ios, ipad)",
                "new-v1/none: needs one device label (device:ios or device:ipad)",
            ]
        );
        // The unlabelled issue runs on the first device, so its flow is
        // looked for in .maestro, where it is.
        assert_eq!(warnings(&report), vec!["old-v1/list: has no device label, so it runs on the first device, ios"]);

        // With only the unlabelled plan, nothing fails.
        let list_only = "plan: old-v1\ntitle: Old\nissues:\n  - {key: list, title: A, scope: [a/], accept: [x], flows: [a.yaml]}\n";
        let report = validate(&set(&[("old-v1", list_only), ("new-v1", &new.replace("issues:\n  - {key: none,", "issues:\n  - {labels: [\"device:ipad\"], key: none,"))]), &opts);
        assert!(report.ok, "{:?}", messages(&report));

        // Without a changed set, every plan counts as changed, as before.
        opts.changed = None;
        let found = messages(&validate(&set(&[("old-v1", list_only)]), &opts));
        assert_eq!(found, vec!["old-v1/list: needs one device label (device:ios or device:ipad)"]);
    }

    #[test]
    fn one_device_makes_the_label_optional() {
        let text = r#"
plan: one-v1
title: One
issues:
  - {key: none, title: A, scope: [a/], accept: [x]}
  - {key: phone, title: B, scope: [b/], accept: [x], labels: ["device:ios"]}
  - {key: pad, title: C, scope: [c/], accept: [x], labels: ["device:ipad"]}
"#;
        let only_ios = device_list("devices:\n  ios: { acceptance: maestro, simulator: iphone }\n").unwrap();
        // With no devices at all, the project is the one implicit ios device.
        for devices in [only_ios, Vec::new()] {
            let opts = Options { flows_dir: PathBuf::from("/nonexistent"), devices, changed: None };
            assert_eq!(
                messages(&validate(&set(&[("one-v1", text)]), &opts)),
                vec!["one-v1/pad: device:ipad isn't in factory.yaml's devices (ios)"]
            );
        }
    }

    #[test]
    fn an_ipad_flow_is_looked_for_in_its_own_folder() {
        let (root, opts) = two_devices("ipad-flow");
        std::fs::write(root.join(".maestro/a.yaml"), "appId: x\n").unwrap();
        let text = r#"
plan: flow-v1
title: Flows
issues:
  - {key: pad, title: A, scope: [a/], accept: [x], labels: ["device:ipad"], flows: [a.yaml]}
  - {key: phone, title: B, scope: [b/], accept: [x], labels: ["device:ios"], flows: [a.yaml]}
  - {key: pad-new, title: C, scope: [c/], accept: [x], labels: ["device:ipad"], flows: [{file: b.yaml, new: true}]}
  - {key: phone-new, title: D, scope: [d/], accept: [x], labels: ["device:ios"], flows: [{file: b.yaml, new: true}]}
"#;
        // Each device's b.yaml is its own file, so two issues may both add one.
        assert_eq!(
            messages(&validate(&set(&[("flow-v1", text)]), &opts)),
            vec!["flow-v1/pad: flow 'a.yaml' does not exist in .maestro/ipad and is not marked new"]
        );
    }

    #[test]
    fn a_scope_on_factory_yaml_is_refused() {
        let text = r#"
plan: own-v1
title: Own
issues:
  - {key: a, title: A, scope: [factory.yaml], accept: [x]}
  - {key: b, title: B, scope: [Sources/factory.yaml], accept: [x]}
"#;
        assert_eq!(
            messages(&check(&[("own-v1", text)])),
            vec!["own-v1/a: scope 'factory.yaml' is under factory.yaml, which no issue may change: it holds the workflow that judges every issue"]
        );
    }

    #[test]
    fn the_devices_come_from_the_factory_file_when_there_is_one() {
        let (root, _) = two_devices("factory-file");
        let flows = root.join(".maestro");
        assert!(Options::read(flows.clone(), &root.join("factory.yaml")).unwrap().devices.is_empty());
        std::fs::write(root.join("factory.yaml"), "devices:\n  ipad: { acceptance: maestro, simulator: ipad }\n").unwrap();
        let names: Vec<String> = Options::read(flows.clone(), &root.join("factory.yaml")).unwrap().devices.into_iter().map(|d| d.name).collect();
        assert_eq!(names, ["ipad"]);
        // A file that is there but can't be read or parsed is an error, not "no devices".
        std::fs::write(root.join("factory.yaml"), "devices:\n  ipad: { acceptance: maestro }\n").unwrap();
        let error = format!("{:#}", Options::read(flows.clone(), &root.join("factory.yaml")).err().expect("an error"));
        assert!(error.contains("a maestro device needs simulator"), "{error}");
        assert!(Options::read(flows, &root.join(".maestro")).is_err());
    }

    #[test]
    fn a_fix_plan_holds_only_small_issues() {
        let plan = |id: &str| {
            format!(
                "plan: {id}\ntitle: Fixes\nissues:\n  - {{key: a, title: A, scope: [a/], accept: [x], labels: [\"size:M\", needs-sim]}}\n  - {{key: b, title: B, scope: [b/], accept: [x]}}\n  - {{key: c, title: C, scope: [c/], accept: [x], labels: [\"size:S\"]}}\n"
            )
        };
        for id in ["0.3.0-fixes", "0.3.0-fixes-2", "0.3.0-fixes-amend"] {
            let text = plan(id);
            assert_eq!(
                messages(&check(&[(id, &text)])),
                vec![
                    format!("{id}/a: is in a fix plan, which merges without the owner's review, so it must be labelled size:S"),
                    format!("{id}/b: is in a fix plan, which merges without the owner's review, so it must be labelled size:S"),
                ]
            );
        }
        // Only size:S issues pass.
        let small = "plan: 0.3.0-fixes\ntitle: Fixes\nissues:\n  - {key: c, title: C, scope: [c/], accept: [x], labels: [\"size:S\", needs-sim]}\n";
        let report = check(&[("0.3.0-fixes", small)]);
        assert!(report.ok, "{:?}", messages(&report));
        // Any other plan may hold larger work, older names like fixes-v1 too.
        for id in ["0.3.0-water", "fixes-v1"] {
            let text = plan(id);
            let report = check(&[(id, &text)]);
            assert!(report.ok, "{id}: {:?}", messages(&report));
        }
    }

    #[test]
    fn a_large_issue_in_a_fix_plan_merged_before_only_warns() {
        let old = "plan: 0.2.0-fixes\ntitle: Old\nissues:\n  - {key: a, title: A, scope: [a/], accept: [x], labels: [\"size:M\"]}\n";
        let new = "plan: 0.3.0-water\ntitle: New\nissues:\n  - {key: b, title: B, scope: [b/], accept: [x]}\n";
        let mut opts = Options { flows_dir: PathBuf::from("/nonexistent"), devices: Vec::new(), changed: None };
        opts.changed = Some(BTreeSet::from(["plans/0.3.0-water.yaml".to_string()]));
        let report = validate(&set(&[("0.2.0-fixes", old), ("0.3.0-water", new)]), &opts);
        assert!(report.ok, "{:?}", messages(&report));
        assert_eq!(
            warnings(&report),
            vec!["0.2.0-fixes/a: is in a fix plan, which merges without the owner's review, so it must be labelled size:S"]
        );
        // Changed, the same plan fails.
        opts.changed = Some(BTreeSet::from(["plans/0.2.0-fixes.yaml".to_string()]));
        assert!(!validate(&set(&[("0.2.0-fixes", old), ("0.3.0-water", new)]), &opts).ok);
    }

    #[test]
    fn a_deleted_or_renamed_plan_is_an_error() {
        let diff = "D\tplans/0.2.0-fixes.yaml\nR100\tplans/0.2.0-water.yaml\tplans/0.2.0-drinks.yaml\nD\tplans/0.2.0-water.md\nD\tSources/Old.swift\n";
        let is_plan = |path: &str| path.starts_with("plans/") && path.ends_with(".yaml");
        let found: Vec<String> = removed_plans(diff, is_plan).iter().map(|d| format!("{}: {}", d.subject, d.message)).collect();
        assert_eq!(
            found,
            vec![
                "plans/0.2.0-fixes.yaml: is deleted, but a merged plan stays: its issues link to it",
                "plans/0.2.0-water.yaml: is renamed to plans/0.2.0-drinks.yaml, but a merged plan keeps its name: its issues link to it",
            ]
        );
        assert!(removed_plans("", is_plan).is_empty());
    }

    #[test]
    fn unknown_field_fails_the_file() {
        let text = "plan: x\ntitle: X\nissues:\n  - {key: a, title: A, scope: [a/], accept: [x], depend_on: [b]}\n";
        let report = check(&[("x", text)]);
        assert!(!report.ok);
        assert_eq!(report.file_errors.len(), 1);
        assert!(report.file_errors[0].message.contains("depend_on"));
    }
}
