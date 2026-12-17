//! The label set every project repo carries.
//! `repo init` creates these, `plan validate` checks plan labels against them.

use crate::engine::workflow::DEVICE_LABEL;

pub struct LabelDef {
    pub name: &'static str,
    pub color: &'static str,
    pub description: &'static str,
    /// True when a plan file may put this label on an issue.
    pub plan: bool,
}

/// On every issue and pull request factory makes. Anything without the label
/// or the issue marker was made by a person. Older factory issues, and issues
/// from runs where labelling failed, have the marker but no label.
pub const FACTORY: &str = "factory";
/// On a person-made issue that went into a factory plan, so it isn't collected twice.
pub const COLLECTED: &str = "collected";
/// On an issue the engine filed for a problem a review found already on the
/// base branch, outside the reviewed issue's scope. It carries no factory
/// marker, so it is collected into a plan like an issue a person filed.
pub const FOLLOW_UP: &str = "follow-up";

pub const LABELS: &[LabelDef] = &[
    LabelDef { name: "today", color: "0e8a16", description: "Picked for the task manager to run", plan: false },
    LabelDef { name: "in-progress", color: "fbca04", description: "The task manager is working on this issue", plan: false },
    LabelDef { name: "blocked", color: "d73a4a", description: "Waiting for a human decision", plan: false },
    LabelDef { name: FACTORY, color: "006b75", description: "Made by factory", plan: false },
    LabelDef { name: COLLECTED, color: "c5def5", description: "Collected into a factory plan", plan: false },
    LabelDef { name: FOLLOW_UP, color: "f9d0c4", description: "Found by a factory review, already on the base branch", plan: false },
    LabelDef { name: "needs-sim", color: "5319e7", description: "Needs the iOS simulator lock", plan: true },
    LabelDef { name: "needs-research", color: "1d76db", description: "Research runs before development", plan: true },
    LabelDef { name: "size:S", color: "c2e0c6", description: "Small change", plan: true },
    LabelDef { name: "size:M", color: "bfdadc", description: "Medium change", plan: true },
    LabelDef { name: "priority:high", color: "b60205", description: "Runs before normal priority", plan: true },
    LabelDef { name: "priority:normal", color: "d4c5f9", description: "Default priority", plan: true },
    LabelDef { name: "priority:low", color: "ededed", description: "Runs after normal priority", plan: true },
];

/// The color of every `device:<name>` label. `plan create` makes each one
/// when a plan first uses it, since the devices differ by project.
pub const DEVICE_COLOR: &str = "0052cc";

/// What a `device:<name>` label says on GitHub.
pub fn device_description(device: &str) -> String {
    format!("Runs the {device} device's workflow")
}

/// True for a label a plan may put on an issue. Any `device:` label is one,
/// and plan checking decides which devices the project has.
pub fn is_plan_label(name: &str) -> bool {
    LABELS.iter().any(|l| l.plan && l.name == name) || name.starts_with(DEVICE_LABEL)
}

pub fn is_state_label(name: &str) -> bool {
    LABELS.iter().any(|l| !l.plan && l.name == name)
}

/// True for the labels factory sets to mark where an issue came from.
pub fn is_marker_label(name: &str) -> bool {
    name == FACTORY || name == COLLECTED || name == FOLLOW_UP
}

pub fn plan_label_names() -> Vec<&'static str> {
    LABELS.iter().filter(|l| l.plan).map(|l| l.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_collected_and_follow_up_are_labels_a_plan_cannot_set() {
        for name in [FACTORY, COLLECTED, FOLLOW_UP] {
            assert!(LABELS.iter().any(|l| l.name == name), "{name} is not in LABELS");
            assert!(!is_plan_label(name), "{name} is a plan label");
            assert!(is_marker_label(name), "{name} is not a marker label");
        }
        assert_eq!((FACTORY, COLLECTED, FOLLOW_UP), ("factory", "collected", "follow-up"));
        assert!(!is_marker_label("today"));
        assert!(!is_marker_label("size:S"));
    }
}
