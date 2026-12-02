//! Splitting a full run's flows across simulators by how long each took
//! before, and putting their Maestro reports back together.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::JoinHandle;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::{flows, state, util};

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
    /// The text of its first `<failure>` or `<error>`. Empty when it passed.
    // Only the tests read it until a lent Mac's failures are sorted by it.
    #[allow(dead_code)]
    pub failure: String,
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

/// The trimmed text inside the first `<failure>` or `<error>` of a case's
/// body, with its entities read back. Empty when there is neither, or when
/// that element has no body. A body cut short gives what it has.
fn failure_text(body: &str) -> String {
    let Some((at, name)) = ["failure", "error"].into_iter().filter_map(|name| Some((body.find(&format!("<{name}"))?, name))).min() else {
        return String::new();
    };
    let rest = &body[at + 1 + name.len()..];
    let Some(close) = tag_end(rest) else { return String::new() };
    if rest[..close].ends_with('/') {
        return String::new();
    }
    let inner = &rest[close + 1..];
    let inner = inner.find(&format!("</{name}>")).map_or(inner, |end| &inner[..end]);
    flows::unescape(inner).trim().to_string()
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
            failure: failure_text(body),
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

/// One report out of several: every `<testcase>` of each, as it was. A flow
/// that never ran has no case here: it says nothing about the code, and the
/// engine carries into later rounds the flows this report says failed.
pub fn merge(reports: &[String]) -> String {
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
    format!(
        "<?xml version='1.0' encoding='UTF-8'?>\n<testsuites>\n  <testsuite name=\"Test Suite\" tests=\"{tests}\" failures=\"{failures}\" time=\"{time:.3}\">\n{body}  </testsuite>\n</testsuites>\n"
    )
}

/// What `factory flows run` is asked to do. `verify.sh` has built the app
/// and installed it on every device by now.
pub struct RunFlows {
    /// Simulator UDIDs, one Maestro each.
    pub devices: Vec<String>,
    pub report: PathBuf,
    pub debug_output: PathBuf,
    /// `owner/name`, for the history. Without it nothing is remembered.
    pub repo: Option<String>,
    pub issue: Option<u64>,
    pub step: Option<String>,
    /// A file the summary line is appended to, for the engine's own log.
    pub summary: Option<PathBuf>,
    /// Flow files, or directories of them.
    pub flows: Vec<String>,
}

/// Prints a line of the runner's summary, and adds it to the summary file
/// the engine copies into its own log.
fn note(opts: &RunFlows, line: &str) -> Result<()> {
    println!("{line}");
    if let Some(file) = &opts.summary {
        use std::io::Write;
        let mut out = std::fs::OpenOptions::new().create(true).append(true).open(file).with_context(|| format!("opening {}", file.display()))?;
        writeln!(out, "{line}")?;
    }
    Ok(())
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// Prints each line from a child's output with a prefix, as it comes.
fn relay<R: Read + Send + 'static>(from: Option<R>, prefix: String, to_stderr: bool) -> Option<JoinHandle<()>> {
    from.map(|from| {
        std::thread::spawn(move || {
            for line in BufReader::new(from).lines().map_while(std::result::Result::ok) {
                if to_stderr {
                    eprintln!("{prefix}{line}");
                } else {
                    println!("{prefix}{line}");
                }
            }
        })
    })
}

/// A directory with a Maestro workspace `config.yaml` goes to one Maestro
/// whole, as `verify.sh` ran it before: such a config can change which
/// flows run and how.
fn run_whole(opts: &RunFlows, dir: &str) -> Result<bool> {
    let mut command = Command::new("maestro");
    if opts.devices.len() > 1 {
        command.args(["test", "--shard-split", &opts.devices.len().to_string(), "--device", &opts.devices.join(",")]);
    } else {
        command.args(["--device", &opts.devices[0], "test"]);
    }
    command.args(["--format", "junit", "--output"]).arg(&opts.report).arg("--debug-output").arg(&opts.debug_output).arg(dir);
    println!("{dir} has a Maestro config.yaml, so it runs whole, split by count");
    Ok(command.status().context("starting maestro")?.success())
}

/// Runs the flows on the devices, one Maestro each, split by past times,
/// and leaves one report. True when every flow passed.
pub fn run_flows(opts: &RunFlows) -> Result<bool> {
    if opts.devices.is_empty() {
        bail!("no simulator to run on: --devices is empty");
    }
    if let Some(parent) = opts.report.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let cwd = std::env::current_dir()?;
    let mut flows: Vec<String> = Vec::new();
    for arg in &opts.flows {
        let dir = cwd.join(arg);
        if !dir.is_dir() {
            if !flows.contains(arg) {
                flows.push(arg.clone());
            }
            continue;
        }
        if dir.join("config.yaml").is_file() {
            return run_whole(opts, arg);
        }
        let mut found: Vec<String> = std::fs::read_dir(&dir)
            .with_context(|| format!("reading {}", dir.display()))?
            .flatten()
            .filter(|entry| entry.path().is_file())
            .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
            .filter(|name| name.ends_with(".yaml") || name.ends_with(".yml"))
            .map(|name| format!("{}/{name}", arg.trim_end_matches('/')))
            .collect();
        found.sort();
        for flow in found {
            if !flows.contains(&flow) {
                flows.push(flow);
            }
        }
    }

    let home = util::home()?;
    let mut history = opts.repo.as_deref().map(|repo| History::load(&home, repo)).unwrap_or_default();
    let timed: Vec<(String, f64)> = flows.iter().map(|flow| (flow.clone(), history.expected(flow))).collect();
    let lists = split(&timed, opts.devices.len());
    let used: Vec<usize> = (0..lists.len()).filter(|&i| !lists[i].is_empty()).collect();
    let longest = lists.iter().map(|list| list.iter().map(|flow| history.expected(flow)).sum::<f64>()).fold(0.0, f64::max);
    let label = opts.step.as_deref().unwrap_or("flows");
    note(opts, &format!("{label}: {}, about {} s each on {}", plural(flows.len(), "flow"), longest.round() as u64, plural(used.len(), "simulator")))?;
    if let (Some(repo), Some(issue), Some(step)) = (&opts.repo, opts.issue, &opts.step) {
        let detail = format!("running every flow on {}", plural(used.len(), "simulator"));
        state::Store::open(&home)?.set_stage(repo, issue, step, "running", Some(&detail))?;
    }

    // An earlier run's shard reports must not be read as this run's.
    let shard_dir = opts.report.parent().unwrap_or(Path::new(".")).join("shards");
    let _ = std::fs::remove_dir_all(&shard_dir);
    std::fs::create_dir_all(&shard_dir).with_context(|| format!("creating {}", shard_dir.display()))?;
    let mut running = Vec::new();
    for &i in &used {
        let output = shard_dir.join(format!("{}.xml", i + 1));
        // The children stay in this process group, so a step's timeout,
        // which kills the group, ends them too.
        let mut child = Command::new("maestro")
            .args(["--device", &opts.devices[i], "test", "--format", "junit", "--output"])
            .arg(&output)
            .arg("--debug-output")
            .arg(opts.debug_output.join(format!("sim-{}", i + 1)))
            .args(&lists[i])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("starting maestro")?;
        let prefix = format!("[{}] ", i + 1);
        let relays = [relay(child.stdout.take(), prefix.clone(), false), relay(child.stderr.take(), prefix, true)];
        running.push((i, child, output, relays));
    }
    let mut reports = Vec::new();
    let mut exits: BTreeMap<usize, String> = BTreeMap::new();
    for (i, mut child, output, relays) in running {
        let status = child.wait().context("waiting for maestro")?;
        for relay in relays.into_iter().flatten() {
            let _ = relay.join();
        }
        let exit = status.code().map_or("killed".to_string(), |code| code.to_string());
        println!("[{}] maestro exit: {exit}", i + 1);
        exits.insert(i, exit);
        if let Ok(text) = std::fs::read_to_string(&output) {
            reports.push(text);
        }
    }

    let all: Vec<Case> = reports.iter().flat_map(|report| cases(report)).collect();
    let mut missing: Vec<&String> = Vec::new();
    let mut passed = true;
    for flow in &flows {
        let mine: Vec<&Case> = all.iter().filter(|case| file_of(case, &flows, &cwd).as_deref() == Some(flow.as_str())).collect();
        if mine.is_empty() {
            missing.push(flow);
            passed = false;
        } else if mine.iter().any(|case| !case.passed) {
            passed = false;
        }
    }
    std::fs::write(&opts.report, merge(&reports)).with_context(|| format!("writing {}", opts.report.display()))?;

    if let Some(repo) = &opts.repo {
        for case in &all {
            if let (Some(file), Some(seconds)) = (file_of(case, &flows, &cwd), case.seconds) {
                history.record(&file, seconds);
            }
        }
        // A history that can't be saved only makes the next split less even.
        if let Err(e) = history.save(&home, repo) {
            eprintln!("the flow times were not saved: {e:#}");
        }
    }
    // Flows that never ran fail the run but are no failure of the code, so
    // they're named last, where the developer and the engine's log see them.
    for &i in &used {
        let none: Vec<&str> = lists[i].iter().filter(|flow| missing.contains(flow)).map(String::as_str).collect();
        if !none.is_empty() {
            let exit = exits.get(&i).map_or("unknown", String::as_str);
            note(opts, &format!("{label}: simulator {} left no result (maestro exit {exit}), so {} didn't run: {}", i + 1, plural(none.len(), "flow"), none.join(", ")))?;
        }
    }
    Ok(passed)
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

    const SAMPLE: &str = r#"<?xml version='1.0' encoding='UTF-8'?>
<testsuites>
  <testsuite name="Test Suite" device="iPhone 17" tests="2" failures="1" time="9.4">
    <testcase id="launch" name="launch" classname="launch" file=".maestro/launch.yaml" time="7.436" timestamp="2026-11-26T23:10:11" status="SUCCESS"/>
    <testcase id="b" name="b" classname="b" time="2.0">
      <failure>Element not found: Id matching regex: a.b</failure>
    </testcase>
  </testsuite>
</testsuites>
"#;

    #[test]
    fn cases_read_name_file_time_and_status() {
        let found = cases(SAMPLE);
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
    fn a_case_keeps_its_failure_text() {
        let found = cases(SAMPLE);
        assert_eq!(found[1].failure, "Element not found: Id matching regex: a.b");
        assert_eq!(found[0].failure, "");
        // The first of a failure or an error, with its entities read back.
        let report = r#"<testcase name="c" status="ERROR"><error message="m">
  Maestro driver timed out during &quot;tap&quot; &amp; more
</error><failure>later</failure></testcase>
<testcase name="d" status="FAILURE"><failure message="only an attribute"/></testcase>
<testcase name="e" status="FAILURE"><failure>cut short"#;
        let found = cases(report);
        assert_eq!(found.iter().map(|case| case.failure.as_str()).collect::<Vec<_>>(), ["Maestro driver timed out during \"tap\" & more", "", "cut short"]);
    }

    #[test]
    fn a_case_without_file_matches_by_stem_or_flow_name() {
        let dir = scratch("names");
        std::fs::create_dir_all(dir.join(".maestro")).unwrap();
        std::fs::write(dir.join(".maestro/a.yaml"), "appId: t\n---\n- launchApp\n").unwrap();
        std::fs::write(dir.join(".maestro/b.yaml"), "appId: t\nname: Bee\n---\n- launchApp\n").unwrap();
        let flows = vec![".maestro/a.yaml".to_string(), ".maestro/b.yaml".to_string()];
        let case = |name: &str, file: Option<&str>| Case { name: name.into(), file: file.map(str::to_string), seconds: None, passed: true, xml: String::new(), failure: String::new() };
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
    fn merge_keeps_every_case() {
        let one = r#"<testsuites><testsuite name="Test Suite" tests="1"><testcase id="a" name="a" file=".maestro/a.yaml" time="1.0" status="SUCCESS"/></testsuite></testsuites>"#;
        let two = r#"<testsuites><testsuite name="Test Suite" tests="1">
    <testcase id="b" name="b" file=".maestro/b.yaml" time="2.0" status="SUCCESS"></testcase>
</testsuite></testsuites>"#;
        let merged = merge(&[one.to_string(), two.to_string()]);
        assert_eq!(merged.matches("<testcase ").count(), 2, "{merged}");
        assert_eq!(merged.matches("status=\"SUCCESS\"").count(), 2, "{merged}");
        assert!(merged.starts_with("<?xml") && merged.contains("<testsuites>") && merged.trim_end().ends_with("</testsuites>"), "{merged}");
        assert!(crate::engine::flows::failed_in_report(&merged).is_empty());
    }
}
