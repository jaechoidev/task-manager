# A faster red check: the change for a project's `verify.sh`

The red step runs `./verify.sh --red FLOW...`: it builds the app as it is, then every new acceptance flow must fail. On 2026-12-17 it took 227 to 247 s each of the four times it ran for BLNK-Tracker-Water #101's five flows. This is the change to `verify.sh` that makes it faster. It is a patch only. It is applied nowhere yet.

The engine side is in this branch. When the worktree's `verify.sh` has a line that is `# factory: red shards` alone, which patch 1 adds, the red step takes every free simulator slot of this Mac, up to three and no more than it has new flows, and passes them in `FACTORY_SLOT_SIMULATORS` as the full run gets its own. Without that line it takes one slot, as before, since today's `verify.sh` uses only the first in red mode. So the engine can be updated before or after the projects, and the split starts with whichever comes last.

## Where red's time goes

Measured from the red logs in `~/.factory/runs/jaechoidev__BLNK-Tracker-Water/issue-101/*/03-red.*.log`, the macOS unified log (`log show`, each `xcodebuild`, `simctl` and Maestro `java` process's first and last line), and for the last run the birth times of the files under the worktree's `build/` and `build/mac/`. The per-flow times are the ones Maestro printed.

| Part | Run 1 (06:12) | Run 2 (06:49) | Run 3 (12:15) | Run 4 (13:12) |
| --- | ---: | ---: | ---: | ---: |
| Start, `simctl list` and 5 `maestro check-syntax` (about 1.1 s each) | 5.9 s | 6.0 s | 6.2 s | 6.1 s |
| iOS build, from a clean `build/` (each attempt has a fresh worktree) | 31.8 s | 31.9 s | 35.1 s | 40.2 s |
| macOS build, clean | 26.4 s | 26.3 s | 33.5 s | 33.5 s |
| Boot (already booted) and install | 0.8 s | 0.8 s | 0.9 s | 0.9 s |
| `maestro test`, whole process | 161.5 s | 160.7 s | 163.5 s | 165.7 s |
| of which the five flows, as Maestro timed them | 153 s | 153 s | 155 s | 156 s |
| of which Maestro's start and its driver | 8.5 s | 7.7 s | 8.5 s | 9.7 s |
| Report check and exit | 0.9 s | 0.9 s | 0.9 s | 0.9 s |
| **Total** | **227.3 s** | **226.5 s** | **240.1 s** | **247.2 s** |

The flows, each failing as it should: `list` 21 s, `days` 20 to 21 s, `today` 31 to 32 s, `settings` 20 to 21 s, `names` 60 to 61 s. Each waits out Maestro's timeout at the first element the app doesn't have yet. `names` does 17 steps before it reaches that element.

In run 4, #136's full run started 12 s after red, on the second simulator, and built and ran Maestro at the same time. That explains run 4's slower builds.

Across every red log on this Mac (99 runs): 90 had one flow and 9 had two or more, all in BLNK-Tracker-Water. All 99 red checks passed, so no new flow ever passed on the app as it was. BLNK-Tracker-Water's red has built the Mac app since #56 (2026-12-04): its one-flow reds take 91 to 175 s, against mostly 40 to 60 s for BLNK-Swipe's, which has no Mac build.

## What the patch changes, in red mode only

1. **No macOS build.** Red runs the new flows on the iOS app, on the base branch's code plus those flows. A Mac build there checks nothing the base branch's own verify didn't. Every other mode still builds for the Mac.
2. **The flows split across the simulators the engine gives.** A line `# factory: red shards` tells the engine this `verify.sh` can, and the engine gives red its extra slots only when it finds that line. The loop that adds the extra slots' simulators now runs in red mode too, as it does for a full run, and stops at as many simulators as there are flows. With two or more, red goes through the same `maestro test --shard-split N --device <udid,udid>` line a full run without the flows runner takes. Maestro 2.12.1 deals the flows round robin, in the order given as far as its source shows, and writes one merged JUnit report to `--output` (`TestCommand.makeChunkPlans` and `mergeSummaries` in its jar). With one slot, or from an older engine, red runs as before.
3. **Red's final check is unchanged.** Every named flow must have run, none may pass, and the same lines decide it. It reads the merged report exactly as it read the single one.

Left out:

- **The flows runner (`FACTORY_FLOWS_RUNNER`) for red.** It runs each failed flow a second time before the failure counts. In red every flow is meant to fail, so that would double the flows' time, and red must not rerun anyway (#17). It is also the only path that lends flows to another Mac, which red must never use. The engine gives no check but the full run a runner, and the patched red ignores the variable as before.
- **Stopping as soon as a flow passes.** Maestro 2.12.1 has no option to end a suite early, on a pass or on a failure (none in `TestCommand`). Stopping it from outside, on the first `[Passed]` line, leaves no JUnit report, so the check would say `Maestro wrote no report` (exit 2) instead of `a new acceptance flow already passes` (exit 1), and it would no longer be the same check. It would also have saved nothing: none of the 99 recorded reds had a passing flow, and the run stops at red either way.
- **Ordering the flows to balance the shards.** Round robin in the given order put `list`, `today` and `names` (113 s) on one simulator and `days` and `settings` (41 s) on the other. A new flow has no time on record, and neither its size nor its step count predicted its time here (`today` is the shortest file and the second longest flow).

## Expected savings

From the measurements above, on this Mac's simulator pool of 2:

| Change | BLNK-Tracker-Water #101 (5 flows) | A two-flow red there | A one-flow red there | BLNK-Swipe, BLNK-ViewRef |
| --- | --- | --- | --- | --- |
| No macOS build (patch 2) | 26 to 34 s | 26 to 34 s | 26 to 34 s | nothing: they have no Mac build |
| Split across 2 free simulators (patch 1 and the engine) | about 41 s: the flows take 113 s instead of 154 s | the shorter flow's time, 25 to 44 s on the reds so far | nothing | nothing for one flow |
| Split across 3 free simulators, on a pool of 3 | about 72 s: the longest share is `days` and `names`, 81 to 82 s | as with 2 | nothing | nothing for one flow |
| Both, pool of 2 | from 227 to 247 s down to about 160 to 175 s | from 151 to 170 s down to about 85 to 100 s | from 91 to 175 s down to about 60 to 150 s | none |

The split saves time only when the extra simulators are free as red starts. Red never waits for them, but what it holds, another issue's check waits for. In run 4, #136's full run took the second simulator 12 s after red started. With both changes red would have held both simulators, and that full run would have waited about 2.5 minutes for red to end. Without the marker line red holds one, as before.

What is unsure: two simulators running at once could make each flow slower than alone. BLNK-Swipe's 13 sharded full runs (12-01 and 12-02) timed 50 flows that also ran alone, and together they took 0.97 times as long sharded. Those flows passed, and no red has run sharded yet.

## How to apply it

Both patches are against the project copy of `verify.sh` as it is on `dev` and `main` today. The three copies differ:

- **BLNK-Tracker-Water**: the text below. Apply patch 1 and patch 2.
- **BLNK-Swipe and BLNK-ViewRef**: the same file except `SCHEME` and `PROJECT`, and without the four macOS build lines, which BLNK-Tracker-Water added itself in #56. Apply patch 1 only. Patch 2 does not apply there, and isn't needed.

`git apply --check` passes for each patch on each copy it is meant for, and the two applied one after the other give the same file as both at once. The patched script was run against stand-ins for `xcrun`, `xcodebuild` and `maestro`: with slots `1,2,3` and three flows red used `--shard-split 3` on three simulators, with two flows it used two, with slot `1` alone or no slot it ran unsharded as before, a passing flow still failed it with exit 1, and the full run and `--only` still built for the Mac and split as before.

The template repository, `jaechoidev/app-template`, could not be read from this Mac. The README says its `verify.sh` reads `FACTORY_SIMULATOR` and `FACTORY_ACCEPTANCE_DIR` for devices, and none of the three project copies does, so the template's copy is likely newer than these. The same two changes go there by hand if the hunks don't apply: the `mode = green` test of the extra-slot loop becomes `mode != only` with the red cap in the loop and the marker line next to it, and the macOS build sits inside `if [ "$mode" != red ]`. The owner applies them through the `factory-update-project` skill, on the machine that owns the repositories.

**Order:** either. The patched `verify.sh` works with today's engine, which gives red one slot. The new engine gives red one slot until the project's `verify.sh` has the marker line, so it never holds a simulator a `verify.sh` won't use. If the template's copy is patched by hand, keep the marker as a line of its own: the engine compares each line, trimmed, with `# factory: red shards`.

### Patch 1: split red's flows across the slots (every project)

```diff
--- a/verify.sh
+++ b/verify.sh
@@ -19,7 +19,10 @@
 #                               Exit 0 only when each one is valid Maestro and
 #                               fails. The engine uses this before development,
 #                               to confirm new acceptance flows test something
-#                               the app does not do yet.
+#                               the app does not do yet. Given more than one
+#                               simulator slot, it splits the flows across
+#                               them as a full run does, on no more simulators
+#                               than it has flows.
 set -euo pipefail
 
 # Set these two for this project.
@@ -89,14 +92,20 @@
 fi
 echo "simulator: $SIMULATOR ($udid)"
 
-# A full run given more than one slot splits the flows across their simulators.
-# The extra slots are a bonus: one whose simulator is missing is skipped, and
-# the run goes on with the rest. It splits only when two or more are left.
+# A full run or a red check given more than one slot splits the flows across
+# their simulators. The extra slots are a bonus: one whose simulator is
+# missing is skipped, and the run goes on with the rest. It splits only when
+# two or more are left. Red uses no more simulators than it has flows.
+# The engine gives red more than one slot only when it finds the next line.
+# factory: red shards
 devices="$udid"
 shards=1
-if [ "$mode" = green ] && [ -z "${SIMULATOR_UDID:-}" ]; then
+if [ "$mode" != only ] && [ -z "${SIMULATOR_UDID:-}" ]; then
   more="${slots#"$slot"}"
   for n in ${more//,/ }; do
+    if [ "$mode" = red ] && [ "$shards" -ge "${#flows[@]}" ]; then
+      break
+    fi
     id="$(simulator_named "factory-sim-$n")"
     if [ -z "$id" ]; then
       echo "slot $n has no simulator 'factory-sim-$n', so the flows run without it: run factory capacity --prepare"
```

### Patch 2: no macOS build in red mode (BLNK-Tracker-Water)

```diff
--- a/verify.sh
+++ b/verify.sh
@@ -125,9 +125,14 @@
   -derivedDataPath build -quiet CODE_SIGNING_ALLOWED=NO build
 echo "build: ok"
 
-xcodebuild -project "$PROJECT" -scheme "$SCHEME" -destination "generic/platform=macOS" \
-  -derivedDataPath build/mac -quiet CODE_SIGNING_ALLOWED=NO build
-echo "macOS build: ok"
+# Red mode only runs the new flows on the iOS app, and its code is the base
+# branch's plus those flows, so a Mac build adds nothing there. Every other
+# mode builds the Mac app too.
+if [ "$mode" != red ]; then
+  xcodebuild -project "$PROJECT" -scheme "$SCHEME" -destination "generic/platform=macOS" \
+    -derivedDataPath build/mac -quiet CODE_SIGNING_ALLOWED=NO build
+  echo "macOS build: ok"
+fi
 
 # Unit tests run in every mode but red. Red mode checks new flows, not code.
 # They run one at a time on the first simulator, because parallel testing
```

## Smaller things seen, not in the patch

- Each attempt starts from a fresh worktree, so each red builds from nothing: 32 to 40 s for the iOS app here. #101's four attempts paid it four times. Keeping `build/` between attempts of one issue would make it incremental, but that is an engine change with a risk of a stale build, and it isn't made here.
- `maestro check-syntax` starts a JVM for each flow, about 1.1 s each. Five flows cost 6 s.
- `xcrun simctl boot` runs after the build. Both pool simulators were booted already, so it cost under a second. After a restart of the Mac, booting before the build would let the two overlap.
