# A Lent Mac's Extra Time Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The split plans a lent Mac's learned extra time, each Mac keeps its own last 5 outcomes per flow, and the timing line shows the results' size and arrival, the lent Mac's lowest CPU idle, and how the share ended against the Studio's own simulators.

**Architecture:**
- In `src/engine/shards.rs`, `History` keeps outcomes per Mac, learns each lent Mac's extra time, and `split_weighted` gives each simulator a start as well as a speed. `run_flows` uses the extra time in the split, the plan line and the deadline, times the Studio's own simulators, and records the extra time after a whole share.
- In `src/engine/remote.rs`, `exchange` copies the results from `ssh` into `tar` itself, counting them, and `timing_line` prints the new parts.
- Nothing changes on the lent Mac: `serve`, `Status`, `SlotStatus` and the protocol stay as they are.

**Tech Stack:** Rust. Unit tests in `shards.rs` and `remote.rs`, runner tests in `tests/flows_run.rs` with the stub Mac.

**Spec:** `docs/superpowers/specs/2026-12-03-share-extra-time-design.md`

## Global Constraints

- **Only the Studio's engine changes.** No field of `Status` or `SlotStatus` changes, and `remote::PROTOCOL` stays 1.
- **Outcomes:** the last 5 per flow **per host** (`KEPT`). The flows' own `times` list keeps its last 5 over every host, as now.
- **A run's extra time for a lent Mac:** `(share took − longest lent sum) − (here took − longest here sum)`, where a sum is one simulator's case seconds in its report. Recorded only for a whole share (defined in Task 4), and only when every Studio simulator left a report and every case has seconds. Raw values are stored, negative ones included.
- **A Mac's extra time:** 0.0 until 3 are recorded (`EXTRA_SHARES = 3`), then the median of the last 5, clamped to 0.0 to 180.0 (`EXTRA_MAX = 180.0`).
- **The split:** longest flow first, each to the simulator where `planned + time × speed` is smallest, ties to the lowest index, with `planned` starting at the simulator's start. Starts are 0.0 here and the Mac's extra time on each of its slots. All-zero starts split exactly as now.
- **The plan line:** a lent Mac's part reads `<n> lent by <host>[ at <f> times the time][, plus <e> s]`. The factor part shows as now. The extra part shows when the extra time rounds to 1 s or more, as a whole number. Example: `(2 here, 1 lent by m, plus 30 s)`. `about N s each` is the largest of `start + planned flow time` over the simulators that have flows.
- **The share's deadline:** `2 × planned + 120 s`, with `planned` = the Mac's extra time + its longest slot's planned flow time.
- **The timing line:** `<step>: <host>'s share took <total> s: payload <a> s, boot and install <b> s, flows <c> s, results back <d> s (<size> over <g> s), cleanup <e> s, lowest CPU idle <i>%, ended <h> s after this Mac's own`, each part only when it can be computed:
  - `(<size> over <g> s)` needs results back, a first byte and `results_unpacked`. `<g>` = `results_unpacked − results_first_byte`.
  - `<size>`: under 1,000,000 bytes, whole kilobytes of 1000 bytes (`10 KB`). From 1,000,000 bytes, megabytes of 1,000,000 bytes to one decimal (`2.1 MB`).
  - `lowest CPU idle <i>%` needs a status, and is its `min_idle`.
  - `ended <h> s after this Mac's own`, or `before` when the share took less than the Studio's own simulators, needs the Studio's time. `<h>` is the rounded difference.
- **Writing:** no em or en dashes and no semicolon splices, in code comments too. Commit subjects 72 characters or fewer, in Conventional Commits form, with no Co-Authored-By trailer.

## Review Focus

