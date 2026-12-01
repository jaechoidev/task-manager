# Scoped Verify Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Verify rounds run only an issue's own flows, and one full run per issue, split across free simulators, gates the pull request.

**Architecture:** Two new built-in check modules: `check/verify-flows` for rounds, and `check/verify-full` for the run after review. The check runner fills a new `{{issue_flows}}` placeholder, can take extra free simulator slots, and carries the flows a full run failed into later rounds. The template's `verify.sh` gains `--only` and sharding, and its `factory.yaml` uses the new steps.

**Tech Stack:** Rust (task-manager engine, `cargo test`), POSIX shell (`verify.sh`), Maestro 2.12.1.

**Spec:** `docs/superpowers/specs/2026-12-01-scoped-verify-design.md`

## Global Constraints

- `check/verify` stays exactly as it is: `./verify.sh`, 20-minute timeout, `locks: [simulator]`, no `simulators`.
- `check/verify-flows`: `run: ./verify.sh --only {{issue_flows}}`, `timeout_minutes: 20`, `locks: [simulator]`, `produces: [verify_log]`.
- `check/verify-full`: `run: ./verify.sh`, `timeout_minutes: 40`, `locks: [simulator]`, `simulators: 3`, `produces: [verify_log]`.
- **Simulator slots:**
  - The first slot is taken waiting, as today. Extra slots are taken only if free, never waited for.
  - `FACTORY_SLOT_SIMULATOR` holds the first slot. `FACTORY_SLOT_SIMULATORS` lists every slot taken, comma-separated, and is always set for a step holding `simulator`.
- **Carried flows:** the flows a full run failed, read from `build/verify/report.xml` in the worktree, join every later `{{issue_flows}}` until a full run passes. They're kept in the run's progress.
- **`verify.sh` modes:**
  - `--only [FLOW...]` runs the build, the unit tests and the named flows. With no names it runs no flows.
  - `--red` is unchanged.
  - Plain `./verify.sh` runs the full suite. With several slots it shards: `maestro test --shard-split <n> --device "<udid1>,<udid2>"`, with unit tests on the first simulator only.
- Writing style: no em or en dashes, no semicolon splices. Commit subjects 72 chars or fewer, Conventional Commits, no Co-Authored-By trailer.

## Review Focus

1. **An issue with no flows** (`flows: []`): its round runs `./verify.sh --only` with no names, which builds, runs the unit tests and passes. Pinned in Task 2.
2. **Only one simulator free:** the full run starts on that one and runs unsharded, with no `--shard-split 1`. Pinned in Tasks 3 and 5.
3. **A failed full run with no report** (the build failed before any flow): nothing is carried, nothing crashes, and the rework message has no carried line. Pinned in Task 4.
4. **A Maestro flow whose `name:` differs from its file name:** the failed name still maps to its `.maestro/` file. A name that maps to no file is named in the message but not passed to `--only`. Pinned in Task 4.
5. **A run cut off after a failed full run:** it resumes with the carried flows. Pinned in Task 4.

---

### Task 1: Built-in modules and the `simulators` field

**Files:**
- Create: `modules/check/verify-flows/module.yaml`, `modules/check/verify-full/module.yaml`
- Modify: `src/engine/workflow.rs` (`ModuleDef`, `BUILTIN`, module validation)
- Test: `src/engine/workflow.rs` tests

**Interfaces:**
- Produces: `ModuleDef.simulators: Option<u32>`, read by Task 3. The module names `check/verify-flows` and `check/verify-full`, used by Tasks 2 to 5.

- [ ] **Step 1: Write the failing tests** in `workflow.rs`'s test module:
  - `builtin_verify_modules_load`: a workflow `develop` / `verify: check/verify-flows` / `review` / `full: check/verify-full` parses, and:
    - `full.def.simulators == Some(3)` and `full.def.timeout_minutes == Some(40)`.
    - `verify.def.run.as_deref() == Some("./verify.sh --only {{issue_flows}}")`.
    - A step on `check/verify` has `simulators == None` and `timeout_minutes == Some(20)`.
  - `simulators_needs_the_simulator_lock_and_at_most_three`: a repo override module with `simulators: 4` is refused with an error containing "at most 3". One with `simulators: 2` and no `simulator` in `locks` is refused with an error containing "needs the simulator lock".
