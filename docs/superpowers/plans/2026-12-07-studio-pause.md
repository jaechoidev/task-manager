# Studio Pause for Full Runs Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A switch that makes iPhone full runs give every flow to a lent Mac while one is lent, and run on the Studio as today when none is.

**Architecture:** A `here_paused` flag in the Studio's `config.yaml`, set by `factory remote pause|resume --here` and `POST /v1/here/pause|resume`, and reported by `/v1/schedule`. `shards::run_flows` reads it: when set, an iPhone full run always asks for lent Macs, and when one is lent the split leaves the Studio's simulators empty. The app shows it as a "Full runs" switch on the `simulator` pool's row.

**Tech Stack:** Rust (clap, serde), SwiftUI app under `app/`.

**Spec:** `docs/superpowers/specs/2026-12-07-studio-pause-design.md`

## Global Constraints

- The setting is `here_paused` in `config.yaml`, beside `remote_simulators`. Missing means false, and it is never written when false (`skip_serializing_if = "std::ops::Not::not"`), so a resumed Studio's config stays readable by an older engine, whose `Config` denies unknown fields.
- Command: `factory remote pause --here` and `factory remote resume --here`. A host and `--here` together are refused, and one of them is required.
- API: `POST /v1/here/pause` and `POST /v1/here/resume`, each answering `{"ok": true, "paused": <bool>}`. `/v1/schedule` adds a top-level `here_paused`.
- The no-lend line, exactly: `<label>: this Mac is paused, but no Mac was lent, so the flows run here`, where `<label>` is the step, as `full`.
- The app switch's label is `Full runs`, on when not paused. Its help, exactly: `Off: iPhone full runs give every flow to a lent Mac while one is lent, and run here when none is.`
- Unchanged: a lost share, a simulator with no result, and a flow Maestro couldn't drive there run on the Studio afterwards. An iPad full run never asks for a lent Mac. Each issue's checks and the app build are untouched.
- Prose (README, comments, output): no em-dashes, no semicolons joining sentences.

## Review Focus

- A share lost while the Studio is paused: its flows still run on the Studio's simulators, which the run kept. Test: `a_paused_studio_still_reruns_a_lost_share_here` (Task 2).
- An iPad full run while the Studio is paused: runs here and never contacts the Mac. Test: `a_paused_studio_runs_an_ipad_run_here` (Task 2).
- A run where the Studio ran no flows must not record an extra time for the lent Mac, which needs the Studio's own reports to compare. Asserted in `a_paused_studio_gives_every_flow_to_the_lent_mac` (Task 2).
- A Studio paused, then resumed, leaves no `here_paused` line, so rolling the engine back can still load the config. Asserted in `here_paused_round_trips_and_is_not_written_when_false` (Task 1).
- A run with no more flows than the Studio's simulators still asks the Mac while the Studio is paused. Test: `a_paused_studio_asks_even_for_few_flows` (Task 2).

---

### Task 1: The setting, the command and the API

**Files:**
- Modify: `src/engine/config.rs` (the `Config` struct, the header in `save`, tests)
- Modify: `src/engine/remote.rs` (beside `set_paused`)
- Modify: `src/main.rs` (`RemoteCommand::Pause` and `Resume`, and their handler)
- Modify: `src/engine/api.rs` (routes, `schedule_json`, tests)
- Modify: `README.md` (the `remote` row of the commands table, the API table rows after `/v1/remote/<host>/resume`)
- Test: `src/engine/config.rs`, `tests/remote_setup.rs`, `src/engine/api.rs`

**Interfaces:**
- Produces: `Config::here_paused: bool`, and `pub fn set_here_paused(home: &Path, paused: bool) -> Result<()>` in `src/engine/remote.rs`.

- [ ] **Step 1: Write the failing tests**

In `src/engine/config.rs`'s tests:

```rust
#[test]
fn here_paused_round_trips_and_is_not_written_when_false() {
    // home: a fresh temp folder, as the test above makes one
    std::fs::write(home.join("config.yaml"), "here_paused: true\nremote_simulators:\n  - { host: m, user: r, slots: 3 }\n").unwrap();
    let mut config = Config::load(&home).unwrap();
    assert!(config.here_paused);
    config.save(&home).unwrap();
    assert!(Config::load(&home).unwrap().here_paused);
    config.here_paused = false;
    config.save(&home).unwrap();
    assert!(!std::fs::read_to_string(home.join("config.yaml")).unwrap().lines().any(|line| line.starts_with("here_paused")));
}
```

In `tests/remote_setup.rs`, after `pause_and_resume_from_the_command_line`:

```rust
#[test]
fn pause_and_resume_here_from_the_command_line() {
    let bench = Bench::new("pause-here");
    fs::write(bench.path("home/config.yaml"), "remote_simulators: [{ host: m, user: r, slots: 3 }]\n").unwrap();
    let paused = bench.studio(&["remote", "pause", "--here"], None, &[]);
    assert_eq!(paused.status.code(), Some(0), "{}", text(&paused));
    assert!(fs::read_to_string(bench.path("home/config.yaml")).unwrap().contains("here_paused: true"));
    let resumed = bench.studio(&["remote", "resume", "--here"], None, &[]);
    assert_eq!(resumed.status.code(), Some(0), "{}", text(&resumed));
    assert!(!fs::read_to_string(bench.path("home/config.yaml")).unwrap().contains("here_paused"));
    assert_eq!(bench.studio(&["remote", "pause", "m", "--here"], None, &[]).status.code(), Some(2));
    assert_eq!(bench.studio(&["remote", "pause"], None, &[]).status.code(), Some(2));
}
```

In `src/engine/api.rs`'s tests:

```rust
#[test]
fn pause_and_resume_here_through_the_api() {
    let (home, context) = lent_home("here-pause", "{ host: jae-macbook.local, user: r, slots: 3 }");
    let (status, body) = post(&context, "/v1/here/pause");
    assert_eq!((status, body["paused"].as_bool()), (200, Some(true)), "{body}");
    assert!(Config::load(&home).unwrap().here_paused);
    assert_eq!(get(&context, "/v1/schedule").1["here_paused"], true);
    let (status, body) = post(&context, "/v1/here/resume");
    assert_eq!((status, body["paused"].as_bool()), (200, Some(false)), "{body}");
    assert_eq!(get(&context, "/v1/schedule").1["here_paused"], false);
}
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --bin factory here_paused` then `cargo test --test remote_setup pause_and_resume_here`
Expected: compile errors for the missing `here_paused` field, then the CLI test failing on `--here`.

- [ ] **Step 3: Implement**

- `Config::here_paused`, `#[serde(default, skip_serializing_if = "std::ops::Not::not")]`, with a doc comment, and a header line in `save`: `# here_paused: iPhone full runs give every flow to a lent Mac while one is lent.`
- `remote::set_here_paused(home, paused)`: load, set, save.
- `RemoteCommand::Pause` and `Resume` take `host: Option<String>` and `#[arg(long)] here: bool`, with a clap group making exactly one required. The handler for `--here` prints, for pause, `This Mac is paused: iPhone full runs give every flow to a lent Mac while one is lent, and run here when none is`, and for resume, `This Mac runs full runs' flows again`.
- API route `("POST", ["v1", "here", action @ ("pause" | "resume")])`, and `"here_paused": config.here_paused` in `schedule_json`'s answer.
- README: the `remote` row names `pause --here`, and two API rows for `/v1/here/pause` and `/v1/here/resume`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --bin factory here_paused && cargo test --bin factory pause_and_resume_here && cargo test --test remote_setup`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/engine/config.rs src/engine/remote.rs src/main.rs src/engine/api.rs tests/remote_setup.rs README.md
git commit -m "feat(engine): pause the Studio's share of full runs"
```

