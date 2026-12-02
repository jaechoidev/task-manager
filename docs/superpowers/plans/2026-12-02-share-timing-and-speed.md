# Share Timing and Speed Factor Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The split gives a slower lent Mac a share sized to its speed, learned from history, and every share leaves one timing line in the engine's log.

**Architecture:**
- In `src/engine/shards.rs`, `History` keeps each outcome's time and computes a Mac's factor, and `split_weighted` places flows by each simulator's speed.
- `run_flows` uses both, and writes the timing line after each share.
- In `src/engine/remote.rs`, `serve` adds phase times to `status.json`, and `send_share` returns the Studio's own clock alongside the status.

**Tech Stack:** Rust. Tests are unit tests in `shards.rs` and `remote.rs`, plus `tests/flows_run.rs` and `tests/remote_serve.rs`.

**Spec:** `docs/superpowers/specs/2026-12-02-share-timing-and-speed-design.md`

## Global Constraints

- **History:** `Outcome` gains `#[serde(default)] seconds: Option<f64>`, so older files load. Only **passed** outcomes with a time count toward a factor, because a fast failure would make a Mac look quick.
- **The factor:**
  - Over the flows that have passed times both on that Mac and `here`, take the median of (median Mac time / median here time).
  - Clamp it to 0.5 to 3.0.
  - With fewer than 5 such flows it is 1.0.
- **Expected time here:** the median of the flow's passed `here` times, or `History::expected(file)` when it has none.
- **The split:** longest flow first. Each flow goes to the simulator where `planned + time × speed` is smallest, with ties to the lowest index. Speeds are 1.0 here and the Mac's factor on its slots. With every speed at 1.0, it gives exactly today's `split`.
- **The plan line:** when a Mac's factor isn't 1.0, its part reads `<m> lent by <host> at <f> times the time`, with `<f>` to one decimal. For example: `full: 4 flows, about 80 s each on 3 simulators (2 here, 1 lent by m at 1.5 times the time)`.
- **Phase times in `status.json`:** in seconds since `serve` started, as optional fields.
  - `Status` gains `unpacked` and `results_started`.
  - `SlotStatus` gains `booted`, `installed`, `maestro_started` and `maestro_ended`.
- **The Studio's clock:** in seconds since `send_share` started, `ShareClock { payload_sent: Option<f64>, results_unpacked: Option<f64>, ssh_exited: f64 }`.
- **The timing line,** in the step's summary, with only the parts it can compute:
  - format: `<step>: <host>'s share took <total> s: payload <a> s, boot and install <b> s, flows <c> s, results back <d> s`
  - payload = `payload_sent`
  - boot and install = the latest `maestro_started` minus `unpacked`
  - flows = the latest `maestro_ended` minus the earliest `maestro_started`
  - results back = `total` minus `results_started`
- **Protocol:** stays 1. A lent Mac still on an older `factory` sends no phase times, and the line then shows the Studio's parts only.
- **Writing:** no em or en dashes and no semicolon splices. Commit subjects 72 characters or fewer, in Conventional Commits form, with no Co-Authored-By trailer.

## Review Focus

1. **A Mac with samples on only one side,** only Mac times or only `here` times, gets factor 1.0. Pinned in Task 1.
2. **A lent Mac on an older `factory`,** with no phase times in its `status.json`, gives a shorter timing line and no error. Pinned in Task 2.
3. **The share's deadline** grows with the factor, because `planned` includes it. Check by reading.
4. **Times from the two Macs' clocks** are never subtracted from each other. Each side measures from its own start. Check by reading.
5. **Failing runs** don't move the factor. Pinned in Task 1.

---

### Task 1: The speed factor and the weighted split

**Files:**
- Modify: `src/engine/shards.rs`
- Test: unit tests in `shards.rs`, and `tests/flows_run.rs`

**Interfaces:**
- Produces:
  - `History::record_outcome(&mut self, file: &str, host: &str, passed: bool, seconds: Option<f64>)`
  - `History::factor(&self, host: &str) -> f64`
  - `History::expected_here(&self, file: &str) -> f64`
  - `pub fn split_weighted(flows: &[(String, f64)], speeds: &[f64]) -> Vec<Vec<String>>`, with `split(flows, n)` delegating to it with `n` speeds of 1.0

