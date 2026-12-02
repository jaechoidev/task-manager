# Lending the MacBook's simulators to full runs

Status: approved by Jae, 2026-12-01. Not built yet.

## Why

The full run (`check/verify-full`) is the slowest step of every issue, and since the merge queue it sits on every merge's critical path. On the Studio it takes 752 to 848 s on 2 simulators. About 95% of that is Maestro flows: everything before them (incremental build, unit tests, install, Maestro's start) takes 41 to 46 s. The suite grows by about 33 s of flow time with each new flow (1334 s for 41 flows, 1564 s for 47 on my-favorite-thing). Figures are from NEO-TaskManager's logs of my-favorite-thing #99 to #102 and #117, Dec 1, engine 5af325a.

The Studio (M1 Max, 10 cores) fits 2 simulator steps. A third won't fit: during runs the CPU is about 25% idle at load 26.6. The MacBook (M2 Max, 12 cores, 96 GB, Xcode 27.2, Maestro 2.12.1, pool simulators `factory-sim-1` to `-3` already made) sits idle much of the day. Jae wants to lend it to the Studio when he chooses.

Separately, Maestro's `--shard-split` splits flows by count, not time. In #102 one simulator finished 50 s after the other.

## Goals

- While Jae has lending switched on, a full run on the Studio also uses the MacBook's 3 simulators, so the flows spread over 5 simulators instead of 2. NEO's estimate, untested: about 6 minutes instead of 14.
- Flows are split by how long each took in past runs, on the Studio alone as well, which wins back the count split's imbalance.
- Lending off, the MacBook asleep or unreachable, or its tools not matching: the full run goes on with the Studio's own simulators, and says why in its log. It never fails for that.
- A MacBook share lost mid-run (lid closed, Wi-Fi gone, switch turned off) is rerun on the Studio. The issue never fails because of it.
- A flow that fails on the MacBook counts as failed, exactly as on the Studio, with no rerun. The exception is a failure that is the MacBook's own, where Maestro couldn't drive the simulator. The runner tells those apart by the failure itself (below), and only those flows rerun on the Studio (Jae, 2026-12-01: "count it as failed if it's the verify step failure", and a Studio rerun of every failure would take away much of the gain).
- Every merge still passed the whole suite on exactly the code that merges. Both Macs run the same `.app`, built once on the Studio from that commit, and their results form one report.

## Non-goals and anti-goals