### Task 2: The split leaves the paused Studio out while a Mac is lent

**Files:**
- Modify: `src/engine/shards.rs` (`run_flows`, from `let wanted` to `let lists`)
- Modify: `README.md` (the "Lending a Mac's simulators" section)
- Test: `tests/flows_run.rs`

**Interfaces:**
- Consumes: `Config::here_paused` from Task 1.

- [ ] **Step 1: Write the failing tests**

In `tests/flows_run.rs`, a helper and five tests. `FULL` gives the Studio `U1,U2`, `PAST` times a 60, b 50, c 40, d 30.

```rust
/// The bench with the past times, the MacBook lent and the Studio paused.
fn paused_bench(name: &str) -> Bench {
    let bench = Bench::new(name);
    bench.history(PAST);
    fs::write(bench.path("home/config.yaml"), "here_paused: true\nremote_simulators: [{ host: m, user: r, slots: 3 }]\n").unwrap();
    bench
}

#[test]
fn a_paused_studio_gives_every_flow_to_the_lent_mac() {
    let bench = paused_bench("here-paused");
    let (output, text) = bench.run(FULL, &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: 4 flows, about 70 s each on 3 simulators (0 here, 3 lent by m)"), "{text}");
    assert!(bench.calls().is_empty(), "{:?}", bench.calls());
    assert!(all_flows_in(&bench.mac_calls()), "{:?}", bench.mac_calls());
    assert_eq!(bench.report().matches("status=\"SUCCESS\"").count(), 4);
    let history: serde_json::Value = serde_json::from_str(&fs::read_to_string(bench.path("home/flow-times/o__r.json")).unwrap()).unwrap();
    assert_eq!(history["extra"]["m"].as_array().map_or(0, Vec::len), 0, "{history}");
}

#[test]
fn a_paused_studio_asks_even_for_few_flows() {
    let bench = paused_bench("here-few");
    // Two flows on two simulators here: today the run wouldn't ask.
    let (output, text) = bench.run(&["--devices", "U1,U2", "--repo", "o/r", "--step", "full", ".maestro/a.yaml", ".maestro/b.yaml"], &[]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("(0 here, 2 lent by m)"), "{text}");
    assert!(bench.calls().is_empty(), "{:?}", bench.calls());
}

#[test]
fn a_paused_studio_runs_here_when_no_mac_is_lent() {
    let bench = paused_bench("here-none");
    let (output, text) = bench.run(FULL, &[("STUB_SSH", "refused")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("full: this Mac is paused, but no Mac was lent, so the flows run here"), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
}

#[test]
fn a_paused_studio_still_reruns_a_lost_share_here() {
    let bench = paused_bench("here-lost");
    let (output, text) = bench.run(FULL, &[("STUB_SSH", "drop-after-start"), ("STUB_MAC_SLEEP", "3")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(stdout(&output).contains("so its 4 flows run here"), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
    assert_eq!(bench.report().matches("status=\"SUCCESS\"").count(), 4);
}

#[test]
fn a_paused_studio_runs_an_ipad_run_here() {
    let bench = paused_bench("here-ipad");
    let (output, text) = bench.run(FULL, &[("FACTORY_SIMULATOR", "ipad")]);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(all_flows_in(&bench.calls()), "{:?}", bench.calls());
    assert!(bench.log("log/ssh").is_empty(), "{:?}", bench.log("log/ssh"));
}
```

