//! Loads a repo's workflow (`factory.yaml`) and the modules it names, and
//! checks the chain before anything runs.

use super::capacity::MAX_SIMULATOR_STEPS;
use super::github;
use super::judgment::{Finishing, DEFAULT_EXTEND_ROUNDS, DEFAULT_JUDGMENTS, MAX_EXTEND_ROUNDS, MAX_JUDGMENTS};
use super::rounds::{DEFAULT_FIX_ROUNDS, DEFAULT_GITHUB_FIX_ROUNDS, MAX_FIX_ROUNDS};
use anyhow::{bail, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Modules shipped inside the binary. A repo may override one by adding
/// `modules/<kind>/<name>/` with the same file names.
const BUILTIN: &[(&str, &str, &str)] = &[
    ("agent/acceptance", "module.yaml", include_str!("../../modules/agent/acceptance/module.yaml")),
    ("agent/acceptance", "prompt.md", include_str!("../../modules/agent/acceptance/prompt.md")),
    ("agent/acceptance", "report.schema.json", include_str!("../../modules/agent/acceptance/report.schema.json")),
    ("agent/acceptance", "ruling.md", include_str!("../../modules/agent/acceptance/ruling.md")),
    ("agent/acceptance", "ruling.schema.json", include_str!("../../modules/agent/acceptance/ruling.schema.json")),
    ("check/acceptance-red", "module.yaml", include_str!("../../modules/check/acceptance-red/module.yaml")),
    ("agent/dev", "module.yaml", include_str!("../../modules/agent/dev/module.yaml")),
    ("agent/dev", "prompt.md", include_str!("../../modules/agent/dev/prompt.md")),
    ("agent/dev", "fix.md", include_str!("../../modules/agent/dev/fix.md")),
    ("agent/dev", "conflict.md", include_str!("../../modules/agent/dev/conflict.md")),
    ("agent/dev", "report.schema.json", include_str!("../../modules/agent/dev/report.schema.json")),
    ("agent/review", "module.yaml", include_str!("../../modules/agent/review/module.yaml")),
    ("agent/review", "prompt.md", include_str!("../../modules/agent/review/prompt.md")),
    ("agent/review", "verdict.schema.json", include_str!("../../modules/agent/review/verdict.schema.json")),
    ("check/verify", "module.yaml", include_str!("../../modules/check/verify/module.yaml")),
    ("check/verify-flows", "module.yaml", include_str!("../../modules/check/verify-flows/module.yaml")),
    ("check/verify-full", "module.yaml", include_str!("../../modules/check/verify-full/module.yaml")),
    ("agent/research", "module.yaml", include_str!("../../modules/agent/research/module.yaml")),
    ("agent/research", "prompt.md", include_str!("../../modules/agent/research/prompt.md")),
    ("agent/research", "report.schema.json", include_str!("../../modules/agent/research/report.schema.json")),
    ("agent/summary", "module.yaml", include_str!("../../modules/agent/summary/module.yaml")),
    ("agent/summary", "prompt.md", include_str!("../../modules/agent/summary/prompt.md")),
    ("agent/summary", "summary.schema.json", include_str!("../../modules/agent/summary/summary.schema.json")),
    ("judgment/stuck", "module.yaml", include_str!("../../modules/judgment/stuck/module.yaml")),
    ("judgment/stuck", "prompt.md", include_str!("../../modules/judgment/stuck/prompt.md")),
    ("judgment/stuck", "decision.schema.json", include_str!("../../modules/judgment/stuck/decision.schema.json")),
];

/// What the engine itself provides before the first step.
const PROVIDED: &[&str] = &["issue", "worktree", "base_sha"];

/// The names of the modules that ship inside the binary.
pub fn builtin_modules() -> Vec<&'static str> {
    let mut names: Vec<&str> = BUILTIN.iter().map(|(module, _, _)| *module).collect();
    names.dedup();
    names
}

/// Every file of a built-in module: its name and its text.
pub fn builtin_files(module: &str) -> Vec<(&'static str, &'static str)> {
    BUILTIN.iter().filter(|(m, _, _)| *m == module).map(|(_, file, text)| (*file, *text)).collect()
}

pub fn builtin(module: &str, file: &str) -> Option<String> {
    BUILTIN.iter().find(|(m, f, _)| *m == module && *f == file).map(|(_, _, text)| text.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Agent,
    Check,
    Gate,
    Judgment,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Agent => "agent",
            Kind::Check => "check",
            Kind::Gate => "gate",
            Kind::Judgment => "judgment",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    ReadOnly,
    WorkspaceWrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Answers open questions before anything else, when the issue needs it.
    Research,
    /// Writes the acceptance flows before development.
    Acceptance,
    Dev,
    Review,
    /// Writes the pull request's summary. Not a step of the sequence.
    Summary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Codex,
    Claude,
}

impl Vendor {
    pub fn parse(name: &str) -> Option<Vendor> {
        match name {
            "codex" => Some(Vendor::Codex),
            "claude" => Some(Vendor::Claude),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Vendor::Codex => "codex",
            Vendor::Claude => "claude",
        }
    }
}

/// The module contract, `module.yaml`.
// Some fields are part of the contract before the engine acts on them.
#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleDef {
    pub name: String,
    pub kind: Kind,
    /// What an agent module is for. The engine treats the two roles differently.
    pub role: Option<Role>,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub produces: Vec<String>,
    /// check: the command to run in the worktree.
    pub run: Option<String>,
    pub pass_when: Option<String>,
    /// agent: file names next to module.yaml.
    pub prompt: Option<String>,
    pub output_schema: Option<String>,
    /// dev: the prompt for a fix round. Without it, a fix round reuses
    /// `prompt` with the failure added at the end.
    pub fix_prompt: Option<String>,
    /// dev: the prompt for a conflict round, when merging the base branch
    /// in conflicts. Without it, the built-in `agent/dev` one is used.
    pub conflict_prompt: Option<String>,
    /// acceptance: the prompt and schema for ruling on a flow change request.
    pub ruling_prompt: Option<String>,
    pub ruling_schema: Option<String>,
    pub access: Option<Access>,
    /// agent: whether it may search and read the web.
    pub web: Option<bool>,
    pub timeout_minutes: Option<u64>,
    /// Shared resources. Declared now, enforced once issues run in parallel.
    #[serde(default)]
    pub locks: Vec<String>,
    /// check: how many simulators it may hold. The first is waited for, extra free simulators are taken without waiting.
    pub simulators: Option<u32>,
    /// Reserved for routing a step to a macOS runner.
    pub runs_on: Option<String>,
}

impl ModuleDef {
    /// A check of the code. Its log is the verify result that the reviewer
    /// and the pull request show.
    pub fn judges_code(&self) -> bool {
        self.kind == Kind::Check && self.produces.iter().any(|p| p == "verify_log")
    }

    /// A check of the code that runs the issue's flows.
    pub fn runs_issue_flows(&self) -> bool {
        self.judges_code() && self.run.as_deref().unwrap_or("").contains("{{issue_flows}}")
    }

    /// A check of the code that names no flows, so it runs every flow.
    pub fn runs_every_flow(&self) -> bool {
        let run = self.run.as_deref().unwrap_or("");
        self.judges_code() && !run.contains("{{issue_flows}}") && !run.contains("{{new_flows}}")
    }

    /// A check whose failed flows the engine runs once more, alone, before
    /// the failure counts: one of the issue's flows. Never a check of the
    /// new flows (`--red`), which must fail. A full run's flows run once
    /// more inside the flows runner instead.
    pub fn tries_failed_flows_again(&self) -> bool {
        self.runs_issue_flows() && !self.run.as_deref().unwrap_or("").contains("{{new_flows}}")
    }
}

/// Which flows a workflow's checks of the code run, and when. The prompts
/// say it, so no agent has to work it out from module names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyPlan {
    /// Every round runs every flow, as `check/verify` does.
    EveryFlow,
    /// Rounds run the issue's flows, and every flow runs after the review.
    IssueFlowsThenAll,
    /// No flow runs before the review, and every flow runs after it.
    AllAfterReview,
    /// No step runs flows on the code.
    NoFlows,
}