- [ ] **Step 2: Run** `cargo test --bin factory builtin_verify_modules_load simulators_needs`. Expected: FAIL (unknown module, unknown field).
- [ ] **Step 3: Implement.**
  - Write the two module files with the exact values from Global Constraints. Each file gets one comment line saying what it runs.
  - Add `pub simulators: Option<u32>` to `ModuleDef`, with a doc line saying extra free simulators are taken without waiting.
  - Add both modules to `BUILTIN`.
  - Validate as the tests say, with the cap from `capacity::MAX_SIMULATOR_STEPS`.
- [ ] **Step 4: Run** the same command. Expected: PASS. Then run `cargo test`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(engine): add verify-flows and verify-full modules`

### Task 2: The `{{issue_flows}}` placeholder

**Files:**
- Modify: `src/engine/mod.rs` (`check()`, about line 1323)
- Test: `tests/fix_loop.rs`

**Interfaces:**
- Consumes: `check/verify-flows` from Task 1.
- Produces: `fn issue_flows(&self) -> Vec<String>` on the run. It returns `.maestro/` paths: the issue's new flows, then its existing ones, then the carried ones (empty until Task 4), without duplicates.

- [ ] **Step 1: Write the failing tests.**
  - The `VERIFY` stub first appends `$*` as one line to `$STUB_DIR/verify.args`.
  - Scenario tests:
    - `a_scoped_round_runs_only_the_issues_flows`: `WORKFLOW_WITH_ACCEPTANCE` with its verify step on `check/verify-flows`, and `ISSUE_WITH_FLOW`. Assert `verify.args` holds the line `--only .maestro/a.yaml`.
    - `a_round_for_an_issue_without_flows_runs_no_flow`: the plain develop/verify/review workflow with `verify: check/verify-flows`, and `ISSUE_BODY`. Assert the line is exactly `--only` and the run succeeds.
- [ ] **Step 2: Run** `cargo test --test fix_loop scoped_round round_for_an_issue_without`. Expected: FAIL (`verify.args` shows `--only {{issue_flows}}`).
- [ ] **Step 3: Implement** `issue_flows()`, and in `check()` replace `{{issue_flows}}` with the paths quoted as `{{new_flows}}`'s are (`'path'`, space-separated). `red` stays keyed to `{{new_flows}}` only.
- [ ] **Step 4: Run** the same tests, then `cargo test`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(engine): fill issue_flows for scoped verify rounds`

### Task 3: Extra free simulators

**Files:**
- Modify: `src/engine/lock.rs`, `src/engine/mod.rs` (slot loop in `check()`, about line 1340)
- Test: `src/engine/lock.rs` tests, `tests/fix_loop.rs`

**Interfaces:**
- Consumes: `ModuleDef.simulators` (Task 1).
- Produces: `pub fn try_slot(home: &Path, name: &str, size: u32, who: Option<&Who>, taken: &[u32]) -> Result<Option<(Held, u32)>>` in `lock.rs`. It takes a free slot not in `taken`, or returns `None` at once.

- [ ] **Step 1: Write the failing tests.**
  - `lock.rs`, `try_slot_takes_a_free_slot_and_never_waits`: pool size 3. Hold slot 1 with `acquire_slot`. Then `try_slot(.., &[1])` gives `Some(2)`, `try_slot(.., &[1, 2])` gives `Some(3)`, and `try_slot(.., &[1, 2, 3])` gives `None`.
  - The `VERIFY` stub appends `$FACTORY_SLOT_SIMULATORS` as one line to `$STUB_DIR/verify.slots`.
  - `a_full_run_takes_every_free_simulator_up_to_its_number`: `.with_pools("{simulator: 3}")`, and a workflow `develop` / `verify: check/verify-flows` / `review` / `full: check/verify-full`. Assert `verify.slots` has `1` for the round and `1,2,3` for the full run.
  - `a_full_run_with_one_simulator_takes_just_that`: pools left at the default of 1. Assert the full run's line is `1`.
