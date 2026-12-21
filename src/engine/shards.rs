//! Splitting a full run's flows across simulators by how long each took
//! before, here and on Macs lent to the run, and putting their Maestro
//! reports back together.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::config::{Config, RemoteHost};
use super::failed_flows::{self, Wanted};
use super::remote::{self, Manifest, Probe, ShareClock, SlotFlows, Status};
use super::workflow::SimulatorKind;
use super::{flows, lock, state, util};

/// How many past times and outcomes of a flow the history keeps.
const KEPT: usize = 5;
/// The expected time of a flow when nothing at all is known, in seconds.
const UNKNOWN: f64 = 30.0;
/// Where a flow ran, in the history, when it ran on this Mac.
const HERE: &str = "here";
/// A lent Mac below 50% idle for longer than this during its share, in
/// seconds, may have been too slow for a flow that failed there.
const BUSY_SECONDS: u32 = 60;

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

/// The last times of each flow of one repository, in seconds, and where it
/// ran and whether it passed, by the flow's path relative to the repository.
#[derive(Serialize, Deserialize, Default, Debug)]
pub struct History {
    pub flows: BTreeMap<String, Vec<f64>>,
    /// Files from before lending have none.
    #[serde(default)]
    pub outcomes: BTreeMap<String, Vec<Outcome>>,
    /// Each lent Mac's extra times from before they were counted, in
    /// seconds, by its name. This engine only reads them, and keeps them as
    /// bare numbers so an older engine can still read the file.
    #[serde(default)]
    pub extra: BTreeMap<String, Vec<f64>>,
    /// Each lent Mac's last extra times, by its name: how much longer than
    /// this Mac's own simulators a share of it took beyond its flows, and
    /// how many simulators it used. An older engine ignores this field.
    #[serde(default)]
    pub extra_counted: BTreeMap<String, Vec<ExtraTime>>,
}

/// One share's extra time, in seconds, and how many lent simulators it used.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ExtraTime {
    pub seconds: f64,
    pub slots: u32,
}

/// Where a flow ran, `here` or the lent Mac's name, whether it passed, and
/// how long it took. A lent Mac's speed factor comes from these, and they
/// show a flow that fails on one Mac only.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Outcome {
    pub host: String,
    pub passed: bool,
    /// Files from before the speed factor have none.
    #[serde(default)]
    pub seconds: Option<f64>,
}

/// A lent Mac needs passed times on this many flows, both on it and here,
/// before its speed factor moves off 1.0.
const FACTOR_FLOWS: usize = 5;

/// A lent Mac needs this many extra times before its own counts.
const EXTRA_SHARES: usize = 3;

/// The most extra time a lent Mac's simulators start with, in seconds. A
/// Mac the split gives no flows sends no share and learns nothing new, so
/// a few bad shares must not leave it with none for good.
const EXTRA_MAX: f64 = 180.0;

