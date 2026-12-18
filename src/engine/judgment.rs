//! What the engine does with a judgment: an LLM picks from a fixed menu, and
//! code decides whether that pick is allowed.
//!
//! No menu item skips a gate. `retry` and `switch-vendor` start the issue
//! over, through every check again. Only the acceptance flows may carry over,
//! when `keep_flows` says they were not the problem, and the engine has the
//! last word on that. `switch-vendor` changes the developer, so it is offered
//! only once someone has developed. `split` only proposes a plan for a person
//! to approve.
//! `extend` and `ship-with-follow-up` finish work that is nearly done, and
//! the engine offers them only when what it recorded says so. Anything else,
//! and anything malformed, is `escalate`.

use serde::{Deserialize, Serialize};

/// How often a judgment may send one issue around again, by default and at
/// most. The limit can be lowered, never removed.
pub const DEFAULT_JUDGMENTS: u32 = 2;
pub const MAX_JUDGMENTS: u32 = 3;

/// How many extra fix rounds a judgment may grant one attempt with
/// `extend`, by default and at most.
pub const DEFAULT_EXTEND_ROUNDS: u32 = 1;
pub const MAX_EXTEND_ROUNDS: u32 = 1;

/// The most blocking review items `extend` and `ship-with-follow-up` take on.
/// More than that is not nearly done.
pub const MAX_ITEMS_LEFT: usize = 2;

/// One smaller issue of a proposed split.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitIssue {
    pub key: String,
    pub title: String,
    pub summary: String,
    pub scope: Vec<String>,
    pub accept: Vec<String>,
    pub flows: Vec<String>,
    pub accessibility_ids: Vec<String>,
    pub depends_on: Vec<String>,
}

/// The judgment's final message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub action: String,
    pub reason: String,
    #[serde(default)]
    pub split: Vec<SplitIssue>,
    /// Whether the acceptance flows are not part of the problem, so a new
    /// attempt may keep them instead of having them written again. A reply
    /// without it, as from a judgment module older than this field, counts
    /// as false: the flows are written again, as before.
    #[serde(default)]
    pub keep_flows: bool,
}

/// What the engine will do.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Start the issue over with the same agents.
    Retry,
    /// Start the issue over with the vendors swapped.
    SwitchVendor,
    /// Answer an open question, then start the issue over.
    Research,
    /// Propose these issues to a person as a plan.
    Split(Vec<SplitIssue>),
    /// A person decides.
    Escalate,
    /// One more fix round in this attempt, on the review's items.
    Extend,
    /// Finish the issue as if the review approved, with the review's items
    /// filed as follow-up issues.
    ShipWithFollowUp,
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Action::Retry => "retry",
            Action::SwitchVendor => "switch-vendor",
            Action::Research => "research",
            Action::Split(_) => "split",
            Action::Escalate => "escalate",
            Action::Extend => "extend",
            Action::ShipWithFollowUp => "ship-with-follow-up",
        }
    }
}

/// Whether the menu offers an action, and why not when it doesn't. The
/// reason reads as a clause: "the review left 3 blocking items".
#[derive(Debug, Clone, PartialEq)]
pub enum Offer {
    Yes,
    No(String),
}

/// Where an attempt stood when it stopped, as the engine recorded it. What
/// `extend` and `ship-with-follow-up` are offered on, never the judgment's
/// own reading of the record.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Standing {
    /// The fix rounds ran out, and the step that ran out of them is review.
    pub review_ran_out: bool,
    /// The last check of the code passed on exactly the commit the review judged.
    pub verified: bool,
    /// The review's blocking items: its `change` items, and any follow-up
    /// that failed the engine's check and went back as a change.
    pub blocking: usize,
    /// How many of those are tied only to a regression, none to a criterion
    /// or an anti-goal.
    pub regressions: usize,
    /// Whether the review marked an acceptance criterion unmet.
    pub unmet: bool,
    /// Extra rounds `extend` has granted this attempt already.
    pub extended: u32,
}

/// What `factory.yaml` allows of the two actions that finish an attempt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Finishing {
    /// Extra rounds `extend` may grant one attempt. 0 turns it off.
    pub extend_rounds: u32,
    /// Whether `ship-with-follow-up` may be offered at all.
    pub ship_with_follow_up: bool,
}

