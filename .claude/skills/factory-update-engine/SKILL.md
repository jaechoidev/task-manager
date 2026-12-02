---
name: factory-update-engine
description: Update the factory engine on the machine that runs it to the latest task-manager main, restart its service, and refresh the skills of every registered project. Use on the Mac Studio when the person says "update the engine", "update factory", or "pull the latest task-manager".
---

# Update the engine

Run this on the Mac Studio in a session started in `~/code/task-manager`. Restarting the service needs the person's word in this conversation, every time.

## 1. See what would be cut off

```bash
curl -s http://127.0.0.1:7878/v1/schedule
```

Reinstalling stops both agents. An issue at work is cut off and picks up at the step it was on the next time it runs. The scheduler starts the next labelled issue as soon as one finishes, so a queue doesn't empty by itself. See what each project runs and what waits:

```bash
curl -s http://127.0.0.1:7878/v1/schedule | jq '.schedulers[].projects[] | {repo: .repo, label: .label, running: [.running[].number], waiting: [.waiting[].number], parked: [.parked[].number]}'
```

`label` is the label that project's issues need in order to run, `today` unless the project set another. If anything runs, say which issues, and how many wait. Then let the person choose:

- **Wait** until the schedule shows nothing running, waiting or parked.
- **Go ahead** now. The running issues are cut off and resume later.
- **Hold the queue.** Before touching a label, write every waiting issue to `~/.factory/held-issues.txt`, one `<owner>/<name> <number> <label>` line each. Then take each one's label off:

  ```bash
  gh issue edit <number> -R <owner>/<name> --remove-label <label>
  ```

  When nothing runs, go on with step 2. Put every label in the file back, then delete the file:

  ```bash
  gh issue edit <number> -R <owner>/<name> --add-label <label>
  ```

  Do it after step 3's `factory service status` passes, and on every way out of this skill once a label is off: a failed pull or build, a "no" to the restart, a failed `status`, or stopping early. A file left from an earlier run means its labels are still off: put them back first.

Changing the labels needs the person's word, like the restart.

## 2. Build the new version

```bash
git -C ~/code/task-manager pull --ff-only
```

```bash
cargo install --path ~/code/task-manager
```

This replaces `~/.cargo/bin/factory`. The agents keep running the old program until they start again.

## 3. Restart the service. **Ask** first

Run it from a login shell whose `PATH` finds `git`, `gh`, `claude`, `codex` and the Xcode tools. The agents get that `PATH` and nothing else. Keep the flags it runs with now: they are the arguments after `schedule --watch` in `~/Library/LaunchAgents/dev.factory.schedule.plist`, such as `--parallel 2`, and a `--bind` in `dev.factory.serve.plist`. With none:

```bash
factory service install
```

```bash
factory service status
```

`status` exits 0 only when both agents run and the API answers as its own process. Report the version and process id `curl -s http://127.0.0.1:7878/v1/health` gives.

## 4. Refresh each project's skills

```bash
factory project list
```

For each project, with its `owner/name`:

```bash
factory skills update <owner>/<name>
```

It commits the skills of the new version to the project's default branch through GitHub, as this machine's `gh` account, or says they already match. Report what each one did.

## 5. Check each lent Mac

Skip this when `~/.factory/config.yaml` has no `remote_simulators`. Otherwise, for each `host` there:

```bash
factory remote check <host>
```

`not lendable: protocol <n> there, <m> here` means this release changed `remote::PROTOCOL`. That Mac isn't lent again until its owner rebuilds its `/usr/local/bin/factory` from this commit and installs it with sudo, as the README's "Lending a Mac's simulators" says. Tell the person, with the commit. A Mac that doesn't answer may be asleep or away. Say so, and that the check can be run again once it's back.

## 6. What this skill leaves to others

Project settings, labels and the files that came from the app template are not updated here. The account that owns the projects runs the `factory-update-project` skill for them, on the MacBook. Tell each project's sessions to pull their default branch and start a fresh session, so they load the new skills.
