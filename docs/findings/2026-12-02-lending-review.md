# Lending the MacBook: review findings left for later

From the final whole-branch review of feat/lending (milestone 2 of docs/superpowers/specs/2026-12-01-lent-simulators-design.md), 2026-12-02. Its two Important findings were fixed on the branch (c722f4b, 3a785fa). What follows was kept Minor, or can only be checked on the real Macs.

## Minor findings, deferred


New in this review:

1. **A share with a `status.json` is accepted even when `ssh` or the unpacking `tar` failed.** `remote.rs:399-411` ignores both exit codes once `status.json` exists. The spec counts a share as lost when `ssh` exits non-zero "without a complete result tar". A cut stream mostly self-corrects (reports that didn't arrive rerun, flows a short report misses rerun), but a case cut inside its `<failure>` keeps `status="ERROR"` with empty text, so a MacBook-own failure there counts as real and costs the issue a fix round. Treat a non-zero `ssh` or a failed unpack as a lost share.
2. **The busy note measures the share's own load.** The share's sampler (`remote.rs:713-727`) reads the whole Mac's idle share while its three simulators and Maestro JVMs run. Those may keep an M2 Max under 50% idle on their own, so `<host> was busy during its share` (`shards.rs:334-336`) may stand next to most real failures and read to a developer as "the MacBook was too slow". The watched first lent run should read `busy_seconds` and `min_idle` from `build/verify/debug/<host>-share/status.json` before deciding the threshold holds. This is a spec-level point.
3. **A hung (not dropped) share waits out the full deadline before its flows rerun here.** Worst case is build + 2 x planned + 120 s + the share's flows on two local simulators. At today's 47 to 50 flows that is about 22 minutes, inside verify-full's 40-minute timeout (`modules/check/verify-full/module.yaml:8`). It crosses 40 minutes near 95 flows (Studio-only crosses near 140), and a timed-out step Stops the issue (`mod.rs:1595`), which would be a MacBook problem failing an issue. Spec-level: later, cap the deadline so the rerun still fits in the step's time, or end a share whose progress lines stop.
4. **`factory capacity --prepare` as `factory-runner` can't find Maestro** (README.md:722-726). A new user's `PATH` comes from `/etc/paths`, which has no `/opt/homebrew/bin` on this Mac, so `prepare_simulators`' first-contact `maestro hierarchy` (`capacity.rs:347`) fails silently and the first share installs Maestro's driver on every MacBook simulator. The tool list then also flags Maestro and Java, next to the gh, codex and claude warnings the README says to expect. Use `PATH=/opt/homebrew/bin:$PATH factory capacity --prepare` in step 4.
5. **Lending off costs about 5 s per full run.** `lend` (`shards.rs:382-387`) joins the Studio's own `local_probe` (a 2 s `top` sample and a Maestro JVM) even when every host's probe already failed in milliseconds (Remote Login off, away from home). Only wait for it when some host answered.
6. **A slow probe is reported as "no answer in 5 s".** The deadline is 15 s (`remote.rs:347-349`), and the MacBook's `local_probe` runs simctl, xcodebuild, a Maestro JVM and the 2 s sample one after another (`remote.rs:256-268`), which on a cold Mac with no GUI session can approach it. Run the readers in parallel, and word the deadline case as what it is.
7. **Probe forward compatibility.** `probe_host` parses the whole `Probe` (`remote.rs:355`). If a later protocol adds a probe field, an older MacBook's answer fails to parse and the log says `its probe answer couldn't be read`, while the README and the update skill tell the person to expect `protocol 1 there, 2 here`. Read `protocol` first.
8. **Creating `factory-runner` added a guest SMB share.** `sharing -l` on this Mac lists "factory-runner's Public Folder" at `/Users/factory-runner/Public` with guest access 1. macOS adds each new user's Public folder while File Sharing is on. Not lending's doing, but step 1 caused it. One README line: remove it from File Sharing's Shared Folders.
9. **`remote check <host>` can make a starting share refuse.** The probe's `share_running` (`remote.rs:250-252`) holds `remote-share` for an instant, and a `run` arriving then is refused, so its flows rerun here. Only a manual check or the update skill's step can race a full run, since the Studio's own runs serialize on `remote-<host>`. Harmless, noted for completeness.

Deferred Minor items from the task reviews, triaged (each stays Minor unless named above):

- Task 1 M1 and M2 (empty readings equal, misleading doc comment): fixed in Task 3 (`remote.rs:83-85`, `164-174`).
- Task 1 M3, Task 2 M1, ledger cannot-verify (c) (pool runtime): **re-graded to Important 1.**
- Task 2 M2 (`@` argument files): fixed (`remote.rs:568-570`, with a test).
- Task 2 M3 (busy branch and failed-stdout path untested): stays Minor. Pinning the busy branch would also help settle new Minor 2.
- Task 2 M4 (sequential simulator shutdown with stdout still open): stays Minor, but note it sits on the critical path of every lent run, since the Studio's `ssh` returns only after `serve` exits. Shut down in parallel, or close fd 1 once the tar is out.
- Task 2 M5, Task 3 M5 and M6 (long chains, a 210-line `run_flows`, near-duplicate relays): stay Minor.
- Task 3 M1 (`kept.retain` can erase a failure on a stem or `name:` collision): stays Minor. Real Maestro 2.12.1 writes `file` on every case (my-favorite-thing's `build/verify/report.xml` has `file=".maestro/launch.yaml"`), so `file_of` never reaches the stem or name fallback on today's reports, and a Studio-only merge keeps exactly what milestone 1 kept. Letting only rerun shards replace a case would make that hold by construction.
- Task 3 M3 (stage text untested): stays Minor. The slot-lost path now has `a_lent_slot_with_no_report_reruns_its_flows_here`.
- Task 3 M4 (the host's lock held through the local rerun): stays Minor.
- Task 3 M7 (a Maestro start failure waits for the shares): stays Minor.
- Task 3 M9 (a lost slot's stale debug folder): moot. `verify.sh` starts with `rm -rf build/verify` (app-template `verify.sh:59`).
- Task 3 re-review (`time="1.0"` in the left-out test) and its out-of-scope note (a short local report): stay Minor. The local path is milestone 1's, unchanged by reading.
- Task 4 M1 ("a Mac asleep is added all the same" is untrue): stays Minor. The real behavior is safe and its error names the cause.
- Task 4 M2 (Administrators in the Remote Login list, full disk access for remote users): stays Minor. The default is off, and key-only login with root-owned key files keeps an Administrators entry from letting anyone in.
- Task 4 M3 (`sshd -t` only parses, Remote Login on before the file is written): stays Minor. On this Mac the spike's file already has both `no` lines. `sshd -t` would still catch the dangerous ordering mistake, since a `Match` block swallowing `100-macos.conf` would put `UsePAM` inside it, which is a fatal parse error.
- Task 4 M4 (a) `sudo rm` for the spike key and (b) `/usr/local/bin` may not exist: stay Minor (it exists here, root:wheel 755). (c) **re-graded to Important 2.**
- Task 4 M5 (a 711 home passes the home check): stays Minor. Jae's home here is `drwx------`, and macOS's default 750 fails the check as it should. Failing on `access(X_OK)` as well is a one-line change worth making, since the check is the backstop.
- Task 4 M6 (parent folders and non-ENOENT errnos in `not_writable`): stays Minor. `/usr/local/bin` is root:wheel 755 here.
- Task 4 M7 (a replaced host key stays trusted): stays Minor.
- Task 4 M8 (`~/.zshenv` runs before the forced command): stays Minor. The README's sentence is literally true of the two files, and the spec calls this hardening, not a boundary. `factory-runner`'s shell is `/bin/zsh` here. If the hardening should mean what it reads as, `sudo dscl . -create /Users/factory-runner UserShell /bin/sh` closes it, since sh-mode bash reads no startup file for `-c` and `restrict` already turns off `~/.ssh/rc`.
- Task 4 M9 (`--yes` when an agent runs `add`): stays Minor.
- Task 4 M10 (no test for `ssh-keyscan` giving nothing): stays Minor.
- Task 4 M11 (`remote.rs` is 1301 lines): stays Minor. It holds four jobs that split cleanly: the probe and checks, `serve`, the Studio's `ssh` side, and the setup commands.


## From the re-review of the fix

  - `lendable` treats `mixed` like empty, never equal. `mismatch` fails a tool when either side isn't `one_version` (remote.rs:173-187), so `mixed` matches nothing, not even another `mixed`. Pinned in `lendable_says_why_in_order` (three new asserts).
- **Minor.** README.md:815: "To move a pool to another iOS, delete its simulators ... then run `factory capacity --prepare` again" can only move a pool to the newest iOS installed on that Mac (`pick_runtime`, capacity.rs:284-287, used at 299). When the other Mac's pool is on an older iOS, this recipe can't reach it. Say the pool moves to the newest iOS installed, so it is the Mac that is behind that moves.
- **Minor.** README.md:822: "So undo every part of the setup" claims more than the list does. It leaves `factory-runner`, `/usr/local/bin/factory` and `/etc/ssh/sshd_config.d/100-factory.conf`. That is safe. But the same paragraph's example, turning Remote Login on "to log in yourself", meets that file's global `AuthorizedKeysFile /etc/ssh/authorized_keys/%u` with password login off (README.md:691-698), so the owner's own `~/.ssh/authorized_keys` won't let them in. Say "every part that lets the Studio in", or add a line about the sshd file.
- **Minor.** docs/superpowers/specs/2026-12-01-lent-simulators-design.md:173-174 still says `run` "checks the manifest's protocol and tool versions" and boots "the pool simulators the manifest names". 3a785fa updated lines 77, 127 and 170 but not these. The code now leaves iOS out of the share-level check and answers `no simulator` for a slot with no `factory-sim-N` on the manifest's iOS.
- **The pools' device type isn't compared.** The final review's fix for Important 1 named it in parentheses, and the decided fix left it out. `prepare_simulators` makes `iPhone 17`, or the last iPhone type listed when that one isn't there (capacity.rs:304-306), so two pools made under different Xcode versions can differ in model while their iOS matches. The by-hand listing at README.md:812 shows names and UDIDs, not models. Non-blocking. Worth a look at the watched first lent run.

## To check on the real Macs, during the rollout


Carried from the ledger, unchanged: StrictModes with `AuthorizedKeysFile` under `/etc` (a symlink to `/private/etc`), the probe from a GUI Terminal against `serve` over SSH, `serve`'s parent pid, the real Maestro report when its driver never starts, and the real `ssh` wording on a drop. New:

- Whether the six `DRIVER_FAILURES` phrases match real Maestro 2.12.1 failure texts. The spec asks for a list "built from real Maestro 2.12 output". The tests pin the list, not its source.
- Whether `simctl shutdown` stops a simulator that is still booting when the connection drops during a slot's boot (`Leftovers::clean`, `remote.rs:759-776`). If not, it stays booted on the MacBook until the next share.
- `busy_seconds` and `min_idle` on an ordinary share (new Minor 2), and the cold probe's duration against the 15 s deadline (new Minor 6).
- Both pools' runtime and device type, by hand, until Important 1 is fixed.


## Found on the first lent run, 2026-12-02

my-favorite-thing#175 was the first full run with the MacBook lent. Its share never finished:

- **Cause:** `factory-runner` had never logged in at the screen, so its simulators drew everything on the CPU. Each SpringBoard took 60% to 210% of a core, the load average reached 723, and in 13 minutes the MacBook finished 3 of its 30 flows.
- **The fallback worked:** at the deadline (787 s) the Studio killed the share and reran its 30 flows. The run passed, 50 of 50, in 1327 s. On the MacBook, serve, the Maestros and the simulators were gone about a minute later.
- **The fix:** after one screen login, with `factory-runner` logged out again, the same two todo-trial flows on one simulator took 15 s and 33 s, with SpringBoard at 0% to 6%. Before the login they took 58 s and 93 s. In Jae's own account they took 9 s and 16 s. The README's setup step 4 now says the screen login is required.
- **Not explained yet:** about 10 minutes after the share was killed, one `factory remote check` from the Studio got "the key was refused". Five minutes later it worked again. It fails safe, since a run that starts then just stays on the Studio. The MacBook's sshd log needs admin to read, so if it happens again, check it with `sudo log show` for sshd around that time.