/// Keeps the last five.
fn keep_last<T>(list: &mut Vec<T>) {
    if list.len() > KEPT {
        let extra = list.len() - KEPT;
        list.drain(..extra);
    }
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
        keep_last(times);
    }

    /// Adds where a flow ran, whether it passed and how long it took,
    /// keeping the last five of each Mac, so one Mac's runs never push
    /// out the other's.
    pub fn record_outcome(&mut self, file: &str, host: &str, passed: bool, seconds: Option<f64>) {
        let outcomes = self.outcomes.entry(file.to_string()).or_default();
        outcomes.push(Outcome { host: host.to_string(), passed, seconds });
        while outcomes.iter().filter(|outcome| outcome.host == host).count() > KEPT {
            if let Some(oldest) = outcomes.iter().position(|outcome| outcome.host == host) {
                outcomes.remove(oldest);
            }
        }
    }

    /// A flow's passed times on one Mac. A failure can be quick, so it
    /// says nothing about the Mac's speed.
    fn passed_times(&self, file: &str, host: &str) -> Vec<f64> {
        self.outcomes.get(file).into_iter().flatten().filter(|outcome| outcome.host == host && outcome.passed).filter_map(|outcome| outcome.seconds).collect()
    }

    /// How many times as long a lent Mac takes as this one: over the flows
    /// that passed on both, the median ratio of their median times,
    /// between 0.5 and 3. 1.0 until five flows have both.
    pub fn factor(&self, host: &str) -> f64 {
        let ratios: Vec<f64> = self
            .outcomes
            .keys()
            .filter_map(|file| {
                let (there, here) = (self.passed_times(file, host), self.passed_times(file, HERE));
                (!there.is_empty() && !here.is_empty() && median(&here) > 0.0).then(|| median(&there) / median(&here))
            })
            .collect();
        if ratios.len() < FACTOR_FLOWS {
            return 1.0;
        }
        median(&ratios).clamp(0.5, 3.0)
    }

    /// Adds a lent Mac's extra time from one share of `slots` simulators,
    /// keeping the last five of each count.
    pub fn record_extra(&mut self, host: &str, slots: u32, seconds: f64) {
        let times = self.extra_counted.entry(host.to_string()).or_default();
        times.push(ExtraTime { seconds, slots });
        while times.iter().filter(|time| time.slots == slots).count() > KEPT {
            if let Some(oldest) = times.iter().position(|time| time.slots == slots) {
                times.remove(oldest);
            }
        }
    }

    /// How much later a lent Mac's simulators start than this Mac's, in
    /// seconds, for a share of `slots` simulators: the median of that
    /// count's kept extra times once it has three, else the median of all
    /// the Mac's kept ones, counted or from before, once there are three,
    /// else 0. Always between 0 and 180 s.
    pub fn extra(&self, host: &str, slots: u32) -> f64 {
        let times = self.extra_counted.get(host).map(Vec::as_slice).unwrap_or(&[]);
        let counted: Vec<f64> = times.iter().filter(|time| time.slots == slots).map(|time| time.seconds).collect();
        let all: Vec<f64> = times.iter().map(|time| time.seconds).chain(self.extra.get(host).into_iter().flatten().copied()).collect();
        let median = if counted.len() >= EXTRA_SHARES {
            median(&counted)
        } else if all.len() >= EXTRA_SHARES {
            median(&all)
        } else {
            return 0.0;
        };
        median.clamp(0.0, EXTRA_MAX)
    }

    /// A flow's expected time on this Mac: the median of its passed times
    /// here. With none, its median passed time on the lent Mac that ran it
    /// last, divided by that Mac's factor. With none anywhere, its expected
    /// time over every Mac.
    pub fn expected_here(&self, file: &str) -> f64 {
        let here = self.passed_times(file, HERE);
        if !here.is_empty() {
            return median(&here);
        }
        let lent = self.outcomes.get(file).into_iter().flatten().rev().filter(|outcome| outcome.host != HERE).map(|outcome| outcome.host.as_str()).find(|host| !self.passed_times(file, host).is_empty());
        match lent {
            // The factor is at least 0.5, so this never divides by 0.
            Some(host) => median(&self.passed_times(file, host)) / self.factor(host),
            None => self.expected(file),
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

/// The longest of these reports' summed case seconds. None when there are
/// no reports, one is missing, or a case has no time.
fn longest_sum(reports: &[Option<&str>]) -> Option<f64> {
    let mut longest: Option<f64> = None;
    for report in reports {
        let sum = cases((*report)?).iter().map(|case| case.seconds).sum::<Option<f64>>()?;
        longest = Some(longest.map_or(sum, |longest| longest.max(sum)));
    }
    longest
}

/// A run's extra time for a lent Mac: its share's overhead, the share's
/// total less its longest simulator's case seconds, less this Mac's own
/// overhead, worked out the same way from its own simulators. None when a
/// report or a case's time is missing on either side.
pub fn run_extra(share_took: f64, lent_reports: &[Option<&str>], here_took: f64, here_reports: &[Option<&str>]) -> Option<f64> {
    Some((share_took - longest_sum(lent_reports)?) - (here_took - longest_sum(here_reports)?))
}

/// Splits flows over `shards` simulators of equal speed: longest expected
/// time first, each to the simulator with the least time planned so far,
/// ties to the lowest. Flows of equal time go in path order. Some lists may
/// come back empty.
pub fn split(flows: &[(String, f64)], shards: usize) -> Vec<Vec<String>> {
    split_weighted(flows, &vec![1.0; shards.max(1)], &[])
}

/// Splits flows over simulators of these speeds, where a speed is how many
/// times as long that simulator takes as this Mac's, and these starts, where
/// a start is time already planned on that simulator before any flow, 0
/// when not given: longest flow first, each to the simulator that would
/// finish it soonest, ties to the lowest.
pub fn split_weighted(flows: &[(String, f64)], speeds: &[f64], starts: &[f64]) -> Vec<Vec<String>> {
    let shards = speeds.len().max(1);
    let speed = |i: usize| speeds.get(i).copied().unwrap_or(1.0);
    let mut order: Vec<&(String, f64)> = flows.iter().collect();
    order.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
    let mut lists = vec![Vec::new(); shards];
    let mut planned: Vec<f64> = (0..shards).map(|i| starts.get(i).copied().unwrap_or(0.0)).collect();
    for (file, seconds) in order {
        let finish = |i: usize| planned[i] + seconds * speed(i);
        let soonest = (0..shards).min_by(|&a, &b| finish(a).partial_cmp(&finish(b)).unwrap_or(Ordering::Equal)).unwrap_or(0);
        planned[soonest] += seconds * speed(soonest);
        lists[soonest].push(file.clone());
    }
    lists
}

/// What a lent Mac offers the split: how many simulators it has, how many
/// times as long they take as this Mac's, and `extra[n]`, how much later
/// each of them starts in a share of n simulators (`extra[0]` is unused).
pub struct LentOffer {
    pub slots: u32,
    pub speed: f64,
    pub extra: Vec<f64>,
}

/// How many of each lent Mac's simulators to use, so the run ends soonest.
/// For one Mac at a time, in order, with the Macs after it at all their
/// simulators, it tries each count from 0 up: a try offers that many, each
/// starting at that count's extra time, and counts only when every one of
/// them gets flows. It keeps the try whose longest simulator, start plus
/// planned flow time, ends soonest. A tie goes to the smaller count. With
/// `here` 0, a try that leaves no simulator at all doesn't count.
pub fn choose_lent(flows: &[(String, f64)], here: usize, offers: &[LentOffer]) -> Vec<u32> {
    let seconds: BTreeMap<&str, f64> = flows.iter().map(|(file, seconds)| (file.as_str(), *seconds)).collect();
    let mut counts: Vec<u32> = offers.iter().map(|offer| offer.slots).collect();
    for mac in 0..offers.len() {
        let mut best: Option<(f64, u32)> = None;
        for n in 0..=offers[mac].slots {
            counts[mac] = n;
            // This Mac's simulators first, then each lent Mac's, as `run_flows` places them.
            let mut owner: Vec<Option<usize>> = vec![None; here];
            let mut speeds = vec![1.0; here];
            let mut starts = vec![0.0; here];
            for (of, offer) in offers.iter().enumerate() {
                let start = offer.extra.get(counts[of] as usize).copied().unwrap_or(0.0);
                for _ in 0..counts[of] {
                    owner.push(Some(of));
                    speeds.push(offer.speed);
                    starts.push(start);
                }
            }
            // With nothing here, as on a paused Mac, a try must leave some simulator.
            if owner.is_empty() {
                continue;
            }
            let lists = split_weighted(flows, &speeds, &starts);
            if (0..lists.len()).any(|i| owner[i] == Some(mac) && lists[i].is_empty()) {
                continue;
            }
            let longest = (0..lists.len())
                .filter(|&i| !lists[i].is_empty())
                .map(|i| starts[i] + lists[i].iter().map(|file| seconds.get(file.as_str()).copied().unwrap_or(0.0)).sum::<f64>() * speeds[i])
                .fold(0.0, f64::max);
            if best.is_none_or(|(soonest, _)| longest < soonest) {
                best = Some((longest, n));
            }
        }
        counts[mac] = best.map_or(0, |(_, n)| n);
    }
    counts
}

/// One report out of several reports' cases, each as it was. A flow that
/// never ran has no case here: it says nothing about the code, and the
/// engine carries into later rounds the flows this report says failed.
pub fn merge<'a>(kept: impl IntoIterator<Item = &'a Case>) -> String {
    let (mut tests, mut failures, mut time) = (0usize, 0usize, 0.0f64);
    let mut body = String::new();
    for case in kept {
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
    /// The built app, relative to the working folder. A lent Mac gets a copy.
    pub app: PathBuf,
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
    /// Where to keep what Maestro left for each failed flow attempt, in the
    /// run's `failed-flows` folder. Without it nothing is kept.
    pub keep_failed: Option<PathBuf>,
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

/// `its 3 flows run here`, or `its 1 flow runs here`.
fn theirs_run_here(count: usize) -> String {
    format!("its {} here", if count == 1 { "1 flow runs".to_string() } else { format!("{count} flows run") })
}

/// The note that a lent Mac was busy during its share: below 50% idle for
/// more than a minute, next to a flow that failed there for real. A person
/// reading that failure then knows the Mac may have been too slow for it.
fn busy_note(step: &str, host: &str, status: &Status, failed_for_real: bool) -> Option<String> {
    (failed_for_real && status.busy_seconds > BUSY_SECONDS).then(|| format!("{step}: {host} was busy during its share (CPU {}% idle)", status.min_idle))
}

/// How long a share may take, from the time planned for it. A debug build
/// takes `FACTORY_TEST_SHARE_DEADLINE` seconds instead when that is set, so
/// a test can pass the deadline. Not in release builds.
fn share_deadline(planned: f64) -> Duration {
    #[cfg(debug_assertions)]
    if let Some(seconds) = std::env::var("FACTORY_TEST_SHARE_DEADLINE").ok().and_then(|value| value.parse().ok()) {
        return Duration::from_secs(seconds);
    }
    remote::deadline(planned)
}

/// A Mac lent to this run, held for it by its lock on this Mac.
struct Lent {
    host: RemoteHost,
    /// How many of its simulators to use.
    slots: u32,
    /// This Mac's probe, whose versions the share must match.
    ours: Probe,
    /// None once it is let go.
    _lock: Option<lock::Held>,
    /// Says which run is using the Mac, for as long as this run holds it.
    _use: Option<remote::InUseMark>,
}

impl Lent {
    /// Lets the Mac go before the run ends, so another run may borrow it:
    /// its in-use mark first, then its lock.
    fn let_go(&mut self) {
        self._use = None;
        self._lock = None;
    }
}

/// Whether a run on this kind of simulator, `FACTORY_SIMULATOR`, may
/// borrow a lent Mac's, which are iPhones. A run that names none is an
/// iPhone run, as every run was before devices.
fn may_lend(simulator: Option<&str>) -> bool {
    simulator.is_none_or(|kind| kind == SimulatorKind::Iphone.as_str())
}

/// The Macs in this machine's config that can take a share of this run,
/// each checked as "When a host is lent" says. Each that can't says why,
/// and its lock is let go. Nothing about lending fails the run.
fn lend(home: &Path, opts: &RunFlows, label: &str) -> Result<Vec<Lent>> {
    let hosts = match Config::load(home) {
        Ok(config) => config.remote_simulators,
        Err(e) => {
            note(opts, &format!("{label}: no Mac lent: {e:#}"))?;
            return Ok(Vec::new());
        }
    };
    let mut asked = Vec::new();
    for host in hosts {
        if host.paused {
            note(opts, &format!("{label}: {} not lent: paused", host.host))?;
            continue;
        }
        match lock::try_acquire(home, &format!("remote-{}", host.host)) {
            Ok(Some(held)) => asked.push((host, held)),
            Ok(None) => note(opts, &format!("{label}: {} not lent: busy with another full run", host.host))?,
            Err(e) => note(opts, &format!("{label}: {} not lent: {e:#}", host.host))?,
        }
    }
    if asked.is_empty() {
        return Ok(Vec::new());
    }
    // This Mac's own probe takes seconds too, so it runs alongside theirs.
    // Its iOS is that of the simulators this run was given, where the flows
    // kept here run.
    let (ours, theirs) = thread::scope(|scope| {
        let ours = scope.spawn(|| remote::local_probe(home, Some(&opts.devices)));
        let theirs: Vec<_> = asked.iter().map(|(host, _)| scope.spawn(move || remote::probe_host(home, host))).collect();
        let theirs: Vec<Result<Probe, String>> = theirs.into_iter().map(|probe| probe.join().unwrap_or_else(|_| Err("its probe panicked".to_string()))).collect();
        (ours.join(), theirs)
    });
    let ours = ours.map_err(|_| anyhow!("this Mac's probe panicked"))?;
    let mut lent = Vec::new();
    for ((host, lock), theirs) in asked.into_iter().zip(theirs) {
        let (decision, probe) = match theirs {
            Ok(theirs) => (remote::lendable(&theirs, &ours, host.slots), Some(theirs)),
            Err(why) => (Err(why), None),
        };
        // Kept for the Schedule screen. Losing it only leaves that older.
        let answer = remote::LastAnswer { at: util::now_secs(), lendable: decision.is_ok(), why: decision.as_ref().err().cloned(), probe };
        if let Err(e) = remote::record_answer(home, &host.host, &answer) {
            eprintln!("{} answer was not kept: {e:#}", host.host);
        }
        match decision {
            Ok(slots) => {
                let mark = remote::mark_in_use(home, &host.host, opts.repo.as_deref().unwrap_or(""), opts.issue.unwrap_or(0));
                if let Err(e) = &mark {
                    eprintln!("{} use was not noted: {e:#}", host.host);
                }
                lent.push(Lent { host, slots, ours: ours.clone(), _lock: Some(lock), _use: mark.ok() });
            }
            Err(why) => note(opts, &format!("{label}: {} not lent: {why}", host.host))?,
        }
    }
    Ok(lent)
}

/// A simulator of the split: one of this Mac's devices, or a slot of the
/// lent Mac at that place in the list of lent Macs.
#[derive(Clone, Copy)]
enum Place {
    Here,
    Lent(usize, u32),
}

/// What one lent Mac is sent.
struct Share<'a> {
    lent: &'a Lent,
    manifest: Manifest,
    /// Every flow of the share.
    flows: Vec<String>,
    /// The folders those flows are in, which go with them.
    dirs: Vec<PathBuf>,
    /// Where its results come back.
    results: PathBuf,
    deadline: Duration,
}

/// One Maestro's part of the run: its flows, where it ran, and how it ended.
struct Shard {
    /// As the log names it: `simulator 2`, `simulator 2's rerun`,
    /// `simulator 2's second try`, or `m's simulator 1`.
    name: String,
    /// `here`, or the lent Mac's name, for the history.
    host: String,
    /// Where it ran, as the folder of its debug output names it: `sim-2`,
    /// `rerun-2`, `again-2` or `m-1`.
    place: String,
    /// Maestro's debug output for it.
    debug: PathBuf,
    flows: Vec<String>,
    /// Its JUnit report, when it left one.
    report: Option<String>,
    /// Maestro's exit code, `killed`, or why Maestro never ran.
    exit: String,
}

/// What a share's payload carries of the repository besides the app: the
/// whole folder each of its flows is in, for the subflows and files they
/// use. A folder inside another goes with that one. A flow at the top goes alone.
fn flow_dirs(flows: &[String]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = flows
        .iter()
        .map(|flow| match Path::new(flow).parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
            _ => PathBuf::from(flow),
        })
        .collect();
    // A folder sorts before what is in it.
    dirs.sort();
    let mut kept: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        if !kept.iter().any(|outer| dir.starts_with(outer)) {
            kept.push(dir);
        }
    }
    kept
}

