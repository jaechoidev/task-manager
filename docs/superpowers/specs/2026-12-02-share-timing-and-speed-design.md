# A lent Mac's share: timing per phase, and a speed factor in the split

Status: written 2026-12-02, waiting for Jae's approval. A small change on top of lending (`2026-12-01-lent-simulators-design.md`).

## Why

Four lent full runs passed. They showed two things:

- **The MacBook is slower per flow than the Studio.** Its shards ran 18% to 25% over plan, the Studio's 0% to 10%. The run waits for the slowest shard, so the split should give the MacBook fewer flows. NEO's estimate: the full run could drop from about 600 s to about 500 s.
- **#178 lost about 4 minutes after the MacBook's flows had finished,** and nothing recorded where. The share's results and logs are deleted when the pull request merges, and the step's output has no times.

## Goals

- **A per-Mac speed factor,** learned from past runs, so each lent simulator gets a share sized to how fast that Mac runs flows, and the shards finish closer together.
- **One timing line per share in the engine's log,** which outlives the merge. For example: `full: jae-macbook.local's share took 482 s: payload 9 s, boot and install 24 s, flows 440 s, results back 9 s`. The same numbers also go into the share's `status.json`.

## Non-goals and anti-goals

- No fixed speed setting to keep up to date by hand.
- No change to which flows may be lent, or to the rules for lost shares and reruns.
- Anti-goal: a factor from too little data swinging the split. A Mac with too few samples stays at 1.0, and the factor is clamped.

## Approaches

- **A. A factor learned from the history (chosen).**
  - For each lent Mac, compare its times with the Studio's on the same flows, and take the median ratio.
  - It adjusts itself as either Mac gets faster or slower, and needs only a few runs.
- **B. A `speed` per Mac in config.yaml.**
  - Simple, but someone has to measure it and keep it current.
- **C. Expected times per flow per Mac.**
  - Most precise, but each flow lands on the MacBook only now and then, so it would take many runs to help.
  - A records the data this needs, so C can come later.

## Design

### The history

- **Each kept outcome gains the time it took:** `Outcome { host, passed, seconds }`, with `seconds` optional so older files still load. The flow's own `times` stay as they are.
- **A Mac's factor:**
  1. For each flow with at least one time on that Mac and one on the Studio (`here`) among its kept outcomes, take the ratio of the two medians.
  2. The factor is the median of those ratios, clamped to between 0.5 and 3.0.
  3. With fewer than 5 such flows it is 1.0.
- **A flow's expected time on the Studio** is the median of its `here` times, or its existing expected time when it has none.

### The split

- **Each simulator has a speed:** 1.0 for the Studio's, the Mac's factor for a lent Mac's.
- **The rule:** longest flow first, as now, but each flow goes to the simulator where `planned + time × speed` is smallest, with ties to the lowest index as now. So the Studio still wins ties.
- **The plan line:** names the factor when it isn't 1.0, as in `full: 52 flows, about 360 s each on 5 simulators (2 here, 3 lent by jae-macbook.local at 1.3 times the time)`.
- **The share's deadline** stays `2 × planned + 120 s`, where `planned` now includes the factor.

### Timing a share

- **On the lent Mac, `serve`** records seconds since it started, and adds them to `status.json` as `timings`:
  - `unpacked`
  - for each slot: `booted`, `installed`, `maestro_started`, `maestro_ended`
  - `results_started`, when it begins to stream the results tar
- **On the Studio, the runner** measures:
  - when the payload finished going out
  - when the results tar finished unpacking
  - when `ssh` exited
- **The runner then writes the timing line** into the step's summary, so the engine's log keeps it:
  - **payload:** the Studio's send time
  - **boot and install:** the latest `maestro_started` minus `unpacked`
  - **flows:** the latest `maestro_ended` minus the earliest `maestro_started`
  - **results back:** the share's total on the Studio minus the Mac's `results_started`. That covers the results tar, any wait on Maestro after its last flow, and the connection.

  A lost share writes the parts it knows.

## Tests

- **Unit tests:**
  - a factor from known samples
  - the 5-flow minimum and the clamp
  - the weighted split: a 1.5 Mac gets proportionally less, and ties still go to the Studio
  - older history files still load
- **Runner tests**, with the stub Mac:
  - a history where the Mac ran 1.5 times as long gives it fewer flows than before
  - the plan line names the factor
  - the timing line appears, with all four parts
- **On the MacBook side:** `status.json` holds `timings` with every field.

## Left to the builder

- The exact names inside `timings`, and the wording of the timing line beyond the four parts.
- Whether the factor needs the 5 flows across one run or several.