- **An extra time large enough to leave the lent Mac no flows:** no share is sent, nothing new is learned, and the plan line has no lent part and counts only the simulators with flows. Pinned in Task 4 by `a_large_extra_time_sends_no_share`.
- **A share that came back with a flow left out or a driver failure:** its flow time is short of what the Mac spent, so it must not record an extra time. Pinned in Task 4 in `a_lent_slot_missing_a_flow_reruns_it_here`.
- **A history from before this change, with up to 5 outcomes mixed over both Macs:** it loads, and the next outcome trims per Mac. Pinned in Task 1 by `an_older_mixed_history_trims_per_mac`.
- **A Mac that is faster to start than the Studio:** a negative raw extra time is stored, and counts as 0. Pinned in Task 2 in `a_macs_extra_time_needs_three_shares_and_stays_between_0_and_180`.
- **A share lost before or during its results:** the copy thread ends with `ssh`, and the run doesn't wait on it. Pinned by the existing `a_dropped_share_reruns_here` and `a_share_past_its_deadline_reruns_here`, which must still pass in Task 5.

---

### Task 1: Each Mac keeps its own outcomes

**Files:**
- Modify: `src/engine/shards.rs` (`record_outcome`, `expected_here`, their tests)
- Modify: `README.md:685`

**Interfaces:**
- Consumes: nothing new.
- Produces: `History::record_outcome(&mut self, file: &str, host: &str, passed: bool, seconds: Option<f64>)`, same signature, now keeping the last `KEPT` outcomes of each host. `History::expected_here(&self, file: &str) -> f64`, same signature, with the new fallback.

- [ ] **Step 1: Write the failing tests** in `shards.rs`'s test module

Update `history_keeps_where_each_flow_ran_and_loads_older_files`: its six outcomes are three per host, so all six are kept now:

```rust
assert_eq!(kept, [("here", true), ("m", false), ("here", true), ("m", true), ("here", false), ("m", true)]);
```

Add:

```rust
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
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib engine::shards`
Expected: FAIL in the four tests above (six kept is five, the lent-only flow plans at 22).

- [ ] **Step 3: Implement**

- `record_outcome`: push, then while the outcomes of `host` number more than `KEPT`, remove the first of them. Other hosts' outcomes stay. Update its doc comment to say "keeping the last five of each Mac".
- `expected_here`: with no passed time here, take the latest outcome (from the end) whose host isn't `HERE` and that has passed times, and return the median of that host's passed times divided by `self.factor(host)`. With none, `self.expected(file)` as now. The factor is at least 0.5, so the division is safe. Update its doc comment.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test --lib engine::shards`
Expected: PASS, every test.

- [ ] **Step 5: README.** In the bullet at `README.md:685` ("A slower Mac gets fewer flows"), add after its second sentence: `Each Mac keeps the last five outcomes of each flow, so one Mac's runs don't push out the other's, and a flow known only from a lent Mac is planned on the Studio at its time there divided by that Mac's factor.`

- [ ] **Step 6: Commit**

```bash
git add src/engine/shards.rs README.md
git commit -m "feat(engine): keep each Mac's own last five outcomes per flow"
```

### Task 2: The extra time in the history

**Files:**
- Modify: `src/engine/shards.rs` (`History`, new constants, new `run_extra`, tests)

**Interfaces:**
- Consumes: `cases(xml: &str) -> Vec<Case>`, existing.
- Produces:
  - `History.extra: BTreeMap<String, Vec<f64>>`, `#[serde(default)]`, by host.
  - `History::record_extra(&mut self, host: &str, seconds: f64)`, keeping the last `KEPT`.
  - `History::extra(&self, host: &str) -> f64`.
  - `pub fn run_extra(share_took: f64, lent_reports: &[Option<&str>], here_took: f64, here_reports: &[Option<&str>]) -> Option<f64>`.
  - `const EXTRA_SHARES: usize = 3;` and `const EXTRA_MAX: f64 = 180.0;`

- [ ] **Step 1: Write the failing tests**

