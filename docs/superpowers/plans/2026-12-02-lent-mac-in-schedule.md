# The Lent Mac in the Schedule Screen Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Factory.app's Schedule screen shows each lent Mac, with a Lend switch that pauses it and a Check now button. The engine keeps the pause setting, the Mac's last answer, and who is using it.

**Architecture:**
- **Engine (Tasks 1 and 2):** `RemoteHost` gains `paused`. `remote.rs` keeps two small files per host under `<home>/remote/`: the last answer, and the run using the Mac. `shards::lend` honours the pause and writes both files. `factory remote pause` and `resume` set the flag.
- **API (Task 2):** `/v1/schedule` lists the lent Macs, and three POST endpoints pause, resume and check.
- **App (Task 3):** a row in the Schedule screen's Pools section.

**Tech Stack:** Rust (`src/engine/config.rs`, `remote.rs`, `shards.rs`, `api.rs`, `src/main.rs`), Swift (`app/Sources/FactoryApp/Models.swift`, `Schedule.swift`, `AppModel.swift`), tests in `tests/flows_run.rs`, `src/engine/api.rs`, `app/Tests/FactoryAppTests/ModelTests.swift`.

**Spec:** `docs/superpowers/specs/2026-12-02-lent-mac-in-schedule-design.md`

## Global Constraints

- **Config:** `RemoteHost` gains `#[serde(default, skip_serializing_if = "std::ops::Not::not")] pub paused: bool`. A config without it loads unchanged.
- **Files,** with `<host>` as configured, such as `jae-macbook.local`:
  - `<home>/remote/<host>.json`, the last answer: `{"at": <unix secs>, "lendable": <bool>, "why": <string or null>, "probe": <Probe or null>}`
  - `<home>/remote/<host>.use.json`, the run using the Mac: `{"repo": <string>, "number": <u64>, "since": <unix secs>, "pid": <u32>}`

  Both are written whole, through a temporary file and a rename. The use file counts only while its `pid` is alive, checked with `/bin/kill -0 <pid>`.
- **Log line for a paused host:** `<step>: <host> not lent: paused`, noted before its lock is taken or it is contacted.
- **API:**
  - `GET /v1/schedule` gains `"lent": [{"host", "user", "slots", "paused", "last", "in_use"}]`, one per configured host, in config order.
  - `POST /v1/remote/<host>/pause` and `/resume`: 200 `{"ok": true, "paused": <bool>}`, or 404 for a host that isn't configured.
  - `POST /v1/remote/<host>/check`: 200 `{"ok": true, "in_use": {...}}` without contacting the Mac when it's in use. Otherwise 202 `{"ok": true, "checking": true}`, with the probe run on a thread that writes the last answer when done.
  - **Plan's call:** the spec's check answered with the record after up to 15 s. The API server serves one request at a time (`incoming_requests` in `api.rs`), so a 15 s answer would freeze every client. The result reaches the app through `/v1/schedule` instead.
- **App text, verbatim:**
  - the state line, by priority: `lent to <repo> #<n> · <time>`, `paused`, `not lent: <why> · <age>`, `lendable · checked <age>`, `not checked yet`
  - the switch's help: `Paused: full runs leave this Mac alone. To close it, turn off Remote Login on the Mac.`

  `<repo>` is the short repo name the screen already uses (`shortRepo`). `<time>` and `<age>` use the screen's existing `duration` formatting.
- **Writing:** no em or en dashes and no semicolon splices. Commit subjects 72 characters or fewer, in Conventional Commits form, with no Co-Authored-By trailer.

## Review Focus

1. **A run that crashed leaves a `.use.json` behind.** The schedule and the check endpoint must not report the Mac in use once that pid is dead. Pinned in Task 1.
2. **Pausing while a run uses the Mac** stops later runs, not the current share. The row keeps showing "lent to ..." until that share ends. Pinned in Task 1, and the README says so.
3. **An older engine, whose schedule has no `lent` key,** must still decode in the app, with no lent Macs. Pinned in Task 3.
4. **Host names contain dots** (`/v1/remote/jae-macbook.local/pause`), and a host that isn't configured answers 404. Pinned in Task 2.
5. **Two checks at once for one host** (two app windows, or the app and `factory remote check`) must not corrupt the last-answer file. The rename keeps it whole, and the later one wins. Check by reading.

---

### Task 1: The pause flag, the records, and the commands

