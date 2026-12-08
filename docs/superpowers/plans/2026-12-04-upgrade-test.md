# The Upgrade Test at Promote Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `factory upgrade check` installs the last release, seeds data with its flow, installs `dev`'s build over it, and checks the data with `dev`'s flow, and the promote skill runs it before a promote is merged.

**Architecture:** A new `src/engine/upgrade.rs` holds pure helpers (the release tag, the project and scheme, the check-flow rule, the seed's source, the result line) and the `check` run itself, which uses git worktrees, `xcodebuild`, `xcrun simctl` and `maestro` on a temporary simulator. `main.rs` adds `factory upgrade check`. The promote skill and the README describe it, and app-template's `AGENTS.md` names the flows.

**Tech Stack:** Rust, with stub tools in a new `tests/upgrade_check.rs` like `tests/flows_run.rs`.

**Spec:** `docs/superpowers/specs/2026-12-04-upgrade-test-design.md`

## Global Constraints

- **Command:** `factory upgrade check --repo-dir <checkout> [--from <tag>] [--to <ref>]`. `--from` defaults to the newest `v*` tag merged into `origin/main`, by version order. `--to` defaults to `origin/dev`. The command fetches `origin` with its tags first.
- **Flows:** the seed is `.maestro/upgrade/seed.yaml` as of the `--from` tag. The check is `.maestro/upgrade/check.yaml` as of `--to`. When the tag has no seed, `--to`'s seed is used on the old build. A failed fallback seed is "skipped", not "failed".
- **The check flow** may not clear the app's state: a `clearState` or `clearKeychain` anywhere in it, as a command or as a `launchApp` option set to true, is refused.
- **Builds:** each version is checked out in its own temporary worktree, removed afterwards, and built for the iOS Simulator with `CODE_SIGNING_ALLOWED=NO`. The project is the only `*.xcodeproj` at the worktree's root, and the scheme is the only file in its `xcshareddata/xcschemes/`. Anything else is "couldn't run".
- **Simulator:** `factory-upgrade-<pid>`, an iPhone on `capacity::runtime_for(.., SimulatorKind::Iphone)` (the iPhone pool's runtime, else the newest), of the type `capacity::device_type_for` picks among that runtime's supported types. It is deleted at the end however the run ends. No pool slot or lock is taken.
- **Order:** create the simulator, boot it, install the old build, run the seed, install the new build over it (never uninstalling between), run the check, delete the simulator.
- **Result lines, the last line on stdout, and exit codes:**
  - `upgrade check: passed, <from> to <to> (<sha7>)`, plus `, seeded with <to>'s seed flow` when the fallback seeded it: exit 0
  - `upgrade check: failed at the seed: <reason>`, `failed at the update install: <reason>`, `failed at the check: <reason>`, or `failed at the check flow: it clears the app's state`: exit 1
  - `upgrade check: skipped: <reason>`: exit 3, for no check flow on `<to>`, no seed flow on either, no release tag, or a failed fallback seed
  - `upgrade check: couldn't run: <reason>`: exit 75, for a build that failed, no simulator, or no `maestro`
  - `<to>` shows `origin/dev` as `dev`. `<sha7>` is `<to>`'s commit.
- **Reports:** Maestro's debug output goes to `build/upgrade/<step>/` in the checkout (git-ignored by the template), and a failed line names that folder.
- **Writing:** no em or en dashes and no semicolon splices, comments included. Commit subjects are 72 characters or fewer, in Conventional Commits form, with no Co-Authored-By trailer.
- **Tests:** `cargo test --bin factory engine::upgrade` for unit tests, `cargo test --test upgrade_check` for runner tests. The crate has no lib target.

## Review Focus

- **The simulator is deleted after every outcome,** a failed seed, a failed install, a failed check and a build that couldn't run included. Pinned in Task 2 by `the_simulator_goes_whatever_happens`.
- **The new build is installed over the old one, never after an uninstall,** or the test proves nothing. Pinned in Task 2 by `a_passing_check_runs_in_order`.
- **A project with no upgrade flows yet** gets "skipped" before anything is built. Pinned in Task 2 by `no_check_flow_skips_before_building`.
- **A check flow that clears state** is refused, whether as a command or a `launchApp` option. Pinned in Task 1 by `a_check_flow_that_clears_state_is_refused`.
- **The temporary worktrees are removed** after every outcome, so the checkout's `git worktree list` is as it was. Pinned in Task 2 in `the_simulator_goes_whatever_happens`.

---

### Task 1: The pure parts of the upgrade check

**Files:**
- Create: `src/engine/upgrade.rs`
- Modify: `src/engine/mod.rs` (declare `pub mod upgrade;`)
- Test: `src/engine/upgrade.rs`

**Interfaces:**
- Produces:
  - `pub fn newest_release(tags: &[String]) -> Option<String>`: the highest `v<major>.<minor>.<patch>` by number. Other names are ignored.
  - `pub fn project_and_scheme(root: &Path) -> Result<(String, String), String>`: the `.xcodeproj` file name and the scheme name, or the "couldn't run" reason
  - `pub fn clears_state(flow: &str) -> bool`
  - `pub enum SeedFrom { Tag, To }` and `pub fn seed_from(tag_has_seed: bool, to_has_seed: bool) -> Option<SeedFrom>`
  - `pub enum Verdict { Passed { from: String, to: String, sha: String, fallback: bool }, Failed { step: &'static str, reason: String }, Skipped(String), CouldNotRun(String) }`, with `fn line(&self) -> String` and `fn exit_code(&self) -> u8`

- [ ] **Step 1: Write the failing tests** in `upgrade.rs`:

```rust
#[test]
fn the_newest_release_is_by_number() {
    let tags = ["v0.1.2", "v0.10.0", "v0.2.1", "nightly", "v1.0.0-beta"].map(String::from);
    assert_eq!(newest_release(&tags).as_deref(), Some("v0.10.0"));
    assert_eq!(newest_release(&[]), None);
}

#[test]
fn the_project_and_scheme_are_the_only_ones() {
    // A scratch folder with App.xcodeproj/xcshareddata/xcschemes/App.xcscheme gives ("App.xcodeproj", "App").
    // Two .xcodeproj folders, none, or two schemes each give an Err naming what was found.
}

#[test]
fn a_check_flow_that_clears_state_is_refused() {
    assert!(clears_state("appId: a\n---\n- launchApp:\n    clearState: true\n"));
    assert!(clears_state("appId: a\n---\n- launchApp\n- clearKeychain\n"));
    assert!(clears_state("appId: a\n---\n- clearState\n"));
    assert!(!clears_state("appId: a\n---\n- launchApp:\n    clearState: false\n"));
    assert!(!clears_state("appId: a\n---\n- launchApp\n- assertVisible: \"clearState\"\n"));
}

#[test]
fn the_seed_comes_from_the_tag_then_from_dev() {
    assert!(matches!(seed_from(true, true), Some(SeedFrom::Tag)));
    assert!(matches!(seed_from(false, true), Some(SeedFrom::To)));
    assert!(seed_from(false, false).is_none());
}

#[test]
fn each_verdict_has_its_line_and_code() {
    let passed = Verdict::Passed { from: "v0.2.1".into(), to: "dev".into(), sha: "abc1234".into(), fallback: false };
    assert_eq!((passed.line(), passed.exit_code()), ("upgrade check: passed, v0.2.1 to dev (abc1234)".to_string(), 0));
    let seeded = Verdict::Passed { from: "v0.2.1".into(), to: "dev".into(), sha: "abc1234".into(), fallback: true };
    assert_eq!(seeded.line(), "upgrade check: passed, v0.2.1 to dev (abc1234), seeded with dev's seed flow");
    let failed = Verdict::Failed { step: "the check", reason: "x".into() };
    assert_eq!((failed.line(), failed.exit_code()), ("upgrade check: failed at the check: x".to_string(), 1));
    assert_eq!(Verdict::Skipped("y".into()).exit_code(), 3);
    assert_eq!(Verdict::CouldNotRun("z".into()).line(), "upgrade check: couldn't run: z");
    assert_eq!(Verdict::CouldNotRun("z".into()).exit_code(), 75);
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --bin factory engine::upgrade`
Expected: compile errors, since the module doesn't exist.

- [ ] **Step 3: Implement** each function in `upgrade.rs`. `clears_state` reads the flow's YAML documents with `crate::yaml::documents` and walks every value: a string item equal to `clearState` or `clearKeychain`, or a map key of either name whose value is `true`. A quoted text inside another command, as in the last test case, doesn't count.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test --bin factory engine::upgrade`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/engine/upgrade.rs src/engine/mod.rs
git commit -m "feat(engine): add the upgrade check's rules"
```

### Task 2: `factory upgrade check`

**Files:**
- Modify: `src/engine/upgrade.rs` (the run)
- Modify: `src/engine/capacity.rs` (make `simctl_json` `pub(crate)`)
- Modify: `src/main.rs` (the `upgrade check` subcommand)
- Create: `tests/upgrade_check.rs`

**Interfaces:**
- Consumes: everything Task 1 produces, `capacity::runtime_for`, `capacity::supported_types`, `capacity::device_type_for`, `SimulatorKind::Iphone`, `git::git`.
- Produces: `pub fn check(repo_dir: &Path, from: Option<&str>, to: Option<&str>) -> Result<Verdict>`. An `Err` is for programming or IO errors only. Every expected outcome is a `Verdict`.

- [ ] **Step 1: Write the failing runner tests** in `tests/upgrade_check.rs`. The bench is a bare `origin` with `main` and `dev`, a checkout with `origin` set, and a `v0.1.0` tag on `main`. The project is `App.xcodeproj` with one shared scheme `App`, plus `.maestro/upgrade/seed.yaml` on `main` and `check.yaml` on `dev`. Stubs on `PATH` log every call:
  - `xcodebuild` makes `<derivedData>/Build/Products/Debug-iphonesimulator/App.app`, or fails when `STUB_BUILD_FAIL` names the worktree's tag or branch
  - `xcrun` answers `simctl list devices|devicetypes|runtimes -j` with one iPhone 17 on iOS 27.2 and prints a UDID for `simctl create`
  - `maestro` passes, or fails for the flow whose path contains `STUB_MAESTRO_FAIL`

  Tests:
  - `a_passing_check_runs_in_order`: exit 0, the last line is `upgrade check: passed, v0.1.0 to dev (<dev's sha7>)`. The calls in order are two `xcodebuild` builds, `simctl create factory-upgrade-`, `simctl boot`, `simctl install` of the `v0.1.0` build, `maestro` on a `seed.yaml` inside the `v0.1.0` worktree, `simctl install` of the `dev` build with no `simctl uninstall` before it, `maestro` on a `check.yaml` inside the `dev` worktree, and `simctl delete`.
  - `a_failed_check_fails_and_names_its_report`: with `STUB_MAESTRO_FAIL=check`, exit 1 and a line starting `upgrade check: failed at the check:` that names `build/upgrade/check`.
  - `the_simulator_goes_whatever_happens`: for a failing seed, a failing check and `STUB_BUILD_FAIL=dev` (exit 75 with `couldn't run`), the log ends with `simctl delete` whenever a simulator was created, and `git worktree list` in the checkout shows only the checkout itself.
  - `no_check_flow_skips_before_building`: `dev` without `check.yaml` gives exit 3, `upgrade check: skipped: dev has no .maestro/upgrade/check.yaml`, and no `xcodebuild` or `simctl create` call.
  - `the_dev_seed_stands_in_for_a_missing_tag_seed`: with the seed moved from `main` to `dev`, it passes with `, seeded with dev's seed flow`, and with `STUB_MAESTRO_FAIL=seed` it gives exit 3 `skipped`.
  - `a_check_flow_that_clears_state_fails`: a `check.yaml` with `clearState: true` gives exit 1, `upgrade check: failed at the check flow: it clears the app's state`, before any build.
  - `no_release_skips`: with no `v*` tag, exit 3.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --test upgrade_check`
Expected: FAIL, since `upgrade` isn't a subcommand.

- [ ] **Step 3: Implement**
  - `check` follows Global Constraints: fetch, resolve the versions, read both flows with `git show` (the skips and the check-flow refusal come before any build), add the worktrees, build both, then run on the simulator. A guard value removes the worktrees and deletes the simulator when dropped, so every way out cleans up.
  - `main.rs`: `Top::Upgrade { command: UpgradeCommand::Check { repo_dir, from, to } }`. It prints `verdict.line()` last, flushes stdout, and exits with `verdict.exit_code()` through `std::process::exit`, since the 3 and 75 have no place in the usual `Ok(bool)`.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test` and `cargo clippy --all-targets`
Expected: every test passes, and clippy is clean.

- [ ] **Step 5: Commit**

```bash
git add src/engine/upgrade.rs src/engine/capacity.rs src/main.rs tests/upgrade_check.rs
git commit -m "feat(engine): add factory upgrade check"
```

### Task 3: The promote skill and the README

**Files:**
- Modify: `skills/factory-promote/SKILL.md`
- Modify: `README.md` (the commands table, and a section "The upgrade test")

**Interfaces:**
- Consumes: the command and its result lines (Task 2).

- [ ] **Step 1: The skill.** A new step between "open the pull request" (3) and "the person merges it" (4), which renumbers the rest:
  - Run `factory upgrade check --repo-dir .` and tell the person the result line.
  - **Passed:** go on.
  - **Failed:** advise against merging, and show the report folder from the line. Offer, and ask first, to file an issue for the fix with the result line and the failed step.
  - **Skipped for missing flows:** say the person decides whether to promote without the check this time. Offer to write the flows in this session, on a branch with a pull request into `dev`, following the rules: the seed saves data through the app's real on-disk store (never a fixture or in-memory mode), and the check finds it without clearing state. Ask before pushing. Before merging that pull request into `dev`, check the project's merge queue as for any merge into `dev`.
  - **Couldn't run:** say why and what fixes it. The person decides.
- [ ] **Step 2: The README.** Add `upgrade` to the commands table. Add a section "The upgrade test" with what it proves, the two flows and their rules, where the seed and the check come from, the fallback seed, the four result lines and exit codes, and that it never touches the Studio's simulators.
- [ ] **Step 3: Check**

Run: `cargo test --bin factory skills` and `cargo test`
Expected: PASS (the skills are built into the binary).

- [ ] **Step 4: Commit**

```bash
git add skills/factory-promote/SKILL.md README.md
git commit -m "docs(skills): run the upgrade check before a promote is merged"
```

### Task 4: app-template's `AGENTS.md`

In `~/code/app-template`, on a branch `docs/upgrade-flows` from `main`. Commit only: its pull request waits for the engine and for Jae.

**Files:**
- Modify: `AGENTS.md` (under "Acceptance flows")

- [ ] **Step 1: Add** that `.maestro/upgrade/` holds the upgrade test's `seed.yaml` and `check.yaml`, which `factory upgrade check` runs at promote. The check never clears the app's state or keychain. Development never edits them, as for every file in `.maestro/`.
- [ ] **Step 2: Check** with `sh scripts/test-verify.sh` (unchanged, so it must still pass).
- [ ] **Step 3: Commit**

```bash
git -C ~/code/app-template add AGENTS.md
git -C ~/code/app-template commit -m "docs(agents): name the upgrade test's flows"
```