```rust
/// A JUnit report whose cases took these seconds.
fn report_of(times: &[f64]) -> String {
    let cases: String = times.iter().enumerate().map(|(i, t)| format!(r#"<testcase id="f{i}" name="f{i}" file=".maestro/f{i}.yaml" time="{t}" status="SUCCESS"/>"#)).collect();
    format!("<testsuites><testsuite>{cases}</testsuite></testsuites>")
}

#[test]
fn a_macs_extra_time_needs_three_shares_and_stays_between_0_and_180() {
    let mut history = History::default();
    assert_eq!(history.extra("m"), 0.0);
    history.record_extra("m", 70.0);
    history.record_extra("m", 90.0);
    assert_eq!(history.extra("m"), 0.0);
    history.record_extra("m", 200.0);
    assert_eq!(history.extra("m"), 90.0);
    for seconds in [80.0, 60.0, 75.0] {
        history.record_extra("m", seconds);
    }
    // The last five are 90, 200, 80, 60 and 75.
    assert_eq!(history.extra["m"], vec![90.0, 200.0, 80.0, 60.0, 75.0]);
    assert_eq!(history.extra("m"), 80.0);
    let mut slow = History::default();
    let mut quick = History::default();
    for _ in 0..3 {
        slow.record_extra("m", 400.0);
        quick.record_extra("m", -20.0);
    }
    assert_eq!(slow.extra("m"), 180.0);
    assert_eq!(quick.extra("m"), 0.0);
    assert_eq!(quick.extra["m"], vec![-20.0, -20.0, -20.0]);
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
```

In `an_older_history_still_loads`, add `assert_eq!(history.extra("m"), 0.0);`.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib engine::shards`
Expected: compile error, no `record_extra`, `extra` or `run_extra`.

- [ ] **Step 3: Implement** in `shards.rs`

- The `extra` field on `History`, with a doc comment: each lent Mac's last extra times, in seconds, by host.
- `record_extra` pushes and `keep_last`s.
- `extra(host)`: 0.0 with fewer than `EXTRA_SHARES` kept, else `median(..).clamp(0.0, EXTRA_MAX)`.
- `run_extra`: a private helper gives the longest sum of case seconds over a list of reports, `None` when the list is empty, a report is `None`, or any case has no seconds. Then `Some((share_took − lent) − (here_took − here))`.
- Doc comments say what each counts, in the spec's words.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test --lib engine::shards`
Expected: PASS, every test.

- [ ] **Step 5: Commit**

```bash
git add src/engine/shards.rs
git commit -m "feat(engine): learn a lent Mac's extra time per share"
```

### Task 3: The split with a start per simulator

**Files:**
- Modify: `src/engine/shards.rs` (`split_weighted`, `split`, the call in `run_flows`, tests)

**Interfaces:**
- Consumes: nothing new.
- Produces: `pub fn split_weighted(flows: &[(String, f64)], speeds: &[f64], starts: &[f64]) -> Vec<Vec<String>>`. A missing `starts` entry is 0.0. `split` passes `&[]`. Until Task 4, `run_flows` passes `&[]` too.

- [ ] **Step 1: Write the failing test.** Change the two calls in `the_split_weights_each_simulator_by_its_speed` to pass `&[]` as `starts`, and add:

```rust
#[test]
fn a_simulator_that_starts_later_gets_fewer_flows() {
    let flows: Vec<(String, f64)> = [("a", 60.0), ("b", 50.0), ("c", 40.0), ("d", 30.0), ("e", 20.0)].iter().map(|(f, s)| (f.to_string(), *s)).collect();
    let names = |shards: Vec<Vec<String>>| shards.into_iter().map(|s| s.join(",")).collect::<Vec<_>>();
    assert_eq!(names(split_weighted(&flows, &[1.0, 1.0], &[0.0, 100.0])), vec!["a,b,d,e", "c"]);
    assert_eq!(names(split_weighted(&flows, &[1.0, 1.0], &[0.0, 0.0])), vec!["a,d,e", "b,c"]);
}
```