**Files:**
- Modify: `src/engine/config.rs` (`paused`), `src/engine/remote.rs` (records, `set_paused`, `check_host` records and respects use), `src/engine/shards.rs` (`lend`), `src/main.rs` (`RemoteCommand::{Pause, Resume}`), `README.md` (the switch bullet and the two commands)
- Test: unit tests in `remote.rs`, `tests/flows_run.rs`, `tests/remote_setup.rs`

**Interfaces:**
- Produces, in `remote.rs`:
  - `#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)] pub struct LastAnswer { pub at: u64, pub lendable: bool, pub why: Option<String>, pub probe: Option<Probe> }`
  - `pub fn record_answer(home: &Path, host: &str, answer: &LastAnswer) -> Result<()>`
  - `pub fn last_answer(home: &Path, host: &str) -> Option<LastAnswer>`
  - `#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)] pub struct InUse { pub repo: String, pub number: u64, pub since: u64, pub pid: u32 }`
  - `pub fn mark_in_use(home: &Path, host: &str, repo: &str, number: u64) -> Result<InUseMark>`, where `InUseMark` deletes the file on `Drop`
  - `pub fn in_use(home: &Path, host: &str) -> Option<InUse>`, which is `None` when the file is missing or its pid is dead
  - `pub fn set_paused(home: &Path, host: &str, paused: bool) -> Result<bool>`, which returns false for a host that isn't configured
  - `pub fn check_now(home: &Path, host: &RemoteHost) -> LastAnswer`, used by `check_host` and by Task 2's thread: probe, compare, record, return

- [ ] **Step 1: Write the failing tests.**
  - **In `remote.rs`:**
    - `the_last_answer_round_trips`
    - `in_use_counts_only_while_its_pid_lives`:
      - with the test's own pid, `in_use` is `Some`
      - with a pid that is dead (spawn `true`, wait, use its pid), it's `None`
      - after the mark is dropped, the file is gone
    - `pause_and_resume_change_the_config`: `set_paused` on a configured host gives true, and `Config::load` shows `paused`. On an unknown host it gives false and the config is unchanged. A `paused: false` host's YAML has no `paused` key.
  - **In `tests/flows_run.rs`, with the lending bench and its config's entry `paused: true`:** `a_paused_host_is_not_contacted` expects:
    - exit 0
    - `full: m not lent: paused`
    - the stub ssh's argument log is empty
    - all Maestro calls on the Studio
  - **Also in `tests/flows_run.rs`:** `a_lent_run_leaves_its_answer_and_no_use` extends the existing lent case. After the run, `home/remote/m.json` has `"lendable": true`, and `home/remote/m.use.json` doesn't exist.
  - **Also in `tests/flows_run.rs`:** `a_host_not_lent_leaves_why`: with the MacBook stub's `xcodebuild` answering `27B60`, `m.json` has `"lendable": false` and `why` `Xcode 27B60 there, 27B52 here`.
  - **In `tests/remote_setup.rs`:** `pause_and_resume_from_the_command_line`:
    - `factory remote pause m` writes `paused: true` and exits 0
    - `resume` removes it
    - an unknown host exits 2 with `<host> is not in remote_simulators`
- [ ] **Step 2: Run** `cargo test --bin factory -- remote`, `cargo test --test flows_run -- paused answer`, and `cargo test --test remote_setup -- pause`. Expected: they fail (missing items or behavior).
- [ ] **Step 3: Implement.**
  - **In `lend`:**
    - skip a paused host before `try_acquire`
    - after each probe, `record_answer` with lendable or the `<why>`
    - for each host lent, keep an `InUseMark` in `Lent` (`repo` and `issue` from `RunFlows`, or `""` and 0 when not given), so it lives as long as the share
  - **`check_host`:**
    - when `in_use` is `Some`, print `in use by <repo> #<n>` and exit 0 without contacting the Mac
    - otherwise go through `check_now`
  - **README:** the switch bullet names the app's Lend switch and `factory remote pause|resume` for "don't use it for now", and Remote Login for "closed". Pausing takes effect from the next full run.
- [ ] **Step 4: Run** the same commands, then `cargo test` and `cargo clippy --all-targets`. Expected: all pass, 0 warnings.
- [ ] **Step 5: Commit** `feat(engine): pause a lent Mac, remember its last answer and use`

### Task 2: The API

**Files:**
- Modify: `src/engine/api.rs` (`schedule_json`, `route`)
- Test: unit tests in `api.rs`