- Not a second scheduler. The Studio stays the only machine that picks issues, holds the merge queue and merges. (A MacBook scheduler would start the Studio's running issues again: `queue.rs` `ready()` doesn't skip issues another machine has labelled `in-progress`, and pools, `pick()`'s scope check and the merge lock are per machine.)
- Scoped rounds (`check/verify-flows`, about 90 s on one simulator) stay on the Studio.
- No builds on the MacBook. It only installs and runs.
- No toggle in Factory.app in this version. The switch is Remote Login (below).
- The cfprefsd guard is its own piece of work. When it exists it should cover the MacBook's simulators too.
- Anti-goal: code the agents wrote running as Jae's own macOS user, or able to read Jae's files.
- Anti-goal: the MacBook reachable from the Studio while Jae hasn't switched lending on.
- Anti-goal: a MacBook problem failing an issue, or passing a flow that the Studio's tools would fail.

## Constraints

- **Maestro drives only the simulators of its own Mac.** It can't drive a simulator on another Mac. So the MacBook's share is its own Maestro run on its own list of flows, and the two Macs' results are merged afterwards.
- **`verify.sh` belongs to each project** (synced from app-template), and the engine stays project-agnostic. `verify.sh` decides how to build, test and install. The engine already reads its report at `build/verify/report.xml` (`flows::REPORT`) to carry failed flows into later rounds, so the merged report must stay readable there.
- **The full run executes code the agents wrote.** That includes the app, which in a simulator runs as an ordinary Mac process with its user's rights and can read that user's files, and the flows. Whatever user runs it on the MacBook must have nothing of Jae's. Today Jae's home is `drwxr-x---` with group `staff`, which new macOS users join by default, so a new user could read `~/code`.
- **The Studio's key lives in the account where the agents run,** so an agent could use it. The key must be able to do nothing but hand over a share and take back its results.
- **Tool parity.** Both Macs run the same Xcode build, the same iOS runtime and the same Maestro version, so a flow behaves the same on either.

## Approaches

- **A. The Studio logs into the MacBook (chosen by Jae, 2026-12-01).** Remote Login on the MacBook, for one dedicated user only, key login only. The Studio's key is forced to a single command. At each full run the Studio checks whether the MacBook answers, and if so hands it a share. Smallest build: the engine already runs steps and holds simulator slots. With Remote Login as the switch, the MacBook is only open while Jae lends it.
- **B. The MacBook connects to the Studio.** A service on the MacBook connects out and asks for work, so nothing on the MacBook listens. It needs the engine to accept network connections (it listens only on 127.0.0.1 today) and a protocol for jobs, leases and heartbeats. More to build and to get wrong, and no safer than A once the dedicated user exists, since that user runs agent code either way.
- **A second scheduler on the MacBook.** Rejected, for the reasons under Non-goals.

Jae chose "only when I switch it on" over "whenever it's reachable" for when the MacBook lends.

## Design

### The switch

Remote Login, in System Settings > General > Sharing on the MacBook, allowed for the dedicated user only.

- **On:** the Studio can reach the runner user, and the MacBook's simulators join each full run that finds it free.
- **Off:** nothing can log in. Full runs use the Studio's own simulators.

Lending works on the home network only (Jae, 2026-12-01: "only at home is fine"). The host is a `.local` name. Away from home the probe gets no answer, and full runs stay on the Studio.

SSH, not the file sharing the MacBook already has (Jae asked, 2026-12-01). A share only moves files and can't start anything on the MacBook. Using it would need a program always running on the MacBook that watches a folder for work. The Studio would then poll for results and judge a lost MacBook by a stale heartbeat file. That's approach B's cost again. SSH starts the share directly and notices a dropped connection within about 30 s.

Jae turns it off whenever he wants the machine back. A share running at that moment may finish or be lost, and a lost share is rerun on the Studio.

### On the MacBook: one-time setup, by Jae

1. Create a standard (not admin) macOS user, `factory-runner`.
2. Make Jae's home unreadable to other users: `chmod 700 /Users/jaechoi`.
3. In Remote Login, allow access for `factory-runner` only. Turn on key-only login with a file in `/etc/ssh/sshd_config.d/` that sets `PasswordAuthentication no` and `KbdInteractiveAuthentication no`.
4. As `factory-runner`:
   - its own `factory` binary
   - `factory capacity --prepare` for 3 pool simulators
   - a check that Homebrew's `maestro` and its Java run for this user
5. The Studio's public key, with `restrict,command="/usr/local/bin/factory remote serve"`, goes in a root-owned key file. That file is named by `AuthorizedKeysFile /etc/ssh/authorized_keys/%u` in the same `sshd_config.d` file. `restrict` turns off port, agent and X11 forwarding and the pty.
   - The forced binary is also root-owned, at `/usr/local/bin/factory`.
   - Code run in one share then can't loosen the key or replace the binary for later shares.
   - (My call. It's hardening, not a new boundary. The app can already rewrite its own report on the Studio today. It costs a sudo step at setup and at each MacBook binary update, which only a protocol change needs.)
6. As `factory-runner`, run `factory remote check`. It prints the lending protocol version, the Xcode build, the iOS runtime of its `factory-sim-N` pool (`mixed` when the pool is on more than one runtime), the Maestro version and the ready pool simulators. It fails in any of these cases:
   - it can read `/Users/jaechoi`
   - it can write the key file or the binary

The skill or README section that walks Jae through this is part of the build.

### On the Studio: settings

- `factory remote key` makes a dedicated ed25519 key without a passphrase at `~/.factory/remote/id_ed25519` (the service uses it unattended). It prints the line to paste into `authorized_keys`, with the `restrict,command=` prefix filled in. It never prints the private key.
- `factory remote add <host> --user factory-runner --slots 3` probes the host, shows its host key fingerprint, and only after confirmation records it in `~/.factory/remote/known_hosts`. It then writes to `config.yaml`:

  ```yaml
  remote_simulators:
    - { host: jae-macbook.local, user: factory-runner, slots: 3 }
  ```

- `factory remote check <host>` probes from the Studio and compares versions, without running anything.

Every `ssh` the engine runs uses that key and that known_hosts file, with `BatchMode=yes`, `ConnectTimeout=5`, `StrictHostKeyChecking=yes` and `ServerAliveInterval=10`, `ServerAliveCountMax=3`. It never uses the account's own `~/.ssh`.

### `verify.sh` hands the flows to the engine

app-template's `verify.sh` gets one change. In green mode (the full run), when the engine sets `FACTORY_FLOWS_RUNNER`, it calls that executable in place of its own `maestro test` line, and treats its exit code as Maestro's:

```bash
"$FACTORY_FLOWS_RUNNER" --app "$app" --devices "$devices" \
  --report "$report" --debug-output "$OUT/debug" "${flows[@]}"
```

`$devices` is the comma-separated UDIDs `verify.sh` already booted and installed the app on. Everything before that line (build, unit tests, boot, install) stays as it is.

The engine sets `FACTORY_FLOWS_RUNNER` only for the full-run step of a scoped workflow (`VerifyPlan::IssueFlowsThenAll`, the `check/verify-full` step). Old workflows run `check/verify` every round, and those rounds keep today's path. They neither split by time nor take the MacBook (my call: a host taken by every round would be busy when a full run on the merge path wants it).

The engine points `FACTORY_FLOWS_RUNNER` at an executable that runs `factory flows run` with:
- the engine's own home
- the issue's repository, issue number and step name, so the runner can set the issue's stage itself
- a file in the run directory, where it appends its summary lines (the split, not lent, share lost)

The engine copies those lines into its own log when the step ends, and they also appear live in the step's stdout log (my call). Both directions stay compatible:
- An older `verify.sh` ignores the variable and splits by count, as today.
- An older engine never sets it, so a new `verify.sh` behaves as today.

### `factory flows run`

1. **The flow list.** A directory argument means its top-level `*.yaml` files, sorted. If the directory has a Maestro workspace `config.yaml`, the runner hands everything to one `maestro test --shard-split` on the local devices, exactly as `verify.sh` does today: such a config can change which flows run and how.
2. **Expected times.** The runner keeps a history per repository at `~/.factory/flow-times/<owner>__<name>.json`: the last 5 times of each flow file, from the `time` of its `<testcase>` in passing and failing runs alike. A flow's expected time is the median of its history. A flow with no history gets the median of all known flows, or 30 s when there are none.
3. **Lending.** For each host in `remote_simulators`, the runner tries to take the Studio-side lock `remote-<host>` without waiting (`lock::try_slot`, size 1), so only one full run at a time uses a host. With the lock held, it probes the host (`ssh ... probe`, see below).
   - The host is used only when all of these hold:
     - the probe answers in time
     - its protocol version equals the runner's
     - its Xcode build, the iOS runtime of its `factory-sim-N` pool and its Maestro version equal the Studio's. On the Studio's side the runtime is that of the run's `--devices`. A pool or `--devices` on more than one runtime reads `mixed`, which equals nothing
     - the MacBook is quiet: its CPU was at least 50% idle over the last minute, and memory pressure is normal (see "Telling a MacBook failure from a real one")
   - Otherwise the runner logs why, lets the lock go, and goes on without it.
4. **The split.** Longest expected time first: sort the flows by expected time, longest first, and give each to the simulator with the least planned time so far. The simulators are the local devices and the host's slots. A host's slots count as equal to the Studio's in the first version. The history should record which Mac ran each time, so a speed factor can be added later.
5. **Running.** The runner sends the host's share first (below), then starts one Maestro per local device at once:

   ```bash
   maestro --device <udid> test --format junit --output <shard report> --debug-output <debug dir>/<shard> <flows...>
   ```

6. **The host's share** goes through one `ssh ... run` call. The runner streams a tar on stdin:
   - a manifest (protocol version, expected tool versions, each slot's flow list)
   - the `.app`
   - the share's flow files

   It reads back a tar on stdout with each slot's junit report and debug output. The remote side's stderr lines go into the step's log, prefixed with the host's name.
7. **A lost share.** The whole share is lost when `ssh` exits non-zero without a complete result tar, or when it runs past its deadline: twice its planned time plus 120 s, after which the runner kills it. One slot of it is lost when the result tar holds no report for that slot, for example when its simulator didn't boot, the install failed or its Maestro crashed (my call). The flows of a lost share or slot join a second split over the local devices, run after the local shares finish. A lost share never fails the run by itself. Only a flow that fails when run counts.
8. **A flow that fails on the MacBook** is sorted by its failure, as the next section says. A failure that is the MacBook's own is treated like a lost slot: that flow alone reruns on the Studio, and the Studio's result goes into the report. Every other failure counts as failed, exactly as on the Studio.
9. **The merged report.** All shard reports become one JUnit file at `--report`: a `<testsuites>` holding every `<testcase>`, each with its own `time` and `status`. The counts `verify.sh`'s red check reads (`<testcase `, `status="SUCCESS"`) and `flows::failed_in_report` work on it unchanged. Debug output from the MacBook lands under `<debug dir>/<host>-<slot>/`, so failure screenshots stay where the developer is told to look.
10. **Exit code:** 0 only when every assigned flow has a passing testcase in the merged report. Otherwise 1. A flow missing from every report (a crashed Maestro, say) counts as failed.
11. **History.** After the run, every testcase that ran updates the history file, with the Mac it ran on and whether it passed.

### Telling a MacBook failure from a real one

A flow that runs to the end on the MacBook and fails can mean one of two things. Either the app is wrong, and the Studio would fail it too. Or the MacBook couldn't do its part. These show up differently in Maestro's result, and the runner sorts each failed `<testcase>` by its failure message and Maestro's debug output:

- **The MacBook's own failure:** Maestro couldn't drive the simulator. Its driver didn't start or the connection to it dropped, the app didn't install, the device went away, or Maestro failed in itself rather than in a flow command. The same `.app` installed and ran on the Studio, so none of these says anything about the code. The flow reruns on the Studio.
- **A real failure:** a command of the flow failed against the app. An assertion was false, an element wasn't found in time, or the app crashed. This counts as failed, exactly as on the Studio.
- **A message the runner doesn't recognize** counts as failed, so nothing that might be a real failure ever passes unseen.

The list of MacBook-own messages is built from real Maestro 2.12 output and pinned by unit tests.

One case the result can't tell apart is a MacBook too slow, for example under heavy use, so that a flow runs out of time waiting for an element. That looks exactly like a real "element not found". So it's prevented rather than detected:
- The host is lent only while it's quiet, as the lending check says.
- During a share, the MacBook samples its CPU every 10 s. When it was below 50% idle for more than a minute, the step's log says so next to any failure: `jae-macbook.local was busy during its share (CPU 20% idle)`. Then a person reading the failure knows.
- The history records which Mac ran each flow and whether it passed, so a flow that fails only on the MacBook shows up over time.

For scale: the Studio runs today's flows reliably at about 25% idle and load 26.6, so the flows already tolerate a loaded Mac.

### `factory remote serve` on the MacBook

This is the forced command. It reads `SSH_ORIGINAL_COMMAND` and does nothing but these two:

- **`probe`:** prints, as one JSON line, the protocol version, the Xcode build, the iOS runtime of this Mac's `factory-sim-N` pool (`mixed` when the pool is on more than one runtime), the Maestro version, how many pool simulators exist, and whether a share is running now.
- **`run`:**
  - It takes the runner user's own lock, and refuses if a share is already running.
  - It reads the tar into a fresh temporary directory and checks the manifest's protocol and tool versions against its own.
  - It boots the pool simulators the manifest names, installs the `.app` on each, and runs one Maestro per slot at once with that slot's flows.
  - It writes the result tar to stdout and progress lines to stderr.
  - At the end, or when the connection drops (SIGHUP or SIGPIPE), it kills its Maestro processes, shuts its simulators down so the MacBook gets its resources back, and deletes the directory.

Anything else in `SSH_ORIGINAL_COMMAND` is refused.

### What the log and stage say

- `  full: 47 flows, about 313 s each on 5 simulators (2 here, 3 lent by jae-macbook.local)`
- `  full: jae-macbook.local not lent: <why>`, where `<why>` is one of: no answer in 5 s, Remote Login off (connection refused), busy with another full run, `Xcode 27B52 there, 27B60 here`, `protocol 1 there, 2 here`.
- `  full: jae-macbook.local's share was lost after <n> s (<why>), so its <k> flows run here`
- The stage while it runs: `running every flow on 5 simulators, 3 lent by jae-macbook.local`.

### Updating

The probe compares the protocol version, not the engine commit. The version goes up only when the manifest, tar layout or probe output changes. So most engine updates on the Studio need no MacBook update. When the protocol does change, the MacBook stops being lent until `factory-runner`'s binary is updated, and every full-run log says so. The update procedure (the factory-update-engine skill on the Studio and a MacBook step) states the protocol rule.

## Tests

- **Unit, engine:**
  - sorting failures into the MacBook's own, real and unrecognized, from real Maestro 2.12 messages
  - expected times (median, unknown flow, empty history)
  - the longest-first split, including more simulators than flows
  - merging junit reports, with `failed_in_report` on the merged file
  - probe parsing and the parity comparison
  - the deadline
  - the history update
- **Scenario, `tests/fix_loop.rs`:** the engine runs `ssh` through a command it reads from an environment variable, which the tests point at a stub that runs `factory remote serve` locally against a stub `maestro`. Cases:
  - lent, and every flow passes, with flows on both "Macs" and one merged report
  - not reachable, so the run is local only with a log line
  - lost mid-share, so its flows rerun locally and the issue passes
  - a tool version mismatch, so the run is local only
  - a flow failing on the remote side on an assertion, so the full run fails and that flow is carried into the next round, with no rerun on the Studio
  - a flow failing on the remote side because the driver didn't start, so that flow alone reruns locally and the run passes
  - a MacBook that isn't quiet at the probe, so the run is local only
  - two full runs at once, where the second gets no host
- **Template:** a `scripts/test-verify.sh` case where `verify.sh` with `FACTORY_FLOWS_RUNNER` set calls it with the app, devices, report and flows, and exits with its code.
- **By hand:**
  - one full run with the MacBook lent, compared with a Studio-only run for time and results
  - one run where the lid is closed mid-share

## Risks to settle first

- **Simulators for a user with no GUI login.** Booting simulators and running Maestro over SSH as `factory-runner` while only Jae is logged in to the screen may not work, because CoreSimulator wants a user session. A spike settles it before the plan's first engine task: Jae creates the user, then simctl and Maestro run over SSH as that user. If it needs a login, lending also means logging `factory-runner` in through fast user switching, and the setup says so.
- **MacBook simulator speed** is unmeasured. The first lent run shows it.
- **A MacBook too slow for a flow** can't be told from a real failure by its result. The quiet check prevents it, the busy note flags it, and the history shows it if it still happens.

## Rollout order

Two milestones that ship separately (my call): the time split doesn't depend on the MacBook, so it ships first whatever the spike finds.

**Milestone 1, the time split:**
- `factory flows run` with local devices only, the history file, and the `verify.sh` hook.
- The engine goes to task-manager main at Jae's word, and NEO updates the Studio under its standing OK.
- The `verify.sh` change goes to app-template at Jae's word, then out through factory-update-project sync PRs.
- From then on, the Studio splits by time.

**The spike** runs alongside milestone 1, once Jae has created `factory-runner`.

**Milestone 2, lending:**
1. `remote serve`, `remote key`/`add`/`check`, probe, the share, the lost-share rules, and the scenario tests. Engine to main at Jae's word, then NEO updates the Studio.
2. The MacBook setup by Jae. Then the Studio key and `remote add` by NEO at Jae's word, and `factory remote check` on both sides.
3. A watched first lent run.

## Left to the builder

- The exact manifest format, the tar layout, the protocol numbering, and the subcommand and flag names beyond those named here.
- How the engine makes the `FACTORY_FLOWS_RUNNER` executable (a wrapper in the run directory, or the binary with a fixed argument).
- Whether the speed factor goes into the first version.
- The wording of the setup walkthrough.
