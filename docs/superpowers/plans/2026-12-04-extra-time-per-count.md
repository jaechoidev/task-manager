# Extra Time per Lent Simulator Count Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A lent Mac's extra time is learned per number of lent simulators, and the split chooses how many of them to use, none included, so the run ends soonest.

**Architecture:** In `src/engine/shards.rs`, each recorded extra time carries the share's simulator count, and `History::extra` answers per count. A new pure function tries each count for each lent Mac with `split_weighted` and keeps the soonest plan. `run_flows` builds its places from the chosen counts, logs a Mac it chose not to use, and records each share's count.

**Tech Stack:** Rust. Unit tests in `shards.rs`, runner tests in `tests/flows_run.rs`.

**Spec:** `docs/superpowers/specs/2026-12-04-extra-time-per-count-design.md`

## Global Constraints

- **Kept entries:** the last 5 per count (`KEPT`), and the last 5 without a count.
- **A count's extra time:** the median of that count's kept entries once it has 3 (`EXTRA_SHARES`), else the median of all the Mac's kept entries once there are 3, else 0. Always clamped to 0 to 180 s (`EXTRA_MAX`).
- **History file:** a new entry is stored as `{"seconds": <f64>, "slots": <u32>}`. An entry that is a bare number (files from before this change) loads as a time with no count.
- **The choice:** for each lent Mac, one at a time in `lent`'s order (the config's order), with the Macs after it offered at their full slots, try each count n from 0 to its slots. A try offers that Mac's first n slots, each starting at the count-n extra time. A try counts only when every one of those n slots gets flows, and n = 0 always counts. Keep the try whose longest planned simulator (start plus planned flow time, over the simulators given flows) is smallest. A tie goes to the smaller n.
- **Not used:** a lent Mac whose chosen count is 0 gets the line `<label>: <host> not used: the run ends sooner here`, and is let go after the split, as a Mac given no flows is now.
- **The plan line, the share's deadline and the recorded count** all use the chosen count. The recorded count is the share's number of slots.
- **Writing:** no em or en dashes and no semicolon splices, comments included. Commit subjects are 72 characters or fewer, in Conventional Commits form, with no Co-Authored-By trailer.
- **Tests:** `cargo test --bin factory engine::shards` for unit tests, `cargo test --test flows_run` for runner tests. The crate has no lib target.

## Review Focus

- **A history file from before this change** (`"extra":{"m":[54.0,48.5,90.9]}`) loads, and every count gets the median of all three, 54 s. Pinned in Task 1 by `an_older_history_counts_for_every_count`.
- **A Mac with 3 slots whose best plan uses 2** sends a share with exactly slots 1 and 2, and records the count 2. Pinned in Task 2 in `a_lent_host_runs_its_share_and_one_report_comes_back`.
- **A run where lending loses** logs the "not used" line, sends no share and lets the Mac go. Pinned in Task 2 by `a_mac_that_would_end_the_run_later_is_not_used`.
- **A tie between counts** goes to fewer lent simulators. Pinned in Task 2 by `a_tie_uses_fewer_lent_simulators`.
- **Two lent Macs** each get their own count. Pinned in Task 2 by `each_lent_mac_gets_its_own_count`.

---

### Task 1: Extra time per count in the history

**Files:**
- Modify: `src/engine/shards.rs` (`History.extra`, `record_extra`, `extra`, their tests, the `record_extra` call in `run_flows`)

**Interfaces:**
- Produces:
  - `pub struct ExtraTime { pub seconds: f64, pub slots: Option<u32> }`, which deserializes from a bare number (slots `None`) or from `{"seconds", "slots"}`, and serializes as the latter
  - `History.extra: BTreeMap<String, Vec<ExtraTime>>`
  - `History::record_extra(&mut self, host: &str, slots: u32, seconds: f64)`
  - `History::extra(&self, host: &str, slots: u32) -> f64`

- [ ] **Step 1: Write the failing tests,** replacing `a_macs_extra_time_needs_three_shares_and_stays_between_0_and_180`:

```rust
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
    let twos: Vec<f64> = history.extra["m"].iter().filter(|e| e.slots == Some(2)).map(|e| e.seconds).collect();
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
fn an_older_history_counts_for_every_count() {
    let history: History = serde_json::from_str(r#"{"flows":{},"extra":{"m":[54.0,48.5,90.9]}}"#).unwrap();
    assert_eq!(history.extra("m", 2), 54.0);
    assert_eq!(history.extra("m", 3), 54.0);
    let mut history = history;
    history.record_extra("m", 2, 50.0);
    let text = serde_json::to_string(&history.extra["m"]).unwrap();
    assert!(text.ends_with(r#"{"seconds":50.0,"slots":2}]"#), "{text}");
    assert!(text.starts_with("[{\"seconds\":54.0"), "{text}");
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --bin factory engine::shards`
Expected: compile errors, since `record_extra` and `extra` take one fewer argument.

