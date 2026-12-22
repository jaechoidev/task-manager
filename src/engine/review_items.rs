//! What each thing a reviewer lists comes to. A reviewer marks each item as a
//! `change`, a `person_check` or a `suggestion`, and ties every change to
//! what makes it required. The engine checks the marks it can check:
//!
//! - A change blocks only when it is tied to a criterion, an anti-goal, or a
//!   regression the change introduces. Any other change is a suggestion.
//! - A person check never blocks, unless it asks the developer for code. Then
//!   it is a change. It asks for code with a phrase such as "the developer
//!   should" or "add a test", or with a sentence that starts with a verb such
//!   as "rename" and names code: a source path, a backticked name, a call such
//!   as `reset()`, or a word such as "function". In an item that opens with a
//!   source path, as a change does, the sentence needn't name code. A step for
//!   a person, such as "Then change a drink's amount on Today", names none.
//! - A suggestion never blocks.
//!
//! A reviewer from before kinds lists plain text. Its items count as they
//! always did: change requests under `changes`, notes for a person under
//! `approve`.

use serde::{Deserialize, Serialize};

/// One thing a reviewer lists: plain text from a reviewer that doesn't mark
/// items, or a marked item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Item {
    Text(String),
    Marked(Marked),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Marked {
    /// `change`, `person_check` or `suggestion`.
    pub kind: String,
    /// What to do or to check, naming the file.
    pub text: String,
    /// For a change: the criterion, the anti-goal or the regression that
    /// makes it required, with the evidence. Empty for the other kinds, and
    /// when a reviewer leaves it out.
    #[serde(default)]
    pub tie: String,
}

/// What an item counts as, once the engine has checked its mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A change request. It blocks.
    Change,
    /// Something only a person or a device can confirm. It never blocks.
    PersonCheck,
    /// Anything else beyond the criteria. It never blocks.
    Suggestion,
}

/// Words a sentence asking the developer for code starts with. A person's
/// steps on a device start with some of them too, such as "add a drink" or
/// "change its amount", so such a sentence asks for code only when it names
/// code.
const CODE_VERBS: &[&str] = &[
    "add", "adjust", "change", "delete", "extract", "fix", "gate", "guard", "implement", "move", "preserve", "refactor", "remove", "rename",
    "replace", "require", "rewrite", "store", "suppress", "update", "wrap", "write",
];

/// Phrases that ask the developer for code wherever they stand in a sentence.
const CODE_PHRASES: &[&str] = &["the developer should", "the developer must", "add a test", "add tests", "add a regression test", "add regression tests", "add coverage"];

/// Folders a path in a project's code starts with.
const CODE_ROOTS: &[&str] = &["sources/", "shared/", "tests/", "src/", ".maestro/"];

/// Extensions of a file in a project's code. Not any extension: an
/// accessibility ID such as `today.add` reads as a file name too.
const CODE_EXTENSIONS: &[&str] = &[
    "swift", "rs", "cpp", "hpp", "metal", "sh", "md", "yaml", "yml", "json", "toml", "plist", "pbxproj", "xcconfig", "entitlements", "strings",
    "xcstrings", "storyboard", "xib",
];

/// Words only code has. Not "type", "file" or "test": a person sets Dynamic
/// Type, picks File › Add Images… and runs a test on a device.
const CODE_WORDS: &[&str] = &[
    "function", "functions", "method", "methods", "property", "properties", "variable", "variables", "parameter", "parameters", "initializer",
    "closure", "struct", "enum", "protocol", "class", "unit test", "unit tests", "ui test", "ui tests", "test case", "test cases", "test target",
    "view model",
];

impl Item {
    pub fn text(&self) -> &str {
        match self {
            Item::Text(text) => text.trim(),
            Item::Marked(marked) => marked.text.trim(),
        }
    }