impl Default for Finishing {
    fn default() -> Finishing {
        Finishing { extend_rounds: DEFAULT_EXTEND_ROUNDS, ship_with_follow_up: true }
    }
}

/// Whether `extend` and `ship-with-follow-up` are on the menu.
///
/// `extend` needs: the fix rounds ran out at review, the last verify passed
/// on the commit the review judged, at most two blocking items, and an
/// attempt that has had no extra round yet.
///
/// `ship-with-follow-up` needs the same first two, and one or two blocking
/// items, each tied only to a regression, with no criterion marked unmet.
pub fn offers(standing: &Standing, allowed: Finishing) -> (Offer, Offer) {
    let common = || {
        if !standing.review_ran_out {
            Some("the fix rounds did not run out at review".to_string())
        } else if !standing.verified {
            Some("the last verify did not pass on the commit the review judged".to_string())
        } else if standing.blocking > MAX_ITEMS_LEFT {
            Some(format!("the review left {} blocking items, and it takes {MAX_ITEMS_LEFT} at most", standing.blocking))
        } else {
            None
        }
    };
    let extend = if allowed.extend_rounds == 0 {
        Offer::No("this project's factory.yaml sets `limits.extend_rounds` to 0".to_string())
    } else if standing.extended >= allowed.extend_rounds {
        Offer::No("this attempt has had its extra round already".to_string())
    } else {
        common().map_or(Offer::Yes, Offer::No)
    };
    let ship = if !allowed.ship_with_follow_up {
        Offer::No("this project's factory.yaml sets `limits.ship_with_follow_up` to false".to_string())
    } else if let Some(why) = common() {
        Offer::No(why)
    } else if standing.blocking == 0 {
        Offer::No("the review left no blocking item to file".to_string())
    } else if standing.regressions < standing.blocking {
        Offer::No("a blocking item is tied to a criterion or an anti-goal, not only to a regression".to_string())
    } else if standing.unmet {
        Offer::No("the review marks an acceptance criterion unmet".to_string())
    } else {
        Offer::Yes
    };
    (extend, ship)
}

/// Whether `switch-vendor` is on the menu. It changes who develops, so it
/// needs a developer in this attempt. Before that there is no one to change,
/// and the next attempt would get the same agents, as a `retry` does.
pub fn switch_vendor(developed: bool) -> Offer {
    if developed {
        Offer::Yes
    } else {
        Offer::No("nobody has developed in this attempt yet".to_string())
    }
}

/// What may be chosen right now.
#[derive(Debug, Clone)]
pub struct Menu {
    /// New attempts still allowed for this issue.
    pub attempts_left: u32,
    /// Whether the workflow has a research module.
    pub research: bool,
    pub extend: Offer,
    pub ship: Offer,
    pub switch_vendor: Offer,
}

impl Menu {
    /// The sentence the prompt gives the LLM.
    pub fn describe(&self) -> String {
        let mut available = Vec::new();
        let mut unavailable: Vec<String> = Vec::new();
        if self.extend == Offer::Yes {
            available.push("`extend`");
        }
        if self.ship == Offer::Yes {
            available.push("`ship-with-follow-up`");
        }
        if self.attempts_left > 0 {
            available.push("`retry`");
            match &self.switch_vendor {
                Offer::Yes => available.push("`switch-vendor`"),
                Offer::No(why) => unavailable.push(format!("`switch-vendor` ({why})")),
            }
            if self.research {
                available.push("`research`");
            }
        } else {
            unavailable.push("`retry`, `switch-vendor` and `research` (this issue has used every new attempt it is allowed)".to_string());
        }
        if self.attempts_left > 0 && !self.research {
            unavailable.push("`research` (this repository's workflow has no research step)".to_string());
        }
        match (&self.extend, &self.ship) {
            (Offer::No(one), Offer::No(other)) if one == other => unavailable.push(format!("`extend` and `ship-with-follow-up` ({one})")),
            (extend, ship) => {
                for (name, offer) in [("extend", extend), ("ship-with-follow-up", ship)] {
                    if let Offer::No(why) = offer {
                        unavailable.push(format!("`{name}` ({why})"));
                    }
                }
            }
        }
        available.extend(["`split`", "`escalate`"]);
        let mut out = format!("Available now: {}.", available.join(", "));
        if !unavailable.is_empty() {
            out.push_str(&format!(" Not available: {}.", unavailable.join(", and ")));
        }
        out
    }
}

