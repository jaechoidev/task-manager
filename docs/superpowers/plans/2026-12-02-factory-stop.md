# factory stop Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `factory stop <n>` and `POST /v1/issues/{owner}/{name}/{n}/stop` end a running issue cleanly and leave it `stopped`, resumable by `factory run <n>` and restartable by `factory retry <n>`.

**Architecture:** `factory run` leaves its pid next to its issue lock. A new `engine::stop` module freezes that process, lists its process tree with `ps`, kills the run and every child process group, then writes the stopped state while holding the issue lock. The scheduler and the API learn the new status.

**Tech Stack:** Rust, `/bin/kill` and `/bin/ps` (no new crates), SQLite state store, scenario tests in `tests/fix_loop.rs` with stand-in `gh`, `codex` and `claude` scripts.

**Spec:** `docs/superpowers/specs/2026-12-02-factory-stop-design.md`

## Global Constraints

- Status string `stopped`. API `state` for it: `needs-a-person`. `waits_on`: `stopped by hand at <stage>`.
- Stop adds label `blocked`, removes `in-progress`, leaves `today`. Worktree, branch and pull request are kept.
- Child groups get TERM, then KILL after 5 s.
- Endpoint answers 200 stopped, 409 not running, 500 error, each with `"log"`.
- `cargo test` and `cargo clippy --all-targets` clean.
- Commit subjects: Conventional Commits, 72 characters or fewer. No Co-Authored-By trailer, no "Generated with Claude Code" line. No em or en dashes and no semicolon splices in any text, code comments included.

## Review Focus

1. Stopping an issue twice, or one already stopped: the second says it is not running and exits 1. Test in Task 3.
2. The issue lock held by a process that left no pid note (`factory drop`, or a run from an older binary): stop refuses with a clear error and kills nothing. Test in Task 3.
3. `factory retry` after a stop starts from nothing, not from the stopped step. Test in Task 3.
4. A grandchild in the agent's process group (Maestro under `verify.sh`) is gone after a stop. The stand-in agent starts one. Test in Task 3.
5. The scheduler sees the run die before the row says `stopped`. The `.stopping` marker covers it. Test in Task 4.

---

### Task 1: The run leaves its pid next to its issue lock

**Files:**
- Modify: `src/engine/lock.rs` (new functions, test)
- Modify: `src/engine/mod.rs:2203` (`run`), `src/engine/mod.rs:2649` (`drop_issue`)

**Interfaces:**
- Produces: `lock::note_pid(home: &Path, name: &str, held: &mut Held) -> Result<()>` writes `locks/<safe name>.pid` holding this process's id, removed when `held` drops. `lock::noted_pid(home: &Path, name: &str) -> Option<u32>`. `lock::note_path(home: &Path, name: &str, extension: &str) -> PathBuf`.
- Produces: `engine::issue_lock(repo: &str, number: u64) -> String`, the name `issue-<repo_dir_name>-<n>` that `run` and `drop_issue` already build inline. Both switch to it.

- [ ] **Step 1: Write the failing test** `a_pid_note_lasts_as_long_as_the_lock` in `lock.rs`: take `issue o/r#7` with `try_acquire`, `note_pid` it, assert `noted_pid` is `Some(std::process::id())` and the `.pid` file exists, drop the lock, assert `noted_pid` is `None`. A `.pid` file must not show in `holders()`.
- [ ] **Step 2: Run** `cargo test --lib lock::` and see it fail to compile.
- [ ] **Step 3: Implement** the three functions. In `run`, right after the issue lock is taken: `note_pid` it, and remove a leftover `.stopping` marker for this issue (`lock::note_path(.., "stopping")`) so an old stop never labels a later end.
- [ ] **Step 4: Run** `cargo test --lib lock::` and see it pass.
- [ ] **Step 5: Commit** `feat(engine): note a run's pid next to its issue lock`

### Task 2: A stopped row reads as needing a person, and a run resumes it

**Files:**
- Modify: `src/engine/api.rs:68` (`describe`), `src/engine/api.rs:352` (`/v1/blocked`), its tests
- Modify: `src/engine/mod.rs` (`blocked`, and the interrupted-run match in `run`)

**Interfaces:**
- Produces: `describe` maps status `stopped` to `("needs-a-person", "stopped by hand at <stage>")`, checked before `failed`.

