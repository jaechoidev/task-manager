//! Splitting a full run's flows across simulators by how long each took
//! before, and putting their Maestro reports back together.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::{flows, util};

/// How many past times of a flow the history keeps.
const KEPT: usize = 5;
/// The expected time of a flow when nothing at all is known, in seconds.
const UNKNOWN: f64 = 30.0;

/// One `<testcase>` of a Maestro JUnit report.
#[derive(Debug, Clone)]
pub struct Case {
    pub name: String,
    /// The flow's path as Maestro was given it, when the report says.
    pub file: Option<String>,
    pub seconds: Option<f64>,
    pub passed: bool,
    /// The whole element, self-closing or with its body.
    pub xml: String,
}

/// Where a start tag's inside ends: the first `>` outside quotes.
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    rest.char_indices().find_map(|(i, c)| match (quote, c) {
        (None, '"' | '\'') => {
            quote = Some(c);
            None
        }
        (Some(open), _) if c == open => {
            quote = None;
            None
        }
        (None, '>') => Some(i),
        _ => None,
    })
}

/// Every `<testcase>` in a report, in order. A case fails as
/// `flows::failed_in_report` says: a `status` other than `SUCCESS`, or a
/// `<failure` or `<error` inside. A report cut short gives what it has.
pub fn cases(xml: &str) -> Vec<Case> {
    const OPEN: &str = "<testcase";
    const CLOSE: &str = "</testcase>";
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(offset) = xml[at..].find(OPEN) {
        let start = at + offset;
        let rest = &xml[start + OPEN.len()..];
        // Not another element whose name starts the same way.
        if !rest.starts_with(|c: char| c.is_whitespace() || c == '/' || c == '>') {
            at = start + OPEN.len();
            continue;
        }
        let Some(close) = tag_end(rest) else { break };
        let tag = &rest[..close];
        let after = start + OPEN.len() + close + 1;
        let (end, body) = if tag.ends_with('/') {
            (after, "")
        } else {
            match xml[after..].find(CLOSE) {
                Some(e) => (after + e + CLOSE.len(), &xml[after..after + e]),
                None => (xml.len(), &xml[after..]),
            }
        };
        let attributes = tag.trim_end_matches('/');
        let failed = flows::attribute(attributes, "status").is_some_and(|status| status != "SUCCESS") || body.contains("<failure") || body.contains("<error");
        found.push(Case {
            name: flows::attribute(attributes, "name").unwrap_or_default(),
            file: flows::attribute(attributes, "file"),
            seconds: flows::attribute(attributes, "time").and_then(|time| time.parse().ok()),
            passed: !failed,
            xml: xml[start..end].to_string(),
        });
        at = end;
    }
    found
}

/// Which of `flows` a case reports on: its `file` when that is one of them,
/// or else the flow whose file stem or whose `name:` is the case's name.
pub fn file_of(case: &Case, flows: &[String], cwd: &Path) -> Option<String> {
    if let Some(file) = case.file.as_ref().filter(|file| flows.contains(file)) {
        return Some(file.clone());
    }
    let wanted = case.name.trim();
    flows
        .iter()
        .find(|path| {
            Path::new(path.as_str()).file_stem().and_then(|stem| stem.to_str()) == Some(wanted)
                || std::fs::read_to_string(cwd.join(path.as_str())).ok().and_then(|text| flows::flow_name(&text)).as_deref() == Some(wanted)
        })
        .cloned()
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[middle]
    } else {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    }
}

/// The last times of each flow of one repository, in seconds, by the flow's
/// path relative to the repository.
#[derive(Serialize, Deserialize, Default, Debug)]
pub struct History {
    pub flows: BTreeMap<String, Vec<f64>>,
}

impl History {
    fn file(home: &Path, repo: &str) -> PathBuf {
        home.join("flow-times").join(format!("{}.json", util::repo_dir_name(repo)))
    }