/// Reads the plan from each check's command, as `check()` does when it runs.
pub fn verify_plan(steps: &[Step]) -> VerifyPlan {
    // Steps after the review run only once it approves. With no review,
    // every step runs each round.
    let review = steps.iter().position(|s| s.def.role == Some(Role::Review)).unwrap_or(steps.len());
    let every_before = steps[..review].iter().any(|s| s.def.runs_every_flow());
    let every_after = steps[review..].iter().any(|s| s.def.runs_every_flow());
    let issue = steps.iter().any(|s| s.def.runs_issue_flows());
    match (every_before, issue, every_after) {
        (true, _, _) => VerifyPlan::EveryFlow,
        // `parse` refuses a check of the issue's flows with no full run after
        // it, so with none before the review, there is one after it.
        (false, true, _) => VerifyPlan::IssueFlowsThenAll,
        (false, false, true) => VerifyPlan::AllAfterReview,
        (false, false, false) => VerifyPlan::NoFlows,
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct StepSpec {
    module: String,
    vendor: Option<String>,
    model: Option<String>,
}

/// One entry of a list of steps: `name: { module: ... }`.
type StepEntry = BTreeMap<String, StepSpec>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FactoryFile {
    workflow: Vec<StepEntry>,
    /// The devices an issue's label picks from. Absent, one iPhone device.
    devices: Option<Devices>,
    #[serde(default)]
    on_fail: BTreeMap<String, String>,
    #[serde(default)]
    limits: Limits,
    /// Present when the engine should follow the pull request on GitHub and
    /// merge it. Absent, a run ends with the pull request open.
    github: Option<GithubSpec>,
    /// Who decides what happens to an issue that is stuck. Absent, a stuck
    /// issue goes straight to a person.
    judgment: Option<StepSpec>,
    /// Who writes the pull request's summary. Absent, the body holds only
    /// what the engine records.
    summary: Option<SummarySpec>,
}

/// The `summary:` block: a step's fields, and the export switch, which only
/// this block takes.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SummarySpec {
    module: String,
    vendor: Option<String>,
    model: Option<String>,
    export: Option<Export>,
}

impl SummarySpec {
    fn step(&self) -> StepSpec {
        StepSpec { module: self.module.clone(), vendor: self.vendor.clone(), model: self.model.clone() }
    }
}

/// Where a project's runs are also written, for people to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Export {
    /// A folder of an Obsidian vault, kept in step by `vault::sync`.
    Obsidian,
}

/// Only the `summary:` block's `export` of a `factory.yaml`, the rest left
/// unread.
#[derive(Deserialize)]
struct ExportBlock {
    summary: Option<ExportOnly>,
}

#[derive(Deserialize)]
struct ExportOnly {
    export: Option<Export>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GithubSpec {
    wait_minutes: Option<u64>,
    #[serde(default)]
    checks: Vec<String>,
    review_check: Option<String>,
    merge: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    /// How many times a failure may send the issue back to the developer.
    fix_rounds: Option<u32>,
    /// The same, for failures found on GitHub after the pull request opens.
    github_fix_rounds: Option<u32>,
    /// How often a judgment may start one issue over.
    judgments: Option<u32>,
    /// How many extra fix rounds a judgment may grant one attempt with
    /// `extend`: 0 or 1.
    extend_rounds: Option<u32>,
    /// Whether a judgment may finish an issue with `ship-with-follow-up`.
    ship_with_follow_up: Option<bool>,
}

/// One device of the `devices` block, checked by `profiles`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceSpec {
    acceptance: String,
    simulator: Option<String>,
    folder: Option<String>,
    /// Its own steps. Absent, it runs the top-level `workflow`.
    workflow: Option<Vec<StepEntry>>,
}

/// The `devices` block in the file's order, since the first device listed
/// is the one an issue without a device label runs on.
#[derive(Debug)]
struct Devices(Vec<(String, DeviceSpec)>);

impl<'de> Deserialize<'de> for Devices {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Devices, D::Error> {
        struct InOrder;
        impl<'de> serde::de::Visitor<'de> for InOrder {
            type Value = Devices;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a map from device names to profiles")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<Devices, A::Error> {
                let mut devices = Vec::new();
                while let Some(device) = map.next_entry::<String, DeviceSpec>()? {
                    devices.push(device);
                }
                Ok(Devices(devices))
            }
        }
        deserializer.deserialize_map(InOrder)
    }
}

/// Only the `devices` block of a `factory.yaml`, the rest left unread.
#[derive(Deserialize)]
struct DevicesBlock {
    devices: Option<Devices>,
}

#[derive(Debug, Clone)]
pub struct Step {
    pub name: String,
    /// For example `agent/dev`.
    pub module: String,
    pub def: ModuleDef,
    pub vendor: Option<Vendor>,
    pub model: Option<String>,
    pub prompt: Option<String>,
    pub schema: Option<String>,
    pub fix_prompt: Option<String>,
    pub conflict_prompt: Option<String>,
    pub ruling_prompt: Option<String>,
    pub ruling_schema: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Workflow {
    pub steps: Vec<Step>,
    /// Where a failed step returns to.
    pub on_fail: BTreeMap<String, String>,
    /// How many times a failure may send the issue back to the developer.
    pub fix_rounds: u32,
    pub github_fix_rounds: u32,
    pub github: Option<github::Settings>,
    /// The module that decides for a stuck issue, and how often it may start
    /// the issue over.
    pub judgment: Option<Step>,
    pub judgments: u32,
    /// What the judgment may do to finish an attempt that is nearly done.
    pub finishing: Finishing,
    /// The module that writes the pull request's summary.
    pub summary: Option<Step>,
    /// Where the project's runs are also written. Absent, nowhere.
    pub export: Option<Export>,
    /// The devices an issue may run on, in the file's order. Never empty.
    pub devices: Vec<Device>,
}

/// What a label naming a device starts with, as in `device:ipad`.
pub const DEVICE_LABEL: &str = "device:";

/// Where the first `maestro` device keeps its flows, as every project did
/// before devices.
const MAESTRO_FOLDER: &str = ".maestro";

/// Where an `xcuitest` device keeps its tests unless it sets `folder`.
const XCUITEST_FOLDER: &str = "UITests/Acceptance";

/// The kind of acceptance test a device runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptanceKind {
    Maestro,
    Xcuitest,
}

impl AcceptanceKind {
    fn parse(name: &str) -> Option<AcceptanceKind> {
        [AcceptanceKind::Maestro, AcceptanceKind::Xcuitest].into_iter().find(|kind| kind.as_str() == name)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            AcceptanceKind::Maestro => "maestro",
            AcceptanceKind::Xcuitest => "xcuitest",
        }
    }
}

/// Which simulators a device's slots of the `simulator` pool are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimulatorKind {
    Iphone,
    Ipad,
}

impl SimulatorKind {
    fn parse(name: &str) -> Option<SimulatorKind> {
        [SimulatorKind::Iphone, SimulatorKind::Ipad].into_iter().find(|kind| kind.as_str() == name)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            SimulatorKind::Iphone => "iphone",
            SimulatorKind::Ipad => "ipad",
        }
    }

    /// The simulator that holds pool slot `slot`, as `factory-ipad-2`.
    pub fn slot_name(&self, slot: u32) -> String {
        match self {
            SimulatorKind::Iphone => format!("factory-sim-{slot}"),
            SimulatorKind::Ipad => format!("factory-ipad-{slot}"),
        }
    }
}

/// A device's profile from `factory.yaml`, without its steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// What its label names, as `ipad` in `device:ipad`.
    pub name: String,
    pub acceptance: AcceptanceKind,
    /// None for a device that runs on no simulator.
    pub simulator: Option<SimulatorKind>,
    /// Where its acceptance files live, without a trailing slash.
    pub folder: String,
}

impl DeviceInfo {
    /// The one profile of a project that lists no devices: `ios`, running
    /// the Maestro flows in `.maestro` on iPhone simulators.
    pub fn implicit() -> DeviceInfo {
        DeviceInfo { name: "ios".into(), acceptance: AcceptanceKind::Maestro, simulator: Some(SimulatorKind::Iphone), folder: MAESTRO_FOLDER.into() }
    }
}

/// A device and the steps an issue for it runs.
#[derive(Debug, Clone)]
pub struct Device {
    pub info: DeviceInfo,
    pub steps: Vec<Step>,
}