**Interfaces:**
- Consumes: Task 1's `last_answer`, `in_use`, `set_paused` and `check_now`, and `Config::remote_simulators`.
- Produces: the endpoints and the `lent` key in Global Constraints.

- [ ] **Step 1: Write the failing tests,** with the existing `get` helper and `route` with `method: "POST"`:
  - `the_schedule_lists_each_lent_mac`:
    - the config has `remote_simulators: [{host: jae-macbook.local, user: r, slots: 3, paused: true}]`
    - there's a last-answer file and a use file with the test's own pid
    - `lent[0]` equals `{host, user, slots: 3, paused: true, last: {...}, in_use: {repo, number, since, pid}}`
  - `the_schedule_has_an_empty_lent_list_without_hosts`: `lent == []`.
  - `pause_and_resume_through_the_api`: POST `/v1/remote/jae-macbook.local/pause` gives 200 with `paused: true`, and the config shows it. `/resume` flips it back. `/v1/remote/nope.local/pause` gives 404.
  - `a_check_while_in_use_answers_without_contacting`: with a use file holding a live pid, POST `.../check` gives 200, and the body's `in_use.number` matches. Set `FACTORY_SSH` to a path that doesn't exist, so contacting the Mac would show up as a recorded failure.
- [ ] **Step 2: Run** `cargo test --bin factory -- api`. Expected: the new tests fail.
- [ ] **Step 3: Implement** the `lent` list in `schedule_json`, and the three routes. `check` spawns a `std::thread` that calls `check_now` and answers 202 at once.
- [ ] **Step 4: Run** `cargo test` and `cargo clippy --all-targets`. Expected: all pass, 0 warnings.
- [ ] **Step 5: Commit** `feat(api): list lent Macs, pause, resume and check them`

### Task 3: The app

**Files:**
- Modify: `app/Sources/FactoryApp/Models.swift` (`Schedule.lent`, `LentMac`, `LastAnswer`, `InUse`, `LentMac.stateLine(now:)`), `Schedule.swift` (the row), `AppModel.swift` (`setLending(_:on:)`, `checkLent(_:)`, `checking: Set<String>`)
- Test: `app/Tests/FactoryAppTests/ModelTests.swift`

**Interfaces:**
- Consumes: Task 2's JSON.
- Produces: `struct LentMac: Codable, Equatable, Identifiable { host, user, slots: Int, paused: Bool, last: LastAnswer?, inUse: InUse? }` (`in_use` mapped with CodingKeys), and `func stateLine(now: Double) -> String`.

- [ ] **Step 1: Write the failing tests:**
  - `testScheduleDecodesLentMacs`: a schedule JSON with one `lent` entry decodes.
  - `testScheduleWithoutLentDecodesEmpty`: an older engine's schedule, with no `lent` key, decodes with `lent == []`. Use `decodeIfPresent` with a default.
  - `testLentMacStateLines`: five cases giving exactly:
    - `lent to my-favorite-thing #176 · 4m`
    - `paused`
    - `not lent: not quiet: CPU 41% idle · 2m`
    - `lendable · checked 1m`
    - `not checked yet`

    Match the `duration` output the screen already uses. Read it first and use its real strings.
- [ ] **Step 2: Run** `cd app && swift test`. Expected: the new tests fail to compile.
- [ ] **Step 3: Implement** the models, then the row under the existing pools in `Schedule.swift`:
  - name and `<slots> simulators`, with the same 110-point label column as `poolRow`
  - one tile per slot: filled with `in_use`'s issue while in use, dashed and empty otherwise
  - the state line
  - a `Toggle("Lend", isOn:)` that calls `setLending`, with the help text from Global Constraints as `.help`
  - a `Check now` button that shows a `ProgressView` while the host is in `checking`

  `checkLent` posts the check, then refreshes every 2 s until `last.at` changes or 20 s pass, then removes the host from `checking`.
- [ ] **Step 4: Run** `swift test`, then `./build-app.sh`, then `app/.build/release/FactoryApp --render /tmp/schedule.png --api <a stand-in engine> --screen schedule`. Use the existing stand-in engine pattern in the app's tests or README, with a schedule holding one lent Mac in use and one paused. Expected: the tests pass, and the render shows both rows.
- [ ] **Step 5: Commit** `feat(app): show lent Macs in the Schedule screen with a Lend switch`