    /// What this item counts as under `verdict`, and why when that differs
    /// from its mark.
    pub fn sort(&self, verdict: &str) -> (Kind, Option<&'static str>) {
        let marked = match self {
            // As before kinds: under `approve`, items are for a person.
            Item::Text(_) if verdict == "approve" => return (Kind::PersonCheck, None),
            Item::Text(_) => return (Kind::Change, None),
            Item::Marked(marked) => marked,
        };
        match marked.kind.as_str() {
            "change" if tied(&marked.tie) => (Kind::Change, None),
            "change" => (Kind::Suggestion, Some("it names no criterion, anti-goal or regression, so it is a suggestion")),
            "person_check" if asks_for_code(&marked.text) => (Kind::Change, Some("it asks the developer for code, so it is a change")),
            "person_check" => (Kind::PersonCheck, None),
            "suggestion" => (Kind::Suggestion, None),
            // A kind the schema doesn't have counts as an unmarked request.
            _ => (Kind::Change, Some("its kind is unknown, so it is a change")),
        }
    }

    /// The item as one line for an agent that reads the record.
    pub fn line(&self, verdict: &str) -> String {
        let (kind, _) = self.sort(verdict);
        let tie = match self {
            Item::Marked(marked) if kind == Kind::Change && !marked.tie.trim().is_empty() => format!(" ({})", marked.tie.trim()),
            _ => String::new(),
        };
        format!("{}: {}{tie}", name(kind), self.text())
    }
}

pub fn name(kind: Kind) -> &'static str {
    match kind {
        Kind::Change => "change",
        Kind::PersonCheck => "person check",
        Kind::Suggestion => "suggestion",
    }
}

/// Whether a change's tie names what makes it required: a criterion, an
/// anti-goal, or a regression this change introduces, with something after
/// the word, such as the criterion's number or the evidence.
pub fn tied(tie: &str) -> bool {
    let tie = tie.trim().to_lowercase();
    ["criterion", "criteria", "anti-goal", "anti goal", "antigoal", "regression"].iter().any(|word| {
        tie.strip_prefix(word).is_some_and(|rest| !rest.trim_start_matches(|c: char| c == 's' || c == ':' || c == ',' || c.is_whitespace()).is_empty())
    })
}

/// Whether a change's tie names a regression and nothing else: it starts
/// with the word, as `tied` reads it, and names no criterion or anti-goal
/// anywhere. Only such an item may ship as a follow-up.
pub fn regression_only(tie: &str) -> bool {
    let tie = tie.trim().to_lowercase();
    tie.starts_with("regression") && tied(&tie) && !["criterion", "criteria", "anti-goal", "anti goal", "antigoal"].iter().any(|word| tie.contains(word))
}

impl Item {
    /// Whether this item blocks under `verdict` only because of a regression:
    /// a marked change, tied only to a regression. A plain-text item, or one
    /// the engine made a change, names no tie.
    pub fn regression(&self, verdict: &str) -> bool {
        match self {
            Item::Marked(marked) => marked.kind == "change" && self.sort(verdict).0 == Kind::Change && regression_only(&marked.tie),
            Item::Text(_) => false,
        }
    }
}

/// Whether text asks the developer to change code: a phrase such as "add a
/// test" anywhere, or a sentence that starts with a code verb and names code.
/// In text that opens with a path, as a change does, the sentence needn't.
pub fn asks_for_code(text: &str) -> bool {
    let lower = text.to_lowercase();
    if CODE_PHRASES.iter().any(|phrase| lower.contains(phrase)) {
        return true;
    }
    let heading = lower.split_whitespace().next().is_some_and(path);
    sentences(&lower).into_iter().any(|sentence| {
        let mut words = sentence.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()));
        let first = match words.next() {
            Some("please") | Some("then") | Some("also") => words.next(),
            other => other,
        };
        first.is_some_and(|word| CODE_VERBS.contains(&word)) && (heading || names_code(sentence))
    })
}

/// The sentences of text. A stop, a colon, a semicolon, `!` or `?` ends one
/// only before a space, so `JarView.swift:12` stays whole. So does a line end.
fn sentences(text: &str) -> Vec<&str> {
    let mut list = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|&(_, next)| next);
        if c == '\n' || (".:;!?".contains(c) && next.is_none_or(char::is_whitespace)) {
            list.push(&text[start..at]);
            start = at + c.len_utf8();
        }
    }
    list.push(&text[start..]);
    list
}