/// The flow a lent Mac's case failed on for the lent Mac's own reasons:
/// Maestro couldn't drive its simulator. That flow reruns here.
fn driver_lost(case: &Case, flows: &[String], cwd: &Path) -> Option<String> {
    if case.passed || !remote::macbook_own(&case.failure) {
        return None;
    }
    file_of(case, flows, cwd)
}

/// Which of a run's passes on this Mac's simulators a Maestro belongs to.
/// Each pass keeps its own report and debug folder.
#[derive(Clone, Copy, PartialEq)]
enum Pass {
    /// The split.
    First,
    /// The flows a lent Mac lost.
    Lost,
    /// The flows that failed, once more before their failure counts.
    Again,
}

/// Runs one Maestro on each of this Mac's devices that has flows in
/// `lists`, all at once, and waits for them. The children stay in this
/// process group, so a step's timeout, which kills the group, ends them too.
fn run_here(opts: &RunFlows, lists: &[Vec<String>], shard_dir: &Path, pass: Pass) -> Result<Vec<Shard>> {
    let mut running = Vec::new();
    for (i, list) in lists.iter().enumerate().filter(|(_, list)| !list.is_empty()) {
        let n = i + 1;
        let (output, debug, prefix, name) = match pass {
            Pass::First => (shard_dir.join(format!("{n}.xml")), format!("sim-{n}"), format!("[{n}] "), format!("simulator {n}")),
            Pass::Lost => (shard_dir.join(format!("rerun-{n}.xml")), format!("rerun-{n}"), format!("[rerun {n}] "), format!("simulator {n}'s rerun")),
            Pass::Again => (shard_dir.join(format!("again-{n}.xml")), format!("again-{n}"), format!("[again {n}] "), format!("simulator {n}'s second try")),
        };
        // An earlier run's output must not be kept as this run's.
        let debug_dir = opts.debug_output.join(&debug);
        let _ = std::fs::remove_dir_all(&debug_dir);
        let mut child = Command::new("maestro")
            .args(["--device", &opts.devices[i], "test", "--format", "junit", "--output"])
            .arg(&output)
            .arg("--debug-output")
            .arg(&debug_dir)
            .args(list)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("starting maestro")?;
        let relays = [relay(child.stdout.take(), prefix.clone(), false), relay(child.stderr.take(), prefix.clone(), true)];
        running.push((child, relays, output, prefix, Shard { name, host: HERE.to_string(), place: debug, debug: debug_dir, flows: list.clone(), report: None, exit: String::new() }));
    }
    let mut shards = Vec::new();
    for (mut child, relays, output, prefix, mut shard) in running {
        let status = child.wait().context("waiting for maestro")?;
        for relay in relays.into_iter().flatten() {
            let _ = relay.join();
        }
        shard.exit = status.code().map_or("killed".to_string(), |code| code.to_string());
        println!("{prefix}maestro exit: {}", shard.exit);
        shard.report = std::fs::read_to_string(&output).ok();
        shards.push(shard);
    }
    Ok(shards)
}

/// Takes in the cases of these shards, in order, so each flow's latest
/// result stands: a rerun's over a lent Mac's, a second try's over a first.
/// A lent Mac's own failure is dropped, but the history keeps it.
fn keep_latest<'a>(shards: impl IntoIterator<Item = &'a Shard>, flows: &[String], cwd: &Path, history: &mut History, kept: &mut Vec<(Option<String>, Case)>) {
    for shard in shards {
        for case in shard.report.as_deref().map(cases).unwrap_or_default() {
            let file = file_of(&case, flows, cwd);
            let dropped = shard.host != HERE && driver_lost(&case, flows, cwd).is_some();
            if let Some(file) = &file {
                history.record_outcome(file, &shard.host, case.passed, case.seconds);
                if let (false, Some(seconds)) = (dropped, case.seconds) {
                    history.record(file, seconds);
                }
                if !dropped {
                    kept.retain(|(earlier, _)| earlier.as_ref() != Some(file));
                }
            }
            if !dropped {
                kept.push((file, case));
            }
        }
    }
}