impl Workflow {
    /// The device an issue's labels pick: the one its `device:` label names,
    /// or the first device listed when it has none. An Err is the reason the
    /// issue can't run, for a person to read.
    pub fn device_for(&self, labels: &[String]) -> std::result::Result<&Device, String> {
        let named: Vec<&str> = labels.iter().map(String::as_str).filter(|label| label.starts_with(DEVICE_LABEL)).collect();
        match named.as_slice() {
            [] => Ok(&self.devices[0]),
            [label] => self.devices.iter().find(|device| device.info.name == label[DEVICE_LABEL.len()..]).ok_or_else(|| {
                let listed: Vec<&str> = self.devices.iter().map(|device| device.info.name.as_str()).collect();
                format!("{label} isn't in factory.yaml's devices ({})", listed.join(", "))
            }),
            [first @ .., last] => {
                let count = if named.len() == 2 { "two".to_string() } else { named.len().to_string() };
                Err(format!("the issue has {count} device labels, {} and {last}", first.join(", ")))
            }
        }
    }
}

/// Reads one list of steps, the workflow's or a device's own, and checks it
/// as a chain: each module is sound, each need is met by an earlier step,
/// `on_fail` sends each failure back to an earlier step of this list, and
/// the roles come in order. Problems go to `errors`.
fn chain(entries: &[StepEntry], on_fail: &BTreeMap<String, String>, read: &dyn Fn(&str, &str) -> Option<String>, errors: &mut Vec<String>) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    let mut available: BTreeSet<String> = PROVIDED.iter().map(|s| s.to_string()).collect();

    if entries.is_empty() {
        errors.push("workflow has no steps".into());
    }
    for entry in entries {
        let Some((name, spec)) = entry.iter().next().filter(|_| entry.len() == 1) else {
            errors.push("each workflow entry must be one `name: { module: ... }` pair".into());
            continue;
        };
        if !names.insert(name.clone()) {
            errors.push(format!("step '{name}' is defined twice"));
            continue;
        }
        let Some(module_text) = read(&spec.module, "module.yaml") else {
            errors.push(format!("step '{name}': module '{}' does not exist", spec.module));
            continue;
        };
        let def: ModuleDef = match crate::yaml::from_str(&module_text) {
            Ok(def) => def,
            Err(e) => {
                errors.push(format!("module '{}': {e}", spec.module));
                continue;
            }
        };
        let mut problem = |message: String| errors.push(format!("step '{name}' ({}): {message}", spec.module));

        for need in &def.needs {
            if !available.contains(need) {
                problem(format!("needs '{need}', which no earlier step produces"));
            }
        }
        available.extend(def.produces.iter().cloned());

        if let Some(count) = def.simulators {
            if count > MAX_SIMULATOR_STEPS {
                problem(format!("simulators is {count}, and a step may take at most {MAX_SIMULATOR_STEPS}"));
            }
            if !def.locks.iter().any(|lock| lock == "simulator") {
                problem("simulators needs the simulator lock: add `simulator` to locks".into());
            }
        }

        let mut vendor = None;
        let mut prompt = None;
        let mut schema = None;
        let mut fix_prompt = None;
        let mut conflict_prompt = None;
        let mut ruling_prompt = None;
        let mut ruling_schema = None;
        match def.kind {
            Kind::Agent => {
                match spec.vendor.as_deref().map(|v| (v, Vendor::parse(v))) {
                    Some((_, Some(found))) => vendor = Some(found),
                    Some((given, None)) => problem(format!("unknown vendor '{given}' (use codex or claude)")),
                    None => problem("an agent step needs a vendor".into()),
                }
                if def.role.is_none() {
                    problem("an agent module needs a role (research, acceptance, dev or review)".into());
                }
                if def.access.is_none() {
                    problem("an agent module needs access (read-only or workspace-write)".into());
                }
                if def.role == Some(Role::Review) && def.access != Some(Access::ReadOnly) {
                    problem("a review module must be read-only".into());
                }
                if def.role == Some(Role::Summary) {
                    problem("a summary module goes in the `summary:` block, not in the workflow".into());
                }
                if def.role == Some(Role::Research) && def.access != Some(Access::WorkspaceWrite) {
                    problem("a research module must be workspace-write, since it writes its notes".into());
                }
                if def.role == Some(Role::Acceptance) && def.access != Some(Access::WorkspaceWrite) {
                    problem("an acceptance module must be workspace-write, since it writes flow files".into());
                }
                if def.ruling_prompt.is_some() != def.ruling_schema.is_some() {
                    problem("ruling_prompt and ruling_schema go together".into());
                }
                for (field, name_of, slot, required) in [
                    ("prompt", &def.prompt, &mut prompt, true),
                    ("output_schema", &def.output_schema, &mut schema, true),
                    ("fix_prompt", &def.fix_prompt, &mut fix_prompt, false),
                    ("conflict_prompt", &def.conflict_prompt, &mut conflict_prompt, false),
                    ("ruling_prompt", &def.ruling_prompt, &mut ruling_prompt, false),
                    ("ruling_schema", &def.ruling_schema, &mut ruling_schema, false),
                ] {
                    match name_of {
                        None if required => problem(format!("an agent module needs {field}")),
                        None => {}
                        Some(file_name) => match read(&spec.module, file_name) {
                            Some(text) => *slot = Some(text),
                            None => problem(format!("{field} file '{file_name}' does not exist")),
                        },
                    }
                }
                for (field, text) in [("output_schema", &schema), ("ruling_schema", &ruling_schema)] {
                    if text.as_ref().is_some_and(|t| serde_json::from_str::<serde_json::Value>(t).is_err()) {
                        problem(format!("{field} is not valid JSON"));
                    }
                }
            }
            Kind::Check => {
                if def.run.as_deref().map(str::trim).unwrap_or("").is_empty() {
                    problem("a check module needs run".into());
                }
                if def.pass_when.as_deref().map(str::trim) != Some("exit_code == 0") {
                    problem("pass_when must be `exit_code == 0`, the only form supported so far".into());
                }
            }
            Kind::Gate | Kind::Judgment => {
                problem(format!("{} modules are not supported yet", def.kind.name()));
            }
        }

        steps.push(Step {
            name: name.clone(),
            module: spec.module.clone(),
            def,
            vendor,
            model: spec.model.clone(),
            prompt,
            schema,
            fix_prompt,
            conflict_prompt,
            ruling_prompt,
            ruling_schema,
        });
    }

    let position_of = |name: &String| entries.iter().position(|entry| entry.keys().next() == Some(name));
    for (from, to) in on_fail {
        for step in [from, to] {
            if !names.contains(step) {
                errors.push(format!("on_fail refers to '{step}', which is not a step"));
            }
        }
        // A failure goes back, never forward: forward would skip steps.
        if let (Some(a), Some(b)) = (position_of(from), position_of(to)) {
            if b >= a {
                errors.push(format!("on_fail sends '{from}' to '{to}', which does not come before it"));
            }
        }
    }
    // Every failure has somewhere to go. A check or a review that fails
    // with no on_fail could only ever stop the run.
    for step in &steps {
        let can_fail = step.def.kind == Kind::Check || step.def.role == Some(Role::Review);
        if can_fail && !on_fail.contains_key(&step.name) {
            errors.push(format!("step '{}' can fail and has no on_fail: say which earlier step its failure goes back to", step.name));
        }
    }

    // A round that runs only the issue's flows leaves the rest of the suite
    // to a full run after it. Without one, an issue would merge without the
    // whole suite ever passing on its code. Checked once every step could be
    // read, since any later step may be that full run.
    if steps.len() == entries.len() {
        if let Some(last) = steps.iter().rposition(|s| s.def.runs_issue_flows()) {
            if !steps[last + 1..].iter().any(|s| s.def.runs_every_flow()) {
                let step = &steps[last];
                errors.push(format!(
                    "step '{}' ({}) runs only the issue's flows, and no step after it runs every flow, so the whole suite would never run before a merge: add `full: {{ module: check/verify-full }}` after the review, with `full: develop` in on_fail",
                    step.name, step.module
                ));
            }
        }
    }

    // Whoever writes the tests and whoever judges the code must not be the
    // one who wrote the code: both use a different vendor from the developer.
    // Only an acceptance step and its checks may run before development.
    let position = |role: Role| -> Vec<usize> {
        steps.iter().enumerate().filter(|(_, s)| s.def.role == Some(role)).map(|(i, _)| i).collect()
    };
    // Checked whenever every step could be read, so that one mistake does
    // not hide the others from someone editing the file.
    if steps.len() == entries.len() {
        match position(Role::Dev).as_slice() {
            [dev] => {
                let dev_step = &steps[*dev];
                for other in steps.iter().filter(|s| matches!(s.def.role, Some(Role::Review | Role::Acceptance))) {
                    if other.vendor == dev_step.vendor {
                        errors.push(format!(
                            "step '{}' must use a different vendor from the dev step '{}'",
                            other.name, dev_step.name
                        ));
                    }
                }
                match position(Role::Acceptance).as_slice() {
                    [] => {}
                    [acceptance] if acceptance < dev => {}
                    [_] => errors.push("the acceptance step must come before the dev step".into()),
                    _ => errors.push("the workflow has more than one acceptance step".into()),
                }
                // Research comes before anyone writes flows or code from it.
                let first_user = position(Role::Acceptance).first().copied().unwrap_or(*dev).min(*dev);
                match position(Role::Research).as_slice() {
                    [] => {}
                    [research] if *research < first_user => {}
                    [_] => errors.push("the research step must come before the acceptance and dev steps".into()),
                    _ => errors.push("the workflow has more than one research step".into()),
                }
                if position(Role::Review).iter().any(|review| review < dev) {
                    errors.push("a review step can't come before the dev step".into());
                }
            }
            [] => errors.push("the workflow needs one dev step".into()),
            _ => errors.push("the workflow has more than one dev step".into()),
        }
    }

    steps
}