/// Whether a lowercased sentence names code: a backticked name, a call such
/// as `reset()` or `save(_:)`, a path, or a word only code has.
fn names_code(sentence: &str) -> bool {
    if sentence.contains('`') || call(sentence) || sentence.split_whitespace().any(path) {
        return true;
    }
    let words = sentence.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let words = format!(" {words} ");
    CODE_WORDS.iter().any(|word| words.contains(&format!(" {word} ")))
}

/// Whether a sentence has a call: a name right before brackets that are
/// empty or hold argument labels, as in `reset()` or `save(_:)`. Not
/// "drink(s)".
fn call(sentence: &str) -> bool {
    sentence.match_indices('(').any(|(at, _)| {
        let named = sentence[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_');
        let args = sentence[at + 1..].find(')').map(|end| &sentence[at + 1..at + 1 + end]);
        named && args.is_some_and(|args| args.is_empty() || args.ends_with(':'))
    })
}

/// Whether a lowercased word is a path in the code: it starts with a code
/// folder, such as `sources/`, or names a file with a code extension, such
/// as `jarview.swift:12`. Not "today/days" or "9 a.m.".
fn path(word: &str) -> bool {
    let word = word.trim_matches(|c: char| !(c.is_alphanumeric() || "/._-".contains(c)));
    let word = word.split(':').next().unwrap_or("").trim_end_matches('.');
    if CODE_ROOTS.iter().any(|root| word.starts_with(root)) {
        return true;
    }
    let name = word.rsplit('/').next().unwrap_or("");
    name.rsplit_once('.').is_some_and(|(stem, extension)| stem.len() > 1 && CODE_EXTENSIONS.contains(&extension))
}

/// Whether a criterion line says the criterion is unmet.
pub fn unmet(criterion: &str) -> bool {
    criterion.to_lowercase().contains("unmet")
}

/// Whether a review approves once its items are sorted and its follow-ups
/// checked. Nothing approves with a change or a follow-up that failed the
/// check. A review that asked for changes approves when all it listed were
/// follow-ups that held, person checks and suggestions, and it marked no
/// criterion unmet.
pub fn approves(verdict: &str, changes: usize, others: usize, criteria: &[String], held: usize, failed: usize) -> bool {
    if changes > 0 || failed > 0 {
        return false;
    }
    match verdict {
        "approve" => true,
        "changes" => held + others > 0 && !criteria.iter().any(|c| unmet(c)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(kind: &str, text: &str, tie: &str) -> Item {
        Item::Marked(Marked { kind: kind.into(), text: text.into(), tie: tie.into() })
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn plain_text_items_count_as_they_always_did() {
        let items: Vec<Item> = serde_json::from_str(r#"["Sources/A.swift: rename the constant", "A person should look"]"#).unwrap();
        assert_eq!(items[0], Item::Text("Sources/A.swift: rename the constant".into()));
        assert_eq!(items[0].sort("changes"), (Kind::Change, None));
        assert_eq!(items[1].sort("approve"), (Kind::PersonCheck, None));
        // Saved again, an item reads as it was written.
        assert_eq!(serde_json::to_string(&items[0]).unwrap(), r#""Sources/A.swift: rename the constant""#);
        let new: Item = serde_json::from_str(r#"{"kind":"suggestion","text":"Move the alert","tie":""}"#).unwrap();
        assert_eq!(new, marked("suggestion", "Move the alert", ""));
        // A misspelt field is refused, so the reviewer is asked again.
        assert!(serde_json::from_str::<Item>(r#"{"kind":"change","text":"t","ties":""}"#).is_err());
    }

    #[test]
    fn a_change_blocks_only_with_a_tie() {
        for tie in ["criterion 24: Reminders and Apple Health still ask only after a tap", "Criteria 3 and 4", "anti-goal: no new permission prompt at launch", "regression: the Undo window restarts after Days, which dev doesn't do (HomeView.swift:107)"] {
            assert_eq!(marked("change", "Sources/A.swift: fix it", tie).sort("changes"), (Kind::Change, None), "{tie}");
        }
        // #115: a limit during composition no criterion mentions. #101: an
        // alert that would sit better elsewhere.
        for tie in ["", "  ", "criterion", "regression:", "it would be nicer", "the keyboard limit"] {
            let (kind, why) = marked("change", "Sources/UI/Add/NameField.swift: enforce the limit while composing", tie).sort("changes");
            assert_eq!(kind, Kind::Suggestion, "{tie}");
            assert_eq!(why, Some("it names no criterion, anti-goal or regression, so it is a suggestion"));
        }
        assert_eq!(marked("suggestion", "Store the flag in the Keychain", "").sort("approve"), (Kind::Suggestion, None));
        assert_eq!(marked("other", "Do it", "").sort("approve").0, Kind::Change);
    }

    #[test]
    fn only_a_change_tied_to_nothing_but_a_regression_counts_as_one() {
        // #101's last review: the date and the Back label overlap at large text.
        let header = "regression: The previous native inline navigation title in Sources/UI/Days/DaysSheet.swift:144-147 on dev reserved space for Back.";
        assert!(regression_only(header));
        assert!(marked("change", "Reserve space for the Back button in Sources/UI/Days/DaysSheet.swift:58-65.", header).regression("changes"));
        assert!(regression_only("Regressions: the Undo window restarts after Days"));
        // Tied to a criterion or an anti-goal, alone or as well, or to nothing.
        for tie in [
            "criterion 7: When the user taps days.shelf.day, the app shall show days.detail.total.",
            "anti-goal: no new permission prompt at launch",
            "regression: breaks criterion 3, the total no longer updates",
            "regression and anti-goal: a prompt at launch",
            "regression:",
            "",
        ] {
            assert!(!regression_only(tie), "{tie}");
        }
        // A person check that asks for code, or a plain-text item, names no tie.
        assert!(!marked("person_check", "Sources/UI/Home/HomeView.swift:107: Preserve the original Undo expiration.", header).regression("changes"));
        assert!(!Item::Text("Sources/A.swift: rename the constant".into()).regression("changes"));
        assert!(!marked("suggestion", "Move the alert", header).regression("changes"));
    }

    #[test]
    fn a_person_check_that_asks_for_code_is_a_change() {
        // #101's last two reviews: checks only a person can do.
        for text in [
            "Sources/UI/Home/PickingJar.swift:243-269: A person should compare settled dot positions before opening Days and after returning. The flows do not compare particle positions.",
            "Sources/UI/Home/HomeView.swift:30-39,123-137 and Sources/UI/Days/DaysSheet.swift:23-110: A person should check the gear, list, detail and back navigation on iPad. The built app declares both device families, but the recorded flows do not establish iPad device parity.",
            "A person should listen to the gear with VoiceOver on a device.",
        ] {
            assert_eq!(marked("person_check", text, "").sort("changes"), (Kind::PersonCheck, None), "{text}");
        }
        for text in [
            "Sources/UI/Home/HomeView.swift:107-114,179: Preserve the original Undo expiration across navigation.",
            "A person should check the jar on an iPad. Add a test in Tests/UI/Home/ for the gear.",
            "A person should compare the dots, and the developer should keep the seed.",
            "Check it on a device, then add regression tests for the swipe.",
            "Shared/Health/HealthSync.swift:103: Resolve the scope conflict. Require a local opt-in.",
        ] {
            assert_eq!(marked("person_check", text, "").sort("changes"), (Kind::Change, Some("it asks the developer for code, so it is a change")), "{text}");
        }
    }

    #[test]
    fn a_person_check_asks_for_code_only_with_a_sentence_that_names_code() {
        // #175: an approved review's checks, steps on an iPhone that start
        // with "change" and "delete". The third sentence names unit tests but
        // asks for nothing.
        for text in [
            "A person should, on an iPhone, add a drink on Today, switch to Jar and confirm its stones visibly drop in from the top after the tab appears. Then change a drink's amount, delete a drink and change a logged drink's drink on Today or Days, and confirm on return to Jar that stones are added, lift out and recolour in place. No flow covers this, and the unit tests exercise only JarSimulation, not the tab wiring.",
            "A person should repeat the add-then-switch check with Reduce Motion on and confirm the jar shows the settled new pile shortly after returning, without a flash of an empty jar.",
            "On an iPhone, add a drink on Today. Then change its amount, delete it and move between Today/Days.",
            "Then change the Dynamic Type size and confirm the jar still fits.",
            "Add images through File › Add Images… on a Mac and confirm the board shows them.",
            "Then add a drink with today.add at 9 a.m. Then delete it from days.shelf.day.",
            "Then delete the drink(s) and confirm the jar empties.",
            "A person should compare the jar in Sources/UI/Jar/JarView.swift:40-80 on an iPad. Then add a drink and confirm the stones settle.",
        ] {
            assert_eq!(marked("person_check", text, "").sort("approve"), (Kind::PersonCheck, None), "{text}");
        }
        for text in [
            "A person should check the jar on an iPhone. Then rename `JarView.reset()` in Sources/UI/Jar/JarView.swift.",
            "A person should check the jar. Then update Sources/UI/Jar/JarView.swift:40 so the stones drop in.",
            "A person should check the jar. Move the timer into JarSimulation.swift.",
            "A person should check the jar. Then wrap reset() in a transaction.",
            "A person should check the jar. Extract the drop into a function.",
            "A person should check the jar. Update the unit-tests for the drop.",
            "A person should check the flow. Then fix .maestro/0.4.0_tabs_days_tab.yaml so it runs on Sundays.",
        ] {
            assert_eq!(marked("person_check", text, "").sort("approve"), (Kind::Change, Some("it asks the developer for code, so it is a change")), "{text}");
        }
    }

    #[test]
    fn a_sentence_ends_before_a_space_and_a_path_needs_a_code_folder_or_extension() {
        assert_eq!(sentences("a. Sources/A.swift:12: b; c\nd"), vec!["a", " Sources/A.swift:12", " b", " c", "d"]);
        for word in ["sources/ui/jar/jarview.swift:40-80,", "(shared/health/healthsync.swift:103)", "tests/ui/home/", "jarview.swift.", "readme.md", ".maestro/flow.yaml"] {
            assert!(path(word), "{word}");
        }
        for word in ["today/days", "a.m.", "today.add", "e.g.", "drink's", "photo.jpg", "iphone/ipad"] {
            assert!(!path(word), "{word}");
        }
        assert!(call("wrap reset() in it") && call("call save(_:) once") && !call("the drink(s)") && !call("on ipados 26 (the drop path)"));
    }

    #[test]
    fn only_changes_and_failed_follow_ups_hold_a_review_back() {
        let met = strings(&["Tap-only permissions met at Sources/UI/Settings/SettingsSheet.swift:93"]);
        let unmet_one = strings(&["Tap-only permissions unmet: Shared/Health/HealthSync.swift:112 asks on a synced preference"]);
        // Asked for changes, and listed only follow-ups that held, person
        // checks and suggestions.
        assert!(approves("changes", 0, 0, &met, 1, 0));
        assert!(approves("changes", 0, 2, &met, 0, 0));
        // A change, a follow-up that failed its check, or a criterion marked
        // unmet still sends the issue back.
        assert!(!approves("changes", 1, 2, &met, 1, 0));
        assert!(!approves("changes", 0, 2, &met, 1, 1));
        assert!(!approves("changes", 0, 2, &unmet_one, 0, 0));
        assert!(!approves("approve", 1, 0, &met, 0, 0));
        assert!(!approves("approve", 0, 0, &met, 0, 1));
        // Changes with nothing at all listed is not an approval, as before.
        assert!(!approves("changes", 0, 0, &met, 0, 0));
        assert!(approves("approve", 0, 0, &unmet_one, 0, 0));
        assert!(!approves("maybe", 0, 1, &met, 0, 0));
    }

    #[test]
    fn an_item_reads_as_one_line_with_its_kind() {
        assert_eq!(marked("change", "Fix it", "criterion 2: totals").line("changes"), "change: Fix it (criterion 2: totals)");
        assert_eq!(marked("change", "Move the alert", "").line("changes"), "suggestion: Move the alert");
        assert_eq!(Item::Text("A person should look".into()).line("approve"), "person check: A person should look");
    }
}
