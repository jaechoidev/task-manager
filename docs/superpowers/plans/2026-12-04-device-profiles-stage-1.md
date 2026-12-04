# Device Profiles, Stage 1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A project lists its devices in `factory.yaml`, each issue's `device:` label picks one, and factory runs that device's workflow, on iPhone or iPad simulators, with plans checked for one device label per issue.

**Architecture:** `workflow.rs` parses `devices` into ordered `Device` profiles and picks one from an issue's labels. The run in `mod.rs` takes the device's steps, acceptance folder and simulator kind, passes them to every check through `FACTORY_*` variables, and treats exit 75 as "couldn't run". Plan checking reads the same `devices`. `capacity --prepare` makes iPad simulators, and the flows runner lends only for iPhone runs. `app-template`'s `verify.sh` maps slots to iPad simulators and runs only its device's folder. Stage 2, the Mac and the `xcuitest` kind, gets its own plan.

**Tech Stack:** Rust (task-manager), POSIX shell (app-template's `verify.sh`). Unit tests in the Rust files, runner tests in `tests/fix_loop.rs` and `tests/flows_run.rs`, `verify.sh` tests in `app-template/scripts/test-verify.sh`.

**Spec:** `docs/superpowers/specs/2026-12-04-device-profiles-design.md`

## Global Constraints

- **Stage 1 only.** `acceptance: xcuitest` is parsed and refused with `devices.<name>: acceptance: xcuitest comes in stage 2`. Everything for the Mac (the `mac` pool, `factory xcresult junit`, the XCUITest folder lock and ID rules) is stage 2.
- **Device names:** lowercase ASCII letters and digits, starting with a letter. The label is `device:<name>`.
- **A profile:** `acceptance` is `maestro` or `xcuitest`. `simulator` is `iphone` or `ipad`, and is required for `maestro`. `folder` is optional. `workflow` is optional and falls back to the top-level `workflow`.
- **Folder defaults,** stored without a trailing slash: the first `maestro` device is `.maestro`, any other `maestro` device is `.maestro/<name>`, an `xcuitest` device is `UITests/Acceptance`. Two `xcuitest` devices must each set `folder`.
- **No `devices`** means one implicit profile, `ios`, `maestro`, `iphone`, folder `.maestro`, with the top-level steps. Projects without `devices` must run exactly as today.
- **Picking a device:** no `device:` label means the first device listed. A label naming an unlisted device, or two `device:` labels, stops the issue before any step: print `FAILED before any step: <reason>`, label it `blocked`, return without a worktree. The reason names the listed devices, as in `device:watchos isn't in factory.yaml's devices (ios, ipad)`.
- **Variables every check gets,** next to today's: `FACTORY_DEVICE` (the profile's name), `FACTORY_ACCEPTANCE` (`maestro`), `FACTORY_DEVICES` (every listed device, comma-separated, in file order), `FACTORY_ACCEPTANCE_DIR` (the folder, as `.maestro/ipad`), and `FACTORY_SIMULATOR` (`iphone` or `ipad`, unset for none). The last two are the plan's additions to the spec's three, since `verify.sh` needs them to find the folder and the simulators.
- **Simulators:** one shared `simulator` pool. Slot N is `factory-sim-N` for `iphone` and `factory-ipad-N` for `ipad`. The iPad device type is `iPad Pro 11-inch (M5)`, or any iPad when that one is missing, on the same runtime as the iPhones.
- **Lending** happens only when `FACTORY_SIMULATOR` is unset or `iphone`.
- **Exit 75** from a check means "couldn't run, which says nothing about the code". The engine stops the issue with the check's last output line as the reason, as for a timeout. It's never a fix round.
- **Plan checking** reads `devices` from the `factory.yaml` beside the plans (default `factory.yaml` in the working directory, the same checkout `.maestro/` is read from). A missing file means no devices. With two or more devices, every issue needs exactly one `device:` label naming a listed one. With one, a device label is optional and must name it. A `flows` file is checked in its issue's device folder. A scope covering `factory.yaml` is refused like `.claude/` and `.github/`.
- **Writing:** no em or en dashes and no semicolon splices, comments included. Commit subjects are 72 characters or fewer, in Conventional Commits form, with no Co-Authored-By trailer.
- **Tests:** the crate has no lib target. Unit tests run with `cargo test --bin factory <filter>`, runner tests with `cargo test --test fix_loop <filter>` and `cargo test --test flows_run <filter>`.