Today's split, with the Studio not paused, stays pinned by the existing lending tests, such as `a_lent_host_runs_its_share_and_one_report_comes_back`.

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --test flows_run paused_studio`
Expected: the first, second and fourth FAIL (flows ran here, no `0 here` line), the third FAILS on the missing line, the iPad one may already pass.

- [ ] **Step 3: Implement in `run_flows`**

- Read `here_paused` with `Config::load(&home)`, false when it can't load (lending notes its own error).
- `wanted` becomes: an iPhone run (`may_lend`), with at least one flow, and either `here_paused` or more flows than devices.
- After `lend`, when `here_paused` and the run may lend and `lent` is empty, `note` the no-lend line from Global Constraints.
- When `here_paused` and `lent` is not empty, split only over the lent places: call `split_weighted` with the lent places' speeds and starts, then put the result back so `lists` still has one entry per place, the Studio's first and empty. Everything after it (`used`, `lists[..opts.devices.len()]`, the reruns) relies on that shape.
- README, in "Lending a Mac's simulators": a bullet on the Studio's pause, its command and switch, the condition, and what still runs on the Studio.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test flows_run`
Expected: PASS, the existing lending tests included.

- [ ] **Step 5: Commit**

```bash
git add src/engine/shards.rs tests/flows_run.rs README.md
git commit -m "feat(engine): give a paused Studio's flows to a lent Mac"
```

### Task 3: The app's switch

**Files:**
- Modify: `app/Sources/FactoryApp/Models.swift` (`Schedule` and its decoder)
- Modify: `app/Sources/FactoryApp/AppModel.swift` (beside `setLending`)
- Modify: `app/Sources/FactoryApp/Schedule.swift` (`SchedulePane`, `poolRow`)
- Modify: `app/Sources/FactoryApp/App.swift` (the `SchedulePane` call)
- Test: `app/Tests/FactoryAppTests/ModelTests.swift`

**Interfaces:**
- Consumes: `/v1/schedule`'s `here_paused` and `POST /v1/here/pause|resume` from Task 1.
- Produces: `Schedule.herePaused: Bool`, `AppModel.setHere(on: Bool) async`, `SchedulePane.setHere: (Bool) -> Void`.

- [ ] **Step 1: Write the failing tests**

```swift
func testScheduleDecodesHerePaused() throws {
    let json = """
    {"now": 1000, "schedulers": [], "pools": [], "out": [], "quota": [], "lent": [], "here_paused": true}
    """
    let schedule = try JSONDecoder.api.decode(Schedule.self, from: Data(json.utf8))
    XCTAssertTrue(schedule.herePaused)
}

func testScheduleWithoutHerePausedIsNotPaused() throws {
    // An engine from before the Studio's pause answers without the key.
    let schedule = try JSONDecoder.api.decode(Schedule.self, from: Data(scheduleJSON.utf8))
    XCTAssertFalse(schedule.herePaused)
}
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cd app && swift test --filter HerePaused`
Expected: FAIL to compile, no `herePaused`.

- [ ] **Step 3: Implement**

- `Schedule.herePaused: Bool = false`, decoded with `decodeIfPresent`, as `lent` is.
- `AppModel.setHere(on:)` posts `here/resume` or `here/pause`, as `setLending` posts, with the notices `This Mac runs full runs' flows again.` and `This Mac is paused: iPhone full runs give every flow to a lent Mac while one is lent.`, then refreshes.
- In `poolRow`, for the pool named `simulator` and only when `schedule.lent` is not empty (my call: without a lent Mac the switch does nothing), a `Toggle("Full runs", ...)` with `.toggleStyle(.switch)` and the help from Global Constraints, bound to `!schedule.herePaused` and calling `setHere`.
- `App.swift` passes `setHere: { on in Task { await model.setHere(on: on) } }`.
- The app has no test seam for its posts (`setLending` has none either), so the switch is checked by building: `./build-app.sh`.

- [ ] **Step 4: Run the tests and build**

Run: `cd app && swift test && ./build-app.sh`
Expected: tests PASS, the build ends with the app at `app/build/Factory.app`.

- [ ] **Step 5: Commit**

```bash
git add app/Sources/FactoryApp app/Tests/FactoryAppTests/ModelTests.swift
git commit -m "feat(app): switch the Studio's share of full runs"
```