- [ ] **Step 2: Run** `cargo test try_slot` and `cargo test --test fix_loop full_run_`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - Write `try_slot` with the same lock files as `acquire_slot`, using a non-blocking lock.
  - In `check()`, after the first `simulator` slot, call `try_slot` until `simulators` slots are held or it returns `None`.
  - Set `FACTORY_SLOT_SIMULATORS`, and print `  <step>: has simulators 1, 3 of 3` when more than one is held.
  - Hold every extra slot until the command ends, like the first.
- [ ] **Step 4: Run** the same tests, then `cargo test`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(engine): let a check take extra free simulators`

### Task 4: Carry the flows a full run failed

**Files:**
- Modify: `src/engine/flows.rs`, `src/engine/mod.rs` (run fields, `Progress`, `check()`, `issue_flows()`)
- Test: `src/engine/flows.rs` tests, `tests/fix_loop.rs`

**Interfaces:**
- Consumes: `issue_flows()` (Task 2).
- Produces:
  - `pub fn failed_in_report(xml: &str) -> Vec<String>`: the names of `<testcase>` elements whose `status` isn't `SUCCESS`, or that contain `<failure` or `<error`.
  - `pub fn files_named(worktree: &Path, names: &[String]) -> (Vec<String>, Vec<String>)`: the `.maestro/` paths matched by file stem or by the flow's `name:`, and the names that matched no file.
  - A run field and `Progress` field `carried: Vec<String>`, with `#[serde(default)]`.

- [ ] **Step 1: Write the failing tests.**
  - `flows.rs`, `failed_flows_come_from_a_maestro_junit_report`:
    - A report with three testcases (`a` SUCCESS, `b` with `<failure>`, `c` status ERROR) gives `["b", "c"]`.
    - An empty string gives `[]`.
  - `flows.rs`, `failed_names_map_to_flow_files_by_stem_or_name`:
    - A temp `.maestro/` with `b.yaml`, and `x.yaml` whose header has `name: Swipe back`.
    - Names `["b", "Swipe back", "gone"]` give `([".maestro/b.yaml", ".maestro/x.yaml"], ["gone"])`.
  - `fix_loop.rs`, `flows_the_full_run_failed_join_the_next_rounds`:
    - The repo has `.maestro/b.yaml`.
    - The `VERIFY` stub, in full mode (no args) on its first full call, writes `build/verify/report.xml` with testcase `b` failing and exits 1. Later full calls pass.
    - Assert:
      - The next round's `verify.args` line is `--only .maestro/a.yaml .maestro/b.yaml`.
      - `codex.prompt.2` contains "now run in every round until a full run passes".
      - The run succeeds.
  - `fix_loop.rs`, `a_full_run_that_fails_without_a_report_carries_nothing`: the stub fails full mode once with no report. The next round's line is `--only .maestro/a.yaml`.
  - `fix_loop.rs`, `carried_flows_survive_a_restart`: the same setup as the first scenario, with `FACTORY_TEST_CRASH_AT` set to the round's verify after the failed full run. Rerun, and assert the resumed round's line still names `.maestro/b.yaml`. Model it on the existing crash tests near line 1093.
- [ ] **Step 2: Run** `cargo test failed_` and `cargo test --test fix_loop carried full_run_that_fails flows_the_full_run`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - **What counts as a full run:** a check that `judges_code`, and whose template has neither `{{issue_flows}}` nor `{{new_flows}}`.
  - **On its failure:**
    - Read `<worktree>/build/verify/report.xml`. A missing or unreadable file means no names.
    - Map the names with `files_named`, and add the paths to `carried` without duplicates.
    - Add to the rework message: "These flows failed and now run in every round until a full run passes: `<paths>`." If any names matched no file, also add "Maestro also reported: <names>."
  - **On its pass:** clear `carried`.
  - `issue_flows()` appends `carried`, and `Progress` saves and restores it.