/// The flows whose latest result failed, in the run's order.
fn failed_flows(flows: &[String], kept: &[(Option<String>, Case)]) -> Vec<String> {
    flows.iter().filter(|flow| kept.iter().any(|(file, case)| file.as_deref() == Some(flow.as_str()) && !case.passed)).cloned().collect()
}

/// Whether every flow has a result and passed, and the flows with none.
fn verdict<'a>(flows: &'a [String], kept: &[(Option<String>, Case)]) -> (bool, Vec<&'a String>) {
    let mut missing: Vec<&String> = Vec::new();
    let mut passed = true;
    for flow in flows {
        let mine: Vec<&Case> = kept.iter().filter(|(file, _)| file.as_deref() == Some(flow.as_str())).map(|(_, case)| case).collect();
        if mine.is_empty() {
            missing.push(flow);
            passed = false;
        } else if mine.iter().any(|case| !case.passed) {
            passed = false;
        }
    }
    (passed, missing)
}

/// How the log names a flow: its file name without the extension.
fn flow_label(flow: &str) -> &str {
    Path::new(flow).file_stem().and_then(|stem| stem.to_str()).unwrap_or(flow)
}

/// What ends the line that names a flaky flow. The engine finds those
/// lines in the runner's summary by it.
pub const FLAKY: &str = " (flaky)";

/// What the log says of a flow that failed and ran once more, by how its
/// second try went: flaky when it passed then, as in `full: after-drop
/// failed, then passed on a rerun (flaky)`, failed again when it didn't,
/// and its failure standing when the second try left no result for it.
pub fn again_line(label: &str, flow: &str, passed: Option<bool>) -> String {
    let name = flow_label(flow);
    match passed {
        Some(true) => format!("{label}: {name} failed, then passed on a rerun{FLAKY}"),
        Some(false) => format!("{label}: {name} failed again on a rerun"),
        None => format!("{label}: {name} failed, and its rerun left no result, so the failure stands"),
    }
}

/// One line for each flow that failed and ran once more, from each flow's
/// latest result and the second try's shards.
fn again_lines(label: &str, failed: &[String], kept: &[(Option<String>, Case)], again: &[Shard], flows: &[String], cwd: &Path) -> Vec<String> {
    let tried: Vec<String> = again.iter().flat_map(|shard| shard.report.as_deref().map(cases).unwrap_or_default()).filter_map(|case| file_of(&case, flows, cwd)).collect();
    failed
        .iter()
        .map(|flow| {
            let passed = kept.iter().any(|(file, case)| file.as_deref() == Some(flow.as_str()) && case.passed);
            again_line(label, flow, if passed { Some(true) } else if tried.contains(flow) { Some(false) } else { None })
        })
        .collect()
}