- [ ] **Step 2: Run it to see it fail**

Run: `cargo test --lib engine::shards`
Expected: compile error, `split_weighted` takes 2 arguments.

- [ ] **Step 3: Implement.** `planned` starts at each simulator's start. Doc comment: a start is time already planned on that simulator before any flow. Update the callers.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test --lib engine::shards`
Expected: PASS, every test.

- [ ] **Step 5: Commit**

```bash
git add src/engine/shards.rs
git commit -m "feat(engine): give each simulator a start in the weighted split"
```

### Task 4: `run_flows` plans and learns the extra time

**Files:**
- Modify: `src/engine/shards.rs` (`run_flows`)
- Modify: `tests/flows_run.rs`
- Modify: `README.md:685`

**Interfaces:**
- Consumes: `History::extra`, `History::record_extra`, `run_extra` (Task 2), `split_weighted(.., starts)` (Task 3).
- Produces: in `run_flows`, `here_took: Duration`, how long `run_here` took for the Studio's own simulators on the first pass. Task 5 passes it to `timing_line`.

- [ ] **Step 1: Write the failing runner tests** in `tests/flows_run.rs`

```rust
/// PAST with these extra times for `m`.
fn past_with_extra(extra: &str) -> String {
    format!(r#"{{"flows":{{".maestro/a.yaml":[60.0],".maestro/b.yaml":[50.0],".maestro/c.yaml":[40.0],".maestro/d.yaml":[30.0]}},"extra":{{"m":{extra}}}}}"#)
}

#[test]
fn a_learned_extra_time_gives_the_lent_mac_fewer_flows() {
    let bench = Bench::new("extra");
    bench.history(&past_with_extra("[30.0,30.0,30.0]"));
    bench.lend_slots(1);
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 80 s each on 3 simulators (2 here, 1 lent by m, plus 30 s)"), "{text}");
    // With no extra time it would get c and d. Starting 30 s later, d stays here.
    let there = bench.mac_calls();
    assert_eq!(there.len(), 1, "{there:?}");
    assert!(there[0].ends_with(" .maestro/c.yaml"), "{there:?}");
}

#[test]
fn a_large_extra_time_sends_no_share() {
    let bench = Bench::new("extra-large");
    bench.history(&past_with_extra("[180.0,180.0,180.0]"));
    bench.lend_slots(1);
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 90 s each on 2 simulators\n"), "{text}");
    assert!(!bench.log("log/ssh").iter().any(|call| call.ends_with(" run")), "{text}");
}
```

Add to `a_lent_host_runs_its_share_and_one_report_comes_back`, after the outcomes asserts:

```rust
// A whole share records one extra time for the Mac.
assert_eq!(history["extra"]["m"].as_array().map_or(0, Vec::len), 1, "{history}");
```

Add to `a_dropped_share_reruns_here` and to `a_lent_slot_missing_a_flow_reruns_it_here`, at their ends:

```rust
let history: serde_json::Value = serde_json::from_str(&fs::read_to_string(bench.path("home/flow-times/o__r.json")).unwrap()).unwrap();
assert_eq!(history["extra"]["m"].as_array().map_or(0, Vec::len), 0, "{history}");
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --test flows_run`
Expected: FAIL in the four tests named above (no `plus 30 s`, the large extra still sends a share, no extra recorded).

- [ ] **Step 3: Implement** in `run_flows`