- [ ] **Step 4: Run** the same tests, then `cargo test`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(engine): carry the flows a full run failed into later rounds`

### Task 5: The template's verify.sh and workflow

**Files** (repo `~/code/app-template`, on branch `feat/scoped-verify` from `origin/main`, in a scratch worktree):
- Modify: `verify.sh`, `factory.yaml`, `README.md` (its `verify.sh` row)
- Create: `scripts/test-verify.sh`

**Interfaces:**
- Consumes: `FACTORY_SLOT_SIMULATORS` (Task 3), and the module names from Task 1.

- [ ] **Step 1: Write the failing test** `scripts/test-verify.sh`.
  - Stubs on `PATH` for `xcrun`, `xcodebuild`, `maestro` and `find`. Each records its arguments to a file. `xcrun simctl list devices available` prints `factory-sim-1` to `factory-sim-3` with fixed UDIDs, and `xcodebuild ... build` creates `build/Build/Products/Debug-iphonesimulator/T.app`.
  - It sets `SCHEME=T` and `PROJECT=T.xcodeproj`, runs `verify.sh` from a temp copy of the repo, and asserts:
    1. **`--only .maestro/a.yaml`:** maestro's test command names only `.maestro/a.yaml`.
    2. **`--only` with no names:** maestro is never called, and the exit is 0.
    3. **Full, with `FACTORY_SLOT_SIMULATORS=1,2`:** maestro gets `--shard-split 2` and `--device "<udid1>,<udid2>"`, and the unit tests ran with the first UDID only.
    4. **Full, with `FACTORY_SLOT_SIMULATORS=1`:** no `--shard-split`.
    5. **`--red .maestro/a.yaml`:** unchanged from today's behavior.
  
  It prints one pass or FAIL line per case and exits non-zero on any FAIL.
- [ ] **Step 2: Run** `sh scripts/test-verify.sh`. Expected: cases 1 to 3 FAIL.
- [ ] **Step 3: Implement in `verify.sh`.**
  - Parse `--only` like `--red`.
  - Read `FACTORY_SLOT_SIMULATORS` as slot numbers. Map each to `factory-sim-<n>`'s UDID, with the existing `simulator_named`. The first is the device the build and unit tests use, as `udid` is today.
  - In full mode with two or more, boot and install on each, then run one `maestro test --shard-split <n> --device "<list>" --format junit --output "$report"`.
  - Keep comments short, as the file's style is.
- [ ] **Step 4: Run** the test. Expected: all pass.
- [ ] **Step 5: Check sharding for real** on this MacBook. Use a scratch worktree of my-favorite-thing with the new `verify.sh` copied in, and run `FACTORY_SLOT_SIMULATORS=1,2 ./verify.sh`. Expected: exit 0, and `build/verify/report.xml` holds one testcase per flow (37 at the time of writing). If Maestro writes one report per shard, merge them into `report.xml` and rerun.
- [ ] **Step 6: Update `factory.yaml`** to the spec's workflow (verify on `check/verify-flows`, `full` on `check/verify-full`, `full: develop` in `on_fail`). Update `README.md`'s `verify.sh` row to name the three modes.
- [ ] **Step 7: Commit, push the branch, open a PR into `main`.** Title: `feat(verify): add --only and sharding, verify rounds by flow`. Don't merge it: it waits for the rollout.

### Task 6: Prompts and docs

**Files:**
- Modify: `modules/agent/dev/prompt.md`, `modules/agent/dev/fix.md`, `modules/agent/review/prompt.md`, `README.md`
- Test: `tests/fix_loop.rs`

- [ ] **Step 1: Write the failing assertions.**
  - In `a_scoped_round_runs_only_the_issues_flows`, `codex.prompt.1` contains "runs this issue's flows each round", and the review prompt (`claude` prompt file for review) contains "the whole suite runs once after this review".
- [ ] **Step 2: Run** that test. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - In the dev prompts, where they say the engine runs every flow, say: "After you finish, the engine builds, runs the unit tests, and runs this issue's flows each round. After the review approves, the whole suite runs once, and a failure comes back to you."
  - In the review prompt, the line on what `./verify.sh` ran says: "this round ran the issue's flows, and the whole suite runs once after this review."
  - In `README.md`, list both new modules where built-in modules are listed, and give the workflow example with them. In the verify contract section, describe `--only`, `FACTORY_SLOT_SIMULATORS` and carried flows.
- [ ] **Step 4: Run** `cargo test`, then `cargo clippy --all-targets`. Expected: all pass, 0 warnings.
- [ ] **Step 5: Commit** `docs(engine): describe scoped rounds and the full run`