/// `read(module, file)` returns a module file's text, or `None` when the
/// module or file does not exist.
pub fn parse(text: &str, read: &dyn Fn(&str, &str) -> Option<String>) -> Result<Workflow> {
    let file: FactoryFile = match crate::yaml::from_str(text) {
        Ok(file) => file,
        Err(e) => bail!("factory.yaml: {e}"),
    };
    let mut errors: Vec<String> = Vec::new();
    let steps = chain(&file.workflow, &file.on_fail, read, &mut errors);

    // Each device runs its own steps, checked like the workflow's, or else
    // the workflow's. `lists` keeps every list of steps with what its
    // problems start with, for the reserved names below.
    let mut lists: Vec<(String, &[StepEntry])> = vec![(String::new(), file.workflow.as_slice())];
    let mut devices = Vec::new();
    for (info, own) in profiles(file.devices.as_ref(), &mut errors) {
        let steps = match own {
            None => steps.clone(),
            Some(entries) => {
                let at = format!("devices.{}.workflow: ", info.name);
                let mut problems = Vec::new();
                let steps = chain(entries, &file.on_fail, read, &mut problems);
                errors.extend(problems.iter().map(|problem| format!("{at}{problem}")));
                lists.push((at, entries));
                steps
            }
        };
        devices.push(Device { info, steps });
    }

    let fix_rounds = file.limits.fix_rounds.unwrap_or(DEFAULT_FIX_ROUNDS);
    if fix_rounds > MAX_FIX_ROUNDS {
        errors.push(format!("limits.fix_rounds is {fix_rounds}, and the most the engine allows is {MAX_FIX_ROUNDS}"));
    }

    let github_fix_rounds = file.limits.github_fix_rounds.unwrap_or(DEFAULT_GITHUB_FIX_ROUNDS);
    if github_fix_rounds > MAX_FIX_ROUNDS {
        errors.push(format!("limits.github_fix_rounds is {github_fix_rounds}, and the most the engine allows is {MAX_FIX_ROUNDS}"));
    }
    let github = file.github.map(|spec| github::Settings {
        wait_minutes: spec.wait_minutes.unwrap_or(20),
        checks: spec.checks,
        review_check: spec.review_check.filter(|name| !name.trim().is_empty()),
        merge: spec.merge.unwrap_or_else(|| "squash".to_string()),
    });
    if let Some(settings) = &github {
        if !["squash", "merge", "rebase"].contains(&settings.merge.as_str()) {
            errors.push(format!("github.merge is '{}' (use squash, merge or rebase)", settings.merge));
        }
        if settings.wait_minutes == 0 || settings.wait_minutes > 180 {
            errors.push("github.wait_minutes must be between 1 and 180".to_string());
        }
        for (at, entries) in &lists {
            for reserved in ["sync", "pr", "github", "merge"] {
                if entries.iter().any(|entry| entry.contains_key(reserved)) {
                    errors.push(format!("{at}'{reserved}' is a step the engine adds itself and can't be a step name"));
                }
            }
        }
    }

    let judgments = file.limits.judgments.unwrap_or(DEFAULT_JUDGMENTS);
    if judgments > MAX_JUDGMENTS {
        errors.push(format!("limits.judgments is {judgments}, and the most the engine allows is {MAX_JUDGMENTS}"));
    }
    let extend_rounds = file.limits.extend_rounds.unwrap_or(DEFAULT_EXTEND_ROUNDS);
    if extend_rounds > MAX_EXTEND_ROUNDS {
        errors.push(format!("limits.extend_rounds is {extend_rounds}, and the most the engine allows is {MAX_EXTEND_ROUNDS}"));
    }
    let finishing = Finishing { extend_rounds, ship_with_follow_up: file.limits.ship_with_follow_up.unwrap_or(true) };
    let mut side = |block: &str, spec: &Option<StepSpec>, kind: Kind, role: Option<Role>| match spec {
        None => None,
        Some(spec) => match side_step(block, spec, kind, role, read) {
            Ok(step) => Some(step),
            Err(problem) => {
                errors.push(format!("{block} ({}): {problem}", spec.module));
                None
            }
        },
    };
    let judgment = side("judgment", &file.judgment, Kind::Judgment, None);
    let summary = side("summary", &file.summary.as_ref().map(SummarySpec::step), Kind::Agent, Some(Role::Summary));
    let export = file.summary.as_ref().and_then(|spec| spec.export);

    if !errors.is_empty() {
        bail!("factory.yaml is not valid:\n  - {}", errors.join("\n  - "));
    }
    Ok(Workflow { steps, on_fail: file.on_fail, fix_rounds, github_fix_rounds, github, judgment, judgments, finishing, summary, export, devices })
}

/// The export a `factory.yaml` text turns on, read without the modules its
/// steps name. An unknown value is an error.
pub fn export_of(text: &str) -> Result<Option<Export>> {
    match crate::yaml::from_str::<ExportBlock>(text) {
        Ok(block) => Ok(block.summary.and_then(|summary| summary.export)),
        Err(e) => bail!("factory.yaml: {e}"),
    }
}

/// The device profiles of a `factory.yaml` text, read without the modules
/// its steps name, for plan checking.
pub fn device_list(text: &str) -> Result<Vec<DeviceInfo>> {
    let block: DevicesBlock = match crate::yaml::from_str(text) {
        Ok(block) => block,
        Err(e) => bail!("factory.yaml: {e}"),
    };
    let mut errors = Vec::new();
    let devices = profiles(block.devices.as_ref(), &mut errors);
    if !errors.is_empty() {
        bail!("factory.yaml is not valid:\n  - {}", errors.join("\n  - "));
    }
    Ok(devices.into_iter().map(|(info, _)| info).collect())
}