- [ ] **Step 1: Write the failing test** `a_stopped_issue_needs_a_person` in `api.rs`: `start_issue` 9 then `set_stage("o/r", 9, "develop", "stopped", Some("stopped by hand"))`. Assert `/v1/issues` gives `state == "needs-a-person"`, `waits_on == "stopped by hand at develop"`, `status == "stopped"`, and `/v1/blocked` lists issue 9.
- [ ] **Step 2: Run** `cargo test --lib api::` and see it fail.
- [ ] **Step 3: Implement** `describe` and `/v1/blocked` (`failed` or `stopped`). `factory blocked` lists stopped rows too: `stopped by hand at <stage>`, and `next: \`factory run <n>\` picks it up at <stage>, \`factory retry <n>\` starts it over, \`factory drop <n>\` takes it off the queue`. In `run`, the interrupted match accepts `"running" | "waiting" | "stopped"`.
- [ ] **Step 4: Run** `cargo test --lib` and see it pass.
- [ ] **Step 5: Commit** `feat(engine): read a stopped issue as needing a person`

### Task 3: `factory stop <n>`

**Files:**
- Create: `src/engine/stop.rs`
- Modify: `src/engine/mod.rs` (`pub mod stop;`), `src/main.rs` (`Top::Stop { issue, repo_dir }`)
- Test: `tests/fix_loop.rs`

**Interfaces:**
- Consumes: Task 1's `note_pid`, `noted_pid`, `note_path`, `issue_lock`. `super::label`, `super::repo_name`.
- Produces: `stop::stop(repo_dir: &Path, number: u64) -> Result<bool>`: `Ok(true)` stopped, `Ok(false)` not running (exit 1), `Err` otherwise (exit 2).
- Produces: `stop::stopping(home: &Path, repo: &str, number: u64) -> bool`, true while the `.stopping` marker exists.
- Produces: `fn targets(table: &[Proc], root: u32) -> (Vec<u32>, Vec<u32>)` where `struct Proc { pid: u32, ppid: u32, pgid: u32, zombie: bool }`: every process group under `root` other than root's own, and the pids under `root` that share root's group.

Order inside `stop` when the lock is held: read the pid (the note holds the pid and its `ps` start time, and a note whose process is gone or was replaced names nobody: bail, kill nothing). Write the marker with the stopper's pid. `kill -STOP <pid>`. Read `ps -axo pid=,ppid=,pgid=,stat=`, compute `targets`, and refuse (with `kill -CONT`) when the stopper itself is under the run. `kill -KILL <pid>`. TERM the groups (`kill -TERM -- -<pgid>`) and the loose pids, wait up to 5 s while any of them has a non-zombie process, KILL what is left. Only then poll `try_acquire` on the issue lock for up to 10 s. With it held: remove the run's pid note, read the row again and leave a row that already ended as it is. Remove the worktree's stale `index.lock` (`git rev-parse --git-dir` in the worktree). Write the row (`set_stage(repo, n, stage, "stopped", Some("stopped by hand"))`), the labels and a one-line comment. Remove the marker. (Revised after the branch review: the groups now end before the lock wait, as the spec says.) When the lock is free: a `running` or `waiting` row gets the same row, labels and comment. Any other row: print `issue #<n> is not running: it is <state>` and return `Ok(false)`.

