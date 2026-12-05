# The upgrade test at promote

Status: approved by Jae, 2026-12-04. Not built yet.

## Why

Every factory test starts from a fresh install. A person's phone never does: an update installs over the data the previous release saved. A data change that breaks that, such as a SwiftData model change without a migration in BLNK-Tracker-Water or a changed UserDefaults format in BLNK-Swipe, passes every check factory runs today. It shows up first on Jae's iPhone, possibly as a crash at launch or lost decisions.

Jae chose to check it at promote, once per release, right before installing, over every full run. Jae chose an engine command the promote skill runs, over steps in the skill or a run on the Studio through its API.

## Goals

- Before a promote is merged, prove that data saved by the last release still loads, and still shows, in `dev`'s build.
- The same command and behaviour in every project, tested once in the engine.
- A clear "skipped" when a project has no upgrade flows yet, never a silent pass or a false failure.

## Non-goals and anti-goals

- Not part of an issue's checks, and not in the full run.
- iPhone only: the project's first `maestro` device. No iPad, Mac or other device profiles yet.
- Factory doesn't decide how an app saves test data. Each app's own flows do.
- Anti-goal: an upgrade test that passes because nothing was saved, or because the check wiped the data first.
- Anti-goal: touching the Studio's simulator pool or its locks.

## Approaches

- **A. An engine command, `factory upgrade check` (chosen).** It's tested in Rust and the same everywhere, and the promote skill stays short.
- **B. Steps in the promote skill.** There's no engine change, but each session follows a long, untested shell recipe for two builds, a simulator, Maestro and cleanup.
- **C. The Studio runs it through its API.** It reuses the factory's machinery, but adds an endpoint and moves a person's release step onto the Studio.

## Design

### The flows

- **`.maestro/upgrade/seed.yaml`** saves data the way a person would, through the app's real on-disk store, never a fixture or in-memory mode. It may launch the app with a test-only switch that writes real data through the app's own storage code, or drive the real UI.
- **`.maestro/upgrade/check.yaml`** finds that data in the new build. It must not clear the app's state or keychain (`clearState`, `clearKeychain`), since that would wipe what it checks. The command refuses such a check flow, with that reason.
- They live under `.maestro/`, so developer agents can't edit them, and in a subfolder, so the normal flow runs never include them.
- **The seed comes from the release tag** and **the check from `dev`**. Each release keeps a seed that matches its own screens and storage, so neither flow has to work across versions.
- **Who writes them (my call):** the project's own session, guided by the promote skill, on a branch with a pull request into `dev`, the way the app skeleton was set up. They are updated the same way when the stored data changes.

### `factory upgrade check`

`factory upgrade check --repo-dir <checkout> [--from <tag>] [--to <ref>]`

- **Versions:** `--from` defaults to the newest `v*` tag on `origin` reachable from `origin/main`, and `--to` defaults to `origin/dev`. Each is checked out into its own temporary worktree, removed afterwards.
- **Builds:** each version is built for the iOS Simulator. The project is the only `*.xcodeproj` at the root, and the scheme is its only shared scheme (my call: every template project has exactly one, and a version that doesn't is "couldn't run").
- **Simulator:** a fresh one, `factory-upgrade-<pid>`, of the same device type and iOS runtime as `factory-sim-1` when that exists, else as `capacity --prepare` would pick. It is deleted afterwards, whatever happened. No pool slot or lock is taken.
- **Run:**
  1. Install the old build and run the tag's seed flow.
  2. Install the new build over it, with `simctl install`, which keeps the app's data container as an App Store update does.
  3. Run `dev`'s check flow.
- **When the tag has no seed flow (my call):** use `dev`'s seed on the old build. A seed that then fails means "skipped", not "failed", since `dev`'s seed may need screens the old release didn't have. This lets the first release after the flows are added be checked, instead of waiting a release.
- **Results, one line each, and exit codes:**
  - `upgrade check: passed, v0.2.1 to dev (abc1234)`: exit 0.
  - `upgrade check: failed at <step>: <reason>`: exit 1. The steps are the seed, the install over it, and the check. Maestro's report and screenshots stay in a folder the line names.
  - `upgrade check: skipped: <reason>`: exit 3. The reasons are no check flow on `dev`, no seed flow anywhere, no release tag yet, or a fallback seed that failed.
  - `upgrade check: couldn't run: <reason>`: exit 75. A build failed, no simulator could be made, or Maestro is missing. As with checks, the reason is the last line on stdout.

### The promote skill

- **A new step before the person merges the promote pull request:** run `factory upgrade check --repo-dir .`, and tell the person the result line.
- **Passed:** go on.
- **Failed:** advise against merging. Show where its report is. Offer, and ask first, to file an issue for the fix, carrying the result line and the step that failed.
- **Skipped for missing flows:** offer to write them in this session, following the flow rules above, on a branch with a pull request into `dev`. The person decides whether to promote without the check this time.
- **Couldn't run:** say why and what fixes it. The person decides.

### Template and docs

- **`AGENTS.md`:** `.maestro/upgrade/` holds the upgrade flows. The check flow never clears state. Development never edits them.
- **README:** a section on the upgrade test, its flows and its results.

## Tests

- Unit: picking the newest release tag, the project and scheme, refusing a check flow that clears state, the fallback seed rules, and the result lines.
- A runner test with stub `xcodebuild`, `xcrun` and `maestro`, as `tests/flows_run.rs` does, covering:
  - the order of calls: two builds, create, install old, seed, install new without uninstalling, check, delete
  - the simulator deleted after a failure too
  - each exit code

## Left to the builder

- The temporary folder layout, and how long a Maestro report folder is kept.
- The exact Maestro arguments.