/// The profiles of the `devices` block in its order, each with its own steps
/// when it gives them. Without `devices`, the one implicit `ios` profile.
/// Problems go to `errors`.
fn profiles<'a>(devices: Option<&'a Devices>, errors: &mut Vec<String>) -> Vec<(DeviceInfo, Option<&'a [StepEntry]>)> {
    let Some(Devices(devices)) = devices else {
        return vec![(DeviceInfo::implicit(), None)];
    };
    if devices.is_empty() {
        errors.push("devices lists no device: list one, or leave devices out to run every issue on an iPhone".into());
    }
    let xcuitests = devices.iter().filter(|(_, spec)| spec.acceptance == AcceptanceKind::Xcuitest.as_str()).count();
    let mut names = BTreeSet::new();
    let mut maestro_listed = false;
    let mut found = Vec::new();
    for (name, spec) in devices {
        let mut problem = |message: String| errors.push(format!("devices.{name}: {message}"));
        if !name.starts_with(|c: char| c.is_ascii_lowercase()) || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
            problem("a device name is lowercase letters and digits, starting with a letter, such as ipad".into());
        }
        if !names.insert(name) {
            problem("the device is listed twice".into());
        }
        let simulator = match spec.simulator.as_deref() {
            None => None,
            Some(given) => SimulatorKind::parse(given).or_else(|| {
                problem(format!("simulator is '{given}' (use iphone or ipad)"));
                None
            }),
        };
        let Some(acceptance) = AcceptanceKind::parse(&spec.acceptance) else {
            problem(format!("acceptance is '{}' (use maestro or xcuitest)", spec.acceptance));
            continue;
        };
        match acceptance {
            AcceptanceKind::Maestro if spec.simulator.is_none() => problem("a maestro device needs simulator: iphone or ipad".into()),
            AcceptanceKind::Maestro => {}
            AcceptanceKind::Xcuitest => {
                problem("acceptance: xcuitest comes in stage 2".into());
                if xcuitests > 1 && spec.folder.is_none() {
                    problem("with more than one xcuitest device, each needs its own folder".into());
                }
            }
        }
        let folder = match (&spec.folder, acceptance) {
            (Some(given), _) => {
                let folder = given.trim_end_matches('/');
                match acceptance {
                    AcceptanceKind::Maestro if !maestro_folder(folder) => problem(format!(
                        "a maestro device's folder must be {MAESTRO_FOLDER} or under {MAESTRO_FOLDER}/, named with letters, digits, -, _ and . only, such as {MAESTRO_FOLDER}/ipad. It is '{given}'"
                    )),
                    AcceptanceKind::Xcuitest if folder.split('/').any(|part| matches!(part, "" | "." | "..")) => {
                        problem(format!("folder is '{given}': use a plain path inside the project, such as {XCUITEST_FOLDER}"))
                    }
                    _ => {}
                }
                folder.to_string()
            }
            (None, AcceptanceKind::Maestro) if !maestro_listed => MAESTRO_FOLDER.to_string(),
            (None, AcceptanceKind::Maestro) => format!("{MAESTRO_FOLDER}/{name}"),
            (None, AcceptanceKind::Xcuitest) => XCUITEST_FOLDER.to_string(),
        };
        maestro_listed |= acceptance == AcceptanceKind::Maestro;
        found.push((DeviceInfo { name: name.clone(), acceptance, simulator, folder }, spec.workflow.as_deref()));
    }
    found
}