/// Runs the flows on the devices, one Maestro each, and on the simulators
/// of any Mac lent to the run, split by past times, and leaves one report.
/// A flow that fails runs once more here before it counts. True when every
/// flow passed.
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
    let timed: Vec<(String, f64)> = flows.iter().map(|flow| (flow.clone(), history.expected_here(flow))).collect();
    let label = opts.step.as_deref().unwrap_or("flows");
    // With no more flows than devices here, every flow goes to one of them,
    // unless this Mac is paused: then every flow goes to a lent Mac while
    // one is lent. A lent Mac's simulators are iPhones, so it is asked only
    // for an iPhone run.
    let here_paused = Config::load(&home).is_ok_and(|config| config.here_paused);
    let wanted = !flows.is_empty() && (here_paused || flows.len() > opts.devices.len()) && may_lend(std::env::var("FACTORY_SIMULATOR").ok().as_deref());
    let mut lent = if wanted { lend(&home, opts, label)? } else { Vec::new() };
    if wanted && here_paused && lent.is_empty() {
        note(opts, &format!("{label}: this Mac is paused, but no Mac was lent, so the flows run here"))?;
    }

    // Each lent Mac's simulators take its learned factor times as long as this Mac's.
    let factors: Vec<f64> = lent.iter().map(|lent| history.factor(&lent.host.host)).collect();
    // And they start later by its learned extra time, for as many of them
    // as a share uses: booting, installing, sending the results back and
    // cleaning up, which this Mac's don't do. The split uses as many as end
    // the run soonest, maybe none.
    let offers: Vec<LentOffer> = lent
        .iter()
        .zip(&factors)
        .map(|(lent, &speed)| LentOffer { slots: lent.slots, speed, extra: (0..=lent.slots).map(|n| if n == 0 { 0.0 } else { history.extra(&lent.host.host, n) }).collect() })
        .collect();
    // A paused Mac with a Mac lent chooses as if it had no simulator of its own.
    let paused_with_lent = here_paused && !lent.is_empty();
    let counts = choose_lent(&timed, if paused_with_lent { 0 } else { opts.devices.len() }, &offers);
    let extras: Vec<f64> = offers.iter().zip(&counts).map(|(offer, &count)| offer.extra[count as usize]).collect();
    for (lent, _) in lent.iter().zip(&counts).filter(|(_, &count)| count == 0) {
        note(opts, &format!("{label}: {} not used: the run ends sooner here", lent.host.host))?;
    }
    // This Mac's devices come first, so ties go to them, then the lent Macs' slots in use.
    let places: Vec<Place> = std::iter::repeat_n(Place::Here, opts.devices.len()).chain(counts.iter().enumerate().flat_map(|(h, &count)| (1..=count).map(move |slot| Place::Lent(h, slot)))).collect();
    let speeds: Vec<f64> = places
        .iter()
        .map(|place| match place {
            Place::Here => 1.0,
            Place::Lent(h, _) => factors[*h],
        })
        .collect();
    let starts: Vec<f64> = places
        .iter()
        .map(|place| match place {
            Place::Here => 0.0,
            Place::Lent(h, _) => extras[*h],
        })
        .collect();
    // A paused Mac with a Mac lent splits over the lent simulators only. The
    // lists keep one entry per place, this Mac's first and empty, since
    // everything below reads them by place.
    let lists = if paused_with_lent && counts.iter().any(|&count| count > 0) {
        let here = opts.devices.len();
        let mut lists = vec![Vec::new(); here];
        lists.extend(split_weighted(&timed, &speeds[here..], &starts[here..]));
        lists
    } else {
        split_weighted(&timed, &speeds, &starts)
    };
    let used: Vec<usize> = (0..lists.len()).filter(|&i| !lists[i].is_empty()).collect();
    let planned_for = |flows: &[String], speed: f64| flows.iter().map(|flow| history.expected_here(flow)).sum::<f64>() * speed;
    // Only the simulators given flows: one left empty would count its start.
    let longest = used.iter().map(|&i| starts[i] + planned_for(&lists[i], speeds[i])).fold(0.0, f64::max);
    let lent_by: Vec<String> = lent
        .iter()
        .enumerate()
        .filter_map(|(h, lent)| {
            let given = used.iter().filter(|&&i| matches!(places[i], Place::Lent(of, _) if of == h)).count();
            // A factor that rounds to 1.0 isn't worth naming.
            let at = Some(format!("{:.1}", factors[h])).filter(|f| f != "1.0").map(|f| format!(" at {f} times the time")).unwrap_or_default();
            // Nor is an extra time that rounds to 0 s.
            let plus = Some(extras[h].round()).filter(|&extra| extra >= 1.0).map(|extra| format!(", plus {extra} s")).unwrap_or_default();
            (given > 0).then(|| format!("{given} lent by {}{at}{plus}", lent.host.host))
        })
        .collect();
    let here = used.iter().filter(|&&i| matches!(places[i], Place::Here)).count();
    let bracket = if lent_by.is_empty() { String::new() } else { format!(" ({here} here, {})", lent_by.join(", ")) };
    note(opts, &format!("{label}: {}, about {} s each on {}{bracket}", plural(flows.len(), "flow"), longest.round() as u64, plural(used.len(), "simulator")))?;
    if let (Some(repo), Some(issue), Some(step)) = (&opts.repo, opts.issue, &opts.step) {
        let detail = std::iter::once(format!("running every flow on {}", plural(used.len(), "simulator"))).chain(lent_by.iter().cloned()).collect::<Vec<_>>().join(", ");
        state::Store::open(&home)?.set_stage(repo, issue, step, "running", Some(&detail))?;
    }
    // A lent Mac the split gave no flows is let go now, not when this run
    // ends, so another run may borrow it while this one runs here.
    for (h, idle) in lent.iter_mut().enumerate() {
        if !used.iter().any(|&i| matches!(places[i], Place::Lent(of, _) if of == h)) {
            idle.let_go();
        }
    }

    // An earlier run's shard reports must not be read as this run's.
    let shard_dir = opts.report.parent().unwrap_or(Path::new(".")).join("shards");
    let _ = std::fs::remove_dir_all(&shard_dir);
    std::fs::create_dir_all(&shard_dir).with_context(|| format!("creating {}", shard_dir.display()))?;

    // A lent Mac given no flows is sent nothing.
    let shares: Vec<Share> = lent
        .iter()
        .enumerate()
        .filter_map(|(h, lent)| {
            let slots: Vec<SlotFlows> = used
                .iter()
                .filter_map(|&i| match places[i] {
                    Place::Lent(of, slot) if of == h => Some(SlotFlows { slot, flows: lists[i].clone() }),
                    _ => None,
                })
                .collect();
            if slots.is_empty() {
                return None;
            }
            let planned = extras[h] + slots.iter().map(|slot| planned_for(&slot.flows, factors[h])).fold(0.0, f64::max);
            let flows: Vec<String> = slots.iter().flat_map(|slot| slot.flows.iter().cloned()).collect();
            let versions = &lent.ours;
            let manifest = Manifest { protocol: remote::PROTOCOL, xcode: versions.xcode.clone(), runtime: versions.runtime.clone(), maestro: versions.maestro.clone(), app: opts.app.display().to_string(), slots };
            Some(Share { lent, manifest, dirs: flow_dirs(&flows), flows, results: opts.debug_output.join(format!("{}-share", lent.host.host)), deadline: share_deadline(planned) })
        })
        .collect();

    // The shares start first, then this Mac's Maestros.
    let (mut shards, sent, here_took) = thread::scope(|scope| {
        let sending: Vec<_> = shares
            .iter()
            .map(|share| {
                scope.spawn(|| {
                    let started = Instant::now();
                    let (result, clock) = remote::send_share(&home, &share.lent.host, &share.manifest, &opts.app, &share.dirs, &share.results, share.deadline);
                    (result, clock, started.elapsed())
                })
            })
            .collect();
        let started = Instant::now();
        let here = run_here(opts, &lists[..opts.devices.len()], &shard_dir, Pass::First);
        let here_took = started.elapsed();
        let sent: Vec<_> = sending.into_iter().map(|share| share.join().unwrap_or_else(|_| (Err("its thread panicked".to_string()), ShareClock::default(), Duration::ZERO))).collect();
        here.map(|here| (here, sent, here_took))
    })?;
    // This Mac's own reports, before any lent Mac's join them, for the extra time.
    let here_reports: Vec<Option<String>> = shards.iter().map(|shard| shard.report.clone()).collect();

    // What a lent Mac lost runs here once this Mac's own Maestros are done:
    // a whole share, a simulator that left no report, each flow a report
    // left out, and each flow Maestro couldn't drive its simulator for. A
    // lent Mac's problem never fails the run.
    let mut rerun: Vec<String> = Vec::new();
    for (share, (result, clock, took)) in shares.iter().zip(sent) {
        let host = &share.lent.host.host;
        // Where the share's time went, kept in the engine's log.
        note(opts, &remote::timing_line(label, host, took.as_secs_f64(), &clock, result.as_ref().ok(), Some(here_took.as_secs_f64())))?;
        let status = match result {
            Ok(status) => status,
            Err(why) => {
                note(opts, &format!("{label}: {host}'s share was lost after {} s ({why}), so {}", took.as_secs_f64().round() as u64, theirs_run_here(share.flows.len())))?;
                rerun.extend(share.flows.iter().cloned());
                continue;
            }
        };
        let mut failed_for_real = false;
        // The share came back whole when nothing of it runs here again.
        let rerun_before = rerun.len();
        let mut lent_reports: Vec<String> = Vec::new();
        for slot in &share.manifest.slots {
            let n = slot.slot;
            let from = share.results.join(format!("slot-{n}"));
            let Ok(report) = std::fs::read_to_string(from.join("report.xml")) else {
                note(opts, &format!("{label}: {host}'s simulator {n} left no result, so {}", theirs_run_here(slot.flows.len())))?;
                rerun.extend(slot.flows.iter().cloned());
                continue;
            };
            // Next to this Mac's own, where the developer looks.
            std::fs::write(shard_dir.join(format!("{host}-{n}.xml")), &report).with_context(|| format!("writing {host}'s report for simulator {n}"))?;
            let debug = opts.debug_output.join(format!("{host}-{n}"));
            let _ = std::fs::remove_dir_all(&debug);
            // Left in the share's folder when it can't be moved.
            let debug = if std::fs::rename(from.join("debug"), &debug).is_ok() { debug } else { from.join("debug") };
            let found = cases(&report);
            for case in found.iter().filter(|case| !case.passed) {
                match driver_lost(case, &flows, &cwd) {
                    Some(flow) => {
                        note(opts, &format!("{label}: {flow} failed on {host} because Maestro couldn't drive its simulator, so it runs here"))?;
                        rerun.push(flow);
                    }
                    None => failed_for_real = true,
                }
            }
            // A flow its report has no case for is lost as a slot with no report is.
            let left_out: Vec<String> = slot.flows.iter().filter(|flow| !found.iter().any(|case| file_of(case, &flows, &cwd).as_deref() == Some(flow.as_str()))).cloned().collect();
            if !left_out.is_empty() {
                let they = if left_out.len() == 1 { "it runs" } else { "they run" };
                note(opts, &format!("{label}: {host}'s simulator {n} left no result for {}, so {they} here", plural(left_out.len(), "flow")))?;
                rerun.extend(left_out);
            }
            let exit = status.slots.iter().find(|done| done.slot == n).map_or("unknown".to_string(), |done| done.exit.clone());
            lent_reports.push(report.clone());
            shards.push(Shard { name: format!("{host}'s simulator {n}"), host: host.clone(), place: format!("{host}-{n}"), debug, flows: slot.flows.clone(), report: Some(report), exit });
        }
        if let Some(line) = busy_note(label, host, &status, failed_for_real) {
            note(opts, &line)?;
        }
        if rerun.len() == rerun_before {
            let theirs: Vec<Option<&str>> = lent_reports.iter().map(|report| Some(report.as_str())).collect();
            let ours: Vec<Option<&str>> = here_reports.iter().map(Option::as_deref).collect();
            if let Some(extra) = run_extra(took.as_secs_f64(), &theirs, here_took.as_secs_f64(), &ours) {
                history.record_extra(host, share.manifest.slots.len() as u32, extra);
            }
        }
    }
    // The lent Macs are done with: let them go before the rerun, so the
    // Schedule screen and another full run see them free while it runs.
    drop(shares);
    drop(lent);
    let reruns = if rerun.is_empty() {
        Vec::new()
    } else {
        let timed: Vec<(String, f64)> = rerun.iter().map(|flow| (flow.clone(), history.expected_here(flow))).collect();
        run_here(opts, &split(&timed, opts.devices.len()), &shard_dir, Pass::Lost)?
    };

    let mut kept: Vec<(Option<String>, Case)> = Vec::new();
    keep_latest(shards.iter().chain(&reruns), &flows, &cwd, &mut history, &mut kept);
    // A flow that failed, here or on a lent Mac, runs once more before its
    // failure counts. That is here, on the simulators this run holds: the
    // lent Macs are let go by now. Passing then, it was flaky.
    let failed = failed_flows(&flows, &kept);
    let again = if failed.is_empty() {
        Vec::new()
    } else {
        let they = if failed.len() == 1 { "it runs" } else { "they run" };
        note(opts, &format!("{label}: {} failed, so {they} once more here: {}", plural(failed.len(), "flow"), failed.join(", ")))?;
        let timed: Vec<(String, f64)> = failed.iter().map(|flow| (flow.clone(), history.expected_here(flow))).collect();
        run_here(opts, &split(&timed, opts.devices.len()), &shard_dir, Pass::Again)?
    };
    keep_latest(&again, &flows, &cwd, &mut history, &mut kept);
    for line in again_lines(label, &failed, &kept, &again, &flows, &cwd) {
        note(opts, &line)?;
    }
    let (passed, missing) = verdict(&flows, &kept);
    std::fs::write(&opts.report, merge(kept.iter().map(|(_, case)| case))).with_context(|| format!("writing {}", opts.report.display()))?;

    if let Some(repo) = &opts.repo {
        // A history that can't be saved only makes the next split less even.
        if let Err(e) = history.save(&home, repo) {
            eprintln!("the flow times were not saved: {e:#}");
        }
    }
    // Flows that never ran fail the run but are no failure of the code, so
    // they're named last, where the developer and the engine's log see them.
    // A flow sent to the rerun is named by the rerun, if at all.
    let first = shards.iter().map(|shard| (shard, rerun.as_slice()));
    for (shard, gone_again) in first.chain(reruns.iter().map(|shard| (shard, &[] as &[String]))) {
        let none: Vec<&str> = shard.flows.iter().filter(|flow| missing.contains(flow) && !gone_again.contains(flow)).map(String::as_str).collect();
        if !none.is_empty() {
            note(opts, &format!("{label}: {} left no result (maestro exit {}), so {} didn't run: {}", shard.name, shard.exit, plural(none.len(), "flow"), none.join(", ")))?;
        }
    }
    // Last, so the summary log ends with where to look. Keeping it never
    // fails the run.
    if let Some(base) = &opts.keep_failed {
        let all: Vec<&Shard> = shards.iter().chain(&reruns).chain(&again).collect();
        match failed_flows::keep(base, label, &wanted_output(&all, &flows, &cwd), failed_flows::MOST) {
            Ok(Some(line)) => note(opts, &line)?,
            Ok(None) => {}
            Err(e) => note(opts, &format!("{label}: could not keep Maestro's output of the failed flows: {e:#}"))?,
        }
    }
    Ok(passed)
}

