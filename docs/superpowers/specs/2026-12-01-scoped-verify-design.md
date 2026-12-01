# Scoped verify rounds, one full run per issue

Status: approved by Jae, 2026-12-01. Not built yet.

## Why

`verify.sh` runs the build, the unit tests, then every flow in `.maestro/`. On my-favorite-thing that grew from 20 flows (Nov 28) to 37 (Dec 1), about 30 s each, so a verify takes 18 to 19 minutes and has started to pass the engine's 20-minute limit (#115 blocked on two timeouts, #95 hit one). Every fix round and every sync repeats it: #114 verified four times, about 76 minutes. About 13 issues remain in the 0.2.0 plans, each adding flows. A project override raised the limit to 40 minutes as a stopgap (my-favorite-thing `modules/check/verify/module.yaml`, commit c0c17cb).

## Goals

- **Rounds:** each verify during an issue's run (the first one, after a fix, after a sync) runs the build, the unit tests and only the issue's own flows: the files its plan entry lists in `flows:`, new ones and existing ones it names. On my-favorite-thing that is one to three flows, about 4 to 6 minutes.
- **One full run per issue:** after the review approves, the whole suite runs once before the pull request. A failure is an ordinary fix round for this issue's developer. Dev was green before, so the change at fault is this one, and nobody has to work out who broke what.
- **Failed flows follow the fix:** when the full run fails, the flows it failed join every later scoped round of that issue, alongside its own, until a full run passes. A fix that doesn't work shows up in about 5 minutes, not after another review and full run. Jae chose this on 2026-12-01.
- **The full run uses every free simulator:** it takes one simulator slot the way checks do today. Then, without waiting, it takes any other free slot up to 3, and splits the flows across them with Maestro's `--shard-split`. With two simulators, the 18 minutes of flows take about 9 to 10.
- **Every merge into the default branch still passed the whole suite,** on the merged code, as today.

## Non-goals

These are follow-ups, each measured first:

- **Cheaper flows.** Clear app state only where a flow needs it, and use a shorter settle wait, in the template's flows and `AGENTS.md`. Most of a flow's 30 s is setup (54 reinstalls per run).
- **A bigger simulator pool.** The engine caps it at 3, the most measured, on a 12-core, 96 GB M2 Max. Raising it needs a measurement on the Mac Studio.

Also out of scope: the red check (`./verify.sh --red`, already only the issue's new flows), and per-milestone or idle full runs, which approach 2 below needed and this design doesn't.

## Anti-goals

- A merge whose code never passed the whole suite.
- A project on the old workflow silently losing its full verify.
- The full run waiting for extra simulators. It starts on one, as today, and only adds the ones that are free.

## Approaches

1. **Scoped rounds and one full run per issue, split across free simulators.** Chosen by Jae on 2026-12-01.
2. **Scoped rounds, a full run per milestone on the plan's parent issue, and an idle-time full run on dev**, with fix issues opened when they fail. Designed and builder-checked first, then dropped. Regressions would land on dev unchecked. Finding who caused one needs a bisect or guesswork. Automatic fix issues need flake re-runs and a cap. That's far more machinery than this, for less safety.
3. **The issue's flows plus every flow that taps an ID in a changed file.** Measured on my-favorite-thing's last 12 PRs: it would still run 21 to 34 of 37 flows, because navigation IDs such as `tabs.bar.*` and `home.piles.row` live in the files most issues touch. Rejected.
4. **The full suite every round, only split across simulators.** It halves the time at best, and takes simulators from other issues on every round. Rejected: splitting pays only for the one full run.

## Design

### verify.sh

- **A new mode, `./verify.sh --only [FLOW...]`:** the build, the unit tests, then only the named flows, with green semantics (exit 0 only when all pass). With no names it runs the build and the unit tests and no flows.
- **More than one simulator:** when the engine gives it several slots (see below), the full mode boots each simulator, installs the app on each, runs the unit tests on the first only, and runs `maestro test --shard-split <n> --device "<udid1>,<udid2>"`. The JUnit report must cover every shard. With one slot it runs as today.
- Plain `./verify.sh` stays the full suite, and `--red` is unchanged.
- **Older project scripts:** an older `verify.sh` ignores arguments it doesn't know and runs the full suite, so a newer engine calling an older script is slow, not wrong.
- The template gets both, and projects get them through `factory-update-project`.

### Engine

- **`check/verify` stays exactly as it is:** the full suite on one simulator. Old workflows run it every round, as today, so nothing loses its full run and nothing holds extra simulators each round.
- **A new built-in, `check/verify-full`,** runs `./verify.sh` with a 40-minute timeout, the `simulator` lock and `simulators: 3` (below). It is the full run at the end of the new workflow.
- **A new built-in, `check/verify-flows`,** runs `./verify.sh --only {{issue_flows}}`, with the `simulator` lock. `{{issue_flows}}` becomes the issue's flow file names from its marker, checked as plain names like `{{new_flows}}`.
- **A check module may ask for extra simulators,** for example `simulators: 3` next to `locks: [simulator]`. The engine first takes one slot, waiting as today. Then it takes any other free slots without waiting, up to that number, and passes every slot to the command: `FACTORY_SLOT_SIMULATOR` keeps the first, and a new `FACTORY_SLOT_SIMULATORS` lists all of them, comma-separated. Only `check/verify-full` sets it.
- **Carrying failed flows:** after a failed full run, the engine reads the failed flows' file names from its JUnit report (merged across shards), keeps them in the run's progress, so a restart or a cut-off keeps them too, and adds them to `{{issue_flows}}` for every scoped round until a full run passes. The developer's fix-round prompt names them.
- **Order is the workflow's:** a sync restarts at the step after develop, as today, so the full run repeats when the default branch moved before the merge.

### The template's workflow

```yaml
workflow:
  - research:   { module: agent/research, vendor: claude }
  - acceptance: { module: agent/acceptance, vendor: claude }
  - red:        { module: check/acceptance-red }
  - develop:    { module: agent/dev, vendor: codex }
  - verify:     { module: check/verify-flows }   # build, unit tests, the issue's own flows
  - review:     { module: agent/review, vendor: claude }
  - full:       { module: check/verify-full }    # every flow, once, split across free simulators
on_fail:
  red: acceptance
  verify: develop
  review: develop
  full: develop
```

A project without the change keeps `verify: { module: check/verify }` and runs the full suite every round, as today.

## Rollout

1. Engine and template together.
2. Update the Studio's engine.
3. `factory-update-project` carries `verify.sh` and `factory.yaml` to each project. Its pull requests merge only after step 2: a `factory.yaml` that names `check/verify-flows` makes an older engine reject the workflow, so every run of that project would fail at start. my-favorite-thing's `modules/check/verify/module.yaml` override goes in the same pull request, since its new workflow no longer runs `check/verify`.

## Left to the builder

- The dev and review prompts say verify runs every flow in `.maestro/`. They need rewording for scoped rounds and the full run at the end.
- `check/verify-flows` must produce `verify_log`, because the review reads it. Which result the pull request body and the reviewer show, the scoped one or the full one, is the builder's call.
- `{{issue_flows}}` already exists as a prompt value (a bulleted list of `.maestro/` paths). `check()` fills only `{{new_flows}}` today, so the check's placeholder can share the name or take another.

- The module and field names, and how slots show in the app's Schedule.
- How `verify.sh` picks the simulators' UDIDs from the slot numbers (today `factory-sim-<n>`).
- How a run's report merges the shards' JUnit output, if Maestro writes one per shard.
