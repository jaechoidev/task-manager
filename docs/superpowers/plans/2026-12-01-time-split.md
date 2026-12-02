# Time Split (Lending Milestone 1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The full run of a scoped workflow splits its flows across the Studio's simulators by how long each took before, not by count.

**Architecture:**
- A new engine module, `shards`, owns the pure parts: reading Maestro JUnit cases, the per-repository time history, the longest-first split and the merged report.
- A new command, `factory flows run`, uses `shards` to run one Maestro per local simulator, then merges their reports.
- The engine points `FACTORY_FLOWS_RUNNER` at a small wrapper for the scoped full run only. app-template's `verify.sh` calls it in place of its own `maestro test` line when it's set.

**Tech Stack:** Rust (`src/engine/shards.rs`, `src/main.rs`, `src/engine/mod.rs`), scenario tests in `tests/fix_loop.rs`, a CLI test in `tests/flows_run.rs`, bash (`app-template/verify.sh`, `app-template/scripts/test-verify.sh`).

**Spec:** `docs/superpowers/specs/2026-12-01-lent-simulators-design.md` (milestone 1 only: local devices, no `remote_simulators`, probe or MacBook share)

## Global Constraints

- **History:** `<home>/flow-times/<owner>__<name>.json`, keyed by the flow's repo-relative path (Maestro's `file` attribute, such as `.maestro/launch.yaml`).
  - It keeps the last 5 times of each flow, from passing and failing runs alike.
  - A flow's expected time is the median of its times. A flow with no history gets the median of all known flows' expected times, or 30 s when none is known.
  - A missing or unreadable history is empty and never fails a run. It's written by temp file and rename.
- **Split:** longest expected time first. Each flow goes to the simulator with the least planned time so far, with ties to the lowest index. Flows with equal times sort by path. A simulator given no flows gets no Maestro call.
- **Merged report:** one `<testsuites>` holding every shard's `<testcase>` elements verbatim. A flow given to a shard with no testcase in any report gets `<testcase name="<stem>" file="<path>" status="ERROR"><error>Maestro left no result for this flow</error></testcase>`. `flows::failed_in_report` and `verify.sh`'s counts (`<testcase `, `status="SUCCESS"`) must read it unchanged.
- **Exit code** of `factory flows run`: 0 only when every given flow has a passing testcase in the merged report, otherwise 1.
- **Fallback:** a flows directory holding a Maestro workspace `config.yaml` is handed whole to one Maestro call, as `verify.sh` does today: `maestro test --shard-split N --device <devices> ...` for 2 or more devices, `maestro --device <udid> test ...` for one.
- **When the engine sets `FACTORY_FLOWS_RUNNER`:** only for a step where `step.def.runs_every_flow()` and `self.verify_plan == VerifyPlan::IssueFlowsThenAll`. Never for `--only` rounds or for an old workflow's `check/verify`.
- **Log line:** `<step>: <n> flows, about <s> s each on <k> simulators`, where `<s>` is the largest planned shard time, rounded.
- **Stage:** `running every flow on <k> simulators`.
- **Compatible both ways:** an older `verify.sh` ignores the variable, and an older engine never sets it.
- Writing style: no em or en dashes, no semicolon splices. Commit subjects 72 chars or fewer, Conventional Commits, no Co-Authored-By trailer.

## Review Focus

1. **A testcase without a `file` attribute** (an older Maestro, or a flow with its own `name:`) must still match its flow by stem or by `name:`. Otherwise a passing flow counts as missing and fails the run. Pinned in Task 1.
2. **More simulators than flows** (1 flow, 2 devices): an empty shard must not call Maestro. With no flow arguments, `maestro test` would run nothing or the wrong thing. Pinned in Task 2.
3. **A corrupt history file** must not fail a full run, and it must be rewritten correctly afterwards. Pinned in Task 1.
4. **The step's timeout** kills the runner and its Maestro children. `proc::run` kills the process group, and the runner must not start its children in a new group. Check by reading.
5. **Two full runs of one repository at once** both save history. The rename keeps the file whole, and the last writer wins. Check by reading.

