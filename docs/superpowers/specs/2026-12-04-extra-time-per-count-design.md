# A lent Mac's extra time, per number of lent simulators

Status: approved by Jae, 2026-12-04. Not built yet. A small change on top of the lent Mac's extra time (`2026-12-03-share-extra-time-design.md`).

## Why

NEO's first four lent runs on the extra time (BLNK-Tracker-Water, 2026-12-04) show that the MacBook's extra time depends on how many simulators it boots:

| Lent simulators | Boot and install | Recorded extra time |
|---|---|---|
| 2 | 36 to 37 s | 54.0 s, 48.5 s |
| 3 | 80 to 83 s | 90.9 s, 93.5 s |

One median per Mac under-plans a 3-simulator share and over-plans a 2-simulator one. #22 planned 54 s and ended 44 s after the Studio's own simulators. The third simulator costs the MacBook about 45 s, likely because three boots at once max out its CPU (its lowest idle was 0% in every share).

Small runs also lend when they shouldn't. Tracker-Water's full runs are 4 to 9 flows, and a share costs 70 to 115 s however small it is.

## Goals

- Plan each share with the extra time of the number of simulators it uses.
- Let the split choose how many lent simulators to use, none included, whichever ends the run soonest.
- Small runs stay on the Studio. BLNK-Swipe's big runs (about 50 flows, about 440 s per simulator) keep 3 lent simulators.

## Non-goals and anti-goals

- No setting to keep by hand. The count is chosen per run.
- No change to the speed factor, the extra time's measurement, or what may be lent.
- Anti-goal: one odd share swinging the choice. A count needs 3 shares of its own before its median counts.

## Approaches

- **A. Learn the extra time per count, and let the split try each count (chosen).** It follows the MacBook's real cost per count, and it can choose none.
- **B. Always lend 2 simulators.** It's one config change, but it costs BLNK-Swipe about a minute a run, where a third simulator pays for itself.
- **C. A straight line, a base plus a fixed cost per simulator.** It needs only two counts, but two points always fit a line, and the third simulator's cost comes from CPU contention, not a steady per-simulator price.

## Design

- **Each recorded extra time records how many lent simulators the share used,** the number of slots in its manifest. Entries saved before this carry no count and still load.
- **Kept entries:** the last 5 per count, and the last 5 without a count.
- **A count's extra time:**
  - the median of that count's kept entries, once it has 3
  - otherwise, the median of all the Mac's kept entries (today's rule), once there are 3
  - otherwise 0
  - always held between 0 and 180 s, as now
- **The split tries each count from 0 up to the Mac's slots.**
  - Each try offers that many of the Mac's simulators, each starting at that count's extra time.
  - A try counts only when every offered simulator gets flows. 0 always counts.
  - The split keeps the try with the soonest planned end, the largest of the used simulators' start plus planned flow time.
  - A tie goes to fewer lent simulators.
  - With several lent Macs, it chooses one Mac at a time, in the config's order.
- **The plan line and the share's deadline** use the chosen count's extra time.
- **When the choice is none** for a Mac that was lendable, the step's log says `<step>: <host> not used: the run ends sooner here`, and the Mac is let go right after the split, as a Mac given no flows is now.

## Tests

- The per-count medians: a count's own median once it has 3, the fallback to all entries, 0 before 3 at all, the 0 to 180 s hold, and older files loading.
- The choice: a small run picks 0, a big run picks the most, a middle one picks 2, and a tie picks fewer.
- A runner test: a learned extra time that makes lending lose sends no share and logs the "not used" line.

## Left to the builder

- How an entry stores its count in the history file, as long as older files load.
- The order of the tries, as long as the result is the same.
