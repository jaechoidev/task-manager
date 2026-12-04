# Device profiles: one workflow per Apple device

Status: approved by Jae, 2026-12-04. Stage 1 built on feat/device-profiles, not merged.

## Why

Factory checks apps only on iPhone simulators, with Maestro, from the acceptance flows to the full run. BLNK-ViewRef will be an iPhone, iPad and Mac app, a PureRef-style reference board with a Metal canvas, and later projects may target other Apple devices.

Jae's direction, in Jae's own words: label an issue like `device:macos`, and when a `today` issue targets macOS, factory runs the macOS workflow. One label per issue only, "which means we need to make plan to label properly, and plan to break issues into per device per feature properly." Jae chose device profiles over one workflow that branches, and real Mac UI tests over a build-only Mac workflow.

What the research says (BLNK-ViewRef's doc "Canvas and macOS UI test tools", 2026-12-02):

- Maestro runs on iPhone and iPad simulators and nowhere else. It has no macOS support and no plan for it.
- XCUITest is the only first-party runner for a native Mac app. Apple supports UI automation on iOS, iPadOS, macOS, watchOS, tvOS and visionOS.
- A Mac UI test needs a logged-in, unlocked screen session and runs one at a time.
- No tool sees what Metal draws. The app exposes each canvas item as an accessibility element, and every runner reads those. This is the app's job, not factory's.

What the Studio spike showed (NEO, 2026-12-03, `~/scratch/mac-ui-spike` on the Studio):

- A macOS XCUITest ran unattended from a one-shot LaunchAgent in `gui/501`, the domain the factory service runs in, twice in a row, with no dialog or prompt. The only manual steps were Jae's two one-time commands: `sudo automationmodetool enable-automationmode-without-authentication` and `sudo DevToolsSecurity --enable`. Both are done on the Studio.
- Ad-hoc signing ("Sign to Run Locally") was enough. No Apple ID or certificate was needed.
- `build-for-testing` took 9 s. Each run of two tests took 16 s.
- A test for a missing feature failed cleanly: exit 65, and `xcresulttool get test-results summary` gave `failedTests 1` with the failure text `XCTAssertTrue failed - acceptance: canvas.missing missing`.
- A misspelled `-only-testing` name ran zero tests and exited 0 (`totalTestCount 0`, result `unknown`). So the exit code can't be trusted, and the tests that ran must be counted.
- Hand-made `NSAccessibilityElement` canvas items were found by identifier (element type Image), with correct frames, and clicks landed on the right item. Screenshots include the Metal content.
- The UI-test runner is sandboxed: results leave only through the `.xcresult` bundle.
- `-destination 'platform=macOS'` warns about two matching destinations, so it must be `platform=macOS,arch=arm64`.
- After a reboot the Studio has no screen session until someone logs in. Auto-login is off.
- Untested: whether a Mac UI test and the iPhone simulators can run at the same time.

## Goals

- **One device label per issue picks a device profile.** `device:<name>` names a profile in the project's `factory.yaml`. Factory runs that profile's workflow, with that profile's kind of acceptance test, on that profile's simulators or Mac slot.
- **Three profiles to start:**
  - `ios`, today's workflow on iPhone simulators
  - `ipad`, Maestro on iPad simulators
  - `macos`, XCUITest on the Studio's own screen session, one at a time
- **The same guarantees on every profile.** Acceptance tests are written before development by a different vendor, locked from the developer, must fail first (red), run each round, and run in full after the review. Accessibility IDs are checked the same way.
- **A device issue can't break another device's build.** Every profile's verify builds every device the project lists and runs the unit tests.
- **Plans carry the split.** Plan checking enforces one device label per issue. The planning skill teaches splitting each feature into one issue per device.
- **Projects with one device don't change.** BLNK-Swipe and BLNK-Tracker-Water keep working with no edits to their `factory.yaml` or plans.

## Non-goals

- Multi-touch gestures (pinch, rotate) through XCUITest on the iPhone and iPad simulators. That's stage 3, after this design ships.
- Watch, TV and Vision Pro profiles. The `xcuitest` kind is built so they can be added later, but none is designed here.
- Lending iPad flows or Mac tests to the MacBook. Only the `ios` profile lends.
- Pinning a gate runtime such as iOS 26.5. The pools keep using the newest runtime, as now.
- Pixel goldens and model-judged checks.
- Turning on auto-login on the Studio. That's Jae's call, noted under setup.
- The app's own canvas accessibility work. BLNK-ViewRef's plans cover it.

## Anti-goals

- **A developer that can change its own acceptance tests.** The XCUITest acceptance folder is locked like `.maestro/`.
- **A missing or misspelled test that passes.** Zero tests run is never a pass.
- **Two Mac UI tests at once,** or one while the Studio has no screen session.
- **A setup problem that costs the developer a fix round.** "The Studio has nobody logged in at the screen" isn't a code failure.
- **A device issue that skips checks without saying so.** The pull request says which device was checked and how.

## Constraints

- `factory.yaml` and plan files reject unknown fields, so an older engine rejects a newer `factory.yaml`. The engine ships before any project lists devices.
- The Studio runs macOS 27.2.1 and Xcode 27.2. The service runs as `jae` in `gui/501`.
- Each check's command today turns any nonzero exit into a fix round for the developer (`mod.rs` around 1589 to 1617). Only a timeout stops the issue.
- Locks are named pools in the machine's `config.yaml` (`pools`), one slot each unless set. Only the pool named `simulator` takes extra free slots (`mod.rs` around 1512).
- Plan `flows` entries are file names in `.maestro/`. Plan checking knows only `flows_dir` (`src/plan/validate.rs:13`).

## Approaches

- **A. Device profiles (chosen by Jae).** `factory.yaml` lists the devices. Each has a kind of acceptance test (`maestro` or `xcuitest`), its simulators or Mac slot, and optionally its own steps. The device label picks the profile. The engine's acceptance checks, red check and developer lock follow the profile's kind. It's broad engine work, but one mechanism, and a new device is a new profile.
- **B. One workflow that branches.** Every device runs today's steps, and factory passes the device to `verify.sh` and the prompts, which branch. There's less schema, but branching spreads through the script, the prompts and the engine's Maestro checks, and a device can't have different steps.
- **C. Project-owned Mac steps with no engine support (dropped).** Projects would write their own Mac modules. The engine's lock and ID checks wouldn't cover XCUITest files, so a developer could edit its own acceptance tests.

Within A, the acceptance language: Maestro where it runs (iPhone, iPad), XCUITest where it doesn't (Mac). That's the research doc's lean. Maestro is already wired in with sharding, lending and JUnit, and an in-repo YAML runner over XCUITest would be a new tool to keep up.

## Design

### Profiles in `factory.yaml`

A project lists its devices. Without `devices`, the project has one implicit `ios` profile, and nothing changes.

```yaml
workflow:            # the steps of every profile that doesn't give its own
  - acceptance: { module: agent/acceptance, vendor: claude }
  - red:        { module: check/acceptance-red }
  - develop:    { module: agent/dev, vendor: codex }
  - verify:     { module: check/verify-flows }
  - review:     { module: agent/review, vendor: claude }
  - full:       { module: check/verify-full }
devices:
  ios:   { acceptance: maestro, simulator: iphone }
  ipad:  { acceptance: maestro, simulator: ipad }
  macos:
    acceptance: xcuitest
    workflow:
      - acceptance: { module: agent/acceptance-xcuitest, vendor: claude }
      - red:        { module: check/acceptance-red-mac }
      - develop:    { module: agent/dev, vendor: codex }
      - verify:     { module: check/verify-mac }
      - review:     { module: agent/review, vendor: claude }
      - full:       { module: check/verify-mac-full }
```

- **Device names** are lowercase words: `ios`, `ipad`, `macos` for now.
- **`acceptance`** is `maestro` or `xcuitest`. It decides the acceptance folder, the file type, the checks on acceptance files, the developer lock and what red means (below).
- **`simulator`** is `iphone` or `ipad`, for simulator profiles. It names which simulators the profile's slots map to: `iphone` is today's `factory-sim-N`, and `ipad` is `factory-ipad-N`. Both draw on today's `simulator` pool (my call), so the Studio never runs more simulators at once than the pool allows. A `macos` profile has none.
- **`folder`** is optional: where the profile's acceptance files live. By default:
  - the first `maestro` device listed: `.maestro/`, as today
  - any other `maestro` device: `.maestro/<name>/`, such as `.maestro/ipad/`
  - an `xcuitest` device: `UITests/Acceptance/`
  - two `xcuitest` devices must set `folder` themselves
- **A `maestro` device's `folder`** must be `.maestro` or a path under `.maestro/`, made of plain parts (ASCII letters, digits, `-`, `_` and `.`, never `.` or `..` alone). So every device's flows stay under the developer's lock on `.maestro/` and out of the accessibility ID check's code search, with no new code for either.
- **`workflow`** is optional. Without it, the profile runs the top-level `workflow`. `on_fail`, `limits`, `github`, `judgment` and `summary` stay top-level and apply to every profile. A profile's step names must cover the ones `on_fail` names.
- **The engine checks the profiles** when it loads `factory.yaml`:
  - a `maestro` profile runs no XCUITest module
  - an `xcuitest` profile runs no Maestro module
  - every profile's workflow passes the checks `workflow` passes today, such as a full run after a scoped verify

### Labels and routing

- **`device:<name>` is a plan label** in a project that lists devices. `plan create` creates a missing `device:<name>` label on GitHub before using it, as it already does for others.
- **The engine reads the label** with the issue's other labels (`src/engine/issue.rs`) and picks the profile:
  - no device label: the first device listed, which is `ios` in a project without `devices`
  - a label naming a device that isn't listed, or two device labels: the issue stops before any step with that reason, blocked for a person
- **The run's log, the Schedule detail and the pull request** name the device, as in `device: macos (xcuitest, Mac slot)`.

### Acceptance kinds

The plan's `flows` field keeps its name and meaning: the issue's acceptance files, existing or `{file, new: true}`, as file names in the profile's acceptance folder.

**Each device's checks run only its own acceptance files** (my call). The iPhone full run runs the files directly in `.maestro/`, not those in `.maestro/ipad/`, and the iPad full run runs only `.maestro/ipad/`. This follows from one label per issue. If iPhone flows also had to pass on the iPad, an `ios` issue could break them without its own full run noticing, and the next `ipad` issue would fail on something outside its scope.

| | `maestro` | `xcuitest` |
|---|---|---|
| Folder (default) | `.maestro/`, or `.maestro/<name>/` | `UITests/Acceptance/` |
| One file | a flow, `name.yaml` | an XCTestCase class, `NameTests.swift`, whose class name is the file's stem |
| Checks on the writer's files | today's: flow-format, plain-maestro, flow-ids | Swift with one class named after the file. No `@testable import`, so a test for a missing feature still builds and fails on its assertion. XCTest, not Swift Testing. IDs it uses follow the naming rule |
| IDs it uses | `id:` values, as today | string literals used as element identifiers: `app.<query>["id"]` subscripts and `identifier:` arguments |
| Agent | `agent/acceptance` | a new built-in `agent/acceptance-xcuitest` |

- **`UITests/Acceptance/`** is the synchronized folder of the app's UI-test target, `<App>UITests`, so new files need no project edit. A project adds that target when it adds a `macos` device, the way it adds `Tests/` for unit tests.
- **Every test launches the app with `-UITesting`,** and every wait or assertion message starts with `acceptance:`, as in `XCTAssertTrue(item.waitForExistence(timeout: 5), "acceptance: canvas.board.item missing")`. The writer's prompt says so, and red checks it.
- **The developer lock covers every acceptance folder on every issue.** `develop` may not touch `.maestro/` (with its subfolders) or any `xcuitest` folder, whatever the device. A flow change request works the same for an XCUITest file.
- **The ids-implemented gate keeps its rule.** Every ID the issue lists, and every ID the acceptance writer added, must appear in the app's code. Its code search, which today leaves out `.maestro`, `plans` and `*.md`, also leaves out every `xcuitest` folder, so an ID used only in a test doesn't count as implemented.
- **Carrying failed acceptance files** into later rounds reads each failed case's `file` from the report, which works for both kinds. Today it matches names to `.maestro/` files only.

### The `verify.sh` contract

The engine tells `verify.sh` the profile through the environment, on top of what it passes now:

- `FACTORY_DEVICE`: the profile, such as `macos`
- `FACTORY_ACCEPTANCE`: `maestro` or `xcuitest`
- `FACTORY_DEVICES`: every listed device, such as `ios,ipad,macos`

Its modes stay `./verify.sh`, `--only FILE...` and `--red FILE...`, where each FILE is an acceptance file of the profile's kind.

- **The build guard.** Every mode but `--red` first builds every listed device: `generic/platform=iOS Simulator` once for `ios` and `ipad`, and `platform=macOS,arch=arm64` for `macos`. A failure is a code failure.
- **Unit tests** run on the profile's own destination: the slot's simulator, or the Mac. App-hosted unit tests on the Mac open the app, so they run in the Mac slot too.
- **`maestro` profiles** run flows as now, from the profile's folder only. The `ipad` profile maps slot N to `factory-ipad-N`.
- **`xcuitest` profiles** run `build-for-testing`, then `test-without-building -only-testing:<App>UITests/<Class>` for each file named (all of `UITests/Acceptance/` with no names), with retries off, `-collect-test-diagnostics never` and `-parallel-testing-enabled NO`. The results come from the `.xcresult` bundle.
- **One report for every kind.** `verify.sh` leaves `build/verify/report.xml` as JUnit, one `<testcase>` per test, whose `file` is its acceptance file. The engine's report reading, flow carrying and pull request lines then work unchanged. For XCUITest, `verify.sh` calls a new `factory xcresult junit <bundle> --file <path>...`, which reads `xcrun xcresulttool get test-results tests` and writes the JUnit. It's my call over the third-party `xcresultparser`, because the engine can test it and nothing new needs installing.
- **What passes:**
  - green: every named file ran at least one test, every test passed, and none was skipped
  - red: every named file ran at least one test, every test failed with a failure text containing `acceptance:`, and none passed or was skipped
  - zero tests for a named file fails, in both modes
- **"Couldn't run" is its own exit code, 75.** `verify.sh` exits 75, with the reason as the last line it prints on stdout, when it can't run the tests at all, which says nothing about the code. For the Mac that's:
  - nobody logged in at the screen: the console user (`stat -f%Su /dev/console`) isn't the run's user
  - a run outside the screen session, such as `factory run` typed over SSH: `launchctl managername` isn't `Aqua`. Mac steps run only inside the Studio's screen session, which the service is (my call). Making them work from anywhere would mean starting every Mac test through a one-shot LaunchAgent, which this design doesn't need
  - `Failed to activate application` or `Timed out while enabling automation mode` in the test output
  - the `ssh` or simulator setup failing, as today's exit 2 cases do
  The engine treats 75 as a stop, like a timeout, with that reason, so the judgment or a person decides. It never becomes a fix round.

### Pools and the Mac slot

- **`xcuitest` Mac steps lock `mac`,** a pool of 1 on the Studio. The `macos` profile's red, verify and full steps take it, so Mac UI tests and Mac unit tests run one at a time, across every project.
- **Whether `mac` also needs the simulators** is checked once during the build. NEO runs the spike's two-test run during an iPhone full run and compares both results. If they clash, the Mac modules also lock `simulator`.
- **iPad issues share the `simulator` pool** with iPhone issues (my call). A slot is a slot, and the profile decides whether slot N means `factory-sim-N` or `factory-ipad-N`. That keeps today's cap of 3 simulator steps at once, which is all the Studio has been measured to carry, and needs no new lock code.
- **`factory capacity --prepare`** also makes `factory-ipad-1` to `factory-ipad-N`, one per slot of the `simulator` pool (iPad Pro 11-inch (M5), any iPad when that model is missing, on the same runtime as the iPhone pool), when a registered project lists an `ipad` device.
- **Lending stays `ios` only.** The flows runner lends only when the profile's simulator is `iphone`. An `ipad` full run still uses the runner, without lending.

### Plans and planning

- **Plan checking reads `devices`** from the `factory.yaml` next to the plans, the same checkout it reads `.maestro/` from, which is `main` (my call). So a project's `devices` reach `main`, by a promote, before any plan uses a device label:
  - a project with one device: a device label is optional, and if given it must be that device
  - a project with two or more: every issue has exactly one `device:` label, naming a listed device, in each plan the check treats as changed, which in CI is each plan the pull request changes. In a plan it doesn't treat as changed, such as one merged before the project listed a second device, an issue with no device label is only a warning, and it runs on the first device. Two device labels, or one naming an unlisted device, are errors in any plan
  - each `flows` file name fits its issue's kind: `.yaml` for `maestro`, `Tests.swift` for `xcuitest`. A file without `new: true` must exist in that kind's folder
- **`plans/README.md`** in the template documents `device:<name>` and the split rule.
- **The `factory-plan` skill teaches the split:**
  - one issue per device per feature
  - shared code (models, renderer, canvas math) in the first issue, labelled with the device it's checked on, usually `ios`, and covered by unit tests
  - each other device's issue `depends_on` it and is scoped to that device's own code, such as `Sources/Platform/macOS/`
  - Mac issues reach features through clicks, menus, the keyboard and the scroll wheel, since a Mac UI test can't pinch or rotate
- **The skill update** goes out with the engine, through `factory-update-engine`, as skills always do.
- **`factory.yaml` is a person's file** (my call). Plan checking refuses a scope that covers it, as it does `.claude/` and `.github/`, so no developer can change the workflow that judges it.

### Rules for agents

- **`AGENTS.md`** in the template gets an "Acceptance tests" section for both kinds. The `.maestro/` rules stay. The XCUITest rules are:
  - XCTest, not Swift Testing
  - no `@testable import`
  - launch with `-UITesting`
  - find elements by ID only
  - every message starts with `acceptance:`
  - assert ranges, not exact values, for anything a gesture or scroll moves
- **The `dev` and `review` prompts** name the device and its kind. The reviewer keeps what no test can check, such as how a window behaves on another display, under "For a human to check".

### The pull request

The Verification section names the device and what ran, as in `device: macos, XCUITest UI tests 6 passed, built for ios, ipad, macos, unit tests passed`.

### Setup on the Studio

- **Done:** the two one-time commands. The service's user is logged in at the screen, nothing sleeps or locks, and the service runs in `gui/501`.
- **Left to Jae:**
  - **Auto-login.** Without it, after a power cut every Mac step exits 75 until someone logs in. The iPhone simulators also run slowly with no screen session.
  - **An Apple ID in Xcode.** Only needed if a later Mac test needs a permission that ad-hoc signing doesn't keep. The spike needed none.

## Stages

1. **Profiles and the iPad.**
   - `devices` in `factory.yaml` and the routing by label
   - plan checking and the `factory-plan` skill
   - the build guard and the `FACTORY_*` device variables in `verify.sh`
   - `factory-ipad-N` on the shared `simulator` pool
   - exit 75
2. **The Mac.**
   - the `xcuitest` kind with its checks, lock and red rule
   - `agent/acceptance-xcuitest`
   - the Mac check modules and the `mac` pool
   - `factory xcresult junit`
   - `verify.sh`'s XCUITest path
   - the `AGENTS.md` section
3. **Later:** XCUITest gestures on simulators. How an `ios` or `ipad` issue asks for them is decided then.

Each stage ships the engine to the Studio first, then the template, then a sync to the projects that need it.

BLNK-ViewRef's own setup is a person's job, done in its session the way its skeleton was: the multiplatform target, the `<App>UITests` target with `UITests/Acceptance/`, `devices` in `factory.yaml`, then a promote to `main`. Only then can its plans use device labels.

## Left to the builder

- The exact Swift patterns that count as an ID use, beyond the two named above.
- How `factory xcresult junit` maps test identifiers to files, as long as `file` is the acceptance file's path.
- Where the profile is shown in the Schedule detail, and the wording of log lines.
- Whether `agent/acceptance-xcuitest` shares its ruling prompt with `agent/acceptance`.