---

### Task 1: The `shards` module

**Files:**
- Create: `src/engine/shards.rs` (and `pub mod shards;` in `src/engine/mod.rs`)

**Interfaces:**
- Produces:
  - `pub struct Case { pub name: String, pub file: Option<String>, pub seconds: Option<f64>, pub passed: bool, pub xml: String }` (`xml` is the element's full text, self-closing or with its body)
  - `pub fn cases(xml: &str) -> Vec<Case>`. `passed` uses the same rule as `flows::failed_in_report`, inverted.
  - `pub fn file_of(case: &Case, flows: &[String], cwd: &Path) -> Option<String>`: the `file` attribute when it's one of `flows`. Otherwise the flow in `flows` whose file stem equals `case.name`, or whose first document's `name:` does.
  - `#[derive(Serialize, Deserialize, Default)] pub struct History { pub flows: BTreeMap<String, Vec<f64>> }`, with:
    - `load(home: &Path, repo: &str) -> History`
    - `save(&self, home: &Path, repo: &str) -> Result<()>`
    - `record(&mut self, file: &str, seconds: f64)`
    - `expected(&self, file: &str) -> f64`
  - `pub fn split(flows: &[(String, f64)], shards: usize) -> Vec<Vec<String>>` (always `shards` lists, some possibly empty)
  - `pub fn merge(reports: &[String], missing: &[String]) -> String`

- [ ] **Step 1: Write the failing unit tests** in `shards.rs`:
  - `cases_read_name_file_time_and_status`: the real Maestro sample, with `file=".maestro/launch.yaml" time="7.436" status="SUCCESS"`, plus a case with a `<failure>` body and no `file`. The first gives `passed`, `file == Some(".maestro/launch.yaml")` and `seconds == Some(7.436)`. The second gives `passed == false`, `file == None`, and its `xml` contains `<failure>`.
  - `a_case_without_file_matches_by_stem_or_flow_name`: a temp dir with `.maestro/a.yaml` and `.maestro/b.yaml` whose first document has `name: Bee`. A case named `a` maps to `.maestro/a.yaml`, and a case named `Bee` maps to `.maestro/b.yaml`.
  - `history_keeps_five_and_takes_the_median`:
    - record 10, 20, 30, 40, 50, 60 for `x`, and `flows["x"] == [20,30,40,50,60]` with `expected("x") == 40.0`
    - an unknown flow gets the median of known expected times
    - an empty history gives 30.0
  - `a_corrupt_or_missing_history_is_empty_and_saves_whole`:
    - writing `not json` to the file, then `load` gives an empty `History`
    - `record` plus `save`, then `load`, round-trips
    - the path is `<home>/flow-times/o__r.json`
  - `split_puts_the_longest_first_on_the_least_loaded`: flows `a 60, b 50, c 40, d 30, e 20` over 2 gives `[[a, d, e], [b, c]]`. Over 3 gives `[[a], [b, e], [c, d]]`. One flow over 2 gives `[[a], []]`.
  - `merge_keeps_every_case_and_adds_the_missing`:
    - two reports, one passing case each, plus `missing = [".maestro/c.yaml"]`
    - the result has 3 `<testcase ` and 2 `status="SUCCESS"`
    - `flows::failed_in_report` gives `["c"]`
- [ ] **Step 2: Run** `cargo test --lib shards`. Expected: fails to compile (module missing).
- [ ] **Step 3: Implement** `shards.rs` to the Interfaces above.
  - Reuse `flows`' attribute reader (make it `pub(crate)`) rather than a second XML reader.
  - `file_of` reads `name:` the way `flows::files_named` does.
- [ ] **Step 4: Run** `cargo test --lib shards`. Expected: 6 passed.
- [ ] **Step 5: Commit** `feat(engine): flow times, a longest-first split, merged reports`

### Task 2: `factory flows run`

**Files:**
- Modify: `src/main.rs` (a `Flows` subcommand with `FlowsCommand::Run`), `src/engine/shards.rs` (the run itself)
- Test: `tests/flows_run.rs`

**Interfaces:**
- Consumes: everything Task 1 produces.
- Produces: the CLI `factory flows run --app <path> --devices <udid,udid> --report <file> --debug-output <dir> [--repo <owner/name>] [--issue <n>] [--step <name>] [--summary <file>] <FLOW|DIR>...`, and `pub fn run_flows(opts: &RunFlows) -> Result<bool>` in `shards.rs` (true means every flow passed). `main` maps it to exit 0 or 1, and to 2 on an error.

- [ ] **Step 1: Write the failing CLI tests** in `tests/flows_run.rs`.
  - A stub `maestro` goes first on `PATH`. It appends its arguments to `$STUB_LOG/maestro`, then for `--output F` writes a JUnit report with one case per flow argument (`file` set, `time` from `$STUB_TIMES`, `status="SUCCESS"` unless the flow is in `$STUB_FAIL`). With `STUB_NO_REPORT=<udid>` it writes none for that device.
  - `FACTORY_HOME` is a temp dir, and the cwd has `.maestro/a.yaml` to `d.yaml`. Cases:
    - `splits_by_past_times_across_the_devices`:
      - history `a 60, b 50, c 40, d 30` and devices `U1,U2`
      - the log shows 2 test calls, `--device U1` with a and d, `--device U2` with b and c
      - exit 0
      - the report has 4 cases
      - stdout contains `full: 4 flows, about 90 s each on 2 simulators` (with `--step full`)
      - the history now has the stub's times
    - `a_failing_flow_fails_the_run`: `STUB_FAIL=.maestro/b.yaml` gives exit 1, and `failed_in_report` of the report gives `["b"]`.
    - `a_device_with_no_report_fails_only_its_flows`: `STUB_NO_REPORT=U2` gives exit 1, and the report holds `status="ERROR"` cases for exactly U2's flows.
    - `more_devices_than_flows_calls_maestro_once`: the flow `.maestro/a.yaml` alone over `U1,U2` gives exactly one test call.
    - `a_workspace_config_is_run_whole_as_before`: `.maestro/config.yaml` present, `.maestro` given, `U1,U2` gives one call containing `--shard-split 2 --device U1,U2` and ending in `.maestro`.
    - `no_repo_means_no_history`: without `--repo`, no `flow-times` directory appears.
- [ ] **Step 2: Run** `cargo test --test flows_run`. Expected: fails (no `flows` subcommand).
- [ ] **Step 3: Implement.**
  - Expand directory arguments to their top-level `*.yaml` and `*.yml` files, sorted, as `dir/file`. A directory with `config.yaml` takes the fallback path.
  - Split with history times.
  - Spawn one `maestro --device <udid> test --format junit --output <report dir>/shards/<i>.xml --debug-output <debug>/sim-<i> <flows...>` per non-empty shard, all at once. Each line of a shard's stdout and stderr is printed with a `[<i>] ` prefix.
  - Wait for all of them, merge, record times, save history, print and append the log line, and set the stage when `--repo`, `--issue` and `--step` are all given (`state::Store::open(&util::home()?)?.set_stage(repo, issue, step, "running", Some("running every flow on <k> simulators"))`).
  - Children stay in the runner's process group.
- [ ] **Step 4: Run** `cargo test --test flows_run`. Expected: 6 passed.
- [ ] **Step 5: Commit** `feat(engine): factory flows run, one Maestro per simulator`

### Task 3: The engine hands the full run to the runner

**Files:**
- Modify: `src/engine/mod.rs` (`check()`), `README.md` (the full run and `verify.sh` contract)
- Test: `tests/fix_loop.rs`

**Interfaces:**
- Consumes: the Task 2 CLI.
- Produces: the env var `FACTORY_FLOWS_RUNNER`, the absolute path of `<run_dir>/<stem>.flows-runner`. The file is a mode 0755 `/bin/sh` script: `exec '<current_exe>' flows run --repo '<repo>' --issue <n> --step '<step>' --summary '<run_dir>/<stem>.flows.log' "$@"`, with every value single-quoted safely.

- [ ] **Step 1: Write the failing scenario tests.**
  - The stub `verify.sh` appends `${FACTORY_FLOWS_RUNNER:+runner}` (an empty line when unset) to `$STUB_DIR/verify.runner`.
  - A new `STUB_FULL=runner` mode makes the full call run `"$FACTORY_FLOWS_RUNNER" --app build/T.app --devices U1,U2 --report build/verify/report.xml --debug-output build/verify/debug .maestro` and exit with its code.
  - Task 2's stub `maestro` (or a copy) goes in the trial's `bin`.
  - Tests:
    - `the_scoped_full_run_gets_the_flows_runner`: `run_to_github("right-first-time", "green")` with `STUB_FULL=runner`.
      - `verify.runner` has `runner` only on the full call's line
      - the output contains `  full: ` and `flows, about`
      - `home/flow-times/o__r.json` exists
    - `an_old_workflow_never_gets_the_flows_runner`: `github_workflow(2)` with `right-first-time` leaves no `runner` line in `verify.runner`.
- [ ] **Step 2: Run** `cargo test --test fix_loop -- flows_runner`. Expected: the first fails (no `runner` line), and the second passes already.
- [ ] **Step 3: Implement.**
  - In `check()`, when the Global Constraints condition holds, write the wrapper and push `FACTORY_FLOWS_RUNNER` onto `env`.
  - After `proc::run`, print each line of `<stem>.flows.log`, if present, prefixed with two spaces.
  - In `README.md`, describe the hook in the `verify.sh` contract and the history file, in a sentence each.
- [ ] **Step 4: Run** the same tests, then `cargo test` and `cargo clippy --all-targets`. Expected: all pass, 0 warnings.
- [ ] **Step 5: Commit** `feat(engine): split the scoped full run by past flow times`

### Task 4: `verify.sh` calls the runner (app-template)

**Files:**
- Modify: `~/code/app-template/verify.sh` (the green-mode Maestro call and its header comment), `~/code/app-template/scripts/test-verify.sh`

**Interfaces:**
- Consumes: the `FACTORY_FLOWS_RUNNER` contract (Task 3) and the CLI flags (Task 2).

- [ ] **Step 1: Write the failing cases** in `scripts/test-verify.sh`, using a stub runner that records its arguments and exits with `$STUB_RUNNER_EXIT`:
  - **"A full run with the runner set hands it the flows":**
    - slots `1,2` and runner exit 3 give verify.sh exit 3
    - no `maestro test` call
    - the runner's arguments are exactly `--app build/Build/Products/Debug-iphonesimulator/T.app --devices $U1,$U2 --report build/verify/report.xml --debug-output build/verify/debug .maestro`
  - **"--only never calls the runner":** with the runner set, `--only .maestro/a.yaml` calls `maestro test` once and the runner not at all.
- [ ] **Step 2: Run** `sh scripts/test-verify.sh`. Expected: the two new cases FAIL, and the rest pass.
- [ ] **Step 3: Implement.** In green mode, call `"$FACTORY_FLOWS_RUNNER"` with those arguments in place of the `maestro test` line when it's set and non-empty. Say so in the header comment.
- [ ] **Step 4: Run** `sh scripts/test-verify.sh`. Expected: every case passes.
- [ ] **Step 5: Commit** on a branch in app-template, `feat(verify): hand the full run's flows to the engine when it asks`. Merging it, and the factory-update-project sync PRs after, wait for Jae's word.
