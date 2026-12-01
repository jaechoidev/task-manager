# Merge Queue Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The full run and the merge happen one issue at a time per project, on the latest base branch, under the project's merge lock.

**Architecture:** The run takes the existing `merge-<repo>` lock when it reaches the full-run check of a scoped workflow with a `github` block. It holds the lock through `pr`, `github` and `merge`, and lets it go on any outcome but `Pass`. Under the lock it merges the base branch in without sending the run back.

**Tech Stack:** Rust (`src/engine/mod.rs`, `src/engine/lock.rs`), scenario tests in `tests/fix_loop.rs`.

**Spec:** `docs/superpowers/specs/2026-12-01-merge-queue-design.md`

## Global Constraints

- **The queue applies only when three things hold:** the workflow has a `github` block, its verify plan is `VerifyPlan::IssueFlowsThenAll` (scoped rounds, then a full run), and the step being run is that full-run check (`step.def.runs_every_flow()`).
- **The lock:** the same `merge-<repo>` lock `merge()` uses, via `lock::acquire`. It's taken before any simulator slot, and `merge()` doesn't take it again while the run holds it.
- **Under the lock, the base branch is merged in first:**
  - A clean merge continues to the full run, with no `Outcome::Again`.
  - A conflict lets the lock go and is handled as `sync()` handles it today.
- **Release:** after `merge` passes, and whenever any step's outcome is anything but `Pass` (`Rework`, `Again`, `Stop`, an error, `Parked`).
- **Log lines:**
  - while waiting: `  <step>: waiting in the merge queue for <owner/name>`
  - on entering: `  <step>: in the merge queue for <owner/name>`
- Writing style: no em or en dashes, no semicolon splices. Commit subjects 72 chars or fewer, Conventional Commits, no Co-Authored-By trailer.

## Review Focus

1. **A run that ends any way while holding the lock** must let it go. In the same process, a second `lock::acquire` on a held lock would block forever. Pinned by the failed-full-run test.
2. **Lock order:** the merge lock is taken before the simulator slots in `check()`, never after. Check by reading.
3. **An old workflow** (`check/verify` every round, `VerifyPlan::EveryFlow`) never queues, even with a `github` block. Pinned by a test.
4. **A person merging into dev by hand while the lock is held:** `merge()`'s own look at the base branch still sends the run back. Check by reading. This is today's behavior.
5. **A cut-off or crashed run frees the lock,** because it's a file lock the OS releases. No code is needed, but keep the lock in a field that is dropped, never leaked.

---

### Task 1: The merge queue

**Files:**
- Modify: `src/engine/mod.rs`:
  - `Run`: a field `merge_turn: Option<lock::Held>`, and the scoped-plan flag.
  - `check()`: entering the queue.
  - `sync()`: split so the merge-in can continue without `Again`.
  - `merge()`: don't re-take the lock.
  - the step loop in `run()`: release.
- Modify: `README.md`, where `sync` and "One merge at a time per repository" are described.
- Test: `tests/fix_loop.rs`.

- [ ] **Step 1: Write the failing tests.** The workflow is `WORKFLOW_WITH_FULL_RUN` plus `github:\n  review_check: review\n`, called `QUEUED_WORKFLOW`.
  - **`the_full_run_goes_once_when_dev_moved_before_it`:**
    - Run `trial.run_to_github("base-moves", "green", &[])`. Then, in `verify.args`:
      - exactly one empty line (one full run).
      - exactly one line starting `--only` (no second scoped round).
    - `text` contains "in the merge queue for o/r".
    - `trial.json("merge.json")["sha"] == trial.pushed_head()`.
    - `trial.pushed()` contains the merge commit `merge: dev into factory/issue-7-a`.
  - **`a_failed_full_run_leaves_the_merge_queue`:**
    - Env `STUB_DEV=never-breaks`, `STUB_REVIEW=approve`, `STUB_FULL=no-report`, `STUB_GITHUB=green`, through `trial.factory(&[], &env)`.
    - The run succeeds, and "in the merge queue for o/r" appears twice. Before the fix it either repeats the full run through the old path, or hangs if the lock is never let go.
  - **`an_old_workflow_never_enters_the_merge_queue`:** `github_workflow(2)`, the old `check/verify` every round, with stub `right-first-time`. `text` doesn't contain "merge queue".
- [ ] **Step 2: Run** `cargo test --test fix_loop -- merge_queue full_run_goes_once`. Expected: the first test fails, counting two empty lines, and so does the second, with no queue line.
- [ ] **Step 3: Implement.**
  - **`fn in_merge_queue(&self) -> bool`** is true when all three Global Constraints conditions hold.
  - **In `check()`:** before the simulator slots, if `in_merge_queue()` and `merge_turn` is `None`:
    - take the lock, logging the waiting line through `on_wait` and setting the stage to waiting.
    - log the entering line.
    - merge the base branch in through the split-out part of `sync()`. A conflict returns its outcome.
  - **In `merge()`:** take the lock only when `merge_turn` is `None`.
  - **In the step loop:** set `merge_turn = None` after the step whose outcome isn't `Pass`, and after `merge` passes.
- [ ] **Step 4: Run** the same tests, then `cargo test` and `cargo clippy --all-targets`. Expected: all pass, 0 warnings.
- [ ] **Step 5: Update `README.md`:**
  - in the `sync` bullet: "Under a scoped workflow with a github block, the full run, the pull request and the merge hold the project's merge lock, so the full run happens once per merge on the latest base branch."
  - in "One merge at a time per repository": say the lock is held from the full run.
- [ ] **Step 6: Commit** `feat(engine): hold the merge lock from the full run to the merge`