/// Whether a `maestro` device's folder, without its trailing slash, is
/// `.maestro` or a folder under it. Only there do the developer's flow lock
/// and the ID search's exclusion cover it. Its names are plain, so its paths
/// are safe inside a shell command's single quotes.
fn maestro_folder(folder: &str) -> bool {
    let mut parts = folder.split('/');
    parts.next() == Some(MAESTRO_FOLDER)
        && parts.all(|part| !matches!(part, "" | "." | "..") && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
}

/// Loads a module the engine calls itself, outside the sequence of steps:
/// the judgment for a stuck run, or the summary of a pull request.
fn side_step(block: &str, spec: &StepSpec, kind: Kind, role: Option<Role>, read: &dyn Fn(&str, &str) -> Option<String>) -> std::result::Result<Step, String> {
    let text = read(&spec.module, "module.yaml").ok_or("the module does not exist")?;
    let def: ModuleDef = crate::yaml::from_str(&text)?;
    if def.kind != kind || def.role != role {
        return Err(format!("it is a {} module, not a {block} module", def.kind.name()));
    }
    if def.access != Some(Access::ReadOnly) {
        return Err(format!("a {block} module must be read-only"));
    }
    let vendor = match spec.vendor.as_deref() {
        Some(name) => Vendor::parse(name).ok_or(format!("unknown vendor '{name}' (use codex or claude)"))?,
        None => return Err("it needs a vendor".into()),
    };
    let file = |field: &str, name: &Option<String>| -> std::result::Result<String, String> {
        let name = name.as_deref().ok_or(format!("it needs {field}"))?;
        read(&spec.module, name).ok_or(format!("{field} file '{name}' does not exist"))
    };
    let prompt = file("prompt", &def.prompt)?;
    let schema = file("output_schema", &def.output_schema)?;
    if serde_json::from_str::<serde_json::Value>(&schema).is_err() {
        return Err("output_schema is not valid JSON".into());
    }
    Ok(Step {
        name: block.to_string(),
        module: spec.module.clone(),
        def,
        vendor: Some(vendor),
        model: spec.model.clone(),
        prompt: Some(prompt),
        schema: Some(schema),
        fix_prompt: None,
        conflict_prompt: None,
        ruling_prompt: None,
        ruling_schema: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "
workflow:
  - develop: { module: agent/dev, vendor: codex }
  - verify:  { module: check/verify }
  - review:  { module: agent/review, vendor: claude }
on_fail:
  verify: develop
  review: develop
";

    fn errors(text: &str) -> String {
        parse(text, &builtin).unwrap_err().to_string()
    }

    #[test]
    fn builtin_workflow_loads() {
        let workflow = parse(GOOD, &builtin).unwrap();
        let names: Vec<&str> = workflow.steps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["develop", "verify", "review"]);
        assert_eq!(workflow.steps[0].vendor, Some(Vendor::Codex));
        assert!(workflow.steps[2].prompt.as_deref().unwrap().contains("{{diff}}"));
        assert_eq!(workflow.steps[1].def.locks, vec!["simulator"]);
    }

    const SCOPED: &str = "
workflow:
  - develop: { module: agent/dev, vendor: codex }
  - verify:  { module: check/verify-flows }
  - review:  { module: agent/review, vendor: claude }
  - full:    { module: check/verify-full }
on_fail:
  verify: develop
  review: develop
  full: develop
";

    #[test]
    fn builtin_verify_modules_load() {
        let workflow = parse(SCOPED, &builtin).unwrap();
        let step = |name: &str| workflow.steps.iter().find(|s| s.name == name).unwrap().def.clone();
        let (verify, full) = (step("verify"), step("full"));
        assert_eq!(verify.run.as_deref(), Some("./verify.sh --only {{issue_flows}}"));
        assert_eq!((verify.simulators, verify.timeout_minutes), (None, Some(20)));
        assert_eq!((full.simulators, full.timeout_minutes), (Some(3), Some(40)));
        assert_eq!(full.run.as_deref(), Some("./verify.sh"));
        for def in [&verify, &full] {
            assert_eq!(def.locks, vec!["simulator"]);
            assert_eq!(def.produces, vec!["verify_log"]);
        }

        let plain = &parse(GOOD, &builtin).unwrap().steps[1].def;
        assert_eq!((plain.simulators, plain.timeout_minutes), (None, Some(20)));
    }

    #[test]
    fn only_a_round_of_the_issues_flows_tries_its_failed_flows_again() {
        let tries = |module: &str| crate::yaml::from_str::<ModuleDef>(&builtin(module, "module.yaml").unwrap()).unwrap().tries_failed_flows_again();
        assert!(tries("check/verify-flows"));
        // The new flows must fail, so a red check never runs them again.
        assert!(!tries("check/acceptance-red"));
        // The full run's flows run again inside the flows runner.
        assert!(!tries("check/verify-full"));
        assert!(!tries("check/verify"));
    }

    /// A workflow of the dev step, then these steps, each failing back to it.
    fn after_develop(steps: &[(&str, &str)]) -> String {
        let mut text = "workflow:\n  - develop: { module: agent/dev, vendor: codex }\n".to_string();
        for (name, module) in steps {
            let vendor = if module.starts_with("agent/") { ", vendor: claude" } else { "" };
            text.push_str(&format!("  - {name}: {{ module: {module}{vendor} }}\n"));
        }
        text.push_str("on_fail:\n");
        for (name, _) in steps {
            text.push_str(&format!("  {name}: develop\n"));
        }
        text
    }

    #[test]
    fn the_verify_plan_is_read_from_the_checks_commands() {
        let plan = |steps: &[(&str, &str)]| verify_plan(&parse(&after_develop(steps), &builtin).unwrap().steps);
        let verify = ("verify", "check/verify");
        let flows = ("verify", "check/verify-flows");
        let full = ("full", "check/verify-full");
        let review = ("review", "agent/review");
        assert_eq!(plan(&[verify, review]), VerifyPlan::EveryFlow);
        assert_eq!(plan(&[flows, review, full]), VerifyPlan::IssueFlowsThenAll);
        // A full run before the review, or with no review, runs every round.
        assert_eq!(plan(&[flows, full, review]), VerifyPlan::EveryFlow);
        assert_eq!(plan(&[flows, full]), VerifyPlan::EveryFlow);
        assert_eq!(plan(&[]), VerifyPlan::NoFlows);

        // A review that needs no verify log may come before every check.
        let early_review = |name: &str, file: &str| match (name, file) {
            ("agent/review", "module.yaml") => builtin(name, file).map(|m| m.replace(", verify_log]", "]")),
            _ => builtin(name, file),
        };
        let steps = parse(&after_develop(&[review, full]), &early_review).unwrap().steps;
        assert_eq!(verify_plan(&steps), VerifyPlan::AllAfterReview);
    }

    #[test]
    fn a_check_of_the_issues_flows_needs_a_full_run_after_it() {
        let refused = |steps: &[(&str, &str)], read: &dyn Fn(&str, &str) -> Option<String>| parse(&after_develop(steps), read).unwrap_err().to_string();
        let flows = ("verify", "check/verify-flows");
        let full = ("full", "check/verify-full");
        let review = ("review", "agent/review");
        let missing = "step 'verify' (check/verify-flows) runs only the issue's flows, and no step after it runs every flow, so the whole suite would never run before a merge: add `full: { module: check/verify-full }` after the review, with `full: develop` in on_fail";
        let found = refused(&[flows, review], &builtin);
        assert!(found.contains(missing), "{found}");
        // A full run must come after the rounds it backs up.
        let found = refused(&[full, flows, review], &builtin);
        assert!(found.contains(missing), "{found}");

        // A repo's own module counts by what it runs, not by its name.
        let scoped_verify = |name: &str, file: &str| match (name, file) {
            ("check/verify", "module.yaml") => builtin("check/verify-flows", file).map(|m| m.replace("name: verify-flows", "name: verify")),
            _ => builtin(name, file),
        };
        let found = refused(&[("verify", "check/verify"), review], &scoped_verify);
        assert!(found.contains("step 'verify' (check/verify) runs only the issue's flows"), "{found}");
        // So does any check of the code that names no flows.
        let own_full = |name: &str, file: &str| match (name, file) {
            ("check/everything", "module.yaml") => builtin("check/verify", file),
            _ => builtin(name, file),
        };
        assert!(parse(&after_develop(&[flows, review, ("full", "check/everything")]), &own_full).is_ok());
        assert!(parse(&after_develop(&[flows, review, full]), &builtin).is_ok());
    }

    #[test]
    fn simulators_needs_the_simulator_lock_and_at_most_three() {
        let with_override = |module: &str| {
            let module = module.to_string();
            move |name: &str, file: &str| if name == "check/verify-full" && file == "module.yaml" { Some(module.clone()) } else { builtin(name, file) }
        };
        let full = |extra: &str| format!("name: verify-full\nkind: check\nneeds: [worktree, head_sha]\nproduces: [verify_log]\nrun: ./verify.sh\npass_when: exit_code == 0\n{extra}");

        let too_many = parse(SCOPED, &with_override(&full("locks: [simulator]\nsimulators: 4\n"))).unwrap_err().to_string();
        assert!(too_many.contains("at most 3"), "{too_many}");
        let no_lock = parse(SCOPED, &with_override(&full("simulators: 2\n"))).unwrap_err().to_string();
        assert!(no_lock.contains("needs the simulator lock"), "{no_lock}");
        assert!(parse(SCOPED, &with_override(&full("locks: [simulator]\nsimulators: 2\n"))).is_ok());
    }

    #[test]
    fn reviewer_must_be_a_different_vendor() {
        let text = GOOD.replace("vendor: claude", "vendor: codex");
        assert!(errors(&text).contains("must use a different vendor"));
    }

    #[test]
    fn needs_must_be_produced_earlier() {
        let text = "
workflow:
  - develop: { module: agent/dev, vendor: codex }
  - review:  { module: agent/review, vendor: claude }
";
        assert!(errors(text).contains("needs 'verify_log', which no earlier step produces"));
    }

    #[test]
    fn unknown_module_vendor_and_on_fail_target_are_reported_together() {
        let text = "
workflow:
  - develop: { module: agent/dev, vendor: gemini }
  - build:   { module: check/xcodebuild }
on_fail:
  build: nowhere
";
        let found = errors(text);
        assert!(found.contains("unknown vendor 'gemini'"), "{found}");
        assert!(found.contains("module 'check/xcodebuild' does not exist"), "{found}");
        assert!(found.contains("on_fail refers to 'nowhere'"), "{found}");
    }

    const WITH_ACCEPTANCE: &str = "
workflow:
  - acceptance: { module: agent/acceptance, vendor: claude }
  - red:        { module: check/acceptance-red }
  - develop:    { module: agent/dev, vendor: codex }
  - verify:     { module: check/verify }
  - review:     { module: agent/review, vendor: claude }
on_fail:
  red: acceptance
  verify: develop
  review: develop
";

    #[test]
    fn acceptance_workflow_loads() {
        let workflow = parse(WITH_ACCEPTANCE, &builtin).unwrap();
        let names: Vec<&str> = workflow.steps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["acceptance", "red", "develop", "verify", "review"]);
        let acceptance = &workflow.steps[0];
        assert_eq!(acceptance.def.role, Some(Role::Acceptance));
        assert!(acceptance.ruling_prompt.as_deref().unwrap().contains("{{request}}"));
        assert!(acceptance.ruling_schema.as_deref().unwrap().contains("decision"));
        assert!(workflow.steps[1].def.run.as_deref().unwrap().contains("{{new_flows}}"));
    }

    #[test]
    fn fix_rounds_have_a_default_and_a_ceiling() {
        let workflow = parse(WITH_ACCEPTANCE, &builtin).unwrap();
        assert_eq!(workflow.fix_rounds, 3);
        assert_eq!(workflow.on_fail.get("verify").map(String::as_str), Some("develop"));
        assert!(workflow.steps[2].fix_prompt.as_deref().unwrap().contains("{{feedback}}"));
        assert!(workflow.steps[2].conflict_prompt.as_deref().unwrap().contains("{{conflicts}}"));

        let none = format!("{WITH_ACCEPTANCE}limits:\n  fix_rounds: 0\n");
        assert_eq!(parse(&none, &builtin).unwrap().fix_rounds, 0);
        let many = format!("{WITH_ACCEPTANCE}limits:\n  fix_rounds: 9\n");
        assert!(errors(&many).contains("the most the engine allows is 5"));
    }

    #[test]
    fn the_github_block_is_optional_and_checked() {
        assert!(parse(WITH_ACCEPTANCE, &builtin).unwrap().github.is_none());
        let with = format!("{WITH_ACCEPTANCE}github:\n  review_check: review\nlimits:\n  github_fix_rounds: 1\n");
        let workflow = parse(&with, &builtin).unwrap();
        let github = workflow.github.unwrap();
        assert_eq!((github.wait_minutes, github.merge.as_str(), github.review_check.as_deref()), (20, "squash", Some("review")));
        assert_eq!((workflow.fix_rounds, workflow.github_fix_rounds), (3, 1));

        let bad = format!("{WITH_ACCEPTANCE}github:\n  merge: fast\n  wait_minutes: 0\n");
        let found = errors(&bad);
        assert!(found.contains("github.merge is 'fast'"), "{found}");
        assert!(found.contains("wait_minutes must be between 1 and 180"), "{found}");
        let reserved = format!("{}github: {{}}\n", WITH_ACCEPTANCE.replace("verify:     {", "merge:      {").replace("verify: develop", "merge: develop"));
        assert!(errors(&reserved).contains("'merge' is a step the engine adds itself"), "{}", errors(&reserved));
    }

    #[test]
    fn the_judgment_block_names_a_judgment_module() {
        assert!(parse(GOOD, &builtin).unwrap().judgment.is_none());
        let with = format!("{GOOD}judgment: {{ module: judgment/stuck, vendor: claude }}\nlimits:\n  judgments: 1\n");
        let workflow = parse(&with, &builtin).unwrap();
        let step = workflow.judgment.unwrap();
        assert_eq!((step.name.as_str(), step.vendor, workflow.judgments), ("judgment", Some(Vendor::Claude), 1));
        assert!(step.prompt.unwrap().contains("{{available}}"));
        assert_eq!(parse(GOOD, &builtin).unwrap().judgments, 2);

        let wrong_kind = format!("{GOOD}judgment: {{ module: agent/review, vendor: claude }}\n");
        assert!(errors(&wrong_kind).contains("it is a agent module, not a judgment module"));
        let too_many = format!("{GOOD}limits:\n  judgments: 9\n");
        assert!(errors(&too_many).contains("limits.judgments is 9"));
        // One extra round and shipping with follow-ups, unless the file says otherwise.
        assert_eq!(parse(GOOD, &builtin).unwrap().finishing, Finishing { extend_rounds: 1, ship_with_follow_up: true });
        let off = format!("{GOOD}limits:\n  extend_rounds: 0\n  ship_with_follow_up: false\n");
        assert_eq!(parse(&off, &builtin).unwrap().finishing, Finishing { extend_rounds: 0, ship_with_follow_up: false });
        let more = format!("{GOOD}limits:\n  extend_rounds: 2\n");
        assert!(errors(&more).contains("limits.extend_rounds is 2, and the most the engine allows is 1"), "{}", errors(&more));
        let unclear = format!("{GOOD}limits:\n  ship_with_follow_up: maybe\n");
        assert!(parse(&unclear, &builtin).is_err());
        // A judgment is never a step of the sequence.
        let as_step = GOOD.replace("- verify:  { module: check/verify }", "- verify:  { module: judgment/stuck, vendor: claude }");
        assert!(errors(&as_step).contains("judgment modules are not supported"), "{}", errors(&as_step));
    }

    #[test]
    fn the_summary_block_turns_on_the_obsidian_export() {
        let with = format!("{GOOD}summary: {{ module: agent/summary, vendor: claude, export: obsidian }}\n");
        assert_eq!(parse(&with, &builtin).unwrap().export, Some(Export::Obsidian));
        assert_eq!(parse(GOOD, &builtin).unwrap().export, None);
        assert_eq!(export_of(&with).unwrap(), Some(Export::Obsidian));
        assert_eq!(export_of(GOOD).unwrap(), None);
        // One value, and only on the summary block.
        assert!(errors(&with.replace("export: obsidian", "export: notion")).contains("obsidian"), "{}", errors(&with.replace("export: obsidian", "export: notion")));
        assert!(export_of(&with.replace("export: obsidian", "export: notion")).is_err());
        let on_a_step = GOOD.replace("module: check/verify }", "module: check/verify, export: obsidian }");
        assert!(errors(&on_a_step).contains("unknown field `export`"), "{}", errors(&on_a_step));
    }

    #[test]
    fn research_and_summary_have_their_places() {
        let with = format!("{}summary: {{ module: agent/summary, vendor: claude }}\n", WITH_ACCEPTANCE.replace("workflow:\n", "workflow:\n  - research:   { module: agent/research, vendor: claude }\n"));
        let workflow = parse(&with, &builtin).unwrap();
        assert_eq!(workflow.steps[0].def.role, Some(Role::Research));
        assert_eq!(workflow.steps[0].def.web, Some(true));
        assert_eq!(workflow.summary.unwrap().name, "summary");

        // Research after the flows are written is too late.
        let late = WITH_ACCEPTANCE.replace("  - red:        {", "  - research:   { module: agent/research, vendor: claude }\n  - red:        {");
        assert!(errors(&late).contains("the research step must come before the acceptance and dev steps"), "{}", errors(&late));
        // A summary is not a step, and the summary block takes only a summary module.
        let as_step = GOOD.replace("on_fail:", "  - sum: { module: agent/summary, vendor: claude }\non_fail:");
        assert!(errors(&as_step).contains("goes in the `summary:` block"), "{}", errors(&as_step));
        let wrong = format!("{GOOD}summary: {{ module: agent/review, vendor: claude }}\n");
        assert!(errors(&wrong).contains("not a summary module"), "{}", errors(&wrong));
    }

    #[test]
    fn every_failure_goes_back_to_an_earlier_step() {
        let no_way_back = GOOD.replace("  verify: develop\n", "");
        assert!(errors(&no_way_back).contains("step 'verify' can fail and has no on_fail"), "{}", errors(&no_way_back));
        let forward = GOOD.replace("  verify: develop", "  verify: review");
        assert!(errors(&forward).contains("on_fail sends 'verify' to 'review', which does not come before it"), "{}", errors(&forward));
        let to_itself = GOOD.replace("  review: develop", "  review: review");
        assert!(errors(&to_itself).contains("on_fail sends 'review' to 'review'"), "{}", errors(&to_itself));
    }

    #[test]
    fn built_in_modules_can_be_listed_and_copied() {
        let names = builtin_modules();
        assert!(names.contains(&"agent/dev") && names.contains(&"judgment/stuck") && names.contains(&"check/verify"), "{names:?}");
        assert_eq!(names.len(), names.iter().collect::<std::collections::BTreeSet<_>>().len(), "no name twice");
        let files: Vec<&str> = builtin_files("agent/dev").iter().map(|(file, _)| *file).collect();
        assert_eq!(files, vec!["module.yaml", "prompt.md", "fix.md", "conflict.md", "report.schema.json"]);
        assert!(builtin_files("agent/nothing").is_empty());
    }

    #[test]
    fn acceptance_writer_must_differ_from_the_developer() {
        let text = WITH_ACCEPTANCE.replace("agent/acceptance, vendor: claude", "agent/acceptance, vendor: codex");
        assert!(errors(&text).contains("step 'acceptance' must use a different vendor"));
    }

    #[test]
    fn acceptance_must_come_before_development() {
        let text = "
workflow:
  - develop:    { module: agent/dev, vendor: codex }
  - acceptance: { module: agent/acceptance, vendor: claude }
  - verify:     { module: check/verify }
on_fail:
  verify: develop
";
        assert!(errors(text).contains("the acceptance step must come before the dev step"));
        let red_alone = "
workflow:
  - red:     { module: check/acceptance-red }
  - develop: { module: agent/dev, vendor: codex }
";
        assert!(errors(red_alone).contains("needs 'acceptance_flows'"));
    }

    #[test]
    fn dev_step_must_come_first() {
        let text = "
workflow:
  - verify:  { module: check/verify }
  - develop: { module: agent/dev, vendor: codex }
";
        assert!(errors(text).contains("needs 'head_sha'"));
    }

    #[test]
    fn a_file_without_devices_is_one_ios_profile() {
        let workflow = parse(SCOPED, &builtin).unwrap();
        assert_eq!(workflow.devices.len(), 1);
        let ios = &workflow.devices[0].info;
        assert_eq!((ios.name.as_str(), ios.acceptance, ios.simulator, ios.folder.as_str()), ("ios", AcceptanceKind::Maestro, Some(SimulatorKind::Iphone), ".maestro"));
        assert_eq!(workflow.devices[0].steps.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), workflow.steps.iter().map(|s| s.name.as_str()).collect::<Vec<_>>());
        assert_eq!(device_list(SCOPED).unwrap(), vec![ios.clone()]);
    }

    #[test]
    fn devices_keep_their_order_and_folders() {
        let text = format!("{SCOPED}devices:\n  ipad: {{ acceptance: maestro, simulator: ipad }}\n  ios: {{ acceptance: maestro, simulator: iphone }}\n");
        let workflow = parse(&text, &builtin).unwrap();
        let names: Vec<(&str, &str)> = workflow.devices.iter().map(|d| (d.info.name.as_str(), d.info.folder.as_str())).collect();
        assert_eq!(names, [("ipad", ".maestro"), ("ios", ".maestro/ios")]);
        assert_eq!(device_list(&text).unwrap()[1].simulator, Some(SimulatorKind::Iphone));
    }

    #[test]
    fn a_device_may_have_its_own_steps_and_folder() {
        let text = format!(
            "{SCOPED}devices:
  ios: {{ acceptance: maestro, simulator: iphone }}
  ipad:
    acceptance: maestro
    simulator: ipad
    folder: .maestro/pad
    workflow:
      - develop: {{ module: agent/dev, vendor: claude }}
      - verify:  {{ module: check/verify }}
      - review:  {{ module: agent/review, vendor: codex }}
      - full:    {{ module: check/verify-full }}
"
        );
        let workflow = parse(&text, &builtin).unwrap();
        let chain = |steps: &[Step]| steps.iter().map(|s| (s.name.clone(), s.module.clone(), s.vendor)).collect::<Vec<_>>();
        let own = [("develop", "agent/dev", Some(Vendor::Claude)), ("verify", "check/verify", None), ("review", "agent/review", Some(Vendor::Codex)), ("full", "check/verify-full", None)];
        assert_eq!(chain(&workflow.devices[1].steps), own.map(|(name, module, vendor)| (name.to_string(), module.to_string(), vendor)));
        assert_eq!(chain(&workflow.devices[0].steps), chain(&workflow.steps));
        assert_eq!(workflow.devices[1].info.folder, ".maestro/pad");
        // A folder is kept without its trailing slash.
        let slash = text.replace("folder: .maestro/pad", "folder: .maestro/pad/");
        assert_eq!(device_list(&slash).unwrap()[1].folder, ".maestro/pad");
    }

    #[test]
    fn a_devices_own_steps_are_checked_like_the_workflow() {
        let own = |steps: &str| format!("{SCOPED}devices:\n  ios: {{ acceptance: maestro, simulator: iphone }}\n  ipad:\n    acceptance: maestro\n    simulator: ipad\n    workflow:\n{steps}");
        // A scoped verify with no full run after it.
        let unscoped = own("      - develop: { module: agent/dev, vendor: codex }\n      - verify:  { module: check/verify-flows }\n      - review:  { module: agent/review, vendor: claude }\n");
        let found = errors(&unscoped);
        assert!(found.contains("devices.ipad.workflow: step 'verify' (check/verify-flows) runs only the issue's flows"), "{found}");
        // on_fail names `full`, which this device's steps don't have.
        assert!(found.contains("devices.ipad.workflow: on_fail refers to 'full', which is not a step"), "{found}");
        // The top-level workflow is still fine, so nothing else is reported.
        assert_eq!(found.lines().count(), 3, "{found}");
        let same_vendor = own("      - develop: { module: agent/dev, vendor: claude }\n      - verify:  { module: check/verify-flows }\n      - review:  { module: agent/review, vendor: claude }\n      - full:    { module: check/verify-full }\n");
        assert!(errors(&same_vendor).contains("devices.ipad.workflow: step 'review' must use a different vendor"), "{}", errors(&same_vendor));
        let github = format!("{}github: {{}}\n", own("      - develop: { module: agent/dev, vendor: codex }\n      - merge:   { module: check/verify }\n      - review:  { module: agent/review, vendor: claude }\n      - full:    { module: check/verify-full }\n"));
        assert!(errors(&github).contains("devices.ipad.workflow: 'merge' is a step the engine adds itself"), "{}", errors(&github));
    }

    #[test]
    fn bad_profiles_are_refused() {
        for (devices, wanted) in [
            ("  mac: { acceptance: xcuitest }\n", "devices.mac: acceptance: xcuitest comes in stage 2"),
            ("  ios: { acceptance: maestro }\n", "devices.ios: a maestro device needs simulator: iphone or ipad"),
            ("  ios: { acceptance: maestro, simulator: watch }\n", "devices.ios: simulator"),
            ("  Big-Pad: { acceptance: maestro, simulator: ipad }\n", "devices.Big-Pad: a device name"),
            ("  ios: { acceptance: maestro, simulator: iphone, colour: red }\n", "unknown field"),
            ("  ios: { acceptance: espresso, simulator: iphone }\n", "devices.ios: acceptance is 'espresso'"),
            ("  ios: { acceptance: maestro, simulator: iphone, folder: ../flows }\n", "devices.ios: a maestro device's folder must be .maestro or under .maestro/"),
            ("  mac: { acceptance: xcuitest, folder: ../UITests }\n", "devices.mac: folder is '../UITests': use a plain path inside the project, such as UITests/Acceptance"),
            ("  mac: { acceptance: xcuitest }\n  macmini: { acceptance: xcuitest }\n", "devices.macmini: with more than one xcuitest device, each needs its own folder"),
            ("  ios: { acceptance: maestro, simulator: iphone }\n  ios: { acceptance: maestro, simulator: ipad }\n", "devices.ios: the device is listed twice"),
            ("  ios: { simulator: iphone }\n", "devices.ios: missing field `acceptance`"),
            ("  {}\n", "devices lists no device"),
        ] {
            let text = format!("{SCOPED}devices:\n{devices}");
            let error = parse(&text, &builtin).unwrap_err().to_string();
            assert!(error.contains(wanted), "{devices}: {error}");
            // Plan checking reads the same rules, without the modules.
            let error = device_list(&text).unwrap_err().to_string();
            assert!(error.contains(wanted), "{devices}: {error}");
        }
    }

    #[test]
    fn a_maestro_devices_folder_is_maestro_or_under_it() {
        // The `.maestro/` lock and the ID search's exclusion cover every
        // device's flows only there, and its names go inside single quotes.
        let profile = |folder: &str| format!("{SCOPED}devices:\n  ios: {{ acceptance: maestro, simulator: iphone }}\n  pad: {{ acceptance: maestro, simulator: ipad, folder: \"{folder}\" }}\n");
        for (folder, kept) in [(".maestro/pad", ".maestro/pad"), (".maestro", ".maestro"), (".maestro/pad/", ".maestro/pad"), (".maestro/i-pad_2.v", ".maestro/i-pad_2.v")] {
            assert_eq!(device_list(&profile(folder)).unwrap()[1].folder, kept, "{folder}");
            assert_eq!(parse(&profile(folder), &builtin).unwrap().devices[1].info.folder, kept, "{folder}");
        }
        for folder in ["flows/pad", ".maestro/it's", ".maestro/pad flows", ".maestrox/pad", "/.maestro/pad", ".maestro//pad", ".maestro/../flows", ".maestro/./pad"] {
            let error = device_list(&profile(folder)).unwrap_err().to_string();
            assert!(error.contains("devices.pad: a maestro device's folder must be .maestro or under .maestro/"), "{folder}: {error}");
            assert!(error.contains(&format!("It is '{folder}'")), "{folder}: {error}");
        }
    }

    #[test]
    fn device_list_reads_only_the_devices() {
        // The steps name a module that doesn't exist, which only parse reads.
        let text = "workflow:\n  - develop: { module: agent/nothing }\ndevices:\n  ipad: { acceptance: maestro, simulator: ipad }\n";
        assert!(errors(text).contains("module 'agent/nothing' does not exist"));
        let devices = device_list(text).unwrap();
        assert_eq!((devices[0].name.as_str(), devices[0].simulator), ("ipad", Some(SimulatorKind::Ipad)));
    }

    #[test]
    fn kinds_have_names_and_simulator_slots() {
        assert_eq!((AcceptanceKind::Maestro.as_str(), AcceptanceKind::Xcuitest.as_str()), ("maestro", "xcuitest"));
        assert_eq!((SimulatorKind::Iphone.as_str(), SimulatorKind::Ipad.as_str()), ("iphone", "ipad"));
        assert_eq!((SimulatorKind::Iphone.slot_name(2), SimulatorKind::Ipad.slot_name(1)), ("factory-sim-2".to_string(), "factory-ipad-1".to_string()));
    }

    #[test]
    fn a_label_picks_the_device() {
        let workflow = parse(&format!("{SCOPED}devices:\n  ios: {{ acceptance: maestro, simulator: iphone }}\n  ipad: {{ acceptance: maestro, simulator: ipad }}\n"), &builtin).unwrap();
        let pick = |labels: &[&str]| workflow.device_for(&labels.iter().map(|l| l.to_string()).collect::<Vec<_>>()).map(|d| d.info.name.clone());
        assert_eq!(pick(&["today"]), Ok("ios".into()));
        assert_eq!(pick(&["device:ipad", "size:S"]), Ok("ipad".into()));
        assert_eq!(pick(&["device:ios", "device:ipad"]), Err("the issue has two device labels, device:ios and device:ipad".into()));
        assert_eq!(pick(&["device:ios", "device:ipad", "device:ios"]), Err("the issue has 3 device labels, device:ios, device:ipad and device:ios".into()));
    }

    #[test]
    fn a_label_for_an_unlisted_device_is_refused() {
        let workflow = parse(SCOPED, &builtin).unwrap();
        let labels = |l: &str| vec![l.to_string()];
        assert_eq!(workflow.device_for(&labels("device:ios")).map(|d| d.info.name.clone()), Ok("ios".into()));
        assert_eq!(workflow.device_for(&labels("device:watchos")).map(|d| d.info.name.clone()), Err("device:watchos isn't in factory.yaml's devices (ios)".into()));
    }
}