- [ ] **Step 3: Implement** in `shards.rs`
  - `ExtraTime` with the two-shape deserialize (an untagged helper enum is enough).
  - `record_extra` pushes, then while the entries with that `slots` value number more than `KEPT`, removes the first of them, the way `record_outcome` keeps per Mac.
  - `extra` follows Global Constraints.
  - The `record_extra` call in `run_flows` passes the share's number of slots (`share.manifest.slots.len()`). Until Task 2, `run_flows` asks `extra(host, lent.slots)`.
  - Update the doc comments on the field and both functions.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test --bin factory engine::shards` and `cargo test --test flows_run`
Expected: PASS, every test.

- [ ] **Step 5: Commit**

```bash
git add src/engine/shards.rs
git commit -m "feat(engine): learn a lent Mac's extra time per simulator count"
```

### Task 2: The split chooses how many lent simulators to use

**Files:**
- Modify: `src/engine/shards.rs` (a new pure function, and `run_flows` from the `places` line to the shares)
- Modify: `tests/flows_run.rs`
- Modify: `README.md` (the "A lent Mac's extra time is planned too" bullet)

**Interfaces:**
- Consumes: `History::extra(host, slots)` (Task 1), `split_weighted(flows, speeds, starts)`.
- Produces:
  - `pub struct LentOffer { pub slots: u32, pub speed: f64, pub extra: Vec<f64> }`, where `extra[n]` is the start for a share of n simulators (index 0 unused)
  - `pub fn choose_lent(flows: &[(String, f64)], here: usize, offers: &[LentOffer]) -> Vec<u32>`: the chosen count for each offer, by the rule in Global Constraints

- [ ] **Step 1: Write the failing unit tests** in `shards.rs`. The numbers are worked through the greedy split by hand.

```rust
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
fn each_lent_mac_gets_its_own_count() {
    // The first Mac is quick to start and the second slow, so only the first is worth it.
    assert_eq!(choose_lent(&equal(12, 30.0), 2, &[offer(2, &[50.0, 50.0]), offer(2, &[400.0, 400.0])]), vec![2, 0]);
}
```

- [ ] **Step 2: Write the failing runner tests** in `tests/flows_run.rs`:
  - New `a_mac_that_would_end_the_run_later_is_not_used`: PAST flows, `lend_slots(1)`, and the extra history `[{"seconds":180.0,"slots":1}, {"seconds":180.0,"slots":1}, {"seconds":180.0,"slots":1}]`. The run passes, its output has `full: m not used: the run ends sooner here` and `full: 4 flows, about 90 s each on 2 simulators`, and the ssh log has no ` run` call.
  - `a_large_extra_time_sends_no_share` also asserts the "not used" line.
  - `a_lent_host_runs_its_share_and_one_report_comes_back` (3 slots offered, 2 used) also asserts the history's `extra` entry for `m` has `"slots": 2`.
  - `a_learned_extra_time_gives_the_lent_mac_fewer_flows` keeps its plan line, `(2 here, 1 lent by m, plus 30 s)`. Its plain `[30.0,30.0,30.0]` history still means 30 s for every count.

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test --bin factory engine::shards` and `cargo test --test flows_run`
Expected: compile errors for `choose_lent` and `LentOffer`, then the runner tests fail on the missing "not used" line and the missing count in the history.

- [ ] **Step 4: Implement**
  - `choose_lent` follows Global Constraints. For each try it builds speeds (1.0 here, the offer's speed on its slots) and starts (0 here, `extra[n]` on that offer's slots), calls `split_weighted`, checks that the offer's n slots all got flows, and measures the longest used simulator from the flows' seconds times its speed plus its start.
  - In `run_flows`: build one `LentOffer` per lent Mac from its slots, its factor and `extra(host, n)` for n from 1 to its slots. Call `choose_lent`, build `places` with each Mac's first `count` slots, and split once more with those places to get the lists. For a Mac whose count is 0, note the "not used" line. The plan line's `plus` and the share's `planned` use `extra(host, count)`.
  - Remove the per-Mac `extras` vector that held one value per Mac. Keep the existing loop that lets go a Mac with no used slot.
  - README: the bullet says the extra time is learned per number of lent simulators, and that the split picks the count, none included, that ends the run soonest, with the "not used" line.

- [ ] **Step 5: Run the tests to see them pass**

Run: `cargo test` and `cargo clippy --all-targets`
Expected: every test passes, and clippy is clean.

- [ ] **Step 6: Commit**

```bash
git add src/engine/shards.rs tests/flows_run.rs README.md
git commit -m "feat(engine): let the split choose how many lent simulators to use"
```
