# Device profiles, stage 1: review record

Built on `feat/device-profiles` (task-manager, from main 367f733) and `feat/device-profiles` (app-template, from main bcdcb9b), subagent-driven, 2026-12-04. Spec: `docs/superpowers/specs/2026-12-04-device-profiles-design.md`. Plan: `docs/superpowers/plans/2026-12-04-device-profiles-stage-1.md`.

Every task passed its own review, and the final whole-branch review's findings were fixed and re-reviewed. Final suites: `cargo test` 442 passed, clippy clean, `swift test` 36 passed, app-template `scripts/test-verify.sh` 15 of 15.

## Calls made during the build

Each line is the call, why, and what it costs if it was wrong.

- **Pre-flight.** If mod.rs:2058 is not inside a run (it may be a plan-check path), read devices with device_list from the factory.yaml beside that folder instead of the run's parsed workflow. Why: the spec says plan checking reads the factory.yaml next to the plans. If wrong: wrong guess costs only which file is read.
- **Task 1.** Accept the mod.rs compile line outside the file list. Why: the crate can't build without it and Task 2 owns that line. If wrong: none.
- **Task 2.** Keep the device line in prompts and PR for projects without devices. Why: the spec says the pull request names the device and exempts no project, the Review Focus line overstated "the same". If wrong: one harmless extra line per prompt.
- **Task 2.** Accept the store column, API field and app change for the Schedule. Why: the spec requires the Schedule to name the device and a stage note never reaches the screen. If wrong: the reviewer must check the column is added safely to an existing state.db, and the Studio's app needs a rebuild at rollout.
- **Task 2.** (Important, plan-mandated) a maestro device's `folder` outside `.maestro/` escapes the locked-flows gate and the ID-presence check. Decided: a maestro `folder` must be `.maestro` or a path under `.maestro/` made of plain segments (letters, digits, `-`, `_`, `.`, no `..`), refused otherwise in workflow.rs. Why: the spec requires every acceptance folder to be locked, and stage 2 adds the xcuitest folders to the lock. If wrong: a project can't put maestro flows elsewhere, which none does.
- **Task 3.** (Important, plan-mandated) the exit-75 reason is read from stdout's last line but verify.sh prints reasons to stderr. Decided: keep the engine as built, make README.md:649 say the reason is the last line on stdout, and Task 7's verify.sh prints each exit-75 reason with plain echo to stdout. Why: one explicit stream is simplest, and stderr may end in xcodebuild noise in stage 2. If wrong: a verify.sh that prints to stderr gets a wrong reason, never a wrong verdict.
- **Task 4.** The engine's plan check (mod.rs:2114) is in propose_split, a worktree of origin/main. Decided: read devices with device_list from that worktree's factory.yaml, and give each split issue its parent's device: label so a split in a multi-device project passes the new check. Why: a split issue is the same work on the same device. If wrong: a split that should move to another device needs a person, which a split already does.
- **Task 6.** Keep the docs/plan-format.md edit. Why: the README points there for the plan checks and it would otherwise contradict the code. If wrong: none.
- **Final.** Re-grade Task 5's mixed-pool message to Important. Why: by effect it sends the operator into a loop (deleting the newer simulators recreates them). If wrong: fix pass.
- **Final.** Include the spec and plan text sync (maestro folder under .maestro/, status line) in the fix pass. Why: the spec is the authority stage 2 plans from. If wrong: none.
- **Final.** Two maestro devices may share a folder (an explicit `folder: .maestro` on a second device). Why: it's an explicit opt-in to run the same flows on both, and every gate still covers the folder. If wrong: a project could run iPhone flows on the iPad by mistake only by writing that line.
- **Final.** The template sync conflict on SCHEME/PROJECT/SIMULATOR/FLOWS_DIR goes in the template pull request's description when it is opened, not in code. Why: it's a one-time settle by the person merging. If wrong: a careless settle loses SCHEME and every issue exits 75 loudly.
- **Final.** Re-grade final minor 1 (review prompt doesn't name the device and kind) to Important. Why: the spec requires it. If wrong: fix pass.
- **Final.** Re-grade final minor 5 (no setup steps for adding a device, an old verify.sh runs iPad issues on iPhones while the PR says ipad) to Important, with minor 2's README wording folded in. Why: the spec's anti-goal is skipping checks without saying so. If wrong: fix pass.
- **Final.** Re-grade final minor 6 (state.db migration race on the first start after the upgrade) to Important. Why: the Studio's upgrade starts schedule and serve together, exactly that case. If wrong: fix pass.
- **Final.** Accept `acceptance_kind` as the prompt value's name instead of `acceptance`. Why: `{{acceptance}}` already carries the acceptance writer's note in the review and summary prompts. If wrong: none.
- **Final.** Accept that an empty or all-zero --changed-since counts no plan as changed. Why: plan-create.yml's manual run passes an empty value and would otherwise fail on unlabelled merged plans. If wrong: a manual plan-create run treats every plan as unchanged, so missing labels there are warnings, not errors.
- **Final.** Accept that the split check counts only the new split plan as changed. Why: splits would otherwise fail on old unlabelled plans. If wrong: none.
- **Final.** Park the skills' local plan check (factory-plan and factory-collect run `plan validate plans/` without --changed-since, so in a two-device project with merged plans the agent sees errors on old plans). Why: real, but no project has merged plans and two devices yet, and the errors are a detour, not a wrong verdict. If wrong: a planning session in such a project spends a few turns on plans it didn't write.
- **Final.** Park the split of an unlabelled issue in a two-device project (the split plan has no label and fails, so the judgment wastes a round). Why: real, the Task 4 minor made likelier by B, but it only costs one judgment round before a person. If wrong: fall back to the run's picked device in a later change.

## Minor findings left for later

None blocks a merge. Grouped by where they were found.

- **Task 2:** flow paths in the shell command are wrapped in bare single quotes, which the folder rule above now makes safe, util::sh_quote would be sturdier
- **Task 2:** PARKED Schedule rows don't show the device though the API carries it
- **Task 2:** FAILED-before-any-step writes no store row, so `factory blocked` and the handoff don't list it
- **Task 2:** every running row on a no-devices project shows `device: ios`
- **Task 2:** runningDetail recomputes `waiting` that Schedule.swift also computes
- **Task 2:** the spec and plan text don't yet say a maestro folder must sit under .maestro/ (plan line 78 still sketches flows/pad), sync the spec at finish
- **Task 2:** a second maestro device may set folder .maestro and share the first device's flows, decide in the final review
- **Task 3:** COULD_NOT_RUN 75 and PARKED_EXIT_CODE 75 share a value with different meanings, cross-reference them
- **Task 3:** a reason ending in "." shows "..", trim one trailing dot
- **Task 3:** a no-op `std::fs::write(&stderr, "")` in the last_line unit test
- **Task 3:** no test asserts the recorded verify result "couldn't run (exit code 75)"
- **Task 4:** device pick rule duplicated between validate.rs device_of and workflow.rs device_for, with different two-label messages
- **Task 4:** --flows-dir uses only its parent for device folders, the help text doesn't say a custom value's last folder is ignored (plan-mandated interface)
- **Task 4:** a split of an unlabelled parent in a multi-device project fails the check and wastes a judgment round, could fall back to the run's device
- **Task 4:** the unknown-label hint doesn't mention device:<name>
- **Task 4:** plan-validate exits 2 on a bad factory.yaml before writing --out, so the CI comment step has no report (pre-existing for any exit 2)
- **Task 4:** test hygiene: two_devices temp folders left behind, no direct is_plan_label("device:ipad") test, propose_split's bad factory.yaml path untested
- **Task 4:** labels.rs imports DEVICE_LABEL from engine::workflow, the dependency points the wrong way
- **Task 5:** wants_ipad false cases pass whether or not device_list parses the files, assert parse first
- **Task 5:** the project scan for iPads is inline in main.rs run() with no test
- **Task 5:** no note when an iPad run skips lending
- **Task 5:** the capacity report counts only iPhones
- **Task 5:** the mixed-pool error should say delete the ones on the older iOS (or all), else --prepare loops
- **Task 5:** a mixed pool stops --prepare even when every iPad exists (accepted as is)
- **Task 5:** the iPhone fallback, only without an iPhone 17 type, now picks by minRuntimeVersion (iPhone Duo), supported_types for iPhones would close it
- **Task 5:** an iPhone pool on a deleted runtime makes the iPad step fail with a misleading "no iPad device type" message
- **Task 5 (pre-existing):** pick_runtime could pick a plain-named device-only runtime like iOS-27-1, and existing() counts simulators on deleted runtimes
- **Task 6:** README:508 Pools paragraph reads as if the template's verify.sh already handles iPads, and "it" lost its subject (true once Task 7 ships)
- **Task 6:** "an ipad device" should be "a device on simulator: ipad" in README:506,508,723
- **Task 6:** README:506 on a project whose file can't be read, and a file that doesn't parse is silent
- **Task 6:** README:687 "every flow in .maestro/, or the device's folder" could read as recursive
- **Task 6:** README:177 doesn't say the top-level workflow stays required
- **Task 6 (outside the brief):** skills/factory-collect/SKILL.md doesn't mention reading devices before writing a plan
- **Task 7:** every project's template sync conflicts on the SCHEME/PROJECT/SIMULATOR/FLOWS_DIR lines, the person settling it must keep SCHEME and PROJECT, say so in the template PR
- **Task 7:** the harness passes the device variables empty, never unset and never with the engine's no-devices values
- **Task 7:** case 15 doesn't check the "macOS build: failed" line, no --red case with a missing simulator
- **Task 7:** a .maestro/config.yaml with a flows pattern reaching subfolders would pull .maestro/ipad into an iPhone full run, worth a clause in AGENTS.md
- **Task 7:** "first device" should read "first maestro device" in factory.yaml, AGENTS.md, plans/README.md (same in stage 1)
- **Final:** a bad factory.yaml on main during a split leaves the issue row running with no blocked label (rare, CI and the engine refuse such a file)
- **Final (stage 2):** may_lend(None) treats a device with no simulator as an iPhone run
- **Final (stage 2):** the PR Verification line doesn't say what was built
- **Final:** `factory workflow validate` and the app's workflow graph show only the top-level steps
- **Final:** the unchanged-plan warning shows only in --format json, not in the text or markdown reports
- **Final:** README.md:199 says an iPad check without factory-ipad-<slot> exits 75, but slot 1 falls back to the stock iPad, only slot 2 and up exit 75
- **Final:** the plan's text at lines 25 and 455 still says "every issue needs exactly one device label" and "the last line" without stdout (the spec is synced)
- **Final:** a refused resume leaves the store row's status as running, waiting or stopped, like the existing names-mismatch bail