## Review Focus

- **A project with no `devices`,** such as BLNK-Swipe, gets the same steps, prompts, flow paths and pull request lines as before. The only differences are the new variables, with `ios`, `.maestro` and `iphone`. Pinned in Task 2 by `a_project_without_devices_runs_as_ios`.
- **An `ipad` issue's flow sitting in `.maestro/` instead of `.maestro/ipad/`** is a plan error naming the folder it was looked for in. Pinned in Task 4 by `an_ipad_flow_is_looked_for_in_its_own_folder`.
- **A developer that edits a file in `.maestro/ipad/`** is sent back by the locked-flows gate, as for `.maestro/`. Pinned in Task 2 by `a_developer_edit_to_an_ipad_flow_is_sent_back`.
- **An iPad full run never contacts a lent Mac,** whose pool is iPhones. Pinned in Task 5 by `an_ipad_run_lends_nothing`.
- **A `device:` label put by hand on an issue in a project without `devices`** stops the issue with the reason, unless it says `device:ios`. Pinned in Task 1 by `a_label_for_an_unlisted_device_is_refused`.

---

### Task 1: Device profiles in `factory.yaml`

**Files:**
- Modify: `src/engine/workflow.rs` (`FactoryFile`, `Workflow`, `parse`, new types)
- Test: `src/engine/workflow.rs` (its test module)

**Interfaces:**
- Produces:
  - `pub enum AcceptanceKind { Maestro, Xcuitest }`, with `fn as_str(&self) -> &'static str` giving `maestro` or `xcuitest`
  - `pub enum SimulatorKind { Iphone, Ipad }`, with `fn as_str(&self) -> &'static str` giving `iphone` or `ipad`, and `fn slot_name(&self, slot: u32) -> String` giving `factory-sim-N` or `factory-ipad-N`
  - `pub struct DeviceInfo { pub name: String, pub acceptance: AcceptanceKind, pub simulator: Option<SimulatorKind>, pub folder: String }`
  - `pub struct Device { pub info: DeviceInfo, pub steps: Vec<Step> }`
  - `Workflow` gains `pub devices: Vec<Device>`, never empty
  - `pub fn device_list(text: &str) -> Result<Vec<DeviceInfo>>`: the profiles of a `factory.yaml` text without reading any module, for plan checking
  - `impl Workflow { pub fn device_for(&self, labels: &[String]) -> std::result::Result<&Device, String> }`
  - `pub const DEVICE_LABEL: &str = "device:";`

- [ ] **Step 1: Write the failing tests** in `workflow.rs`'s test module, reusing its existing way of parsing a text with the built-in modules:

```rust
#[test]
fn a_file_without_devices_is_one_ios_profile() {
    let workflow = parse(SCOPED, &builtin_read).unwrap();
    assert_eq!(workflow.devices.len(), 1);
    let ios = &workflow.devices[0].info;
    assert_eq!((ios.name.as_str(), ios.acceptance, ios.simulator, ios.folder.as_str()), ("ios", AcceptanceKind::Maestro, Some(SimulatorKind::Iphone), ".maestro"));
    assert_eq!(workflow.devices[0].steps.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), workflow.steps.iter().map(|s| s.name.as_str()).collect::<Vec<_>>());
}

#[test]
fn devices_keep_their_order_and_folders() {
    let text = format!("{SCOPED}devices:\n  ipad: {{ acceptance: maestro, simulator: ipad }}\n  ios: {{ acceptance: maestro, simulator: iphone }}\n");
    let workflow = parse(&text, &builtin_read).unwrap();
    let names: Vec<(&str, &str)> = workflow.devices.iter().map(|d| (d.info.name.as_str(), d.info.folder.as_str())).collect();
    assert_eq!(names, [("ipad", ".maestro"), ("ios", ".maestro/ios")]);
    assert_eq!(device_list(&text).unwrap()[1].simulator, Some(SimulatorKind::Iphone));
}

#[test]
fn a_device_may_have_its_own_steps_and_folder() { /* a device with `workflow:` of develop + verify + review + full and `folder: .maestro/pad`: its steps are those four, the other device's are the top-level ones, and its folder is `.maestro/pad` */ }

#[test]
fn bad_profiles_are_refused() {
    for (devices, wanted) in [
        ("  mac: { acceptance: xcuitest }\n", "devices.mac: acceptance: xcuitest comes in stage 2"),
        ("  ios: { acceptance: maestro }\n", "devices.ios: a maestro device needs simulator: iphone or ipad"),
        ("  ios: { acceptance: maestro, simulator: watch }\n", "devices.ios: simulator"),
        ("  Big-Pad: { acceptance: maestro, simulator: ipad }\n", "devices.Big-Pad: a device name"),
        ("  ios: { acceptance: maestro, simulator: iphone, colour: red }\n", "unknown field"),
    ] {
        let error = parse(&format!("{SCOPED}devices:\n{devices}"), &builtin_read).unwrap_err().to_string();
        assert!(error.contains(wanted), "{devices}: {error}");
    }
}

#[test]
fn a_label_picks_the_device() {
    let workflow = parse(&format!("{SCOPED}devices:\n  ios: {{ acceptance: maestro, simulator: iphone }}\n  ipad: {{ acceptance: maestro, simulator: ipad }}\n"), &builtin_read).unwrap();
    let pick = |labels: &[&str]| workflow.device_for(&labels.iter().map(|l| l.to_string()).collect::<Vec<_>>()).map(|d| d.info.name.clone());
    assert_eq!(pick(&["today"]), Ok("ios".into()));
    assert_eq!(pick(&["device:ipad", "size:S"]), Ok("ipad".into()));
    assert_eq!(pick(&["device:ios", "device:ipad"]), Err("the issue has two device labels, device:ios and device:ipad".into()));
}

#[test]
fn a_label_for_an_unlisted_device_is_refused() {
    let workflow = parse(SCOPED, &builtin_read).unwrap();
    let labels = |l: &str| vec![l.to_string()];
    assert_eq!(workflow.device_for(&labels("device:ios")).map(|d| d.info.name.clone()), Ok("ios".into()));
    assert_eq!(workflow.device_for(&labels("device:watchos")).map(|d| d.info.name.clone()), Err("device:watchos isn't in factory.yaml's devices (ios)".into()));
}
```

`SCOPED` and `builtin_read` stand for the test module's existing scoped workflow text and built-in reader, or new helpers with those names if there are none.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --bin factory engine::workflow`
Expected: compile errors for `devices`, `device_list`, `device_for`, `AcceptanceKind` and `SimulatorKind`.

- [ ] **Step 3: Implement** in `workflow.rs`

- `FactoryFile` gains `devices: Option<Devices>`, where `Devices(Vec<(String, DeviceSpec)>)` has its own `Deserialize` through a map visitor, so the file's order is kept. `DeviceSpec` has `deny_unknown_fields` and the fields `acceptance`, `simulator`, `folder` and `workflow` (the same entry shape as the top-level `workflow`).
- Move the per-step parsing loop out of `parse` into a function both the top-level `workflow` and each device's own `workflow` go through, with the same checks (including a full run after a scoped verify, and `on_fail` targets naming one of that list's steps).
- `device_list` parses only the `devices` block and applies the profile rules in Global Constraints. `parse` uses it, then attaches each device's steps.
- `device_for` follows Global Constraints for labels.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test --bin factory engine::workflow`
Expected: PASS, every test, old and new.

- [ ] **Step 5: Commit**

```bash
git add src/engine/workflow.rs
git commit -m "feat(engine): read device profiles from factory.yaml"
```

### Task 2: A run follows its issue's device

**Files:**
- Modify: `src/engine/mod.rs` (run start near 2243, the flow checks near 2247 to 2260, `Run`, `issue_values`, the check's environment near 1494, `carry_failed_flows`, `verify_plan_text` near 990, the pull request's Verification lines near 2127)
- Modify: `src/engine/flows.rs` (`path`, `files_named`)
- Modify: `modules/agent/review/prompt.md:30`, `modules/agent/acceptance/prompt.md`, `modules/agent/dev/prompt.md`
- Test: `tests/fix_loop.rs`, `src/engine/flows.rs`

**Interfaces:**
- Consumes: `Workflow::device_for`, `Device`, `DeviceInfo`, `SimulatorKind::as_str`, `AcceptanceKind::as_str` (Task 1).
- Produces:
  - `flows::path_in(folder: &str, file: &str) -> String`, replacing `flows::path`
  - `flows::files_named(worktree: &Path, folder: &str, names: &[String]) -> (Vec<String>, Vec<String>)`
  - the five `FACTORY_*` variables in every check's environment
  - prompt values `device` (the name) and `acceptance_dir` (the folder with a trailing slash, as `.maestro/ipad/`)

- [ ] **Step 1: Write the failing tests**

In `tests/fix_loop.rs`, give the `VERIFY` stub one more line, `echo "$FACTORY_DEVICE $FACTORY_ACCEPTANCE $FACTORY_DEVICES $FACTORY_SIMULATOR $FACTORY_ACCEPTANCE_DIR" >> "$STUB_DIR/verify.device"`, and a `Trial` helper that puts labels on issue #7. Then add:

```rust
#[test]
fn a_project_without_devices_runs_as_ios() {
    let trial = Trial::new("no-devices", 3);
    let (output, text) = trial.run("fix-on-second", "approve");
    assert!(output.status.success(), "{text}");
    assert!(trial.stub("verify.device").lines().all(|line| line == "ios maestro ios iphone .maestro"), "{}", trial.stub("verify.device"));
    assert!(text.contains("device: ios (maestro, iPhone simulators)"), "{text}");
}

