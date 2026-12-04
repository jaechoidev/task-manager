# A lent Mac's share: its extra time in the split, its own kept outcomes, and its results timed

Status: approved by Jae, 2026-12-03. Not built yet. A small change on top of share timing and the speed factor (`2026-12-02-share-timing-and-speed-design.md`).

## Why

NEO's numbers for six lent full runs of BLNK-Swipe, #192 to #197, all passed in 516 to 648 s:

- **The speed factor learns.** It came on at 1.1 in #194, from 44 flows with times on both Macs. Since then the two Macs' flow times end within about 30 s of each other, and 7 to 14 flows change Macs each run.
- **The Studio still waits 48 to 232 s for the share, every run.** The split plans only flow times. A share also spends time the Studio's own simulators don't, about 100 s:
  - boot and install, 46 to 50 s. The Studio's simulators are ready before the split, because `verify.sh` booted them.
  - Maestro starting, 20 to 27 s. The Studio's Maestro starts too, so only part of this is extra.
  - results back, usually 17 to 24 s, which includes cleanup's 10 s.
- **14 flows have times on one Mac only.** Outcomes keep the last 5 over both Macs together, so five runs on one Mac push the other's times out. A flow with no Studio time is planned from all its times, the MacBook's included, so it looks longer here than it is.
- **Results back took about 2 minutes in #193 and #195,** about 100 s more than usual. Nothing recorded says why, and their share folders went when the pull requests merged.

## Goals

- **The split plans a lent Mac's extra time,** learned from its past shares, so the Studio and the MacBook finish closer together. On a normal run the Studio now waits 48 to 95 s. I estimate this recovers about 20 to 45 s of the run, since the Studio takes on the flows the MacBook gives up.
- **Each Mac keeps its own last 5 outcomes per flow,** so the factor and each flow's Studio time stop losing data.
- **The timing line says enough to explain the next slow results back:** the results' size, how long they took to arrive, and how long after the Studio's own simulators the share ended.

## Non-goals and anti-goals

- No hand-kept setting, as before.
- No change to the factor's rule: the median ratio, at least 5 flows, between 0.5 and 3.
- No change on the lent Mac. Everything here is in the Studio's engine, so the MacBook's factory needs no update.
- Not yet: booting the lent Mac's simulators while the Studio builds (approach B below).
- Anti-goal: one odd share swinging the split. The extra time needs 3 shares before it counts, and it is a median.
- Anti-goal: a few bad shares stopping lending to a Mac for good. A Mac given no flows sends no share, so nothing new is learned. The extra time is capped so that can't happen.

## Approaches

**The extra time**

- **A. Learn it per lent Mac from its past shares, and start its simulators with that much already planned (chosen).** It follows the Mac, the app's size and the network as they change.
- **B. Boot the lent Mac's simulators while the Studio builds.** It removes about 50 s instead of planning for it, but needs a second step in the protocol and a connection before the split is known. Later. A still covers what's left.
- **C. A fixed number in config.** Rejected: the last design ruled out hand-kept settings, and the number moves with the app and the Mac.

**One-sided flows**

- **A. Keep the last 5 outcomes per Mac (chosen).** A few more entries per flow.
- **B. Now and then send a flow to the Mac that has no time for it.** Dropped: flows already change Macs 7 to 14 times a run, and the factor came on by itself in #194.

**The speed model**

- **Keep the median ratio.** A per-flow fit, MacBook ≈ 1.07 × Studio + 1.8 s, matches short flows better (launch runs 1.54 times as long), but over a whole share the median ratio is close enough, and a second learned number needs more data.

**Results back**

- **Measure first.** Without the size and the arrival time, any fix, such as compressing the results, is a guess.

## Design

### The extra time

For one full run whose share came back whole:

- **The share's flow time:** for each lent simulator, the sum of its cases' seconds in its report. The longest of these sums.
- **The lent Mac's overhead:** the share's total on the Studio (`took`) minus its flow time. It covers ssh and the payload, boot and install, Maestro starting, the gaps between flows, results back and cleanup.
- **The Studio's own overhead:** how long `run_here` took for the Studio's simulators, minus the longest of their summed case seconds. Mostly Maestro starting and the gaps between flows, which both Macs have.
- **The run's extra time for that Mac:** the lent Mac's overhead minus the Studio's own. From NEO's normal runs I expect about 50 to 95 s.