- [ ] **Step 1: Write the failing tests.**
  - **Unit tests:**
    - `a_mac_that_takes_half_as_long_again_has_factor_1_5`: 5 flows, each with a passed `here` 10 s and a passed `m` 15 s, give `factor("m") == 1.5`.
    - `too_few_flows_or_one_side_only_gives_1`:
      - 4 such flows give 1.0
      - 5 flows with only `m` times give 1.0
    - `failures_dont_count_and_the_factor_is_clamped`:
      - passed ratios of 5.0 give 3.0
      - failed `m` outcomes of 1 s don't lower it
    - `an_older_history_still_loads`: outcomes without `seconds` parse, and the factor is 1.0.
    - `the_split_weights_each_simulator_by_its_speed`: flows `a 60, b 50, c 40, d 30, e 20` give:
      - over speeds `[1.0, 1.5]`: `[[a, c, e], [b, d]]`
      - over `[1.0, 1.0]`: `[[a, d, e], [b, c]]`
  - **In `tests/flows_run.rs`:** `a_slower_mac_gets_fewer_flows`.
    - Set it up with `lend_slots(1)`, `PAST`'s flow times, and outcomes for flows `x1` to `x5` with `here` 10 s and `m` 15 s, all passed.
    - The MacBook runs `c` alone. Without the factor it would get `c` and `d`.
    - stdout has `1 lent by m at 1.5 times the time`.
- [ ] **Step 2: Run** `cargo test --bin factory -- factor split older` and `cargo test --test flows_run -- slower`. Expected: they fail.
- [ ] **Step 3: Implement.** `run_flows` gives each place its speed, computes `planned` per shard with it (for the deadline and the plan line), and records each case's time in `record_outcome`. The rerun's split stays `split` (all here).
- [ ] **Step 4: Run** the same commands, then `cargo test` and `cargo clippy --all-targets`. Expected: all pass, 0 warnings.
- [ ] **Step 5: Commit** `feat(engine): size a lent Mac's share by its learned speed`

### Task 2: Timing each share

**Files:**
- Modify: `src/engine/remote.rs` (`Status`, `SlotStatus`, `run_share`, `run_slot`, `send_share`, `ShareClock`, `timing_line`), `src/engine/shards.rs` (note the line)
- Test: unit tests in `remote.rs`, `tests/remote_serve.rs`, `tests/flows_run.rs`

**Interfaces:**
- Consumes: Task 1's `run_flows` changes (none on this path).
- Produces:
  - `send_share(...) -> (Result<Status, String>, ShareClock)`
  - `pub fn timing_line(label: &str, host: &str, total: f64, clock: &ShareClock, status: Option<&Status>) -> String`

- [ ] **Step 1: Write the failing tests.**
  - **`the_timing_line_has_each_part_it_can_compute` (unit):**
    - The input: a status with `unpacked: 2`, slots that started at 20 and 26, ended at 450 and 466, and `results_started: 470`, plus a clock with `payload_sent: 9` and `ssh_exited: 482`, at a total of 482.
    - The line is exactly `full: m's share took 482 s: payload 9 s, boot and install 24 s, flows 446 s, results back 12 s`.
    - With `status: None`, it is `full: m's share took 482 s: payload 9 s`.
  - **`run_records_each_phase` (`tests/remote_serve.rs`):** the result's `status.json` has `unpacked` and `results_started`, and each slot has all four phase fields, in non-decreasing order.
  - **`a_lent_run_logs_its_share_timing` (`tests/flows_run.rs`):** stdout has `full: m's share took ` with `payload`, `boot and install`, `flows` and `results back`.
- [ ] **Step 2: Run** `cargo test --bin factory -- timing_line`, `cargo test --test remote_serve -- phase`, and `cargo test --test flows_run -- share_timing`. Expected: they fail.
- [ ] **Step 3: Implement** the phase times in `serve` (an `Instant` at the start of the run), the clock in `send_share`, and `note(opts, &timing_line(...))` for each share in `run_flows`, lost or not.
- [ ] **Step 4: Run** the same commands, then `cargo test` and `cargo clippy --all-targets`. Expected: all pass, 0 warnings.
- [ ] **Step 5: Commit** `feat(engine): time each phase of a lent Mac's share`

## Rollout

- **The Studio:** pushing main lets NEO install it.
- **The MacBook's phase times:** they need its `/usr/local/bin/factory` rebuilt and installed with `sudo`, as in the README's step 4. Until then, the line shows the Studio's parts only.