#[test]
fn an_ipad_issue_runs_the_ipad_profile() {
    // factory.yaml lists ios then ipad, and issue #7 carries device:ipad.
    let (output, text) = /* that trial */.run("fix-on-second", "approve");
    assert!(output.status.success(), "{text}");
    assert!(trial.stub("verify.device").lines().all(|line| line == "ipad maestro ios,ipad ipad .maestro/ipad"), "{}", trial.stub("verify.device"));
    assert!(text.contains("device: ipad (maestro, iPad simulators)"), "{text}");
    // The pull request names the device.
    assert!(/* the PR body the gh stub saved */.contains("- Device: ipad, flows in `.maestro/ipad/`"));
}

#[test]
fn an_issue_for_an_unlisted_device_stops_before_any_step() {
    // A project without devices, and issue #7 carries device:macos.
    let (output, text) = /* that trial */.run("fix-on-second", "approve");
    assert!(text.contains("FAILED before any step: device:macos isn't in factory.yaml's devices (ios)"), "{text}");
    assert_eq!(trial.stub("codex.count"), "", "no agent ran");
    // The gh stub saw the blocked label added to #7.
}

#[test]
fn a_developer_edit_to_an_ipad_flow_is_sent_back() {
    // An ipad issue whose developer stub also writes .maestro/ipad/extra.yaml on its first pass.
    // The second developer prompt names the locked-flows gate and .maestro/ipad/extra.yaml, and no commit holds that file.
}
```

In `flows.rs`'s tests, `files_named` given the folder `.maestro/ipad` finds `.maestro/ipad/b.yaml` by stem and by its `name:`, and ignores `.maestro/a.yaml`.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --test fix_loop device` and `cargo test --bin factory engine::flows`
Expected: FAIL. `verify.device` lines are empty, no device line is printed, and `files_named` takes two arguments.

- [ ] **Step 3: Implement**