**Recorded** in the history, as a new map from host to its last 5 extra times, with `#[serde(default)]` so older files load. Only when the share came back whole: an `Ok` status, a report from every lent simulator and from every Studio simulator, and seconds on every case. Otherwise the run records none.

**Used:**

- **A Mac's extra time:** 0 until 3 are recorded, then the median of the kept ones, held between 0 and 180 s.
- **The split:** each simulator gets a start as well as a speed, 0 for the Studio's and the Mac's extra time for a lent Mac's. `planned` begins at the start instead of 0. The rest of the rule stays: longest flow first, each to the simulator where `planned + time × speed` is smallest, ties to the lowest index. All-zero starts split exactly as now.
- **A lent Mac the split leaves with no flows** gets no share, as now.
- **The plan line** names the extra time when it rounds to at least 1 s, as in `full: 52 flows, about 470 s each on 5 simulators (3 here, 2 lent by jae-macbook.local at 1.1 times the time, plus 70 s)`. Its `about N s each` includes it.
- **The share's deadline** stays `2 × planned + 120 s`, where `planned` now includes the extra time.

### Each Mac's own outcomes

- **`record_outcome`** keeps the last 5 outcomes of the same host, instead of the last 5 overall. A flow that ran on both Macs keeps up to 10. Older files load as they are, and trim as new outcomes come.
- **A flow with no passed time on the Studio** is planned at its median passed time on a lent Mac divided by that Mac's factor, taking the lent Mac that ran it last when there are several. Only a flow with no passed time anywhere falls back to `expected`, as now.
- **The flows' own `times` list** stays as it is.

### The timing line

Three additions, each measured on the Studio:

- **The results' size and arrival.** The Studio copies the results from `ssh` into the unpacking `tar` itself, counting the bytes and noting when the first one came. Results back then reads `results back 119 s (3.2 MB over 104 s)`, the second time being from the first byte to the last unpacked. A long arrival points at the network or the size. A short one points at the wait before the first byte.
- **The lent Mac's load during its flows,** already in `status.json` but not printed: `lowest CPU idle 61%`.
- **How the share ended against the Studio's own simulators:** `ended 38 s after this Mac's own`, or `before`. This is the number the extra time should shrink.

A whole line then reads: `full: jae-macbook.local's share took 518 s: payload 0 s, boot and install 48 s, flows 451 s, results back 19 s (2.1 MB over 3 s), cleanup 10 s, lowest CPU idle 61%, ended 38 s after this Mac's own`. A lost share writes the parts it knows, as now.

## Tests

- **Unit tests:**
  - a Mac's extra time: 0 below 3 shares, the median of the last 5, held between 0 and 180 s
  - learning: a whole share records `took − longest lent sum − (here took − longest here sum)`. A lost share, a missing report or a case without seconds records nothing.
  - the split with starts: a lent simulator starting at 60 s gets fewer flows, ties still go to the Studio, and all-zero starts split as before
  - outcomes per Mac: five Studio outcomes and a sixth on the MacBook keep all six. A sixth on the Studio drops only the oldest Studio one.
  - a MacBook-only flow at 22 s, with the factor at 1.1, is planned at 20 s
  - older history files, with no extra times and mixed outcomes, still load
  - the timing line's new parts, and the parts a lost share leaves out
- **Runner tests, with the stub Mac:**
  - with a learned extra time, the plan line names it and the lent simulators get fewer flows
  - the timing line's size matches what the stub sent
  - a lost share leaves the extra times as they were

## How we'll know

After 3 lent full runs on the new engine, `ended N s after this Mac's own` should be under about 30 s on a normal run, down from 48 to 95 s. NEO can read it from the engine's log. The next slow results back will show whether the time went before the first byte or during the transfer.

## Left to the builder

- The names of the new history field and functions.
- How the copy between `ssh` and `tar` hands the first byte's time to the watch loop.
- The size's units and rounding.