- `extras: Vec<f64>`, `history.extra(host)` for each lent Mac, beside `factors`. `starts`: 0.0 for `Place::Here`, `extras[h]` for `Place::Lent(h, _)`. Pass `&starts` to `split_weighted`.
- `longest`: over the used simulators only, `starts[i] + planned_for(list, speed)`.
- The plan line's lent part: the factor part as now, then `, plus {e} s` when `extras[h].round() >= 1.0`.
- A share's `planned`: `extras[h]` + its longest slot's planned flow time.
- Time `run_here` inside the scope: `here_took`.
- Right after the scope, keep the Studio's reports: `Vec<Option<String>>` from `shards`, before any lent shard is pushed.
- In the loop over shares, a share is **whole** when its result is `Ok`, every slot's report was read, and none of its flows went to `rerun` (no slot without a report, no flow left out, no driver failure). For a whole share, collect its slots' reports, and when `run_extra(took, lent, here_took, here)` gives a value, `history.record_extra(host, value)`.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test --test flows_run`
Expected: PASS, every test, including `a_slower_mac_gets_fewer_flows` and `a_lent_host_runs_its_share_and_one_report_comes_back` unchanged in their plan lines.

- [ ] **Step 5: README.** After the bullet at `README.md:685`, add:

`- **A lent Mac's extra time is planned too.** A share spends time the Studio's simulators don't: booting and installing, results back and cleanup. After each share that came back whole, the engine records how much longer than the Studio's own simulators it took beyond its flows. After three shares, the split starts each of that Mac's simulators with the median of the last five, between 0 and 180 s, and the plan line names it, as in \`(2 here, 2 lent by jae-macbook.local at 1.1 times the time, plus 70 s)\`.`

- [ ] **Step 6: Commit**

```bash
git add src/engine/shards.rs tests/flows_run.rs README.md
git commit -m "feat(engine): plan and learn a lent Mac's extra time in the split"
```

### Task 5: The timing line's new parts

**Files:**
- Modify: `src/engine/remote.rs` (`ShareClock`, `exchange`, `timing_line`, new `pass_on` and `size`, tests)
- Modify: `src/engine/shards.rs` (the `timing_line` call)
- Modify: `tests/flows_run.rs` (`a_lent_run_logs_its_share_timing`)
- Modify: `README.md:686`

**Interfaces:**
- Consumes: `here_took: Duration` in `run_flows` (Task 4).
- Produces:
  - `ShareClock` gains `pub results_first_byte: Option<f64>` (seconds since `send_share` started) and `pub results_bytes: u64`.
  - `fn pass_on<R: Read, W: Write>(from: R, to: W, began: Instant) -> (Option<f64>, u64)`: copies everything, giving when the first byte was read and how many were copied. A failed write ends it with what was copied.
  - `fn size(bytes: u64) -> String`.
  - `pub fn timing_line(label: &str, host: &str, total: f64, clock: &ShareClock, status: Option<&Status>, here_took: Option<f64>) -> String`.

- [ ] **Step 1: Write the failing tests** in `remote.rs`'s test module

Replace `the_timing_line_has_each_part_it_can_compute`'s body with:

```rust
let slot = |slot, started: f64, ended| SlotStatus { slot, exit: "0".into(), report: true, booted: Some(started - 4.0), installed: Some(started - 1.0), maestro_started: Some(started), maestro_ended: Some(ended) };
let status = Status { slots: vec![slot(1, 20.0, 450.0), slot(2, 26.0, 466.0)], busy_seconds: 0, min_idle: 80, unpacked: Some(2.0), results_started: Some(470.0) };
let clock = ShareClock { payload_sent: Some(9.0), results_first_byte: Some(478.0), results_bytes: 2_100_000, results_unpacked: Some(481.0), ssh_exited: 482.0 };
assert_eq!(
    timing_line("full", "m", 482.0, &clock, Some(&status), Some(444.0)),
    "full: m's share took 482 s: payload 9 s, boot and install 24 s, flows 446 s, results back 12 s (2.1 MB over 3 s), cleanup 1 s, lowest CPU idle 80%, ended 38 s after this Mac's own"
);
assert_eq!(timing_line("full", "m", 482.0, &clock, None, None), "full: m's share took 482 s: payload 9 s");
// A lent Mac on an older factory sends no phase times, so the line has the Studio's parts and its load.
let older: Status = serde_json::from_str(r#"{"slots":[{"slot":1,"exit":"0","report":true}],"busy_seconds":20,"min_idle":41}"#).unwrap();
assert_eq!(timing_line("full", "m", 482.0, &clock, Some(&older), None), "full: m's share took 482 s: payload 9 s, cleanup 1 s, lowest CPU idle 41%");
let lost = ShareClock { ssh_exited: 3.0, ..ShareClock::default() };
assert_eq!(timing_line("full", "m", 3.4, &lost, None, None), "full: m's share took 3 s");
assert_eq!(timing_line("full", "m", 3.4, &lost, None, Some(60.0)), "full: m's share took 3 s: ended 57 s before this Mac's own");
```