- At run start, after `workflow::parse`: pick the device with `device_for(&issue.labels)`. On `Err(reason)`, follow Global Constraints (print, label `blocked`, return `Ok(false)`, no worktree). On `Ok`, use the device's steps where `steps` is used now, print `device: <name> (<acceptance>, <iPhone simulators|iPad simulators>)` with the run's other start lines, and keep the `DeviceInfo` and the list of device names on `Run`.
- Every flow path the run builds goes through `flows::path_in(&folder, file)`: the existence checks at run start, `flow_paths`, `{{new_flows}}`, `{{issue_flows}}` and the acceptance writer's expected files.
- `carry_failed_flows` calls `files_named` with the device's folder.
- The check's environment gets the five `FACTORY_*` variables. Every check gets them, whatever its locks.
- `verify_plan_text` names the device's folder where it says `` `.maestro/` `` today.
- Prompt values gain `device` and `acceptance_dir`. `review/prompt.md:30` says `flows in {{acceptance_dir}}`. `acceptance/prompt.md` and `dev/prompt.md` each get one line near the top: `This issue is for the {{device}} device. Its acceptance flows are in {{acceptance_dir}}.` The `.maestro/` lock rules in them stay, since `.maestro/` holds every device's flows.
- The pull request's Verification list gets `- Device: <name>, flows in `<folder>/`` before the scope gate line.
- The issue's row in the Schedule shows its device. Where it goes is left to the builder by the spec, such as the first stage's detail.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test --test fix_loop` and `cargo test --bin factory`
Expected: PASS, every test, old and new.

- [ ] **Step 5: Commit**

```bash
git add src/engine/mod.rs src/engine/flows.rs modules/agent tests/fix_loop.rs
git commit -m "feat(engine): run each issue on its device's profile"
```

### Task 3: Exit 75 stops the issue

**Files:**
- Modify: `src/engine/mod.rs` (the failed-check branch near 1589 to 1617)
- Modify: `README.md` (where `verify.sh`'s exit codes or a failed verify are described)
- Test: `tests/fix_loop.rs`

**Interfaces:**
- Consumes: nothing new.
- Produces: `const COULD_NOT_RUN: i32 = 75;` in `mod.rs`.

- [ ] **Step 1: Write the failing test.** The `VERIFY` stub exits 75 after printing `nobody is logged in at the screen` when `$STUB_DIR/verify.exit75` exists.

```rust
#[test]
fn a_check_that_could_not_run_stops_the_issue_without_a_fix_round() {
    let trial = Trial::new("exit75", 3);
    trial.stub_file("verify.exit75", "");
    let (output, text) = trial.run("fix-on-second", "approve");
    assert!(text.contains("couldn't run: nobody is logged in at the screen"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1", "the developer must not get a fix round");
    // The gh stub saw the blocked label added to #7.
}
```

- [ ] **Step 2: Run it to see it fail**

Run: `cargo test --test fix_loop could_not_run`
Expected: FAIL. The developer is called again, because exit 75 counts as a code failure today.

- [ ] **Step 3: Implement.** When the exit code is `COULD_NOT_RUN`, return `Outcome::Stop` with `` `<command>` couldn't run: <its last non-empty stdout line>. <logs> ``, before the rework branch. Record the verify result as `couldn't run (exit code 75)`. The README says what exit 75 means wherever it describes a failed verify.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test --test fix_loop`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/engine/mod.rs tests/fix_loop.rs README.md
git commit -m "feat(engine): stop an issue when a check exits 75"
```

### Task 4: Plan checking and device labels

**Files:**
- Modify: `src/plan/validate.rs` (`Options`, label checks near 238, flow checks near 430, `PEOPLES_FOLDERS` near 69)
- Modify: `src/labels.rs` (`is_plan_label`)
- Modify: `src/plan/create.rs` (label creation near 476)
- Modify: `src/main.rs` (`plan validate` and `plan create` near 451 to 580)
- Modify: `src/engine/mod.rs:2058` (the engine's own plan check)
- Test: `src/plan/validate.rs`, `src/plan/create.rs` (their test modules)

**Interfaces:**
- Consumes: `device_list`, `DeviceInfo`, `DEVICE_LABEL` (Task 1).
- Produces: `validate::Options { flows_dir: PathBuf, devices: Vec<DeviceInfo> }`, where `flows_dir` is the repository's `.maestro` and each device's folder is read relative to the repository root (`flows_dir`'s parent). `plan validate` and `plan create` gain `--factory-file <path>`, default `factory.yaml`.

- [ ] **Step 1: Write the failing tests** in `validate.rs`, with a helper that builds `Options` for the devices `ios` (`.maestro`) and `ipad` (`.maestro/ipad`) over a scratch folder:

```rust
#[test]
fn each_issue_needs_one_device_label_when_there_are_several() {
    // Issues with no device label, with device:ios and device:ipad, and with device:watchos.
    // Errors: "needs one device label (device:ios or device:ipad)", "two device labels", "device:watchos isn't in factory.yaml's devices (ios, ipad)".
}

#[test]
fn one_device_makes_the_label_optional() {
    // With only ios: no label passes, device:ios passes, device:ipad is "device:ipad isn't in factory.yaml's devices (ios)".
    // With no devices at all, the same as only ios.
}

#[test]
fn an_ipad_flow_is_looked_for_in_its_own_folder() {
    // .maestro/a.yaml exists, .maestro/ipad/ is empty. A device:ipad issue naming flow a.yaml (not new) fails with "flow 'a.yaml' does not exist in .maestro/ipad and is not marked new". A device:ios issue naming it passes.
}

#[test]
fn a_scope_on_factory_yaml_is_refused() {
    // scope [factory.yaml] fails with "scope 'factory.yaml' is under factory.yaml, which no issue may change: it holds the workflow that judges every issue".
}
```

In `create.rs`'s tests, creating an issue labelled `device:ipad` calls `ensure_label("device:ipad", "0052cc", "Runs the ipad device's workflow")`, and a failed `ensure_label` is a warning, not an error, like the `factory` label.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --bin factory plan::`
Expected: compile errors for `Options::devices`, then failures.

- [ ] **Step 3: Implement**

- `labels.rs`: `is_plan_label` also accepts any name starting with `device:`. Plan checking decides which ones are allowed.
- `validate.rs`: the rules in Global Constraints. A `flows` file is checked under its issue's device folder (the first device's for an issue without a label). `PEOPLES_FOLDERS` gets `factory.yaml` with the reason above.
- `create.rs`: before creating an issue with a `device:<name>` label, `ensure_label` it once per run, with color `0052cc` and the description above.
- `main.rs`: read `--factory-file` if it exists and pass `device_list` of it. A file that exists but can't be read is an error, not "no devices".
- `mod.rs:2058`: pass the base branch's devices the run already parsed.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test --bin factory`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/plan src/labels.rs src/main.rs src/engine/mod.rs
git commit -m "feat(plan): check one device label per issue against factory.yaml"
```

### Task 5: iPad simulators, and lending only for iPhones

**Files:**
- Modify: `src/engine/capacity.rs` (`prepare_simulators` near 292, the device type pick near 304)
- Modify: `src/main.rs` (`capacity --prepare` near 842)
- Modify: `src/engine/shards.rs` (the `lend` call in `run_flows` near 686)
- Test: `src/engine/capacity.rs`, `tests/flows_run.rs`

**Interfaces:**
- Consumes: `SimulatorKind`, `SimulatorKind::slot_name`, `device_list` (Task 1).
- Produces:
  - `capacity::prepare_simulators(count: u32, kind: SimulatorKind) -> Result<Vec<String>>`
  - `capacity::device_type_for(types: &[serde_json::Value], kind: SimulatorKind) -> Option<String>`: `iPhone 17` or the newest iPhone, `iPad Pro 11-inch (M5)` or the newest iPad
  - `capacity::wants_ipad(texts: &[String]) -> bool`: whether any of these `factory.yaml` texts lists an `ipad` simulator device

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn each_kind_picks_its_device_type() {
    // A devicetypes list with "iPhone 16", "iPhone 17", "iPad mini (A17 Pro)" and "iPad Pro 11-inch (M5)": iphone gives iPhone 17's identifier, ipad gives iPad Pro 11-inch (M5)'s.
    // Without iPad Pro 11-inch (M5), ipad gives the last iPad in the list. With no iPad, None.
}

#[test]
fn only_a_project_listing_an_ipad_wants_ipads() {
    // [a file without devices, a file with ios only] is false. Adding a file with an ipad device makes it true. A file that doesn't parse counts as false.
}
```

In `tests/flows_run.rs`:

```rust
#[test]
fn an_ipad_run_lends_nothing() {
    // The lent bench, with FACTORY_SIMULATOR=ipad in the run's environment: it passes, every flow ran here, and the ssh stub's log is empty.
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --bin factory engine::capacity` and `cargo test --test flows_run ipad`
Expected: compile errors for the new functions, and the lent Mac is probed in the iPad run.

- [ ] **Step 3: Implement**

- `prepare_simulators` takes the kind, names slots with `slot_name`, and picks the type with `device_type_for`. The error for a missing type names the kind.
- `capacity --prepare` prepares the iPhones as now. Then it reads each registered project's `factory.yaml` from its checkout's `origin/HEAD` (`git show`), and when `wants_ipad`, prepares as many iPads as the `simulator` pool has slots.
- `run_flows` calls `lend` only when `FACTORY_SIMULATOR` is unset or `iphone`.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test --bin factory engine::capacity` and `cargo test --test flows_run`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/engine/capacity.rs src/engine/shards.rs src/main.rs tests/flows_run.rs
git commit -m "feat(engine): prepare iPad simulators and lend only for iPhones"
```

### Task 6: The planning skill and the README

**Files:**
- Modify: `skills/factory-plan/SKILL.md`
- Modify: `README.md` (the `factory.yaml` and workflow section, and the lending section's "what may be lent")

**Interfaces:**
- Consumes: the rules in Global Constraints.
- Produces: nothing code uses.

- [ ] **Step 1: Write the skill's new section,** "Devices", in the skill's own style. It applies only when the project's `factory.yaml` lists two or more devices, and says:
  - every issue gets exactly one `device:<name>` label from that list
  - a feature that spans devices becomes one issue per device
  - the shared part (models, renderer, canvas math) goes in the first issue, labelled with the device it's checked on, usually `ios`, and is covered by unit tests
  - each other device's issue `depends_on` it, is scoped to that device's own code, and names flows in that device's folder
  - an `ipad` issue's flows live in `.maestro/ipad/` and test only what differs on the iPad, since the iPhone's flows don't run there

- [ ] **Step 2: Write the README section** on `devices`: the profile fields and their defaults, the label rule, the `FACTORY_*` variables `verify.sh` gets, exit 75, iPad simulators from `capacity --prepare`, and that only iPhone runs lend.

- [ ] **Step 3: Check**

Run: `cargo test --bin factory skills` (the skills are built into the binary) and `cargo test`
Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add skills/factory-plan/SKILL.md README.md
git commit -m "docs(skills): teach plans to split features per device"
```

### Task 7: app-template's `verify.sh` and docs

This task is in `~/code/app-template`, on a branch `feat/device-profiles` from `main`. It ships after the engine reaches the Studio, as its own pull request.

**Files:**
- Modify: `verify.sh`, `scripts/test-verify.sh`, `factory.yaml` (comments only), `plans/README.md`, `AGENTS.md`

**Interfaces:**
- Consumes: the five `FACTORY_*` variables and exit 75 (Global Constraints).
- Produces: nothing the engine reads.

- [ ] **Step 1: Write the failing cases** in `scripts/test-verify.sh`, in its existing style:
  - with `FACTORY_SIMULATOR=ipad` and slots `1,2`, the build and Maestro use the UDIDs of `factory-ipad-1` and `factory-ipad-2`
  - with no slot and `FACTORY_SIMULATOR=ipad`, the default simulator is `iPad Pro 11-inch (M5)`
  - with `FACTORY_ACCEPTANCE_DIR=.maestro/ipad` and no flows named, Maestro is given `.maestro/ipad`
  - a slot whose simulator is missing exits 75, and so does a `verify.sh` with no `SCHEME`
  - with `FACTORY_DEVICES=ios,macos`, green and `--only` also run a `build` for `platform=macOS,arch=arm64`, and `--red` doesn't

- [ ] **Step 2: Run them to see them fail**

Run: `sh scripts/test-verify.sh`
Expected: the five new cases fail, and the old ones pass.

- [ ] **Step 3: Implement** in `verify.sh`
  - `FLOWS_DIR` defaults to `$FACTORY_ACCEPTANCE_DIR`, then `.maestro`
  - the slot prefix is `factory-ipad-` when `FACTORY_SIMULATOR=ipad`, else `factory-sim-`, and `SIMULATOR`'s default follows it
  - the "not configured" and "no simulator" exits become `exit 75`, each printing its reason as the last line
  - after the main build, outside `--red`, build `platform=macOS,arch=arm64` when `FACTORY_DEVICES` lists `macos`. A failure there is a code failure, exit 1
  - the header comment says what the variables and exit 75 mean

- [ ] **Step 4: Docs**
  - `factory.yaml`: a commented example `devices` block and the label rule
  - `plans/README.md`: `device:<name>` in the labels row, plus the split rule in one paragraph
  - `AGENTS.md`: under "Acceptance flows", that each device's flows live in its own folder (`.maestro/` for the first, `.maestro/<name>/` for the others), and development edits none of them

- [ ] **Step 5: Run the tests to see them pass**

Run: `sh scripts/test-verify.sh`
Expected: every case passes.

- [ ] **Step 6: Commit** on `feat/device-profiles` in `~/code/app-template`. Don't push or open the pull request: that waits for the engine to reach the Studio, and for Jae.

```bash
git -C ~/code/app-template add verify.sh scripts/test-verify.sh factory.yaml plans/README.md AGENTS.md
git -C ~/code/app-template commit -m "feat(verify): run on the issue's device profile"
```
