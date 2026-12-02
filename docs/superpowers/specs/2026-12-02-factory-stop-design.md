# Stopping an issue the engine is running

Status: approved by Jae, 2026-12-02. Not built yet.

## Why

There is no clean way to stop an issue mid-run. On the Studio, stopping my-favorite-thing#174 mid-develop took three manual steps: take its `today` label off so the scheduler wouldn't pick it up again, send SIGTERM to `factory run 174` and separately to its agent child, then start over with `POST /v1/issues/.../174/retry`.

Two things make it hard today:

- A run holds its issue lock for its whole life, but nothing records its pid.
- `proc::run` starts every agent and check in its own process group, so a SIGTERM to `factory run` ends the run and leaves the agent running.

A killed run also leaves its row `running` with `progress.json`, so the next `factory run <n>` resumes it, and with `today` still on a restarted scheduler does that by itself.

## Goals

- `factory stop <n>` and `POST /v1/issues/{owner}/{name}/{n}/stop` end a running issue cleanly: the run and every process it started are gone, and its issue lock is released.
- A stopped issue stays put until a person acts. No scheduler picks it up on its own.
- A stopped issue can be resumed at the step it stopped at, or started over.

## Non-goals

- A Stop button in Factory.app. The app already shows a stopped issue under "Needs you" with Start over and Take off the queue. A Stop button on a running issue is a follow-up.
- Stopping a whole project or the scheduler.

## Anti-goals

- An agent, `verify.sh` or Maestro left running after a stop.
- A stopped issue that resumes or restarts without a person asking.
- Losing the work done so far: the worktree, branch and pull request stay.

## Approaches

1. **The stopper kills from outside.** `factory run` leaves its pid next to its issue lock. `factory stop` freezes the run, lists its process tree, kills the run, then the child process groups, and writes the state while holding the issue lock. Chosen: the run needs no signal handling, and a frozen run can't start anything new or write anything while it is being stopped.
2. **The run stops itself on SIGTERM.** A signal thread in `factory run` kills its current child and exits. Rejected: the main thread keeps going while the child dies, records a failed step, may start a fix round or the judgment, and writes labels, all within the grace period.
3. **Note each child's process group in a file and kill that.** Rejected: a group id read from a file can belong to an unrelated process by the time it is used, and it misses children a child started in groups of their own.

## Design, as decided

**State (Jae, 2026-12-02).** The row gets status `stopped` and keeps the stage it was on. The API reports `state: "needs-a-person"` with `waits_on: "stopped by hand at <stage>"`, so Factory.app shows it under "Needs you" with no app change. `/v1/blocked` and `factory blocked` include it.

- `factory retry <n>` (the app's Start over) starts from nothing, as today.
- `factory run <n>` resumes at the step it stopped at, exactly as an interrupted run resumes: the worktree is reset to the engine's last commit first.

**Scheduler (Jae, 2026-12-02).** Stop adds the `blocked` label, removes `in-progress`, and leaves a one-line comment on the issue. `today` stays. No scheduler starts a `blocked` issue, and a run removes `blocked` when it starts. A parked issue that is stopped leaves the scheduler's parked list. A watching scheduler logs "stopped" instead of counting a failure, and picks the issue up again, resuming it, once someone lifts `blocked`.

**Worktree, branch, pull request (Jae, 2026-12-02).** All kept, as for a blocked run. Retry closes the pull request, deletes the branch and makes a fresh worktree. Drop removes them.

**Killing (builder's call, shown to Jae).**

- `factory run` writes a pid note next to its issue lock once it holds it.
- `factory stop <n>`:
  1. If the issue lock is free, nothing runs it. A row that is `running` or `waiting` (interrupted or parked) is still marked stopped, so it doesn't resume by itself. Any other row: "issue #n is not running", exit 1.
  2. Otherwise read the pid, send SIGSTOP so the run starts nothing new, list every process under it, send SIGKILL to the run, then TERM to each child process group (and to any child left in the run's own group), and KILL after 5 s.
  3. Wait for the issue lock and hold it while it writes the row, the labels and the comment.
- The scheduler recognises a stopped run by a marker the stopper writes before it kills, so the order of the two never matters.
- The endpoint runs `factory stop` synchronously, like drop: 200 stopped, 409 not running, 500 error, each with the log path.

## Left to the builder

The pid note's file name and format, the marker's, the exact wording of messages, and how the scenario tests start a long-running stand-in agent to stop.
