# A merge queue per project

Status: approved by Jae, 2026-12-01. Not built yet.

## Why

Verify is the bottleneck of development. When the base branch moves under a running issue, the merge step merges it in and sends the run back to the step after develop, so the scoped round and the full run go again. The lock is let go between tries, so another merge can force yet another full run. On my-favorite-thing, re-verifies after a sync were about 16% of verify time (NEO-TaskManager's data, Nov 30 to Dec 1), and with scoped verify the repeated part is mostly the full run. Every merge must still pass the whole suite on the merged code: #115 and #116 each passed alone and broke a flow together.

## Goals

- The full run and the merge happen one issue at a time per project, always on the latest base branch, so the full suite runs once per merge.
- GitHub's review runs once per merge too, since the pull request head no longer changes after the full run.
- Every merge still passed the whole suite on exactly the code that merges.

## Non-goals and anti-goals

- No batching of several issues into one full run (a merge train).
- No change to scheduling or to which issues run in parallel. Keeping same-screen issues apart stays out.
- Anti-goal: an issue holding the queue while it waits on something a queued issue holds (a deadlock).
- Anti-goal: a run that ends, fails or is cut off while still holding the queue.

## Approaches

1. **Hold the project's merge lock from the full run through the merge.** Chosen by Jae on 2026-12-01.
2. Keep today's optimistic merge, where any move sends the run back. Correct, but it repeats the full run and GitHub's review after every move.
3. NEO-TaskManager's smaller check after a sync. Rejected: #115 and #116 broke a flow neither issue owned, while touching different files, so it would have reached dev.

## Design

- **When the queue applies:** a workflow with a `github` block, where the engine opens the pull request and merges, and a full-run check after the review. Without a `github` block nothing merges, so there's no queue.
- **Entering:** when the run reaches the full-run check, it takes the project's merge lock, the one `merge()` already uses (`merge-<repo>`), before any simulator slot. While it waits, the issue's stage says it waits for another issue's merge.
- **Under the lock, in order:**
  1. Merge the base branch in if it moved. A clean merge continues straight to the full run, with no trip back to the step after develop. A conflict lets the lock go and is handled as today.
  2. The full run on that commit.
  3. Open or update the pull request.
  4. Wait for GitHub's checks and review.
  5. Merge. `merge()` uses the lock it already holds, and doesn't take it again.
- **Leaving:** the lock goes on every way out:
  - the merge.
  - any failure that goes back to develop (the full run, GitHub's checks or review).
  - a stop, parking for quota, or the process ending, since the operating system frees the lock file.
- **Lock order:** the merge lock always comes before simulator slots. An issue waiting for the merge lock holds no simulator, and an issue holding simulators for a scoped round never waits for the merge lock. So no cycle is possible.
- **A person merging by hand while the lock is held:** `merge()`'s look at the base branch sees the move and sends the run back, as today.

## Tests

Scenario tests in `tests/fix_loop.rs`:
- The base branch moves before the full run: the full run happens once, on the merged commit, and the scoped round and review don't repeat.
- A failed full run lets the lock go: a second run of the same project can take it.
- A run without a `github` block never takes the lock.

## Left to the builder

- How the run holds the lock across steps, and how `merge()` knows it already holds it.
- The waiting line's exact wording in the app and the logs.
