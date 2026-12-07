# Pausing the Studio's share of full runs

Status: approved by Jae, 2026-12-07. Not built yet.

## Why

A lent Mac, today the MacBook, can be paused with the Lend switch on the Schedule screen, so full runs leave it alone. Jae wants the same switch for the Mac Studio: off, a full run gives its flows to the MacBook instead of running them on the Studio's own simulators. Jae set the condition: the Studio steps out only while the MacBook's lending actually works. When no Mac can be lent, the Studio runs the flows as it does today.

## Goals

- One switch, on the Studio's `simulator` row of the Schedule screen, beside the MacBook's Lend switch, with the same command and API shape as a lent Mac's pause.
- While it is off and a Mac is lent, every flow of an iPhone full run goes to the lent Macs' simulators.
- While it is off and no Mac is lent, the full run runs as today, and its log says why.

## Non-goals and anti-goals

- Not each issue's checks (the rounds), iPad full runs or the app build. They stay on the Studio, as lending does today.
- Not freeing the Studio simulators the full run was given (my call): they are the fallback for a lost share. Handing them back mid-run would need the engine and the runner to agree on it, a bigger change.
- Anti-goal: a full run that waits or fails because the Studio is paused and no Mac can be lent.
- Anti-goal: the Studio's pause changing what happens to a lost share, or to a flow Maestro couldn't drive on the lent Mac. Both still run on the Studio.

## Approaches

- **A. A pause for the Studio, beside the lent Macs' (chosen).** The split leaves the Studio's simulators out only when a lent Mac took part. It reuses the lending path and its fallbacks.
- **B. A share for the Studio, from 0 to 1.** A knob nobody asked for, and a share of 0 still needs A's fallback rule.
- **C. Give the full run no Studio simulators.** It removes the fallback, so a run with the MacBook away has nowhere to go.

## Design

- **The setting:** `here_paused: true` in the Studio's `config.yaml`, next to `remote_simulators`. Missing means false, as today, and it is never written when false.
- **The command:** `factory remote pause --here` and `factory remote resume --here`, beside `factory remote pause <host>`. A host and `--here` together are refused.
- **The API:** `POST /v1/here/pause` and `POST /v1/here/resume`. `/v1/schedule` adds `here_paused`.
- **The app:** a "Full runs" switch on the `simulator` pool's row of the Schedule screen, on when not paused. Its help: "Off: iPhone full runs give every flow to a lent Mac while one is lent, and run here when none is."
- **The split, while the Studio is paused, for an iPhone full run:**
  - It asks for lent Macs even when there are no more flows than the Studio's simulators.
  - When at least one Mac is lent, the split uses only the lent Macs' simulators. The plan line reads as today, as in `full: 12 flows, about 300 s each on 3 simulators (0 here, 3 lent by jae-macbook.local)`.
  - When none is lent, the split is today's, after the line `full: this Mac is paused, but no Mac was lent, so the flows run here`.
- **Unchanged:** a lost share, a simulator that leaves no result, and a flow Maestro couldn't drive there all run on the Studio afterwards. An iPad full run never asks for a lent Mac, paused or not.

## Tests

- Config: `here_paused` round-trips, and is not written when false.
- The split, with the runner's stubs: paused and one Mac lent gives every flow to it, paused and none lent runs here with the line, not paused is today's split, and paused with few flows still asks.
- API: pause and resume through `/v1/here`, and `here_paused` in `/v1/schedule`.
- App: the model decodes `here_paused`, and the switch posts to `/v1/here/pause` and `/v1/here/resume`.

## Left to the builder

- The exact wording of the command's output and the API's error bodies, following the lent Mac's.
- The README's wording, in the lending section, the commands table and the API table.
