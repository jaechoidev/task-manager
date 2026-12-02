# The lent Mac in the Schedule screen, with a pause switch

Status: written 2026-12-02, waiting for Jae's approval. A small change on top of lending (`2026-12-01-lent-simulators-design.md`).

## Why

Jae wants to see the MacBook's simulators next to the Studio's in Factory.app's Schedule screen, and to stop or resume lending from there, instead of switching Remote Login off and on each time.

## Goals

- The Schedule screen's Pools section shows each lent Mac in `remote_simulators`:
  - its name and simulator count
  - whether a full run is using it now, and which issue
  - what it last answered: lendable, or why not, and how long ago
- A **Lend** switch per lent Mac, in the app and on the command line. While it's off (paused), full runs skip that Mac without contacting it, and their log says `<step>: <host> not lent: paused`. The setting survives restarts.
- A **Check now** button that asks the Mac right away and shows the answer.

## Non-goals and anti-goals

- No live progress of a share's flows. The issue's own log has those.
- The engine doesn't ask the Mac on every refresh. The screen shows the last answer, from a full run or from Check now.
- The app doesn't turn Remote Login on or off. That stays a setting on the lent Mac.
- Anti-goal: the pause switch must never look like it closes the Mac. While paused with Remote Login on, the Studio's key can still log in, though only to run `factory remote serve` as `factory-runner`. The app's text and the README say so. Remote Login stays the way to close the Mac.

## Approaches

- **A. A pause flag in the Studio's config (chosen).**
  - `remote_simulators` entries gain `paused`, set through the engine's API and a command.
  - The app already talks to that API, so this is the smallest change. It works from the Studio and, through the tunnel, from the MacBook.
- **B. A switch file on the lent Mac,** which `serve` reads and answers with "not lending".
  - The person at the Mac decides, with no tunnel.
  - But the app talks only to the Studio's engine, so it would need a second path to the Mac. It also only works while the Mac is reachable, which is when you'd least need it.
- **C. Keep Remote Login as the only switch.** It's what Jae wants to avoid.

## Design

### Engine

- **Config:** `RemoteHost` gains `paused: bool`, defaulting to false and left out of the file when false. `lend()` skips a paused host before taking its lock or contacting it, and notes `not lent: paused`.
- **The last answer:** each time `lend()` decides about a host, and each time `factory remote check <host>` or the API's check runs, the engine writes `<home>/remote/<host>.json`:
  - `at`
  - `lendable` (bool)
  - `why`, when it wasn't lendable
  - the probe fields the Mac returned, if it answered
- **In use:** when a run takes a host, it writes `<home>/remote/<host>.use.json` with `repo`, `number`, `since` and its `pid`. It deletes the file when the share ends, lost or not. The schedule counts the Mac as in use only while that pid is alive, so a run that crashed leaves no false "in use".
- **API:**
  - `GET /v1/schedule` gains `"lent": [...]`, one entry per configured host: `host`, `user`, `slots`, `paused`, `last` (the record above, or null), `in_use` (`repo`, `number`, `since`, or null).
  - `POST /v1/remote/<host>/pause` and `POST /v1/remote/<host>/resume` set `paused` in `config.yaml`. They answer 200, or 404 for a host that isn't configured.
  - `POST /v1/remote/<host>/check` runs the probe against this Mac's own, the same as `factory remote check <host>`, records it, and answers with the record. It takes up to about 15 s. When a run is using the host, it answers with the use instead of contacting the Mac.
- **Commands:** `factory remote pause <host>` and `factory remote resume <host>`. `factory remote check <host>` also records its answer.

### App, Schedule screen, Pools section

Below the Studio's pools, one row per lent Mac, in the same style:

```
jae-macbook.local   [slot 1: my-favorite-thing #176 · 4m] [slot 2: ...] [slot 3: ...]   Lend [on]   Check now
3 simulators        lent to #176
```

The state line reads, by priority:
1. `lent to <repo> #<n> · <time>` while in use (its tiles show the issue)
2. `paused` when the switch is off
3. `not lent: <why> · <age>` after an answer that wasn't lendable
4. `lendable · checked <age>`
5. `not checked yet`

Its tiles are dashed and empty when not in use.

- **The switch** calls pause or resume. Its help text: "Paused: full runs leave this Mac alone. To close it, turn off Remote Login on the Mac."
- **Check now** calls the check endpoint and shows a spinner until the answer comes back.

### README

The lending section's switch bullet describes both:
- the app's Lend switch, for "don't use it for now"
- Remote Login, for "closed"

## Tests

- **Engine:**
  - a paused host is skipped without contacting it, with the log line
  - pause and resume change `config.yaml` and the schedule's `lent` entry
  - the last-answer record after a lent, a not-lent and a refused probe
  - in use shows while the run's pid is alive, and not after the run or a crash
  - the check endpoint answers in use without contacting the Mac
- **App:**
  - the Schedule model decodes `lent`
  - the row's state line for each of the five states
  - a render of the Schedule screen with a lent Mac in use and one paused (the app's `--render` mode)

## Left to the builder

- The exact file layout under `<home>/remote/`, and the JSON field names beyond those above.
- How the app shows the check's spinner and errors.