/// Turns the LLM's reply into an action. The second value is the reason a
/// person is shown: the LLM's own, or why the engine overruled it.
pub fn settle(reply: Result<Decision, String>, menu: &Menu) -> (Action, String) {
    let decision = match reply {
        Ok(decision) => decision,
        Err(problem) => return (Action::Escalate, format!("The judgment gave no usable answer ({problem}), so a person decides.")),
    };
    let reason = decision.reason.trim().to_string();
    let overruled = |why: &str| (Action::Escalate, format!("The judgment chose `{}`, but {why}, so a person decides. Its reason: {reason}", decision.action));
    match decision.action.trim() {
        "escalate" => (Action::Escalate, reason),
        "extend" => match &menu.extend {
            Offer::Yes => (Action::Extend, reason),
            Offer::No(why) => overruled(why),
        },
        "ship-with-follow-up" => match &menu.ship {
            Offer::Yes => (Action::ShipWithFollowUp, reason),
            Offer::No(why) => overruled(why),
        },
        "retry" | "switch-vendor" | "research" if menu.attempts_left == 0 => overruled("this issue has no new attempts left"),
        "retry" => (Action::Retry, reason),
        "switch-vendor" => match &menu.switch_vendor {
            Offer::Yes => (Action::SwitchVendor, reason),
            Offer::No(why) => overruled(why),
        },
        "research" if !menu.research => overruled("the workflow has no research step"),
        "research" => (Action::Research, reason),
        "split" if decision.split.len() < 2 => overruled("a split needs at least two issues"),
        "split" => (Action::Split(decision.split), reason),
        _ => overruled("that is not on the menu"),
    }
}

/// The ID of the plan that splits `issue_number` of plan `plan`. A split is
/// the judgment's proposal, which a person merges. So its name never makes
/// it a fix plan, which would merge with no review: `-fixes` becomes `-fix`.
pub fn split_plan_id(plan: &str, issue_number: u64) -> String {
    let mut base = plan.to_string();
    while base.contains(crate::plan::validate::FIX_PLAN) {
        base = base.replace(crate::plan::validate::FIX_PLAN, "-fix");
    }
    format!("{base}-split-{issue_number}")
}