/// The name Maestro gives a flow: its `name:`, or else its file name
/// without the extension.
fn maestro_name(flow: &str, cwd: &Path) -> String {
    std::fs::read_to_string(cwd.join(flow)).ok().and_then(|text| flows::flow_name(&text)).unwrap_or_else(|| flow_label(flow).to_string())
}

/// What Maestro left that is worth keeping, by shard: the flows its report
/// says failed, a lent Mac's lost driver too, and the flows it left no
/// result for, as when its simulator died. A shard whose flows all passed
/// has nothing worth keeping.
fn wanted_output(shards: &[&Shard], flows: &[String], cwd: &Path) -> Vec<Wanted> {
    let mut wanted = Vec::new();
    for shard in shards {
        let found = shard.report.as_deref().map(cases).unwrap_or_default();
        let mut names: Vec<String> = found.iter().filter(|case| !case.passed).map(|case| case.name.clone()).collect();
        for flow in &shard.flows {
            if !found.iter().any(|case| file_of(case, flows, cwd).as_deref() == Some(flow.as_str())) {
                names.push(maestro_name(flow, cwd));
            }
        }
        if names.is_empty() {
            continue;
        }
        for (below, stamp) in failed_flows::stamps(&shard.debug, None) {
            let place = if below.is_empty() { shard.place.clone() } else { format!("{}/{below}", shard.place) };
            wanted.push(Wanted { place, stamp, flows: names.clone() });
        }
    }
    wanted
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
    fn history_keeps_where_each_flow_ran_and_loads_older_files() {
        let home = scratch("outcomes");
        let file = home.join("flow-times/o__r.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        // A file from before lending has no outcomes.
        std::fs::write(&file, r#"{"flows":{".maestro/a.yaml":[12.5]}}"#).unwrap();
        let mut history = History::load(&home, "o/r");
        assert_eq!(history.flows[".maestro/a.yaml"], vec![12.5]);
        assert!(history.outcomes.is_empty());
        for (host, passed) in [("here", true), ("m", false), ("here", true), ("m", true), ("here", false), ("m", true)] {
            history.record_outcome(".maestro/a.yaml", host, passed, None);
        }
        let kept: Vec<(&str, bool)> = history.outcomes[".maestro/a.yaml"].iter().map(|o| (o.host.as_str(), o.passed)).collect();
        // Three on each Mac, so each keeps all of its own.
        assert_eq!(kept, [("here", true), ("m", false), ("here", true), ("m", true), ("here", false), ("m", true)]);
        history.save(&home, "o/r").unwrap();
        assert_eq!(History::load(&home, "o/r").outcomes, history.outcomes);
    }

    #[test]
    fn a_busy_lent_mac_is_named_only_next_to_a_real_failure() {
        let status = |busy_seconds| Status { slots: vec![], busy_seconds, min_idle: 20, ..Status::default() };
        assert_eq!(busy_note("full", "m", &status(70), true).as_deref(), Some("full: m was busy during its share (CPU 20% idle)"));
        // A minute is not more than a minute.
        assert_eq!(busy_note("full", "m", &status(60), true), None);
        // Busy, but every flow there passed or was the Mac's own failure.
        assert_eq!(busy_note("full", "m", &status(70), false), None);
        assert_eq!(busy_note("full", "m", &status(0), true), None);
    }

    #[test]
    fn only_an_iphone_run_borrows_a_lent_mac() {
        // A run for no simulator in particular is an iPhone run, as before devices.
        assert!(may_lend(None) && may_lend(Some("iphone")));
        assert!(!may_lend(Some("ipad")));
    }

    #[test]
    fn a_share_carries_the_folders_its_flows_are_in() {
        let flows = |list: &[&str]| list.iter().map(|f| f.to_string()).collect::<Vec<_>>();
        let dirs = |list: &[&str]| flow_dirs(&flows(list)).into_iter().map(|d| d.display().to_string()).collect::<Vec<_>>();
        assert_eq!(dirs(&[".maestro/b.yaml", ".maestro/a.yaml"]), [".maestro"]);
        // A folder inside another goes with it. A flow at the top goes alone.
        assert_eq!(dirs(&[".maestro/sub/c.yaml", ".maestro/a.yaml", "other/d.yaml", "top.yaml"]), [".maestro", "other", "top.yaml"]);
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

    fn both(history: &mut History, flows: std::ops::RangeInclusive<u32>, here: f64, mac: f64) {
        for i in flows {
            let flow = format!("x{i}");
            history.record_outcome(&flow, "here", true, Some(here));
            history.record_outcome(&flow, "m", true, Some(mac));
        }
    }

    #[test]
    fn a_mac_that_takes_half_as_long_again_has_factor_1_5() {
        let mut history = History::default();
        both(&mut history, 1..=5, 10.0, 15.0);
        assert_eq!(history.factor("m"), 1.5);
    }

    #[test]
    fn too_few_flows_or_one_side_only_gives_1() {
        let mut history = History::default();
        both(&mut history, 1..=4, 10.0, 15.0);
        assert_eq!(history.factor("m"), 1.0);
        let mut one_side = History::default();
        for i in 1..=5 {
            one_side.record_outcome(&format!("x{i}"), "m", true, Some(15.0));
        }
        assert_eq!(one_side.factor("m"), 1.0);
    }

    #[test]
    fn failures_dont_count_and_the_factor_is_clamped() {
        let mut history = History::default();
        both(&mut history, 1..=5, 10.0, 50.0);
        for i in 1..=5 {
            history.record_outcome(&format!("x{i}"), "m", false, Some(1.0));
        }
        assert_eq!(history.factor("m"), 3.0);
    }

    #[test]
    fn each_mac_keeps_its_own_last_five() {
        let mut history = History::default();
        for i in 1..=5 {
            history.record_outcome("a", "here", true, Some(i as f64));
        }
        history.record_outcome("a", "m", true, Some(9.0));
        assert_eq!(history.outcomes["a"].len(), 6);
        history.record_outcome("a", "here", true, Some(6.0));
        let here: Vec<f64> = history.outcomes["a"].iter().filter(|o| o.host == "here").filter_map(|o| o.seconds).collect();
        assert_eq!(here, [2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(history.outcomes["a"].iter().filter(|o| o.host == "m").count(), 1);
    }

    #[test]
    fn an_older_mixed_history_trims_per_mac() {
        let history_json = r#"{"flows":{"a":[1.0]},"outcomes":{"a":[{"host":"m","passed":true,"seconds":2.0},{"host":"here","passed":true,"seconds":1.0},{"host":"m","passed":true,"seconds":2.0},{"host":"here","passed":true,"seconds":1.0},{"host":"here","passed":true,"seconds":1.0}]}}"#;
        let mut history: History = serde_json::from_str(history_json).unwrap();
        history.record_outcome("a", "here", true, Some(1.0));
        assert_eq!(history.outcomes["a"].len(), 6);
    }

    #[test]
    fn a_flow_known_only_on_a_lent_mac_is_planned_at_its_time_over_the_factor() {
        let mut history = History::default();
        both(&mut history, 1..=5, 10.0, 11.0);
        history.record_outcome("solo", "m", true, Some(22.0));
        assert!((history.expected_here("solo") - 20.0).abs() < 1e-9, "{}", history.expected_here("solo"));
        // With no passed time anywhere, it is the expected time over every Mac, as before.
        history.record("never", 40.0);
        history.record_outcome("never", "m", false, Some(1.0));
        assert_eq!(history.expected_here("never"), 40.0);
    }

    /// A JUnit report whose cases took these seconds.
    fn report_of(times: &[f64]) -> String {
        let cases: String = times.iter().enumerate().map(|(i, t)| format!(r#"<testcase id="f{i}" name="f{i}" file=".maestro/f{i}.yaml" time="{t}" status="SUCCESS"/>"#)).collect();
        format!("<testsuites><testsuite>{cases}</testsuite></testsuites>")
    }

    #[test]
    fn each_count_learns_its_own_extra_time() {
        let mut history = History::default();
        assert_eq!(history.extra("m", 2), 0.0);
        for seconds in [54.0, 48.5, 50.0] {
            history.record_extra("m", 2, seconds);
        }
        assert_eq!(history.extra("m", 2), 50.0);
        for seconds in [90.9, 93.5] {
            history.record_extra("m", 3, seconds);
        }
        // Count 3 has only two, so it borrows the median of all five.
        assert_eq!(history.extra("m", 3), 54.0);
        history.record_extra("m", 3, 92.0);
        assert_eq!(history.extra("m", 3), 92.0);
        assert_eq!(history.extra("m", 2), 50.0);
    }

    #[test]
    fn each_count_keeps_its_last_five_and_stays_between_0_and_180() {
        let mut history = History::default();
        for seconds in [400.0, 400.0, 400.0, 10.0, 20.0, 30.0] {
            history.record_extra("m", 2, seconds);
        }
        history.record_extra("m", 3, 500.0);
        let twos: Vec<f64> = history.extra_counted["m"].iter().filter(|e| e.slots == 2).map(|e| e.seconds).collect();
        assert_eq!(twos, [400.0, 400.0, 10.0, 20.0, 30.0]);
        assert_eq!(history.extra("m", 2), 30.0);
        let mut quick = History::default();
        for _ in 0..3 {
            quick.record_extra("m", 1, -20.0);
        }
        assert_eq!(quick.extra("m", 1), 0.0);
        let mut slow = History::default();
        for _ in 0..3 {
            slow.record_extra("m", 1, 400.0);
        }
        assert_eq!(slow.extra("m", 1), 180.0);
    }

    #[test]
    fn the_previous_engine_still_reads_a_file_this_one_wrote() {
        // The History of the engine before counts, which an engine rolled back to would load.
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct Previous {
            flows: BTreeMap<String, Vec<f64>>,
            #[serde(default)]
            outcomes: BTreeMap<String, Vec<Outcome>>,
            #[serde(default)]
            extra: BTreeMap<String, Vec<f64>>,
        }
        let mut history: History = serde_json::from_str(r#"{"flows":{"a":[10.0]},"extra":{"m":[54.0]}}"#).unwrap();
        history.record_extra("m", 2, 50.0);
        let text = serde_json::to_string(&history).unwrap();
        let previous: Previous = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
        assert_eq!(previous.flows["a"], vec![10.0]);
        assert_eq!(previous.extra["m"], vec![54.0]);
    }

    #[test]
    fn an_older_history_counts_for_every_count() {
        let history: History = serde_json::from_str(r#"{"flows":{},"extra":{"m":[54.0,48.5,90.9]}}"#).unwrap();
        assert_eq!(history.extra("m", 2), 54.0);
        assert_eq!(history.extra("m", 3), 54.0);
        let mut history = history;
        history.record_extra("m", 2, 50.0);
        // The old ones stay as they were, and the new one is counted beside them.
        assert_eq!(history.extra["m"], vec![54.0, 48.5, 90.9]);
        assert_eq!(serde_json::to_string(&history.extra_counted["m"]).unwrap(), r#"[{"seconds":50.0,"slots":2}]"#);
    }

    #[test]
    fn a_runs_extra_time_is_the_shares_overhead_less_the_studios() {
        let (l1, l2, h1, h2) = (report_of(&[200.0, 240.0]), report_of(&[430.0]), report_of(&[450.0]), report_of(&[300.0, 145.0]));
        let extra = run_extra(520.0, &[Some(l1.as_str()), Some(l2.as_str())], 465.0, &[Some(h1.as_str()), Some(h2.as_str())]);
        // (520 − 440) − (465 − 450)
        assert_eq!(extra, Some(65.0));
    }

    #[test]
    fn a_run_with_a_missing_report_or_time_has_no_extra_time() {
        let whole = report_of(&[100.0]);
        let untimed = r#"<testsuites><testsuite><testcase id="a" name="a" file=".maestro/a.yaml" status="SUCCESS"/></testsuite></testsuites>"#;
        assert_eq!(run_extra(200.0, &[None], 150.0, &[Some(whole.as_str())]), None);
        assert_eq!(run_extra(200.0, &[Some(whole.as_str())], 150.0, &[None]), None);
        assert_eq!(run_extra(200.0, &[Some(untimed)], 150.0, &[Some(whole.as_str())]), None);
        assert_eq!(run_extra(200.0, &[], 150.0, &[Some(whole.as_str())]), None);
        assert_eq!(run_extra(200.0, &[Some(whole.as_str())], 150.0, &[]), None);
    }

    #[test]
    fn an_older_history_still_loads() {
        let history: History = serde_json::from_str(r#"{"flows":{"a":[10.0]},"outcomes":{"a":[{"host":"m","passed":true}]}}"#).unwrap();
        assert_eq!(history.factor("m"), 1.0);
        assert_eq!(history.extra("m", 2), 0.0);
        assert_eq!(history.expected_here("a"), 10.0);
    }

    #[test]
    fn the_split_weights_each_simulator_by_its_speed() {
        let flows: Vec<(String, f64)> = [("a", 60.0), ("b", 50.0), ("c", 40.0), ("d", 30.0), ("e", 20.0)].iter().map(|(f, s)| (f.to_string(), *s)).collect();
        let names = |shards: Vec<Vec<String>>| shards.into_iter().map(|s| s.join(",")).collect::<Vec<_>>();
        assert_eq!(names(split_weighted(&flows, &[1.0, 1.5], &[])), vec!["a,c,e", "b,d"]);
        assert_eq!(names(split_weighted(&flows, &[1.0, 1.0], &[])), vec!["a,d,e", "b,c"]);
    }

    fn equal(count: usize, seconds: f64) -> Vec<(String, f64)> {
        (0..count).map(|i| (format!("f{i:02}"), seconds)).collect()
    }

    fn offer(slots: u32, extra: &[f64]) -> LentOffer {
        LentOffer { slots, speed: 1.0, extra: std::iter::once(0.0).chain(extra.iter().copied()).collect() }
    }

    #[test]
    fn a_small_run_uses_no_lent_simulator() {
        // Four 30 s flows: two here end at 60 s, and any lent simulator starting at 50 s gets nothing.
        assert_eq!(choose_lent(&equal(4, 30.0), 2, &[offer(3, &[50.0, 50.0, 90.0])]), vec![0]);
    }

    #[test]
    fn a_middle_run_uses_two() {
        // Twelve 30 s flows: none ends at 180 s, one at 150 s, two at 120 s, three at 150 s.
        assert_eq!(choose_lent(&equal(12, 30.0), 2, &[offer(3, &[50.0, 50.0, 90.0])]), vec![2]);
    }

    #[test]
    fn a_big_run_uses_all_three() {
        assert_eq!(choose_lent(&equal(50, 44.0), 2, &[offer(3, &[50.0, 50.0, 90.0])]), vec![3]);
    }

    #[test]
    fn a_tie_uses_fewer_lent_simulators() {
        // 20, 10 and 10 s on two simulators here end at 20 s, the same as with one lent simulator that starts at once.
        let flows = vec![("a".to_string(), 20.0), ("b".to_string(), 10.0), ("c".to_string(), 10.0)];
        assert_eq!(choose_lent(&flows, 2, &[offer(1, &[0.0])]), vec![0]);
    }

    #[test]
    fn with_nothing_here_a_lent_mac_is_always_used() {
        // A paused Mac offers no simulator of its own. Four 30 s flows: one lent ends at 170 s, two at 110 s, three at 150 s.
        assert_eq!(choose_lent(&equal(4, 30.0), 0, &[offer(3, &[50.0, 50.0, 90.0])]), vec![2]);
        assert_eq!(choose_lent(&equal(1, 30.0), 0, &[offer(3, &[50.0, 50.0, 90.0])]), vec![1]);
    }

    #[test]
    fn each_lent_mac_gets_its_own_count() {
        // The first Mac is quick to start and the second slow, so only the first is worth it.
        assert_eq!(choose_lent(&equal(12, 30.0), 2, &[offer(2, &[50.0, 50.0]), offer(2, &[400.0, 400.0])]), vec![2, 0]);
    }

    #[test]
    fn a_simulator_that_starts_later_gets_fewer_flows() {
        let flows: Vec<(String, f64)> = [("a", 60.0), ("b", 50.0), ("c", 40.0), ("d", 30.0), ("e", 20.0)].iter().map(|(f, s)| (f.to_string(), *s)).collect();
        let names = |shards: Vec<Vec<String>>| shards.into_iter().map(|s| s.join(",")).collect::<Vec<_>>();
        assert_eq!(names(split_weighted(&flows, &[1.0, 1.0], &[0.0, 100.0])), vec!["a,b,d,e", "c"]);
        assert_eq!(names(split_weighted(&flows, &[1.0, 1.0], &[0.0, 0.0])), vec!["a,d,e", "b,c"]);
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
        let merged = merge(&cases(one).into_iter().chain(cases(two)).collect::<Vec<_>>());
        assert_eq!(merged.matches("<testcase ").count(), 2, "{merged}");
        assert_eq!(merged.matches("status=\"SUCCESS\"").count(), 2, "{merged}");
        assert!(merged.starts_with("<?xml") && merged.contains("<testsuites>") && merged.trim_end().ends_with("</testsuites>"), "{merged}");
        assert!(crate::engine::flows::failed_in_report(&merged).is_empty());
    }

    const DROP: &str = ".maestro/after-drop.yaml";
    const LAUNCH: &str = ".maestro/launch.yaml";

    /// What one of this Mac's Maestros left: a report with these flows and
    /// whether each passed, or none.
    fn shard_of(results: Option<&[(&str, bool)]>) -> Shard {
        let report = results.map(|results| {
            let body: String = results
                .iter()
                .map(|(flow, passed)| format!("<testcase name=\"{}\" file=\"{flow}\" time=\"1.0\" status=\"{}\"/>", flow_label(flow), if *passed { "SUCCESS" } else { "ERROR" }))
                .collect();
            format!("<testsuites><testsuite name=\"Test Suite\">{body}</testsuite></testsuites>")
        });
        Shard { name: "simulator 1".into(), host: HERE.into(), place: "sim-1".into(), debug: PathBuf::new(), flows: Vec::new(), report, exit: "1".into() }
    }

    /// The first pass, where after-drop failed and launch passed, then the
    /// second try of what failed. Gives the lines said of the second try,
    /// whether the run passed, its merged report, and after-drop's outcomes.
    fn first_then_again(again: Option<&[(&str, bool)]>) -> (Vec<String>, bool, String, Vec<bool>) {
        let flows = vec![DROP.to_string(), LAUNCH.to_string()];
        let cwd = scratch("again");
        let mut history = History::default();
        let mut kept = Vec::new();
        keep_latest(&[shard_of(Some(&[(LAUNCH, true), (DROP, false)]))], &flows, &cwd, &mut history, &mut kept);
        let failed = failed_flows(&flows, &kept);
        assert_eq!(failed, [DROP]);
        let again = [shard_of(again)];
        keep_latest(&again, &flows, &cwd, &mut history, &mut kept);
        let lines = again_lines("full", &failed, &kept, &again, &flows, &cwd);
        let (passed, missing) = verdict(&flows, &kept);
        assert!(missing.is_empty(), "{missing:?}");
        let outcomes = history.outcomes[DROP].iter().map(|outcome| outcome.passed).collect();
        (lines, passed, merge(kept.iter().map(|(_, case)| case)), outcomes)
    }

    #[test]
    fn a_flow_that_passes_on_its_rerun_is_flaky_and_the_run_passes() {
        let (lines, passed, report, outcomes) = first_then_again(Some(&[(DROP, true)]));
        assert_eq!(lines, ["full: after-drop failed, then passed on a rerun (flaky)"]);
        assert!(lines[0].ends_with(FLAKY));
        assert!(passed);
        // The report holds the pass, so no flow is carried. The history keeps both.
        assert!(crate::engine::flows::failed_in_report(&report).is_empty(), "{report}");
        assert_eq!(report.matches("<testcase ").count(), 2, "{report}");
        assert_eq!(outcomes, [false, true]);
    }

    #[test]
    fn a_flow_that_fails_its_rerun_still_fails_the_run() {
        let (lines, passed, report, outcomes) = first_then_again(Some(&[(DROP, false)]));
        assert_eq!(lines, ["full: after-drop failed again on a rerun"]);
        assert!(!passed);
        assert_eq!(crate::engine::flows::failed_in_report(&report), ["after-drop"], "{report}");
        assert_eq!(outcomes, [false, false]);
        // A rerun that leaves no report leaves the first failure standing.
        let (lines, passed, report, _) = first_then_again(None);
        assert_eq!(lines, ["full: after-drop failed, and its rerun left no result, so the failure stands"]);
        assert!(!passed);
        assert_eq!(crate::engine::flows::failed_in_report(&report), ["after-drop"], "{report}");
    }
}