    /// The repository's history. A missing or unreadable file is an empty
    /// history, never an error: it only makes the split less even.
    pub fn load(home: &Path, repo: &str) -> History {
        std::fs::read_to_string(Self::file(home, repo)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    /// Writes the history whole, through a temporary file and a rename, so
    /// two runs saving at once leave one of them, not a mix.
    pub fn save(&self, home: &Path, repo: &str) -> Result<()> {
        let file = Self::file(home, repo);
        let dir = file.parent().expect("the history file is in a directory");
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let partial = file.with_extension(format!("json.{}", std::process::id()));
        std::fs::write(&partial, serde_json::to_string_pretty(self)?).with_context(|| format!("writing {}", partial.display()))?;
        std::fs::rename(&partial, &file).with_context(|| format!("renaming {} to {}", partial.display(), file.display()))
    }

    /// Adds a time of a flow, keeping the last five.
    pub fn record(&mut self, file: &str, seconds: f64) {
        let times = self.flows.entry(file.to_string()).or_default();
        times.push(seconds);
        if times.len() > KEPT {
            let extra = times.len() - KEPT;
            times.drain(..extra);
        }
    }

    /// A flow's expected time: the median of its own times, or for a flow
    /// with none, the median of every known flow's expected time, or 30 s.
    pub fn expected(&self, file: &str) -> f64 {
        if let Some(times) = self.flows.get(file).filter(|times| !times.is_empty()) {
            return median(times);
        }
        let known: Vec<f64> = self.flows.values().filter(|times| !times.is_empty()).map(|times| median(times)).collect();
        if known.is_empty() {
            UNKNOWN
        } else {
            median(&known)
        }
    }
}

/// Splits flows over `shards` simulators: longest expected time first, each
/// to the simulator with the least time planned so far, ties to the lowest.
/// Flows of equal time go in path order. Some lists may come back empty.
pub fn split(flows: &[(String, f64)], shards: usize) -> Vec<Vec<String>> {
    let shards = shards.max(1);
    let mut order: Vec<&(String, f64)> = flows.iter().collect();
    order.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
    let mut lists = vec![Vec::new(); shards];
    let mut planned = vec![0.0f64; shards];
    for (file, seconds) in order {
        let least = (0..shards).min_by(|&a, &b| planned[a].partial_cmp(&planned[b]).unwrap_or(Ordering::Equal)).unwrap_or(0);
        lists[least].push(file.clone());
        planned[least] += seconds;
    }
    lists
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// One report out of several: every `<testcase>` of each, as it was, and an
/// error case for each of `missing`, the flows no report has a result for.
pub fn merge(reports: &[String], missing: &[String]) -> String {
    let (mut tests, mut failures, mut time) = (0usize, 0usize, 0.0f64);
    let mut body = String::new();
    for case in reports.iter().flat_map(|report| cases(report)) {
        tests += 1;
        if !case.passed {
            failures += 1;
        }
        time += case.seconds.unwrap_or(0.0);
        body.push_str(&format!("    {}\n", case.xml));
    }
    for file in missing {
        let stem = escape(Path::new(file).file_stem().and_then(|stem| stem.to_str()).unwrap_or(file));
        let file = escape(file);
        tests += 1;
        failures += 1;
        body.push_str(&format!(
            "    <testcase id=\"{stem}\" name=\"{stem}\" classname=\"{stem}\" file=\"{file}\" status=\"ERROR\"><error>Maestro left no result for this flow</error></testcase>\n"
        ));
    }
    format!(
        "<?xml version='1.0' encoding='UTF-8'?>\n<testsuites>\n  <testsuite name=\"Test Suite\" tests=\"{tests}\" failures=\"{failures}\" time=\"{time:.3}\">\n{body}  </testsuite>\n</testsuites>\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("factory-shards-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cases_read_name_file_time_and_status() {
        let report = r#"<?xml version='1.0' encoding='UTF-8'?>
<testsuites>
  <testsuite name="Test Suite" device="iPhone 17" tests="2" failures="1" time="9.4">
    <testcase id="launch" name="launch" classname="launch" file=".maestro/launch.yaml" time="7.436" timestamp="2026-11-26T23:10:11" status="SUCCESS"/>
    <testcase id="b" name="b" classname="b" time="2.0">
      <failure>Element not found: Id matching regex: a.b</failure>
    </testcase>
  </testsuite>
</testsuites>
"#;
        let found = cases(report);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "launch");
        assert!(found[0].passed);
        assert_eq!(found[0].file.as_deref(), Some(".maestro/launch.yaml"));
        assert_eq!(found[0].seconds, Some(7.436));
        assert_eq!(found[1].name, "b");
        assert!(!found[1].passed);
        assert_eq!(found[1].file, None);
        assert!(found[1].xml.contains("<failure>"), "{}", found[1].xml);
        assert!(found[1].xml.ends_with("</testcase>"), "{}", found[1].xml);
        assert!(cases("").is_empty());
    }

    #[test]
    fn a_case_without_file_matches_by_stem_or_flow_name() {
        let dir = scratch("names");
        std::fs::create_dir_all(dir.join(".maestro")).unwrap();
        std::fs::write(dir.join(".maestro/a.yaml"), "appId: t\n---\n- launchApp\n").unwrap();
        std::fs::write(dir.join(".maestro/b.yaml"), "appId: t\nname: Bee\n---\n- launchApp\n").unwrap();
        let flows = vec![".maestro/a.yaml".to_string(), ".maestro/b.yaml".to_string()];
        let case = |name: &str, file: Option<&str>| Case { name: name.into(), file: file.map(str::to_string), seconds: None, passed: true, xml: String::new() };
        assert_eq!(file_of(&case("a", None), &flows, &dir).as_deref(), Some(".maestro/a.yaml"));
        assert_eq!(file_of(&case("Bee", None), &flows, &dir).as_deref(), Some(".maestro/b.yaml"));
        assert_eq!(file_of(&case("x", Some(".maestro/b.yaml")), &flows, &dir).as_deref(), Some(".maestro/b.yaml"));
        assert_eq!(file_of(&case("nothing", None), &flows, &dir), None);
    }

    #[test]
    fn history_keeps_five_and_takes_the_median() {
        let mut history = History::default();
        assert_eq!(history.expected("x"), 30.0);
        for seconds in [10.0, 20.0, 30.0, 40.0, 50.0, 60.0] {
            history.record("x", seconds);
        }
        assert_eq!(history.flows["x"], vec![20.0, 30.0, 40.0, 50.0, 60.0]);
        assert_eq!(history.expected("x"), 40.0);
        history.record("y", 10.0);
        history.record("z", 20.0);
        // Known expected times are 40, 10 and 20, so an unknown flow gets 20.
        assert_eq!(history.expected("unknown"), 20.0);
    }

    #[test]
    fn a_corrupt_or_missing_history_is_empty_and_saves_whole() {
        let home = scratch("history");
        assert!(History::load(&home, "o/r").flows.is_empty());
        let file = home.join("flow-times/o__r.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "not json").unwrap();
        let mut history = History::load(&home, "o/r");
        assert!(history.flows.is_empty());
        history.record(".maestro/a.yaml", 12.5);
        history.save(&home, "o/r").unwrap();
        assert_eq!(History::load(&home, "o/r").flows[".maestro/a.yaml"], vec![12.5]);
        assert!(file.is_file());
    }

    #[test]
    fn split_puts_the_longest_first_on_the_least_loaded() {
        let flows: Vec<(String, f64)> = [("e", 20.0), ("c", 40.0), ("a", 60.0), ("d", 30.0), ("b", 50.0)].iter().map(|(f, s)| (f.to_string(), *s)).collect();
        let names = |shards: Vec<Vec<String>>| shards.into_iter().map(|s| s.join(",")).collect::<Vec<_>>();
        assert_eq!(names(split(&flows, 2)), vec!["a,d,e", "b,c"]);
        assert_eq!(names(split(&flows, 3)), vec!["a", "b,e", "c,d"]);
        assert_eq!(names(split(&[("a".to_string(), 5.0)], 2)), vec!["a", ""]);
    }

    #[test]
    fn merge_keeps_every_case_and_adds_the_missing() {
        let one = r#"<testsuites><testsuite name="Test Suite" tests="1"><testcase id="a" name="a" file=".maestro/a.yaml" time="1.0" status="SUCCESS"/></testsuite></testsuites>"#;
        let two = r#"<testsuites><testsuite name="Test Suite" tests="1">
    <testcase id="b" name="b" file=".maestro/b.yaml" time="2.0" status="SUCCESS"></testcase>
</testsuite></testsuites>"#;
        let merged = merge(&[one.to_string(), two.to_string()], &[".maestro/c.yaml".to_string()]);
        assert_eq!(merged.matches("<testcase ").count(), 3, "{merged}");
        assert_eq!(merged.matches("status=\"SUCCESS\"").count(), 2, "{merged}");
        assert!(merged.starts_with("<?xml") && merged.contains("<testsuites>") && merged.trim_end().ends_with("</testsuites>"), "{merged}");
        assert_eq!(crate::engine::flows::failed_in_report(&merged), vec!["c"]);
    }
}