/// The plan file for a split, in the format `plan validate` checks. The
/// split issues stay in the milestone of the issue they replace, and carry
/// its `device:` label when it has one.
pub fn split_plan(plan_id: &str, issue_number: u64, issue_title: &str, reason: &str, issues: &[SplitIssue], milestone: Option<&str>, device: Option<&str>) -> Result<String, String> {
    #[derive(Serialize)]
    struct Flow<'a> {
        file: &'a str,
        new: bool,
    }
    #[derive(Serialize)]
    struct Issue<'a> {
        key: &'a str,
        title: &'a str,
        summary: &'a str,
        scope: &'a [String],
        accept: &'a [String],
        #[serde(skip_serializing_if = "Vec::is_empty")]
        flows: Vec<Flow<'a>>,
        #[serde(skip_serializing_if = "<[String]>::is_empty")]
        accessibility_ids: &'a [String],
        #[serde(skip_serializing_if = "<[String]>::is_empty")]
        depends_on: &'a [String],
        #[serde(skip_serializing_if = "Option::is_none")]
        labels: Option<[&'a str; 1]>,
    }
    #[derive(Serialize)]
    struct Plan<'a> {
        plan: &'a str,
        title: String,
        summary: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        milestone: Option<&'a str>,
        issues: Vec<Issue<'a>>,
    }
    let plan = Plan {
        plan: plan_id,
        title: format!("Split of #{issue_number}: {}", issue_title.trim()),
        summary: format!("Proposed by the judgment step after issue #{issue_number} could not be finished. {}", reason.trim()),
        milestone,
        issues: issues
            .iter()
            .map(|i| Issue {
                key: i.key.trim(),
                title: i.title.trim(),
                summary: i.summary.trim(),
                scope: &i.scope,
                accept: &i.accept,
                flows: i.flows.iter().map(|file| Flow { file: file.trim(), new: true }).collect(),
                accessibility_ids: &i.accessibility_ids,
                depends_on: &i.depends_on,
                labels: device.map(|label| [label]),
            })
            .collect(),
    };
    crate::yaml::to_string(&plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision(action: &str, split: usize) -> Decision {
        let issue = |n: usize| SplitIssue {
            key: format!("part-{n}"),
            title: format!("Part {n}"),
            summary: "One half.".into(),
            scope: vec![format!("Sources/P{n}/")],
            accept: vec!["It works".into()],
            flows: if n == 1 { vec!["part_one.yaml".into()] } else { Vec::new() },
            accessibility_ids: Vec::new(),
            depends_on: if n == 2 { vec!["part-1".into()] } else { Vec::new() },
        };
        Decision { action: action.into(), reason: "The developer went in circles.".into(), split: (1..=split).map(issue).collect(), keep_flows: false }
    }

    /// A menu with nothing to finish: the attempt did not run out at review.
    /// Someone developed in it.
    fn menu(attempts_left: u32, research: bool) -> Menu {
        let (extend, ship) = offers(&Standing::default(), Finishing::default());
        Menu { attempts_left, research, extend, ship, switch_vendor: Offer::Yes }
    }

    fn open() -> Menu {
        menu(1, false)
    }

    fn spent() -> Menu {
        menu(0, true)
    }

    /// As BLNK-Tracker-Water #101's second attempt: review used up the fix
    /// rounds, verify passed on the commit it judged, and it left one change
    /// tied to a regression.
    fn nearly_done() -> Standing {
        Standing { review_ran_out: true, verified: true, blocking: 1, regressions: 1, unmet: false, extended: 0 }
    }

    #[test]
    fn the_menu_is_fixed() {
        assert_eq!(settle(Ok(decision("retry", 0)), &open()).0, Action::Retry);
        assert_eq!(settle(Ok(decision("switch-vendor", 0)), &open()).0, Action::SwitchVendor);
        assert_eq!(settle(Ok(decision("escalate", 0)), &open()), (Action::Escalate, "The developer went in circles.".to_string()));
        assert!(matches!(settle(Ok(decision("split", 2)), &open()).0, Action::Split(list) if list.len() == 2));
        // Anything else is a person's call, and so is an answer that can't be read.
        for off_menu in ["merge-anyway", "skip-verify", "approve", ""] {
            let (action, why) = settle(Ok(decision(off_menu, 0)), &open());
            assert_eq!(action, Action::Escalate, "{off_menu}");
            assert!(why.contains("not on the menu"), "{why}");
        }
        let (action, why) = settle(Err("two unusable replies".into()), &open());
        assert_eq!(action, Action::Escalate);
        assert!(why.contains("no usable answer"), "{why}");
    }

    #[test]
    fn a_judgment_cannot_grant_itself_more_attempts_or_missing_steps() {
        for action in ["retry", "switch-vendor", "research"] {
            let (found, why) = settle(Ok(decision(action, 0)), &spent());
            assert_eq!(found, Action::Escalate, "{action}");
            assert!(why.contains("no new attempts left") && why.contains("went in circles"), "{why}");
        }
        assert!(settle(Ok(decision("research", 0)), &open()).1.contains("no research step"));
        assert_eq!(settle(Ok(decision("research", 0)), &menu(1, true)).0, Action::Research);
        // A split of one issue is not a split. It is still allowed with no attempts left.
        assert!(settle(Ok(decision("split", 1)), &open()).1.contains("at least two issues"));
        assert!(matches!(settle(Ok(decision("split", 2)), &spent()).0, Action::Split(_)));
    }

    #[test]
    fn switch_vendor_is_offered_only_once_someone_has_developed() {
        assert_eq!(switch_vendor(true), Offer::Yes);
        assert_eq!(switch_vendor(false), Offer::No("nobody has developed in this attempt yet".into()));
        // As BLNK-Tracker-Water #150: the flows failed a gate, so nobody
        // developed, and a new writer needs `retry`, not a new developer.
        let before = Menu { switch_vendor: switch_vendor(false), ..menu(1, true) };
        assert_eq!(
            before.describe(),
            "Available now: `retry`, `research`, `split`, `escalate`. Not available: `switch-vendor` (nobody has developed in this attempt yet), and `extend` and `ship-with-follow-up` (the fix rounds did not run out at review)."
        );
        let (action, why) = settle(Ok(decision("switch-vendor", 0)), &before);
        assert_eq!(action, Action::Escalate);
        assert!(why.starts_with("The judgment chose `switch-vendor`, but nobody has developed in this attempt yet, so a person decides."), "{why}");
        assert_eq!(settle(Ok(decision("retry", 0)), &before).0, Action::Retry);
        // With no attempts left, the one reason covers it.
        let spent = Menu { switch_vendor: switch_vendor(false), ..menu(0, true) };
        assert!(spent.describe().starts_with("Available now: `split`, `escalate`. Not available: `retry`, `switch-vendor` and `research` (this issue has used every new attempt it is allowed), and `extend`"), "{}", spent.describe());
        assert!(settle(Ok(decision("switch-vendor", 0)), &spent).1.contains("no new attempts left"));
        // Once someone developed, it is there.
        let after = Menu { switch_vendor: switch_vendor(true), ..menu(1, true) };
        assert_eq!(settle(Ok(decision("switch-vendor", 0)), &after).0, Action::SwitchVendor);
        assert!(after.describe().starts_with("Available now: `retry`, `switch-vendor`, `research`,"), "{}", after.describe());
        // The built-in prompt says what it changes.
        let prompt = crate::engine::workflow::builtin("judgment/stuck", "prompt.md").unwrap();
        assert!(prompt.contains("- `switch-vendor`: start again from nothing with a developer from another vendor"), "{prompt}");
    }

    #[test]
    fn nearly_done_work_is_offered_both_ways_to_finish() {
        assert_eq!(offers(&nearly_done(), Finishing::default()), (Offer::Yes, Offer::Yes));
        // Two items are still few enough, for both.
        let two = Standing { blocking: 2, regressions: 2, ..nearly_done() };
        assert_eq!(offers(&two, Finishing::default()), (Offer::Yes, Offer::Yes));
        // No attempts left takes nothing away: neither starts the issue over.
        let (extend, ship) = offers(&nearly_done(), Finishing::default());
        let menu = Menu { attempts_left: 0, research: false, extend, ship, switch_vendor: Offer::Yes };
        assert_eq!(settle(Ok(decision("extend", 0)), &menu).0, Action::Extend);
        assert_eq!(settle(Ok(decision("ship-with-follow-up", 0)), &menu).0, Action::ShipWithFollowUp);
        assert!(menu.describe().starts_with("Available now: `extend`, `ship-with-follow-up`, `split`, `escalate`. Not available: `retry`"), "{}", menu.describe());
    }

    #[test]
    fn neither_is_offered_unless_review_used_the_rounds_on_verified_work() {
        let why = |standing: Standing| match offers(&standing, Finishing::default()) {
            (Offer::No(extend), Offer::No(ship)) if extend == ship => extend,
            other => panic!("{other:?}"),
        };
        // The rounds ran out at verify, or the run stopped another way.
        assert_eq!(why(Standing { review_ran_out: false, ..nearly_done() }), "the fix rounds did not run out at review");
        // Verify failed, or passed on another commit than the one reviewed.
        assert_eq!(why(Standing { verified: false, ..nearly_done() }), "the last verify did not pass on the commit the review judged");
        // Three items is more than nearly done.
        assert_eq!(why(Standing { blocking: 3, regressions: 3, ..nearly_done() }), "the review left 3 blocking items, and it takes 2 at most");
        assert_eq!(why(Standing::default()), "the fix rounds did not run out at review");
    }

    #[test]
    fn an_attempt_gets_one_extra_round() {
        let (extend, ship) = offers(&Standing { extended: 1, ..nearly_done() }, Finishing::default());
        assert_eq!(extend, Offer::No("this attempt has had its extra round already".into()));
        // Shipping is still open once the extra round was used.
        assert_eq!(ship, Offer::Yes);
        let menu = Menu { attempts_left: 1, research: false, extend, ship, switch_vendor: Offer::Yes };
        let (action, why) = settle(Ok(decision("extend", 0)), &menu);
        assert_eq!(action, Action::Escalate);
        assert!(why.starts_with("The judgment chose `extend`, but this attempt has had its extra round already, so a person decides."), "{why}");
        assert!(menu.describe().starts_with("Available now: `ship-with-follow-up`, `retry`"), "{}", menu.describe());
        assert!(menu.describe().ends_with(", and `extend` (this attempt has had its extra round already)."), "{}", menu.describe());
    }

    #[test]
    fn only_regressions_are_shipped() {
        // As #101's first attempt: one change tied to criterion 7. One more
        // round may fix it. Shipping would leave a criterion unmet.
        let criterion = Standing { regressions: 0, ..nearly_done() };
        let (extend, ship) = offers(&criterion, Finishing::default());
        assert_eq!(extend, Offer::Yes);
        assert_eq!(ship, Offer::No("a blocking item is tied to a criterion or an anti-goal, not only to a regression".into()));
        // One of two is not enough.
        assert!(matches!(offers(&Standing { blocking: 2, regressions: 1, ..nearly_done() }, Finishing::default()), (Offer::Yes, Offer::No(_))));
        // Nor is a criterion the review marks unmet, or a review with nothing to file.
        let (extend, ship) = offers(&Standing { unmet: true, ..nearly_done() }, Finishing::default());
        assert_eq!((extend, ship), (Offer::Yes, Offer::No("the review marks an acceptance criterion unmet".into())));
        let (extend, ship) = offers(&Standing { blocking: 0, regressions: 0, ..nearly_done() }, Finishing::default());
        assert_eq!((extend, ship), (Offer::Yes, Offer::No("the review left no blocking item to file".into())));
        let menu = Menu { attempts_left: 1, research: false, extend: Offer::Yes, ship: Offer::No("the review marks an acceptance criterion unmet".into()), switch_vendor: Offer::Yes };
        let (action, why) = settle(Ok(decision("ship-with-follow-up", 0)), &menu);
        assert_eq!(action, Action::Escalate);
        assert!(why.contains("but the review marks an acceptance criterion unmet, so a person decides"), "{why}");
    }

    #[test]
    fn a_project_can_turn_either_off() {
        let off = Finishing { extend_rounds: 0, ship_with_follow_up: false };
        let (extend, ship) = offers(&nearly_done(), off);
        assert_eq!(extend, Offer::No("this project's factory.yaml sets `limits.extend_rounds` to 0".into()));
        assert_eq!(ship, Offer::No("this project's factory.yaml sets `limits.ship_with_follow_up` to false".into()));
        assert_eq!(offers(&nearly_done(), Finishing { extend_rounds: 0, ..Finishing::default() }).1, Offer::Yes);
        assert_eq!(offers(&nearly_done(), Finishing { ship_with_follow_up: false, ..Finishing::default() }).0, Offer::Yes);
    }

    #[test]
    fn a_reply_without_keep_flows_has_the_flows_written_again() {
        // As an older judgment module answers: no field.
        let old: Decision = serde_json::from_str(r#"{"action":"retry","reason":"A wrong path.","split":[]}"#).unwrap();
        assert!(!old.keep_flows);
        let new: Decision = serde_json::from_str(r#"{"action":"retry","reason":"A wrong path.","split":[],"keep_flows":true}"#).unwrap();
        assert!(new.keep_flows);
        // The built-in module asks for it, as a strict schema needs every field.
        let schema: serde_json::Value = serde_json::from_str(&crate::engine::workflow::builtin("judgment/stuck", "decision.schema.json").unwrap()).unwrap();
        assert_eq!(schema["properties"]["keep_flows"]["type"], "boolean");
        assert!(schema["required"].as_array().unwrap().iter().any(|field| field == "keep_flows"));
    }

    #[test]
    fn the_prompt_says_what_is_available() {
        assert_eq!(
            open().describe(),
            "Available now: `retry`, `switch-vendor`, `split`, `escalate`. Not available: `research` (this repository's workflow has no research step), and `extend` and `ship-with-follow-up` (the fix rounds did not run out at review)."
        );
        assert!(spent().describe().starts_with("Available now: `split`, `escalate`. Not available: `retry`"));
        assert!(menu(2, true).describe().starts_with("Available now: `retry`, `switch-vendor`, `research`, `split`, `escalate`."));
        // Each says why when the reasons differ.
        let (extend, ship) = offers(&Standing { regressions: 0, extended: 1, ..nearly_done() }, Finishing::default());
        let menu = Menu { attempts_left: 1, research: true, extend, ship, switch_vendor: Offer::Yes };
        assert_eq!(
            menu.describe(),
            "Available now: `retry`, `switch-vendor`, `research`, `split`, `escalate`. Not available: `extend` (this attempt has had its extra round already), and `ship-with-follow-up` (a blocking item is tied to a criterion or an anti-goal, not only to a regression)."
        );
        // The built-in prompt describes both.
        let prompt = crate::engine::workflow::builtin("judgment/stuck", "prompt.md").unwrap();
        assert!(prompt.contains("- `extend`:") && prompt.contains("- `ship-with-follow-up`:"), "{prompt}");
    }

    #[test]
    fn a_split_is_never_named_as_a_fix_plan() {
        assert_eq!(split_plan_id("todo-v1", 7), "todo-v1-split-7");
        assert_eq!(split_plan_id("0.3.0-fixes", 98), "0.3.0-fix-split-98");
        assert_eq!(split_plan_id("0.3.0-fixes-amend", 98), "0.3.0-fix-amend-split-98");
        assert!(!split_plan_id("a--fixeses", 1).contains("-fixes"));
    }

    #[test]
    fn a_split_becomes_a_plan_file_the_validator_reads() {
        let text = split_plan("todo-v1-split-7", 7, "Filter todos", "It mixed two changes.", &decision("split", 2).split, None, None).unwrap();
        let plan = crate::plan::model::parse_str(&text).unwrap();
        assert_eq!(plan.plan.as_deref(), Some("todo-v1-split-7"));
        assert_eq!(plan.issues.len(), 2);
        assert_eq!(plan.issues[1].depends_on.len(), 1);
        assert!(plan.issues[0].flows[0].is_new());
        assert!(text.contains("Split of #7: Filter todos"), "{text}");
    }

    #[test]
    fn a_split_keeps_the_issue_device_label() {
        let issues = decision("split", 2).split;
        let text = split_plan("todo-v1-split-7", 7, "Filter todos", "It mixed two changes.", &issues, None, Some("device:ipad")).unwrap();
        let plan = crate::plan::model::parse_str(&text).unwrap();
        assert!(plan.issues.iter().all(|issue| issue.labels == ["device:ipad"]), "{text}");
        // An issue with no device label gives issues with no labels key.
        let text = split_plan("todo-v1-split-7", 7, "Filter todos", "It mixed two changes.", &issues, None, None).unwrap();
        assert!(crate::plan::model::parse_str(&text).unwrap().issues.iter().all(|issue| issue.labels.is_empty()));
        assert!(!text.contains("labels"), "{text}");
    }

    #[test]
    fn a_split_keeps_the_issue_milestone() {
        let issues = decision("split", 2).split;
        let text = split_plan("todo-v1-split-7", 7, "Filter todos", "It mixed two changes.", &issues, Some("v0.3.0"), None).unwrap();
        assert_eq!(crate::plan::model::parse_str(&text).unwrap().milestone.as_deref(), Some("v0.3.0"));
        // An issue in no milestone gives a plan with no milestone key.
        let text = split_plan("todo-v1-split-7", 7, "Filter todos", "It mixed two changes.", &issues, None, None).unwrap();
        assert_eq!(crate::plan::model::parse_str(&text).unwrap().milestone, None);
        assert!(!text.contains("milestone"), "{text}");
    }
}