Add:

```rust
#[test]
fn results_are_passed_on_and_counted() {
    let mut out = Vec::new();
    let (first, bytes) = pass_on(&b"results"[..], &mut out, Instant::now());
    assert_eq!((out.as_slice(), bytes), (&b"results"[..], 7));
    assert!(first.is_some_and(|at| at >= 0.0));
    assert_eq!(pass_on(&b""[..], Vec::new(), Instant::now()), (None, 0));
}

#[test]
fn a_size_is_in_kilobytes_or_megabytes() {
    assert_eq!(size(10_240), "10 KB");
    assert_eq!(size(2_100_000), "2.1 MB");
    assert_eq!(size(0), "0 KB");
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib engine::remote`
Expected: compile error, no `results_first_byte`, `pass_on` or `size`, and `timing_line` takes 5 arguments.

- [ ] **Step 3: Implement** in `remote.rs`

- `ShareClock`'s two fields, with doc comments in the spec's words.
- `exchange`: spawn the unpacking `tar` with `Stdio::piped()` stdin, and a thread running `pass_on(from_ssh, its stdin, began)`. After the existing wait for the unpack, join the thread and set `clock.results_first_byte` and `clock.results_bytes`. The thread ends when `ssh`'s output ends or `tar` stops reading, so the join can't hang once both have ended. A panicked thread leaves both unset.
- `pass_on`: read into a buffer in a loop, note `since(began)` at the first nonzero read, write each chunk, stop at end or on any error.
- `size` as in Global Constraints.
- `timing_line`: append ` (<size> over <g> s)` to results back when the clock has a first byte and `results_unpacked`. After cleanup, `lowest CPU idle <min_idle>%` when there is a status. Last, the ended part when `here_took` is given, outside the `if let Some(status)` block. Update its doc comment.

In `shards.rs`, pass `Some(here_took.as_secs_f64())` to `timing_line`.

- [ ] **Step 4: Update the runner test.** In `a_lent_run_logs_its_share_timing`, add `" KB over "`, `", lowest CPU idle 82%"` and `" after this Mac's own"` to the parts checked. The stub Mac's `top` says 82% idle.

- [ ] **Step 5: Run every test**

Run: `cargo test 2>&1 | grep -E "^test result|FAILED|panicked"`
Expected: every `test result: ok`, including `a_dropped_share_reruns_here` and `a_share_past_its_deadline_reruns_here`, and no `FAILED`.

- [ ] **Step 6: README.** In the bullet at `README.md:686`, change the example to `full: jae-macbook.local's share took 518 s: payload 0 s, boot and install 48 s, flows 451 s, results back 19 s (2.1 MB over 3 s), cleanup 10 s, lowest CPU idle 61%, ended 38 s after this Mac's own`, and add after its second sentence: `The results' size and how long they took to arrive, from the first byte to the last unpacked, show whether a slow results back was the network or a wait before it. The lowest CPU idle is the lent Mac's during its flows, and the last part is how the share ended against the Studio's own simulators.`

- [ ] **Step 7: Commit**

```bash
git add src/engine/remote.rs src/engine/shards.rs tests/flows_run.rs README.md
git commit -m "feat(engine): time a share's results and its end against the Studio"
```