- [ ] **Step 1: Add a `hang` mode to the stand-in `CODEX`.** It starts `sleep 300 &` in its own group, writes `$$ $!` to `$STUB_DIR/hang.pids`, touches `$STUB_DIR/hang.ready`, then `wait`s.
- [ ] **Step 2: Write the failing unit test** `targets_are_the_groups_under_the_run` in `stop.rs`: root 100 in group 50 (the scheduler's), children 101 (group 101, agent), 102 (group 50, a `git` call), grandchild 103 under 101 (group 101), 104 under 103 in its own group 104, an unrelated 200 in group 101's sibling. Expect groups `[101, 104]`, loose `[102]`.
- [ ] **Step 3: Write the failing scenario tests** in `fix_loop.rs`, each starting `factory run 7 --no-pr` with `spawn` and waiting for `hang.ready`:
  - `stop_ends_a_running_issue_and_run_picks_it_up_where_it_stopped`: `factory stop 7` succeeds and says it stopped at `develop`. The spawned run has exited, both pids in `hang.pids` are no longer running, the issue lock can be taken, `gh.calls` has `DELETE .../labels/in-progress` and a `POST .../labels` whose body names `blocked`, the worktree still exists, and `factory blocked` shows `stopped by hand at develop`. Then `factory run 7 --no-pr` with `STUB_DEV=right-first-time` succeeds with `resuming run` and `at 'develop'`.
  - `stopping_twice_says_the_second_time_it_is_not_running`: a second `factory stop 7` exits 1 with `is not running`.
  - `retry_after_a_stop_starts_over`: after the stop, `factory run 7 --no-pr --restart` (what retry runs) succeeds without `resuming run`.
  - `stop_marks_a_parked_issue_stopped`: park it as `an_issue_parks_when_nobody_has_quota_and_continues_where_it_stopped` does, `factory stop 7` succeeds, `factory blocked` shows it.
  - `stop_kills_nothing_when_the_lock_holder_left_no_pid`: hold `issue-o__r-7.lock` in the test with no `.pid` note and a `start_issue` row in `running`. Stop exits 2 with `left no note`.
- [ ] **Step 4: Run** `cargo test --test fix_loop stop` and `cargo test --lib stop::` and see them fail.
- [ ] **Step 5: Implement** `stop.rs` and the `Stop` command (`/// Stop an issue the engine is running, and keep it for a person`).
- [ ] **Step 6: Run** both again and see them pass.
- [ ] **Step 7: Commit** `feat(engine): factory stop ends a running issue`

### Task 4: The scheduler leaves a stopped issue alone

**Files:**
- Modify: `src/engine/queue.rs` (parked drain, run end)
- Test: `tests/fix_loop.rs`

**Interfaces:**
- Consumes: `stop::stopping`, `Store::issue`.

When a run ends: after the parked check, if `stop::stopping` is true or the row's status is `stopped`, print `  <tag> <key> stopped by hand at <stage> after <n> s`, do not count it failed, and with `watch` remove it from `tried`. Before the parked drain: a parked issue whose row is no longer `waiting` leaves the parked list with `  <tag> <key> was stopped while parked`, and with `watch` leaves `tried`.

- [ ] **Step 1: Write the failing tests:**
  - `the_queue_says_a_stopped_issue_stopped_and_does_not_count_it_blocked`: one issue labelled `today`, `factory queue` spawned with `STUB_DEV=hang`, stop it once `hang.ready` exists. The queue's output has `#7 a stopped by hand at develop` and `Blocked: none`.
  - `a_parked_issue_that_is_stopped_is_not_resumed_by_the_queue`: `factory queue` spawned with `STUB_DEV=limit-once`, `FACTORY_RATE_WAIT_SECONDS=8`, `FACTORY_PARK_AFTER_SECONDS=1`. Once its output says `parked after`, `factory stop 7`. The queue ends with `#7 a was stopped while parked`, and `codex.count` stays 1.
- [ ] **Step 2: Run** `cargo test --test fix_loop queue` and see the two fail.
- [ ] **Step 3: Implement** both checks in `queue.rs`.
- [ ] **Step 4: Run** them again and see them pass.
- [ ] **Step 5: Commit** `feat(engine): the scheduler leaves a stopped issue alone`

### Task 5: The stop endpoint, and the docs

**Files:**
- Modify: `src/engine/api.rs:447` and its tests, `README.md:22`, `README.md:266`, `README.md:315`

**Interfaces:**
- Consumes: `factory stop`'s exit codes from Task 3.

- [ ] **Step 1: Write the failing test** `stop_answers_by_what_factory_stop_said`: a `Context_` whose `program` is a script in the test home that writes its arguments to a file and exits with the code in a file the test sets. A row for `o/r#7` and `repos` mapping `o/r` to the home. Exit 0 gives 200 with `ok: true` and a `log`, exit 1 gives 409, exit 2 gives 500. The arguments were `stop 7 --repo-dir <dir>`.
- [ ] **Step 2: Run** `cargo test --lib api::` and see it fail with 404.
- [ ] **Step 3: Implement** `stop` alongside `drop`, synchronous, mapping 0, 1, other to 200, 409, 500. README: add `factory stop <issue> --repo-dir <checkout>` to the command list, a sentence after line 266 on what stop does and how to go on, and the endpoint row.
- [ ] **Step 4: Run** `cargo test` and `cargo clippy --all-targets` and see both clean.
- [ ] **Step 5: Commit** `feat(api): stop an issue through the local API`
