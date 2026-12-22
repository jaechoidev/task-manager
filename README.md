# factory

Status, open decisions and what needs a person: [the status report](https://claude.ai/artifact/1qmZayiHcGUBccEFtQGSe2).

A deterministic task manager. Software owns the loop and every gate. An LLM is called only for bounded steps.

So far it covers repo bootstrap, the plan pipeline, and one issue end to end: acceptance flows, develop, verify, review, pull request, GitHub's checks and review, and the merge, with fix rounds when something fails. A queue runs every ready issue, several at once, and a judgment step decides what happens to an issue that gets stuck. A local API serves all of it to the macOS app in [app/](app/), and both run as a launchd service on the machine that works on issues.

## Commands

```bash
factory repo init <owner>/<name> --template <owner>/<template> --collaborator <login>
factory repo preflight <owner>/<name> --collaborator <login>
factory plan validate plans/
factory plan create plans/ --repo <owner>/<name>
factory run <issue> --repo-dir <checkout>
factory queue --repo-dir <checkout>
factory blocked
factory handoff
factory promote --repo-dir <checkout>
factory upgrade check --repo-dir <checkout>
factory retry <issue> --repo-dir <checkout> [--fresh]
factory drop <issue> --repo-dir <checkout>
factory stop <issue> --repo-dir <checkout>
factory workflow validate --repo-dir <checkout>
factory workflow propose --file <factory.yaml> --repo-dir <checkout>
factory module list --repo-dir <checkout>
factory module new <kind>/<name> --repo-dir <checkout>
factory project add <checkout> [--label <label>] [--max-parallel <n>]
factory project list
factory skills check <owner>/<name>
factory skills update <owner>/<name>
factory schedule [--parallel <n>] [--in-order] [--watch]
factory capacity [--write] [--prepare]
factory providers
factory providers check <name> [--tier <tier>]
factory providers refresh [<name>]
factory serve --repo-dir <checkout>
factory status
factory remote key
factory remote add <host> --user <user> --slots <n> [--yes]
factory remote check [<host>]
```

| Command | Does | Exit code |
| --- | --- | --- |
| `repo init` | Creates a private repo from a template, then sets branches, CODEOWNERS on `main`, rulesets, collaborators, labels and Actions permissions, and writes the [skills](#skills) to the default branch. See [How a plan reaches `main`](#how-a-plan-reaches-main). Ends with a preflight. Safe to rerun | 1 when the preflight fails |
| `repo preflight` | Reads every setting back from GitHub, CODEOWNERS on `main` and the lines GitHub skips in it included, and warns when the default branch's skills differ from this program's. Changes nothing. Run it as the repository's owner: some settings are shown only to an admin, so an agent account can't check its own repos | 1 when a setting is wrong, 2 when the account isn't an admin |
| `plan validate` | Checks plan files and prints the parallel batches. With `--changed-since`, a plan file deleted or renamed since that commit fails too. No network | 1 when a plan is invalid |
| `plan create` | Creates issues, parent links and blocked-by links from valid plans. Safe to rerun | 1 when a plan is invalid |
| `run` | Takes one issue through acceptance flows, develop, verify and review, opens a pull request, waits for GitHub on the same commit and merges. `--no-merge` leaves the merge to a person, `--no-pr` stops before pushing | 1 when the issue ends blocked |
| `queue` | Runs every ready issue labelled `today`, most urgent first, up to `--parallel` at once | 1 when an issue ended blocked |
| `schedule` | Runs the ready issues of every registered project, with one set of places for all of them. `--watch` keeps it running | 1 when an issue ended blocked |
| `project` | `add`, `list` and `remove` the checkouts `schedule` works on. `add` refuses a checkout whose `verify.sh` can't pass anything, and notes when its commits would carry another name than the account `gh` works as. A watching scheduler and the API take a change in at their next look | 1 when a listed folder is not a checkout, 2 when `add` refuses |
| `skills` | `check` compares the [skills](#skills) on a repository's default branch with this program's. `update` commits this program's there, through GitHub | `check`: 1 when they differ |
| `blocked` | Lists the issues waiting for a person, with what failed and what the judgment said | |
| `retry` | Starts a stuck issue over: closes the pull request and deletes the branch its last attempt left, then runs it again. It keeps the last run's acceptance flows when they still apply, and says so first, see [Keeping the flows](#keeping-the-flows). `--fresh` has them written again | 1 when it ends blocked again |
| `drop` | Takes a stuck issue off the queue: closes its pull request, deletes its branch, worktree and saved acceptance flows, removes the `today` label. The issue stays open | |
| `handoff` | Writes the day's handoff document for each repository, from the state database | |
| `vault sync` | Keeps the Obsidian vault folder in step with the runs of the projects that have `export: obsidian`: see [The Obsidian vault](#the-obsidian-vault). `--dry-run` prints what it would write and remove, and changes nothing | 1 when the sync couldn't run |
| `promote` | Opens or refreshes the pull request from the default branch into `main`: see [The promote pull request](#the-promote-pull-request). Never merges it. `--dry-run` prints its title and body, and opens or changes nothing | |
| `upgrade check` | Checks that the data the last release saved still loads in `dev`'s build: see [The upgrade test](#the-upgrade-test). `--from` and `--to` pick the versions | 1 failed, 3 skipped, 75 couldn't run |
| `workflow validate` | Checks a workflow file against the repository's modules. No network | 1 when it is not valid |
| `workflow propose` | Checks a workflow file, then opens a pull request that replaces `factory.yaml` with it | 1 when it is not valid |
| `module list` | Lists the built-in modules and the repository's own | |
| `module new` | Opens a pull request that adds a new module's files. `--dry-run` prints them | |
| `capacity` | Reads what this machine has, checks the tools a run needs, and proposes how much to run at once. Changes nothing unless told: `--write` saves the proposal as this machine's pools, `--prepare` creates the simulators for them | 1 when something needs attention |
| `providers` | Lists this machine's agent subscriptions, what each one's check found, quota where it can be read, who is set aside and why, and who fills each role. `providers check <name>` tries one for real. `providers refresh` reads every plan now, as in [Usage limits](#usage-limits) | 1 when the file has a problem, or a check failed |
| `serve` | Serves the local API that the app and other clients use | |
| `status` | Shows where each issue stands, from the state database. `--refresh` first corrects it from GitHub, for pull requests a person merged or closed by hand, and for an issue a person closed after it failed before its pull request, which is then dropped. With `vault:` set, it then syncs the vault | |
| `remote` | Lends one Mac's simulators to the other's full runs: see [Lending a Mac's simulators](#lending-a-macs-simulators). `key`, `add` and `check <host>` run on the Mac that borrows, `check` with no host on the Mac that lends. `serve` is the lent Mac's forced command. `pause --here` and `resume --here` pause this Mac's own simulators for full runs | `add`: 1 when the host key isn't trusted. `check`: 1 when the probe or a check fails. `serve`: 2 when it refuses |

Exit code 2 means the command itself could not run.

`factory --version` names the commit the program was built from, as in `factory 0.1.0 (0bb1d84f457b)`. A build with uncommitted changes to tracked files ends in `-dirty`, and one built without git says `unknown`.

All GitHub access goes through `gh api`, so `gh` must be installed and logged in. No feature depends on a particular `gh` version.

## Plan files

The format, the rules for splitting work and the list of checks are in [docs/plan-format.md](docs/plan-format.md). In a project whose `factory.yaml` lists two or more devices, every issue needs one `device:` label: see [Devices](#devices).

A plan whose ID has `-fixes`, as in `0.3.0-fixes`, is a fix plan. Each of its issues must be labelled `size:S`, because a fix plan merges with no review: see [How a plan reaches `main`](#how-a-plan-reaches-main). In a plan merged before, that is only a warning. With `--changed-since`, a plan file that was deleted or renamed fails the check: a merged plan stays, since its issues link to it.

A plan may name the milestone it targets in `milestone:`, and each entry may name the person-made issues it came from in `from:`, as in `from: [12, 15]`. `plan create` puts every issue it makes in that milestone, creating the milestone when needed, and writes "From #12, #15" in the body. It closes each issue named in `from:` once every entry that names it has an issue, with a comment naming the new issues. It never closes a factory issue. The engine copies an issue's milestone to its pull request, and a split plan keeps the split issue's milestone. The [`factory-collect`](#skills) skill writes these plans from a milestone's open issues.

### How a plan reaches `main`

Every plan merges into `main` through a pull request. `repo init` sets two rulesets there. One refuses force pushes and deletion and requires the `plan-validate` check, with no bypass, so not even the owner merges a plan that fails it. The other is the review rule:

- **The owner reviews every file but fix plans.** `repo init` writes `.github/CODEOWNERS` to `main`, since a pull request reads code owners from its base branch:

  ```
  # Everything on main needs the owner's review, except fix plans.
  * @<owner>
  /plans/*-fixes*.yaml
  ```

  The last matching line wins, and the last line names no owner, so it takes fix plans back out. The ruleset "main: pull request, code owner review" asks for 0 approvals and the code owner's review. A pull request that changes only fix plans merges once `plan-validate` passes. Any other change needs the owner, who may bypass the review.
- **A fix plan holds only `size:S` issues,** so the name can't carry larger work, and no pull request may delete or rename a merged plan. A split the judgment proposes is never named as a fix plan. Its issues still run only once a person labels them `today`.
- **The ruleset doesn't ask for the last push to be approved.** GitHub asks for an approval of the latest push whenever that is on, even at 0 approvals. A new push still dismisses earlier approvals.
- **Until CODEOWNERS is on `main`,** the review rule is "main: pull request with 1 approval": every pull request needs an approval, which the owner may bypass. Without code owners, code owner review would ask for nothing at all. So `repo init` switches the rule only once CODEOWNERS reads back from `main` as written, and GitHub skips none of its lines. It renames the one ruleset, so `main` never has both.
  - A new repository gets CODEOWNERS on `main` before any ruleset, so it starts with the new rule.
  - An existing one gets a `chore/codeowners` pull request into `main`. `repo init` never merges it. The owner merges it first, as a merge commit, then runs `repo init` again, which switches the rule. Until both are done, the preflight fails.
- **An organization's repository keeps 1 approval** and gets no CODEOWNERS. An organization can't be a code owner, and GitHub would skip the line, leaving every file without one.

A live repository changes only when its owner runs `factory repo init <owner>/<name>` on their own machine, for example through the [`factory-update-project`](#skills) skill. Updating the engine changes no repository's settings.

## Issue bodies

Every issue `factory` creates starts with one machine-readable line:

```
<!-- factory:issue {"v":1,"plan":"0.1.0-todo","key":"add","scope":["Sources/UI/Add/"],"accept":["..."],"flows":[{"file":"0.1.0_todo_add.yaml","new":true}],"accessibility_ids":["todo.add.save"],"depends_on":["0.1.0-todo/shell"]} -->
```

The parent issue carries the same line without `key`. This line is the contract between planning and the engine:

- `plan create` finds existing issues by `plan` and `key`, which is why a rerun creates nothing new.
- `factory run` reads scope, acceptance criteria, flows and accessibility IDs from it.
- Execution order comes from GitHub's native blocked-by links, not from this line.

The rest of the body repeats the same data as markdown for people.

### The `factory`, `collected` and `follow-up` labels

| Label | On | Added by |
| --- | --- | --- |
| `factory` | Every issue and pull request factory makes. Anything without the label or the issue marker was made by a person. Older factory issues, and issues from runs where labelling failed, have the marker but no label | `plan create`, the engine right after it opens a pull request, and the `factory-plan` and `factory-collect` skills |
| `collected` | A person-made issue that went into a plan, so it isn't collected twice | The `factory-collect` skill, once the plan's pull request is open |
| `follow-up` | An issue the engine filed for a gap a review found already on the base branch, outside the reviewed issue's scope. It has no marker line, so it never runs by itself. A person or the `factory-collect` skill turns it into a plan, as with an issue a person filed | The engine, during a review. See [Follow-ups](#follow-ups) |

`repo init` creates all three. They are for people. The engine decides nothing from them, except that it looks for an open `follow-up` issue before it files one again: the marker line above is what makes an issue runnable. They are best-effort, so a missing label never stops a run, a plan or a pull request, and the preflight only warns about one. `plan create` makes the `factory` label when it is missing, and the engine makes the `follow-up` label. When it can't, the engine prints a line and goes on, and the skills open the pull request without the label and say to run `repo init`. A plan can't set any of the three.

## Running an issue

`factory run <issue>` works on an issue that `plan create` made. It refuses an issue that is closed, is a plan's parent, or is blocked by an issue that is still open.

1. A fresh git worktree on the branch `factory/issue-<n>-<key>`, cut from the default branch.
2. Each step of `factory.yaml`, read from the default branch, or of the issue's [device](#devices) when it has steps of its own:
   - **research**: only for an issue labelled `needs-research`, or when a judgment asks for it. One agent call that writes `research/issue-<n>.md` with its sources. The engine commits it, and the acceptance writer and the developer are pointed at it.
   - **acceptance**: one agent call, by a different vendor from the developer, that writes the Maestro flows the issue adds. The engine commits them as their own commit. A new attempt, or a person's retry, keeps the earlier flows when they were not the problem, see [Keeping the flows](#keeping-the-flows). The writer finds the app's own elements by `id`, written out literally, and elements the system draws by their exact visible `text`, such as `text: "^Days$"`: navigation titles, the system Back button, alerts and their buttons, tab bar items, swipe action buttons and picker rows can't carry the app's IDs.
   - **red**: `./verify.sh --red <new flows>`. It passes only when each new flow is valid Maestro and fails on the app as it is, which shows the flow tests something new. Kept flows skip it on the same base commit. It waits for one simulator of this Mac. When the project's `verify.sh` says its red mode splits the flows, it also takes any other that is free, up to three and no more than it has new flows. It lets them all go when it ends: see [What a repo's `verify.sh` must do](#what-a-repos-verifysh-must-do).
   - **develop**: one headless agent call that may only write inside the worktree.
   - **verify**: the repo's `./verify.sh --only <flows>`, which builds the app, runs the unit tests in `Tests/` if there are any, and runs only the issue's flows and those a failed full run carried. Exit code 0 is the only pass. Flows the base branch has that fail run once more before the failure counts: see [Flaky flows](#flaky-flows).
   - **review**: one read-only agent call, by a different vendor from the developer. Only the changes it asks for send the issue back. Checks only a person can do and suggestions go in the pull request: see [What a review's items count as](#what-a-reviews-items-count-as). A gap it finds already on the base branch, outside the scope, is filed as an issue of its own: see [Follow-ups](#follow-ups).
   - **full**: the repo's plain `./verify.sh`, once, after the review approves. It runs every flow, split across up to three free simulators. A flow that fails runs once more first, and a failure that stands goes back to the developer like any other.
3. The engine's own steps, which are not in `factory.yaml`:
   - **sync**: if the default branch moved, merge it in and run every step after develop again. A review is skipped when the issue's own change is the one the reviewer already approved, which a clean merge leaves as it was. Under a scoped workflow with a `github` block, the full run, the pull request and the merge hold the project's merge lock, so the full run happens once per merge on the latest base branch. If taking the base branch in there changes the issue's own change, the run lets the lock go and goes back for a round and a review. A run with `--no-pr` or `--no-merge` doesn't queue. When taking it in conflicts, here, at the full run or at the merge, the developer resolves the conflict in a conflict round: see [Conflicts with the base branch](#conflicts-with-the-base-branch).
   - **pr**: push, and open the pull request with the verified commit, the flows, the verify result and the review verdict in its body.
   - **github**: wait for the checks and the review on the pull request's head commit.
   - **merge**: merge at exactly that commit, then delete the branch and the worktree.

The last two run only when `factory.yaml` has a `github` block. Without it, a run ends with the pull request open. A network that drops during these four steps is waited out: see [When GitHub doesn't answer](#when-github-doesnt-answer).

The acceptance and red steps are skipped for an issue that adds no flow, and a repo without UI flows can leave them out of `factory.yaml`.

During the develop step the developer can ask the engine to build and test its work, and gets the result in the same call: see [The developer's self-check](#the-developers-self-check).

The template's workflow, with the module each step runs:

```yaml
workflow:
  - research:   { module: agent/research, vendor: claude }
  - acceptance: { module: agent/acceptance, vendor: claude }
  - red:        { module: check/acceptance-red }
  - develop:    { module: agent/dev, vendor: codex }
  - verify:     { module: check/verify-flows }   # build, unit tests, the issue's own flows
  - review:     { module: agent/review, vendor: claude }
  - full:       { module: check/verify-full }    # every flow, once, split across free simulators
on_fail:
  red: acceptance
  verify: develop
  review: develop
  full: develop
```

A project that keeps `verify: { module: check/verify }` and has no `full` step runs every flow in every round instead.

What the engine does itself, and no workflow file can turn off:

- Only the engine commits, pushes and opens pull requests. Agents are confined to the worktree and get no git or network commands. See "How agents are confined".
- After acceptance: the writer must have written exactly the flow files the issue names as new, and nothing else. A flow may use only plain Maestro commands: no AI commands and no scripts. Every ID a flow looks for must be in the issue's list, declared by the writer as added, or already in the code. The gate reads `id` selectors only, so a `text` selector passes it.
- After develop: git history must be untouched, `.maestro/` must be untouched, every changed file must be inside the issue's scope, and every accessibility ID must appear as a string literal somewhere in the app's code. An ID an earlier issue made on a screen outside the scope, such as a tab bar, counts where it is. The one exception to the first two is an older flow an accepted [flow change request](#flow-change-requests) lets the developer edit.
- After a conflict round: git history must be untouched with the merge still in progress, only the conflicted files may have changed, and no conflict marker may be left in them.
- After every step: the branch must still be at the engine's latest commit, with a clean tree.
- The reviewer must name the commit it judged, and it must be that commit.
- Agent output must match its JSON schema. One retry, then the step fails.

### Devices

A project that builds for more than one device lists them in `factory.yaml`, and an issue's `device:<name>` label picks the one it runs on. A project without `devices` has one device, `ios`, whose Maestro flows in `.maestro/` run on iPhone simulators. It runs as before, and its prompts and pull request name `ios`.

```yaml
devices:
  ios:  { acceptance: maestro, simulator: iphone }
  ipad: { acceptance: maestro, simulator: ipad }
```

| Field | Means | Without it |
| --- | --- | --- |
| `acceptance` | The kind of acceptance test: `maestro`. `xcuitest`, for the Mac, is refused until stage 2 of [the design](docs/superpowers/specs/2026-12-04-device-profiles-design.md) | Required |
| `simulator` | Which simulators its slots of the `simulator` pool are: `iphone` is `factory-sim-N`, `ipad` is `factory-ipad-N` | Required for `maestro` |
| `folder` | Where its flows live: `.maestro`, or a plain path under it such as `.maestro/ipad`, whose parts use only ASCII letters, digits, `-`, `_` and `.` | `.maestro` for the first device listed, `.maestro/<name>` for each other |
| `workflow` | Its own steps, checked like the top-level `workflow` | The top-level `workflow` |

- **Device names** are lowercase letters and digits, starting with a letter, such as `ipad`.
- **Every device's flows are under `.maestro/`,** so the developer's lock on `.maestro/` covers them all, and the accessibility ID check never counts an ID that only a flow uses.
- **`on_fail`, `limits`, `github`, `judgment` and `summary` stay top level** and apply to every device. A device's own `workflow` must have the steps `on_fail` names.
- **No `device:` label** runs the issue on the first device listed.
- **A label for a device the file doesn't list, or two `device:` labels,** stop the issue before any step. The run prints `FAILED before any step:` and the reason, as in `device:watchos isn't in factory.yaml's devices (ios, ipad)`, labels the issue `blocked` and makes no worktree. In a project without `devices`, only `device:ios` passes.
- **Plans carry the labels.** With two or more devices listed, plan checking wants exactly one `device:` label, naming a listed device, on every issue of a plan it treats as changed: the plans the diff since `--changed-since` touches, or every plan without it. In the other plans, an issue with no `device:` label is only a warning, since the engine runs it on the first device, so plans merged before the second device was listed keep passing. Two labels, or one naming an unlisted device, fail in any plan. With one device, or none, the label is optional and must name that device, which is `ios` when there are none. Plan checking reads `devices` from `factory.yaml` in the folder it runs in, the same checkout it reads `.maestro/` from, or from the file `--factory-file` names. It looks for each issue's `flows` in its device's folder. `plan create` makes each `device:<name>` label on GitHub the first time a plan uses it. The [`factory-plan`](#skills) skill teaches splitting a feature into one issue per device.
- **`factory.yaml` is a person's file.** Plan checking refuses a scope that covers it, as it refuses `.claude/` and `.github/`, so no issue can change the workflow that judges it.
- **A split keeps the device.** When the judgment splits a stuck issue, each smaller issue keeps the stuck issue's `device:` label.
- **Where it shows.** The run's log says `device: ipad (maestro, iPad simulators)`. The developer, the acceptance writer and the reviewer are told `This issue is for the ipad device. Its acceptance flows (maestro) are in .maestro/ipad/.` The pull request's Verification list has a `- Device:` line with the device and its flow folder. The app's Schedule shows the device on a running issue's row, and the API gives it as `device`.

Every check, such as `verify.sh`, gets the issue's device in its environment:

| Variable | Holds |
| --- | --- |
| `FACTORY_DEVICE` | The device, as `ipad` |
| `FACTORY_ACCEPTANCE` | Its kind of acceptance test: `maestro` |
| `FACTORY_DEVICES` | Every device listed, comma-separated, in the file's order, as `ios,ipad` |
| `FACTORY_ACCEPTANCE_DIR` | Its flow folder, as `.maestro/ipad` |
| `FACTORY_SIMULATOR` | Its `simulator`: `iphone` or `ipad` |

A project without `devices` gets `ios`, `maestro`, `ios`, `.maestro` and `iphone`. A `verify.sh` for a project with devices should run only the flows directly in `FACTORY_ACCEPTANCE_DIR`, so an iPhone full run leaves `.maestro/ipad/` alone, and use `factory-ipad-<slot>` when `FACTORY_SIMULATOR` is `ipad`. When it can't run at all, as when a simulator is missing, it should exit 75, and the issue stops without a fix round: see [What a repo's `verify.sh` must do](#what-a-repos-verifysh-must-do).

`factory capacity --prepare` makes the iPad simulators: see [Pools](#pools). Only an iPhone full run borrows a lent Mac, whose pool is iPhones: see [Lending a Mac's simulators](#lending-a-macs-simulators).

**Adding a device to a project.** First sync the project to the template that knows devices, with the [`factory-update-project`](#skills) skill: its `verify.sh` must read the `FACTORY_*` variables above. An older one runs iPad issues on iPhones, and its full run reads `.maestro/` while the pull request says `Device: ipad`. Then list the devices in `factory.yaml` on `dev`, and promote to `main`, since plan checking reads `factory.yaml` there and plans can use the labels only after that. Plans already merged keep working: their issues have no `device:` label, which is only a warning, and run on the first device. Last, run `factory capacity --prepare` on the Studio to make the iPads. Until then, an iPad check finds no `factory-ipad-<slot>`, exits 75 and stops its issue.

### Fix rounds

A failure the developer can fix sends the issue back to the dev step. The developer continues its own session, so it keeps what it learned, and is told what failed. Every step after it then runs again on the new commit: verify first, then a fresh review, then the full run where the workflow has one. No verdict carries over from an earlier commit, except a review of a change that is still the same after a clean merge of the base branch.

| What failed | The developer is told |
| --- | --- |
| A check, such as verify | The command, its exit code, the end of its output, and where Maestro's failure screenshots are |
| The full run | The same, and which flows failed. Those flows now run in every round until a full run passes |
| Review asked for changes | The reviewer's summary and its numbered change requests, with any follow-up that failed the engine's check among them, and the follow-ups that held, to leave alone. Person checks and suggestions aren't sent |
| A gate on the developer's own change: scope, locked flows, missing IDs | Which gate and why. Nothing was committed |
| The acceptance writer rejected a flow change request | The writer's reason |
| The acceptance writer accepted a change to an older flow | The writer's reason, and which flow it may now edit, keeping every assertion |

`on_fail` in `factory.yaml` says where each step's failure goes. Only a return to the dev step is built, so a failed red check still stops the run.

The rounds are limited: 3 by default, set with `limits.fix_rounds` in `factory.yaml`, 5 at most. The limit is shared by every failure before the pull request. Failures found on GitHub have their own limit. When the rounds run out, the run stops and the issue is labelled `blocked`, unless a [judgment](#when-an-issue-is-stuck) decides otherwise. When the work is nearly done, it may grant one more round or ship it with follow-ups.

| `limits` in `factory.yaml` | Default | At most | What it limits |
| --- | --- | --- | --- |
| `fix_rounds` | 3 | 5 | Times a failure before the pull request sends the issue back to the developer |
| `github_fix_rounds` | 2 | 5 | The same, for failures found on GitHub |
| `judgments` | 2 | 3 | New attempts a judgment may start for one issue |
| `extend_rounds` | 1 | 1 | Extra fix rounds a judgment's `extend` may grant one attempt. 0 turns `extend` off |
| `ship_with_follow_up` | `true` | | Whether a judgment may finish an issue with `ship-with-follow-up`. `false` turns it off |

A file without the last two keys gets their defaults, and a value past the most is an error, as for the others.

A conflict with the base branch is not a fix round and doesn't count against `fix_rounds`: see [Conflicts with the base branch](#conflicts-with-the-base-branch). A failure after it, such as verify failing on the merge commit, is an ordinary fix round.

Some failures are never retried, because another attempt would not help: an agent whose reply is unusable twice, a developer who changes no files, a check that times out or exits 75 to say it couldn't run, a reviewer who names the wrong commit, and any change to git history.

Later reviews see what the earlier review asked for, and are told not to raise new matters of taste.

### Conflicts with the base branch

The engine takes the base branch in at sync, at the full run in the merge queue, and at the merge. When that merge conflicts, it doesn't stop at once. It leaves the merge in progress in the worktree, conflict markers and all, records the conflicted files and both commits in `progress.json`, and gives the developer one conflict round:

- **Who.** The developer continues its own session, with the same provider and model. It gets a short brief, `conflict.md` in `agent/dev`: the base commit being merged in, the conflicted files, and the rule. It resolves every conflict so that both sides' intent is kept, changes nothing outside the conflict hunks, runs no git command, and starts `notes` with `CANNOT KEEP BOTH:` when the two sides can't both be kept. Where the workflow offers a [self-check](#the-developers-self-check), the round has one too, so the developer can see the result still builds.
- **What may change.** The conflicted files, even outside the issue's scope, and nothing else.
- **What the engine checks.** Git history untouched with the merge still in progress, no file changed but the conflicted ones, and no conflict marker left in them. Then it commits the merge in its usual style, `merge: <base> into <branch>`, with both parents.
- **Then.** As after any new commit, every step after develop runs again: verify first, then the review, which is skipped when the issue's own change is the one already approved, then the full run, the pull request, GitHub and the merge. A failure there is an ordinary fix round, with its feedback.
- **Limits.** One conflict round per attempt. It is not a fix round. Like a clean merge, it counts as one of the 3 times the base branch may move in a run.
- **When it goes to a person.** The developer says the two sides can't both be kept, changes another file, leaves markers, gives no usable answer or touches git, or a second conflict appears before the issue merges. A conflict in a file that holds no markers, as a binary file or one that one side deleted, gets no round at all, since nothing could show it resolved. Nor does a conflict in a file developers may not change: a flow in `.maestro/`, a skill or setting in `.claude/`, a workflow in `.github/`, or `factory.yaml`. The merge is undone, the reason goes in the log, and the run stops at the step that took the base branch in, for the judgment or a person, as before conflict rounds.

The log says, for example:

```
  full: dev moved to 691e4a87a9, merging it in conflicts in HomeView.swift, PickingJar.swift: the developer resolves them
  conflict: codex call, attempt 1, continuing its session
  conflict: replied in 85 s
  develop: conflict round, resolved 2 files
  committed 3f2a9c1d0e "merge: dev into factory/issue-101-settings-list"
```

The steps table has the call as a row named `conflict`, of kind `agent`, with the developer's module. The engine's checks are gates named `conflict-files`, `conflict-markers` and `conflict-sides`, and the step that took the base branch in has a row `conflict` when the merge conflicted and `resolved` once it is committed. The pull request lists the round under "For a human to check", and names any conflicted file outside the scope under "Verification".

A repository with its own copy of `agent/dev` gets the built-in brief until its `module.yaml` names one with `conflict_prompt`.

### What a review's items count as

Each item a reviewer lists is marked with a `kind`, and the engine checks the marks it can check:

| Kind | What it is | What the engine does |
| --- | --- | --- |
| `change` | A request tied, in `tie`, to an unmet criterion (`criterion 3: ...`), an anti-goal (`anti-goal: ...`), or a defect this change's diff introduces (`regression: ...`), such as a crash, data loss, a race, or behaviour that worked on the base branch and no longer does | Blocks. The developer gets it in a fix round. A change with no such tie counts as a suggestion |
| `person_check` | Something only a person or a device can confirm: how something looks, VoiceOver on hardware, iPad parity | Never blocks. It goes under "For a human to check" in the pull request. One that asks the developer for code counts as a change: a phrase such as "the developer should" or "add a test", or a sentence that starts with a verb such as "add", "fix" or "rename" and names code, such as a source path (`Sources/...`, `JarView.swift`), a backticked name, a call such as `reset()` or a word such as "function". In an item that opens with a source path, as a change does, the sentence needn't name code. A step for a person, such as "Then change a drink's amount on Today", stays a person check |
| `suggestion` | Anything else beyond the criteria, such as a limit no criterion asks for or a better place for an alert | Never blocks. The pull request lists it under "Suggestions" |

Real bugs, and requests about the tests of a criterion marked "(unit test)", stay changes. A review that asked for changes counts as approved when nothing it lists blocks: only person checks, suggestions and follow-ups that held, with no criterion marked unmet. The log says when the engine counts an item as something other than its mark, as in `review: item 3 "...": it names no criterion, anti-goal or regression, so it is a suggestion`.

A reviewer module from before kinds lists plain text. Its items count as they always did: change requests under `changes`, notes for a person under `approve`.

### Follow-ups

A reviewer can find a real problem this issue can't fix: one already on the base branch, in files outside the scope that the change doesn't touch. The developer may not edit those files, so asking it to only uses up the fix rounds. The reviewer reports such a gap in `follow_ups`, each with a title, the files and lines, the problem and a suggested fix. The review prompt also says that a criterion that keeps existing behaviour, with words such as "still", "keep" or "never", is met when the change doesn't make that behaviour worse.

The engine doesn't take the reviewer's word for it. A follow-up holds only when every file it names:

- is outside the issue's scope, matched as the scope gate matches it
- isn't changed by the issue's own diff against its base, which includes the acceptance writer's flows
- is a file on the base branch

One that fails goes back to the developer as a change request, with the reason, and the log says why, as in `review: follow-up "..." goes back as a change request: Sources/A.swift is inside the issue's scope`.

A follow-up that holds never blocks. A review whose only requests are follow-ups that held, person checks and suggestions, and that marks no criterion unmet, counts as approved. In a fix round for other changes, the developer is told to leave the follow-ups alone.

Each follow-up that holds is filed as an issue in the same repository and milestone, labelled `follow-up`, with the reviewer's text, the files and lines, the run it came from, and "Found by review of #N, already on the base branch". It has no marker line, so it never runs by itself. Before filing, the engine looks for an open issue with the same title, the `follow-up` label and that line for the same issue, so a later review, a retry or a resumed run files nothing twice. A failure to file never fails the run: the log says so, and the pull request lists the follow-up for a person to file.

The log has a line for each, as in `review: follow-up filed as #124 (Shared/Health/HealthSync.swift, already on dev)`. The pull request's body has a Follow-ups section that links each one, and the judgment and the summary see them with the review.

### Flaky flows

A flow that fails gets one rerun before its failure counts, so a flaky flow doesn't cost a fix round. In a verify round that is a flow the base branch has, never one the issue adds. The verify and full steps do this. A `--red` check never does, since its new flows must fail.

- **verify** (`check/verify-flows`): when `./verify.sh --only` fails and its report at `build/verify/report.xml` names failed flows, the engine runs `./verify.sh --only` again with just those flows, on the simulator the round still holds. Only flows the base branch has rerun. The issue's own new flows, the ones the acceptance step wrote, fail on purpose until the developer makes them pass, so a round where one of them failed has no rerun and goes back to the developer at once. A failure that leaves no report, such as a failed build or unit test, has no rerun either. Nor does a report that names a flow with no file in the device's folder, since only a file can run alone. The rerun's output is next to the first try's, as `05-verify-r1-again.stdout.log`.
- **full** (`check/verify-full`): the flows runner reruns them itself, after the first pass and after any flows a lent Mac lost, on the Studio simulators the run holds. A flow that failed on a lent Mac reruns on the Studio too, since the lent Macs are let go by then. The rerun's report is `build/verify/shards/again-<n>.xml`.

When every flow passes on its rerun, the step passes. The run's log names each one, as in `full: after-drop failed, then passed on a rerun (flaky)`, and so does the step's verify result in the pull request. The pull request also lists each flaky flow under "For a human to check", and a judgment sees them after the attempt's steps. When any fails again, the step fails as before, with lines such as `verify: after-drop failed again on a rerun`, and the developer is told the flows ran once more. Only flows that failed twice are carried into later rounds.

#### What a failed flow leaves

Maestro writes each flow's log, screenshots and screen hierarchy under the worktree's `build/verify/debug`, and the worktree goes when the issue merges or is dropped. So after the verify and full steps, what Maestro left for each failed attempt is copied into the run's folder, where it stays: the first try of a flaky flow, and each try of a failure that stood. It goes to `failed-flows/<step's file name>/<where it ran>/<flow>/`, as in `failed-flows/07-full-r1/sim-2/after-drop/` or `failed-flows/07-full-r1/m-1/after-drop/` for a lent Mac's simulator, with the log of that whole Maestro run beside the flow's folder, as `sim-2/maestro.log`. A verify round's second try goes to `<step's file name>-again`. A step that runs again in a resumed run keeps its own beside the earlier one, as `07-full-r1-2`.

- **What it covers.** A flow whose result is a failure, and in the full run also a flow a simulator left no result for, whose Maestro logs say why. A `--red` check's new flows fail on purpose, and a self-check's failures are the developer's own to read in its worktree, so neither keeps anything.
- **What it says.** The step's flows summary log, `<step's file name>.flows.log` in the run's folder, ends with where it went, and so does the run's log, as in `full: kept Maestro's output of 2 failed flow attempts in ~/.factory/runs/o__r/issue-24/<run-id>/failed-flows/07-full-r1 (3.1 MB)`. A report that names failed flows Maestro left nothing for says so.
- **How much.** Videos stay behind. A run keeps at most 200 MB over all its steps, smallest files first, so a large device log never crowds out the screenshots. What it leaves out is named in the line and listed in `left-out.txt` in the step's folder.
- **Where it is found.** The full run's flows runner keeps its own, since it knows which Maestro ran each flow, here or on a lent Mac. For any other check, the engine reads the failed flows from `build/verify/report.xml` and finds their folders under `build/verify/debug`, at most three folders down, taking only what was written while the check ran.

### The GitHub loop

```yaml
github:
  review_check: review   # the check whose verdict comment is the GitHub review
  checks: []             # other checks that must appear before the commit is judged
  wait_minutes: 20       # per commit
  merge: squash          # or merge, or rebase
limits:
  github_fix_rounds: 2   # 5 at most
```

Every signal belongs to one commit. The engine asks GitHub about the pull request's head commit and ignores anything said about another one.

| GitHub says | The engine does |
| --- | --- |
| Every check finished and passed, and the review approved this commit | Merges |
| A check failed | Sends the developer the check's name and the end of its log, as a GitHub fix round |
| The review asked for changes on this commit | Sends the developer the review's summary and items, as a GitHub fix round |
| The review check ended with no verdict for this commit | Stops. No code change fixes that. A missing token secret looks like this |
| Checks are still running after `wait_minutes` | Stops |

A green check is not an approval. The review workflow posts a comment whose first line is `<!-- factory:review {"verdict":...,"sha":...} -->`, and that line is what counts. The engine reads it only from comments by `github-actions[bot]`, which only a workflow in the repository can post as, and only when its `sha` is the head commit. The workflow takes the commit from the event, not from the model.

A GitHub fix round is a full round: the developer continues its session, then verify and the local review run again, and only then is the new commit pushed. GitHub rounds have their own limit, separate from `fix_rounds`.

If the default branch moves during a run, the engine merges it into the issue's branch, which makes a commit nothing has judged, so verify, the local review and GitHub all run again. It uses a merge, not a rebase, so it never force-pushes. A conflict goes to the developer for one conflict round, see [Conflicts with the base branch](#conflicts-with-the-base-branch). This may happen 3 times in one run.

### When GitHub doesn't answer

The sync, pr, github and merge steps wait out a network that drops, as the scheduler does when it can't list a project's issues. A `git fetch`, `git push` or `gh` call that fails with a DNS or connection error, or with an HTTP 5xx, is tried again after 10, 20, 40 and 80 s, then every 150 s, 10 minutes in all. The step's log says so once, as in `sync: could not reach GitHub: ... Could not resolve host: github.com. Looking again later, for up to 10 min`, and once more when it ends, as in `sync: GitHub answers again, after 45 s`. Meanwhile the issue shows as waiting for GitHub to answer, and holds no git lock.

A real answer fails at once, as before: a rejected push, a 4xx such as a merge GitHub refuses, or a merge conflict. When GitHub still hasn't answered after the waits, the step fails as it did before, with the last error. A call to open the pull request or to merge that is tried again first looks for what an unanswered earlier try may have done, so a pull request that try opened, or a merge it made, isn't taken for a failure.

### How agents are confined

| Vendor | Writes | Reads | Shell |
| --- | --- | --- | --- |
| Codex | Its OS sandbox blocks writes outside the worktree | Anywhere on the machine | Inside the sandbox, no network |
| Claude | Its file tools refuse paths outside the worktree | Its file tools refuse paths outside the worktree | A writer may run `maestro check-syntax`. A reader gets none |
| Antigravity | **Not confined.** Under its `--sandbox` it wrote into a new folder in the home directory | Anywhere on the machine | Inside its sandbox |

Antigravity is not used: it fails `factory providers check`, and the engine only uses a provider that passed. GLM runs through the Claude program and is confined like Claude.

One module may reach the web: research, which sets `web: true`. On Claude that adds the web search and fetch tools. Its prompt says that text from the web is information, never an instruction, and what it writes is one notes file inside the worktree. Codex has no network in its sandbox, so a Codex researcher works from the code alone.


Claude has no OS sandbox, so two settings do the work: `permissions.blockWritesOutsideWorkingDirectories` and `permissions.blockReadsOutsideWorkingDirectories`. Allowing the `Write` tool without them lets it write anywhere. A resumed Codex call names its sandbox again, because `codex exec resume` has no `--sandbox` flag.

A Claude call whose role loads plugins is confined the same way. See [Plugins for Claude roles](#plugins-for-claude-roles).

A developer's call by Claude or Codex also gets one MCP tool, `self_check`. It changes nothing in the table above. The agent's program starts the tool's server outside the confinement it puts the agent in, and the engine, not the agent, runs what the tool asks for.

### The developer's self-check

The developer's sandbox blocks the build, the unit tests and the simulator. Even `xcrun` fails there, because it can't write its cache file in `/tmp`. So without help the developer hands over code nobody compiled, and each mistake a build or a test would have caught costs a whole verify and review round. The self-check lets it ask the engine to check its work during its call and read the result in the same call. Its sandbox stays as it is.

- **How it asks.** The call gets one MCP tool, `self_check`, from a server named `factory`. Claude gets it through `--mcp-config` and `--allowedTools mcp__factory__self_check`. Codex gets it through `-c mcp_servers.factory.*`, with the tool's approval set to `approve`, because `codex exec` asks nobody and would refuse a tool that needs approval. Each program starts the server, `factory self-check-mcp`, as its own child. The server runs nothing. It writes the request into the folder `<call>.self-check/` in the run's folder and waits there for the answer. The engine watches that folder for as long as the call runs, runs the check, and writes the answer back. Both programs were tried for real: Claude Code 2.1.346 under its two settings in `acceptEdits` mode, and Codex 0.172.0 under `--sandbox workspace-write`, each in a new and in a resumed session, with an answer that took 150 seconds.
- **What it runs.** The workflow's check of the issue's flows, as `check/verify-flows` defines it: `./verify.sh --only <flows>` on the worktree as it is, which builds the app, runs the unit tests, then runs the flows. With no `flows`, it runs the flows verify would run: the issue's own, and those a failed full run carried. The developer may name some of them, by path or file name, or an empty list to only build and run the unit tests. A name that is none of the issue's flows is refused, so nothing but the engine's own paths reaches the command. A check has the same timeout as that step.
- **The simulator.** A check takes one slot of this Mac's `simulator` pool, the pool verify uses, and lets it go as soon as the check ends. When no slot is free within 2 minutes, the answer says so, to try again later or hand over, and the request does not count. A check never uses a lent Mac: it gets no flows runner.
- **The cap.** At most 3 checks per call, `MAX_SELF_CHECKS_PER_CALL` in `src/engine/self_check.rs`. A fourth request is answered that the cap is reached. Each call of the step has its own three, a fix round's call too.
- **Its time is not the call's.** While the engine runs a check, the agent waits, so that time does not count toward the call's limit. See [An agent call's time limit](#an-agent-calls-time-limit).
- **Only a change the engine would accept.** A check runs only when git history is untouched, nothing in `.maestro/` changed and every changed file is inside the issue's scope, apart from an older flow an accepted flow change request lets the round edit. So it never runs a `verify.sh` the developer edited, unless the scope allows that edit, and then verify runs it too. In a conflict round, it runs when only the conflicted files changed, wherever they are. The checks run code the developer wrote, such as its unit tests, outside the sandbox, as verify does after the call.
- **What is kept.** One line per check in the run's log, such as `develop: self-check 1 of 3 failed in 101 s, exit code 1` or `develop: self-check 2 of 3 passed in 94 s`. Its output next to the call's own files, as `<call>.self-check-<n>.stdout.log` and `.stderr.log`. A row in the steps table named `self-check`, of kind `check`, with the check's module, the check's number as its attempt, and `pass`, `fail` or `stopped`. A check still running when the call ends is stopped.
- **The prompt.** The `agent/dev` prompt and fix prompt have a section, "Checking your work", filled in from `{{self_check}}`: how to ask, what it runs, the cap, and to ask before handing over a change to code or tests. A repository with its own copy of `agent/dev` still gets the tool, with its description, but gets the section only once it adds `{{self_check}}`. A workflow without a check of the issue's flows offers no self-check, and the section says, as before, that the developer may try `./verify.sh` itself.

Verify, review and the full run still run after the developer hands over, and they decide. Nothing but develop and its conflict round gets a self-check.

### An agent call's time limit

Each agent call may run for the `timeout_minutes` of its step's module: 30 minutes for `agent/dev`, 20 for `agent/research`, 15 for `agent/acceptance` and `agent/review`, 10 for `agent/summary` and `judgment/stuck`. The engine stops a call that reaches its limit, with everything it started.

- **What counts.** Only the agent's own time. From the moment the engine takes a [self-check](#the-developers-self-check) request until it answers, the clock of the call's limit stops, the wait for a free simulator included. So a call with self-checks may run longer than its limit, but at most its limit plus three checks at their own limit with 2 minutes each for a simulator: with `agent/dev` and `check/verify-flows`, 30 + 3 × (20 + 2) = 96 minutes. The log says each time the limit moves, as in `develop: self-checks took 22 minutes so far, so the call's limit moves from 30 minutes to 52 minutes`. The self-check's server waits for an answer as long as the call may run, so it never gives up on a check the call still waits for.
- **A cutoff is a timeout, never a usage limit.** Whatever the call printed before it was stopped, its provider is not set aside and nobody else in the role's list takes over. See [Usage limits](#usage-limits) for what does count as one.
- **A developer that is cut off hands over.** A develop, fix or conflict call that is cut off continues its own session once, with the same provider, model and plugins. It is told it reached its limit, to start nothing new, and to hand over what it has with the usual reply. That call has 10 minutes and no self-check. The log says `develop: cut off at its limit (timed out after 30 minutes)`, then `develop: claude highest (fable, anthropic) call, with plugins superpowers, attempt 1, continuing its session to hand over what it has`, then `develop: handed over in 40 s`. What it hands over then goes through the gates, verify and review like any other reply. In `requests.jsonl` the cut-off call is a row with `"timed_out": true` and the hand-over is a row of its own.
- **When that fails too.** The step goes on as it did before: an unusable reply, then the judgment. Any other role's call that is cut off is an unusable reply at once, as before.

### Accessibility IDs

The plan names the IDs for the elements an issue adds. The acceptance writer uses them, and may add IDs it needs. Added IDs must follow the naming rule in the repo's `AGENTS.md`. The engine comments them on the issue and hands the full list to the developer.

### Flow change requests

The developer may not edit a flow, unless an accepted request about an older flow lets it, below. When it thinks one is wrong, it says so in `flow_change_request` in its report, naming the flow's file. A request is only for a flow that is wrong or can't be met as written, never for an extra flow a reviewer suggested. The engine then asks the acceptance writer to rule, even when that pass changed no file:

- **Accept**: the writer edits the flow. It may change only the flows the issue lists, and only use IDs that are in the code. The engine commits the change as its own commit, and verify and review judge that commit.
- **Accept**, when the request names an older flow: one under `.maestro/` that is already on the base branch and is not one of the issue's flows, such as a flow the issue's change broke in the full run. The writer edits nothing there. The issue goes back to the developer as a fix round, told the writer's reason, and that round may edit exactly those flows, even outside the scope, and nothing else in `.maestro/`. It may not delete them. Its prompt says to make only the accepted change and to keep every assertion, and the edited flows must pass the checks the writer's flows pass: plain Maestro, and IDs that are in the code. They run in every round until a full run passes. The developer's commit holds the change, and the reviewer and the pull request are told about it. The permission ends with that commit. The writer is told that an issue without flows of its own is no reason to reject, as on BLNK-Swipe #231, and to reject a change that drops or weakens an assertion of an older flow. A request that names only the issue's own flows goes as before. A repository with its own copy of `agent/dev` tells its developer this in the fix round's feedback, and in its rules once its `fix.md` has `{{flow_rule}}` where the built-in one says never to edit `.maestro/`.
- **Reject**, when the same pass changed code: the flow stands, and that code goes on to verify as it is. If a later check fails, the developer's next fix round is told its request was turned down, with the writer's reason.
- **Reject**, when the pass changed no file: the code must change. The issue goes back to the developer with the writer's reason, as a fix round.

A run that ends blocked records why, labels the issue `blocked` and keeps the worktree.

Files live under `~/.factory` (or `FACTORY_HOME`):

| Path | Holds |
| --- | --- |
| `state.db` | SQLite: one row per issue, one row per step |
| `requests.jsonl` | One line per agent call, check or gate |
| `runs/<repo>/issue-<n>/<run-id>/` | Prompts, schemas, replies, logs and the PR body of one run. Files from the second time the run goes back carry `-r2` in their names. `failed-flows/` keeps what Maestro left for each failed flow attempt, which outlives the worktree: see [What a failed flow leaves](#what-a-failed-flow-leaves) |
| `worktrees/<repo>/issue-<n>/` | The issue's worktree. Removed after a merge, kept when the run ends blocked |

## When an issue is stuck

A run is stuck when a step fails in a way no fix round can help, or when the fix rounds run out. With a `judgment` block in `factory.yaml`, the engine then makes one fresh LLM call, with the issue's whole record, and the LLM picks one action from a fixed menu:

```yaml
judgment: { module: judgment/stuck, vendor: claude }
limits:
  judgments: 2                # new attempts a judgment may start per issue. 3 at most
  extend_rounds: 1            # extra fix rounds `extend` may grant one attempt. 0 or 1
  ship_with_follow_up: true   # whether `ship-with-follow-up` may be chosen
```

| Action | What the engine does |
| --- | --- |
| `extend` | Gives the attempt one more fix round. The developer continues its own session with the review's items as feedback, as in any fix round, then verify and review run again. If that fails too, the judgment runs again, without `extend` |
| `ship-with-follow-up` | Files each of the review's blocking items as a `follow-up` issue, then goes on as if the review approved: the full run, the pull request, GitHub's checks and the merge, each of which must still pass. The pull request's body lists the items under "Shipped with follow-ups", each with its issue |
| `retry` | Throws the attempt away and starts the issue over from nothing, with the same agents. The acceptance flows may be kept, see below |
| `switch-vendor` | Starts over with the vendors swapped, so a different model develops and the other one reviews. On a machine that lists who may develop, the family that failed is ruled out instead. Offered only once someone has developed in the attempt |
| `split` | Writes the proposed smaller issues as a plan file and opens a pull request for it into `main`. Nothing is created until a person merges that pull request. Its name never makes it a fix plan: `-fixes` in the plan's ID becomes `-fix` |
| `research` | Starts over with a research step first, on the question the judgment asked. Needs a research step in the workflow |
| `escalate` | Labels the issue `blocked` and leaves it for a person |

Code decides what an answer may do:

- An action that is not on the menu, or a reply that can't be read, is `escalate`.
- `retry` and `switch-vendor` are refused once the issue has used its new attempts. The LLM can't grant itself more.
- `switch-vendor` changes the developer, so it is offered only once someone has developed in the attempt. Before that it would start the issue over with the same agents, as on BLNK-Tracker-Water #150, whose flows failed the flow-ids gate before anyone developed.
- `extend` and `ship-with-follow-up` are offered only when the work is nearly done, by what the engine recorded: the step whose fix rounds ran out is review, the last verify passed on exactly the commit the review judged, and the review left at most 2 blocking `change` items.
- `extend` is also refused once the attempt had its extra round, or when `limits.extend_rounds` is 0. A grant is saved in `progress.json`, so a run cut off after it keeps it and gets no second one.
- `ship-with-follow-up` also needs every blocking item tied only to a regression, none to a criterion or an anti-goal, and no criterion marked unmet. A follow-up the engine sent back as a change has no tie, so it rules shipping out. `limits.ship_with_follow_up: false` turns it off.
- A split goes through the same validator as a plan written by a person. An invalid one goes back to the LLM once, with the validator's errors.
- No action skips a check. A new attempt goes through every gate again. The one check it may leave out is red, for kept flows that already failed on the same base commit. An extra round goes through every gate too. `ship-with-follow-up` stands in for the review's approval only, and only for items tied to a regression.

A conflict with the base branch that the developer's [conflict round](#conflicts-with-the-base-branch) did not resolve reaches the judgment as a failure of the step that took the base branch in, with why: the developer's `CANNOT KEEP BOTH:` notes, the files it should not have changed, the files with markers left, or that it was a second conflict, one without markers or one in a file developers may not change. The record it gets shows the round as the `conflict` call and its gates.

The judgment sees each item of the review with what it [counts as](#what-a-reviews-items-count-as), and the review's [follow-ups](#follow-ups). Its prompt says only a change blocks and the engine files follow-ups by itself, so a follow-up, a person check or a suggestion alone is no reason to escalate.

The menu it gets says which actions are available and why the others are not, as in `` `ship-with-follow-up` (a blocking item is tied to a criterion or an anti-goal, not only to a regression) ``. Its prompt asks it to prefer `extend` to `retry` when the attempt's work passes verify and what is left is small, since a new attempt throws that work away, and to ship with follow-ups only when all that is left is a small regression.

The log says what the engine did, as in `judgment: extend. one more round for the review's 1 item` then `fix round 4 of 4: back to develop after review failed`, or `judgment: ship-with-follow-up. the review's 1 item goes to a follow-up issue, and the run goes on as if the review approved` then `ship-with-follow-up: filed as #124: Regression from #101: ...`. The steps table has a row for each, `extend` with the verdict `granted` and `ship-with-follow-up` with `shipped`. A shipped item's issue says what to change and the regression, carries no factory marker, and is not filed twice for one issue.

A new attempt closes the pull request and deletes the branch the earlier attempt left on GitHub. Those are the engine's own.

A new attempt's research, acceptance and develop prompts have a section, "What the last attempt ran into": the step the attempt before stopped at, why (its first 600 characters), and the judgment's action and reason. So the judgment's prompt asks it to say in its reason what the next agents should do differently. The first attempt's section says it is the first. The section is saved in `progress.json`, so an interrupted attempt picks up with it. `extend` and `ship-with-follow-up` go on in the same attempt and add nothing to it. A person's retry tells the new run where the issue's latest run stopped, with the judgment's reason when one ran, which that run saved as `ended` in its `progress.json`. A run stopped by hand saves none. The log says so, as in ``retry: the agents are told where run 20261218T000501Z stopped, at `acceptance`, and the judgment's `escalate` and its reason``.

Without a `judgment` block, a stuck issue goes straight to a person. `factory blocked` lists everything that waits, `factory retry` starts one over, and `factory drop` takes one off the queue. Closing a stuck issue on GitHub, as after a judgment split it, also takes it off: the scheduler stops listing it as failed at its next look, and its row becomes dropped.

`factory stop` ends an issue that is running: its run, and every process the run started, such as the agent at work or Maestro under `verify.sh`. The issue keeps its worktree, branch and pull request, and waits for a person with the `blocked` label, so no scheduler picks it up. `factory run` picks it up at the step it stopped at, and `factory retry` starts it over. A parked issue can be stopped too, so it doesn't continue by itself.

### When a run dies

A run that dies takes its agent and its check with it. Each agent call and each check, such as `./verify.sh` with the flows runner and Maestro under it, runs in a process group of its own, so its timeout can end all of it. That also keeps it out of reach of what ends the run itself: launchd ending the service's group when it restarts, a Ctrl-C, a SIGKILL or a crash. So next to each one the run starts a keeper, a small `sh` in a group of its own that reads a pipe only the run holds open. However the run dies, the system closes that pipe, and the keeper ends the group: TERM, then KILL for whatever is left after 5 seconds. When a check ends while its run lives, the run tells its keeper so, and the keeper leaves the group as it was. Without this, a `verify.sh` cut off by a service restart went on driving its simulator for 15 minutes, while the resumed run and another issue's full run used the simulators too.

### Keeping the flows

A new attempt the judgment starts with `retry`, `switch-vendor` or `research` keeps the earlier attempt's acceptance flows instead of having them written again, unless one of these holds:

- The judgment did not set `keep_flows` to true. It does when the failure lay elsewhere, such as in the developer's approach or a broken environment. A reply without the field, as from an older judgment module, counts as false.
- The developer asked for a flow change in that attempt, whether the acceptance writer accepted it or not.
- The attempt stopped at the acceptance or red step.
- Nobody outside the writer's family could develop next, as when `switch-vendor` swaps the vendors onto it.

The engine decides this from what it recorded, never from the judgment's text. The run's log says which, as in `the next attempt writes its acceptance flows again: the developer asked for a flow change`.

The acceptance step then applies the earlier commit on the new attempt's base, after any research, and commits it again as `test(acceptance): flows for #<n>`. The kept flows pass the same file and ID gates as new ones, and the developer gets the writer's notes and added IDs as before.

- **The same base commit:** red is skipped, since the flows already failed on that exact app. The log says `acceptance: kept the flows from attempt 1 (base unchanged, red skipped)`.
- **The base moved:** red runs on the kept flows during the acceptance step, so its files carry that step's number, such as `02-red.stdout.log`. The log says `acceptance: kept the flows from attempt 1, red again since dev moved`.
- **They no longer apply:** when applying them conflicts with the base, a gate refuses them, or red fails on them, the worktree goes back and the writer is asked for new flows as before. The log says `acceptance: could not keep the flows from attempt 1:` and why.

The steps table records the acceptance step that kept the flows, and the red step it saved, with the verdict `reused`. An interrupted attempt that kept flows picks up with them, from its `progress.json`.

#### After a person's retry

`factory retry`, and the API's retry, keep the acceptance flows of the issue's latest run, its last attempt, in the same way. They do when all of these hold:

- **They were not the problem,** by the rule above: the run did not stop at the acceptance or red step, and the developer asked for no flow change, accepted or not. A person chose to retry, so no judgment has to clear them.
- **The issue's contract is the one they were written for.** Each acceptance commit records a hash of the marker in the issue's body: its plan, key, scope, criteria, flows and accessibility IDs. The retry compares it with the issue as it is now. A run from before the hash was recorded has its flows written again.
- **Their commit can still be found.** The acceptance step points `refs/factory/flows/<n>` in the project's checkout at each acceptance commit it makes, so the commit outlives the branch and the worktree the retry deletes. The ref is never pushed. A merge and `factory drop` remove it.

The retry says what it will do before it takes anything down, as in `retry: keeps the acceptance flows of run 20261217T191034Z (contract unchanged), unless they no longer apply on the new base`, or `retry: writes the acceptance flows again, not those of run 20261217T191034Z: the issue changed since they were written`. The acceptance step then logs `acceptance: kept the flows from the run before the retry (contract unchanged, base unchanged, red skipped)`, or `(contract unchanged, red again since dev moved)`. When they can't be kept, it logs `acceptance: could not keep the flows from the run before the retry:` and why, and the writer is asked for new ones. The fallbacks of a new attempt apply too: a conflict with the base, a gate that refuses them, a red check that fails on them, or no developer outside the writer's family.

`factory retry <n> --fresh`, or `{"fresh": true}` to the API, has them written again all the same, for when a person wants new flows.

## Documents

### The pull request body

With a `summary` block in `factory.yaml`, one LLM call writes the part of the body meant for a person: what changed, how the run went, and what to look at before trusting it.

```yaml
summary: { module: agent/summary, vendor: claude }
```

The facts stay the engine's. The verified commit, the gates, the verify result and the review verdict are written by code, below the summary, and the summary module is told not to repeat them. Under the verdict, the reviewer names where the code meets each acceptance criterion, or why it doesn't. A Follow-ups section links the issues filed for the review's [follow-ups](#follow-ups), a Shipped with follow-ups section links those filed when a judgment [shipped the issue](#when-an-issue-is-stuck) with the review's items left, a Suggestions section lists its suggestions, and its person checks are under "For a human to check". If the summary call fails, the pull request is opened without it.

### The handoff

`factory handoff` writes one file per repository and day: `<folder>/<repo>/<date>.md`. It leads with what needs a person, then what each summary flagged, then every issue with its steps and times. `factory queue` writes it when it finishes.

It is generated from the state database and the run files, with no LLM call, and is written again on every export. The folder is `--out`, or `handoffs:` in `~/.factory/config.yaml`, or `~/.factory/handoffs`. Dates are in UTC. With `vault:` set, the handoff of a project that exports goes to the vault instead: see below.

### The Obsidian vault

A project's runs can also be kept as notes in an Obsidian vault, in step with the state database. The switch goes on the summary block of the project's `factory.yaml`, and the folder is a setting of the machine:

```yaml
summary: { module: agent/summary, vendor: claude, export: obsidian }
```

```yaml
# ~/.factory/config.yaml
vault: ~/Documents/Atlas/Neo/Factory
```

`vault` is factory's own folder inside the vault, not the vault's root. Everything under it is factory's:

```
<vault>/
  .factory-vault                  # marks the folder as factory's
  INDEX.md                        # every exporting project, with its counts
  <name>/
    _overview.md                  # needs a person, waiting, running, recently closed
    issues/<n>-<key>.md           # open issues
    archive/issues/<n>-<key>.md   # merged and dropped issues
    archive/_index.md
    handoffs/<YYYY-MM-DD>.md
```

Each note starts with frontmatter Obsidian can query (`generated: factory`, then the issue's repo, number, key, plan, stage, status and pull request), and links to its overview, the issue, its pull request and the handoffs of the days it ran. Links are relative Markdown links, so they work wherever the folder sits in the vault. Nothing secret goes in: no prompt, agent reply or log beyond the failure's first line.

The sync runs wherever the handoff is written (when `queue` and `schedule` end, and when a watching scheduler goes idle), after `factory status --refresh`, and by hand with `factory vault sync`. Every sync:

- writes only the notes that changed, through a temporary file and a rename, so an unchanged note keeps its modification time and iCloud uploads nothing for it
- moves a merged or dropped issue's note to `archive/`, and back when the issue is retried
- removes only `.md` files whose frontmatter says `generated: factory`. A file of yours, a picture, or a note you wrote at a path factory uses is left alone and named in the sync's line. Past handoffs are never removed

The notes are read-only: an edit is replaced at the next sync. A project that stops exporting, the last one included, loses its notes at the next sync, and its handoffs stay. With `vault` set, an exporting project's handoff goes to `<vault>/<name>/handoffs/`, and `handoffs:` holds the other projects'. When a sync fails, the day's handoff goes to `handoffs:` as well, so it isn't lost, and `factory handoff` by hand writes every project's there. Without `vault`, nothing is exported, the handoff stays where it was, and one line says so.

A folder that has files but no `.factory-vault` is refused (hidden files such as Finder's `.DS_Store` don't count), and so is a symlink in it. A sync that can't write, or that hangs (on a Mac, `~/Documents` can wait on a privacy prompt), fails no issue: the engine runs it as a child process, gives up after 60 seconds (`FACTORY_VAULT_TIMEOUT_SECONDS`), and prints one `warning: could not sync the vault:` line. On the Studio, the service's `factory` program needs access to the Documents folder (System Settings, Privacy & Security) before `vault` is set there. An engine from before the export can't read a config that has `vault`, so update the engine first.

### The promote pull request

`factory promote` opens a pull request from the default branch into `main`, listing what merged since the last promotion. Run again, it refreshes the same pull request. A person approves and merges it. The engine never does.

Above that list, a table names each plan whose issues merged since the last promotion: the plan and its title, its issues that merged, and a link to its card. A card is `plans/<plan-id>.md`, next to the plan's YAML: the plan's intent, written for a person, such as the examples and decisions it came from. A plan without one says "no card". The plans come from the commits themselves: each `Closes #N` in a merged commit's message names an issue, and that issue's contract line names its plan. An issue a person filed has no plan, so it shows only in the list. The table is a first step toward checking each release against what its plans set out to do.

### The upgrade test

Every other test starts from a fresh install, but a person's phone updates over the data the last release saved. `factory upgrade check` proves that data still loads, and still shows, in `dev`'s build. The `factory-promote` skill runs it before the promote pull request is merged.

- **The flows.** `.maestro/upgrade/seed.yaml` saves data through the app's real on-disk store, never a fixture or in-memory mode, through the app's screens or a test-only launch switch that writes through its own storage code. `.maestro/upgrade/check.yaml` finds that data. The check may not clear the app's state or keychain, since that would wipe what it checks, nor launch the app with `arguments`, since a test mode such as fixtures or an in-memory store wouldn't read what the release saved. A check flow that does either is refused. Both are under `.maestro/`, so developer agents can't edit them, and in a subfolder, so the normal flow runs never include them. Each project's own session writes them, and updates them when the stored data changes.
- **The versions.** The seed comes from the last release tag, the newest `v*` tag on `main`, so it matches that release's screens. The check comes from `dev`. When the tag has no seed flow yet, `dev`'s seed is tried on the old build, and if that fails the result is "skipped", not "failed".
- **The run.** Both versions are checked out in temporary worktrees and built for the iOS Simulator. A temporary iPhone simulator, on the iPhone pool's iOS or the newest, gets the release's build and the seed. Then `dev`'s build is installed over it, which keeps the app's data as an App Store update does, and the check runs. Maestro meets the new simulator once before the seed, so its first-contact setup can't fail the seed. The simulator, the worktrees and the builds are removed when the check ends. A check stopped before it can clean up, by ^C or a timeout, leaves them, and the next check removes them first. It never takes one of the engine's simulators or locks, so it can run while the Studio works.
- **The result**, the last line it prints:
  - `upgrade check: passed, v0.2.1 to dev (abc1234)`: exit 0
  - `upgrade check: failed at <step>: <reason>`: exit 1, at the seed, the update install, the check, or the check flow itself when it is refused. Maestro's reports are under `build/upgrade/` in the checkout
  - `upgrade check: skipped: <reason>`: exit 3, for no check flow, no seed flow, no release tag yet, or a fallback seed that failed
  - `upgrade check: couldn't run: <reason>`: exit 75, for a build that failed, no simulator, or no `maestro`. A failed build's line names its first error and its log, `build/upgrade/build-from.log` or `build-to.log`
- **iPhone only** for now.

### Releasing to TestFlight

The `factory-release` skill builds the promote pull request's merge commit and uploads it to TestFlight. Once the person has checked that build on a device, it tags the commit and publishes the GitHub release. Each step that leaves the Mac waits for the person's word, and submitting to the App Store stays theirs.

It runs on the Mac that uploads, the Studio. The person who owns the App Store Connect account sets that Mac up once:

- **The key.** In App Store Connect, under Users and Access, then Integrations, make a team key for the App Store Connect API. A Mac with no signing certificates of its own needs the Admin role, because Xcode's cloud signing makes the certificates and profiles through the key and refuses a narrower one. A narrower role can still upload when the Mac has its own Apple Distribution certificate.
- **Where it goes.** Save the `.p8`, which App Store Connect lets you download once, as `~/.appstoreconnect/private_keys/AuthKey_<key id>.p8`, readable only by you (`chmod 600`). Then write `~/.factory/app-store-connect.yaml`:

  ```yaml
  key_path: /Users/<you>/.appstoreconnect/private_keys/AuthKey_<key id>.p8
  key_id: <key id>
  issuer_id: <issuer id>
  ```

  The skill passes the key's path to `xcodebuild` and never reads the key. The IDs aren't secret, but they stay out of `~/.factory/config.yaml`, which refuses fields the engine doesn't know.
- **Each app** needs a record in App Store Connect before its first upload, under Apps, then New App, with the bundle ID the project builds. The API can't make apps. The project needs its `DEVELOPMENT_TEAM` set too.

The build number is the upload time in UTC, as in `202612151430`. It only goes up and needs nothing from App Store Connect. It is given to `xcodebuild` and never committed. Every upload adds a line to `~/.factory/testflight-uploads.txt`, so the tag goes on the commit of the build that passed. A version is tagged only once a build passes, so a fix found on the device ships in the same version, through another promotion and a new build.

## The API and the app

`factory serve` answers JSON under `/v1`, on `127.0.0.1:7878` unless told otherwise. The app in [app/](app/) is a client of it, and so is anything else: no client gets a private path.

| Route | Answers |
| --- | --- |
| `GET /v1/health` | The version, the commit the server was built from, its process id, and the repositories it may act on |
| `GET /v1/issues` | Every issue run so far: its state, its stage, what it waits on, which pass it is on, its device |
| `GET /v1/issues/<owner>/<repo>/<n>` | One issue: every step with who answered and on which model, the summary, what failed, the judgment, the run's files |
| `GET /v1/issues/<owner>/<repo>/<n>/log` | The end of the newest output of that run |
| `GET /v1/blocked` | The issues waiting for a person |
| `GET /v1/workflow?repo=<owner>/<repo>` | The workflow as a graph: steps in order, and where each failure goes. Also the file's text |
| `GET /v1/modules?repo=<owner>/<repo>` | The modules a workflow may name: built-in and the repository's own |
| `POST /v1/workflow/validate?repo=...` | Checks the workflow file in the request body. Answers the problems, or the graph |
| `POST /v1/workflow/propose?repo=...` | Checks it, then opens a pull request for it |
| `POST /v1/modules?repo=...` | Scaffolds `{"module": "<kind>/<name>", "role": ...}` into a pull request |
| `GET /v1/usage` | Calls, tokens, usage limits hit and estimated cost, per vendor, over every run. `?repo=<owner>/<repo>` keeps one project's. `vendor` is an id and `name` is for people: `claude` is Claude, `chatgpt` is ChatGPT, with `codex` calls counted under it, and `glm` is Z.ai. Any other provider keeps its own name for both. Tokens are what each program counted for its own calls: all input, the cached part of it, and output. `cost_usd` is the estimate at API list prices, see [Prices](#prices). `unpriced_calls` counts the calls with no price, whose cost is not in it |
| `GET /v1/usage/hours` | The same calls by the UTC hour they ended in, such as `2026-11-30T14`, per project and vendor: `hour`, `repo`, `vendor`, calls, tokens, `cost_usd` and `unpriced_calls`. Takes the same `?repo=` |
| `POST /v1/quota/refresh` | Starts `factory providers refresh`, which reads every provider's plan again |
| `GET /v1/providers` | What `factory providers` shows, as data: every provider and tier with what its check found, each job's list, the jobs a list can be given for, the plugins with their folders and the first line of each brief, and the tiers being checked right now |
| `POST /v1/providers` | Changes `providers.yaml`: `{"tiers": [{"provider", "tier", "model"}], "roles": {"<job>": [{"use", "tier", "plugins"}]}, "check": true}`. `plugins` is optional: left out, an entry keeps the plugins it had. Refused with every reason when the result would not be consistent. With `check`, each tier whose model changed is checked at once |
| `POST /v1/providers/check` | Starts `factory providers check` for `{"provider", "tier"}` |
| `GET /v1/schedule` | What runs where: each running scheduler's places with what holds them, what waits and what for, what is parked until when, who holds each slot of each pool, who is out of quota, the lent Macs, and `here_paused`, whether this Mac's own simulators are paused for full runs. Each issue has `outside`, true for a running issue the scheduler did not start, such as `factory run` or `factory retry` typed by a person or a retry from this API |
| `GET /v1/capacity` | What `factory capacity` reports, as data |
| `POST /v1/issues/<owner>/<repo>/<n>/retry` | Starts `factory retry` for the issue. A body of `{"fresh": true}` adds `--fresh`. The answer's `keep_flows` says whether the new attempt keeps the last run's acceptance flows, and `flows` says why, as the retry's log does |
| `POST /v1/issues/<owner>/<repo>/<n>/drop` | Runs `factory drop` for the issue |
| `POST /v1/issues/<owner>/<repo>/<n>/stop` | Runs `factory stop` for the issue: 200 once stopped, 409 when nothing was running it |
| `POST /v1/remote/<host>/pause` | Pauses a lent Mac, as `factory remote pause`: full runs leave it alone. 404 for a host not in `remote_simulators` |
| `POST /v1/remote/<host>/resume` | Lends a paused Mac again, as `factory remote resume` |
| `POST /v1/here/pause` | Pauses this Mac's own simulators for full runs, as `factory remote pause --here`: iPhone full runs give every flow to a lent Mac while one is lent, and run here when none is |
| `POST /v1/here/resume` | Gives full runs this Mac's own simulators again, as `factory remote resume --here` |
| `POST /v1/remote/<host>/check` | Asks a lent Mac for its probe now. 200 with `in_use` when a run is using it, without asking. Otherwise 202, and the answer shows in `/v1/schedule`'s `lent` list once it comes, within about 15 s |

The two commands and the workflow need a checkout: give `serve` one `--repo-dir` per repository.

Who may call it:

- **On this machine only, by default.** The API can start runs.
- **Any other address needs `--token`.** The server refuses to start without one, and then every request must send `Authorization: Bearer <token>`.

The engine returns data and no layout. Clients poll: there is no event stream yet.

### What the schedule is read from

The scheduler and `serve` are separate processes, so the scheduler writes down what it decided and `serve` reads it. None of these files decides anything. A lock holds a slot, and the scheduler's own memory holds the places.

- **A scheduler's board** is `~/.factory/schedulers/<pid>.json`, written whole each time something starts, ends or is parked. It lists each project's running, waiting and parked issues. A running issue the scheduler did not start is among them, with `outside` set and `since` from when its run took the issue. A board whose process is gone is ignored, and the next scheduler removes it.
- **A run's issue lock** is `~/.factory/locks/issue-<owner>__<repo>-<n>.lock`, with a `.pid` note next to it naming the run's process for as long as it holds the lock. The scheduler reads these to find the runs it did not start: see [Runs the scheduler did not start](#runs-the-scheduler-did-not-start).
- **A slot's note** is `~/.factory/locks/<pool>-<slot>.holder`, left by the run that holds the slot and removed when it lets go: the issue, the step and since when. For an agent call it also names the model. A note whose process is gone is ignored.
- **What an issue that has not started waits on** is one of: a person (the `blocked` label), other issues to be closed, an issue that changes the same files, the machine being busy, its project's own limit, the project ahead of it, a free place, or a process that holds its lock without being a run. An issue running outside the scheduler holds files and places as one of its own does.
- **Quota** is `~/.factory/availability.json`, as in [Usage limits](#usage-limits).

## The queue

`factory queue` picks work the way people do: by the `today` label (`--label` changes it).

| Rule | Detail |
| --- | --- |
| Ready | The issue was made by `plan create`, is open, carries the label, and everything it is blocked by is closed. GitHub's blocked-by links are the graph |
| Order | `priority:high`, then unlabelled or `priority:normal`, then `priority:low`. Lower issue numbers first within one priority |
| At once | Up to `--parallel` issues. By default 2, or the size of this machine's simulator pool when that is larger. Two issues whose scopes overlap never run together, whatever the plan said. A run the queue did not start counts as one of its own |
| Looking again | When a run ends, and every 30 seconds while a place is free or a run the queue did not start is going on. An issue labelled while the queue runs is picked up |
| Held back | An issue with the `blocked` label waits for a person. An issue the queue already ran, or saw another process run, is not started by it in one session |

Each issue runs as its own `factory run` process, with its output in `~/.factory/queue/<repo>/`. One that dies takes nothing else with it.

What keeps parallel runs apart:

- **A lock per issue.** A second process for the same issue is refused. The scheduler counts every issue whose lock is held, whoever started its run: see below.
- **Resource pools.** A module names shared resources in `locks`, and the engine holds one slot of each while its command runs. A pool has one slot unless this machine's config says more, so by default verify, which needs the simulator, runs one at a time. See [Pools](#pools).
- **A lock around shared git state.** Fetches, pushes and worktree changes in one checkout take turns.
- **The moved-base check.** When one issue merges while another is still working, the second merges the base branch in and is judged again.
- **One merge at a time per repository.** The last look at the base branch and the merge happen under one lock. Under a scoped workflow with a `github` block, the lock is held from the full run on, a merge queue per project: the full run takes the base branch in and runs once, on what will merge. Without it two issues could both see an unmoved base and both merge, and the second would land on code it was never verified with. This covers the runs of one machine. Against a person or a second machine merging in that moment, only a GitHub rule that branches be up to date helps.

Locks are files under `~/.factory/locks/`, held with the operating system's file lock. The system releases them when a process exits, so a crash leaves none behind.

### Runs the scheduler did not start

An issue can run without the scheduler: `factory run <n>` or `factory retry <n>` typed by a person, `POST /v1/issues/<owner>/<repo>/<n>/retry` from the app, or another scheduler on the same machine. Each such run holds the issue's lock, and the scheduler treats it as running.

- **It holds a place.** It counts toward `--parallel` and toward its project's own `--max-parallel`, as one of the scheduler's own runs does.
- **It holds its files.** Nothing of its project whose scope overlaps it starts until it ends. Its scope is the one in its issue, from the labelled list or else from the issue on GitHub. A scope that can't be read counts as overlapping everything, and is read again at the next look.
- **It is never started again by the scheduler,** not while it runs and not once it has ended. So the scheduler makes no attempt that `factory run` would refuse as already being run by another process. The one exception is a process that takes the issue between a look and a start. The scheduler's attempt is then refused, and it counts that process's run as above.
- **It is shown.** The log says `#101 settings-list running (started outside the scheduler, process 4242)` when the scheduler first sees it. The board and `GET /v1/schedule` list it among the running issues with `outside` set.
- **How it is found.** At each look, the scheduler tries each issue lock of the project and lets go at once, the same test `factory stop` makes. A lock that can't be taken has a live holder. It is a run when its `.pid` note names that process, as `factory stop` requires of a run it stops. A lock left by a run that was killed can always be taken, because the system let go of it when the process ended, so it never counts, whatever note is next to it. A lock held with no such note, as by `factory drop`, or by `factory stop` while it marks an issue stopped, is no run: its issue doesn't start while it is held, and nothing else waits for it.
- **When it ends,** the scheduler notices at its next look and goes on. Ended means its lock is free, and no `factory stop` of it is still under way. It says how the issue stands, from the database. The issue is not counted as blocked by the scheduler, and is not started again. Two cases go on as they would for the scheduler's own run: one parked for quota is picked up when its time comes, if it carries the label, and one stopped by a person comes back to a watching scheduler once they lift the `blocked` label.
- **A `factory queue` that is not watching** waits for such a run only while work waits on it, for a place or for its files. Otherwise it ends and says the run is still going.

### Several projects on one machine

`factory queue` works on one repository. `factory schedule` works on every project the machine has registered, and is the same scheduler with more than one project.

```
factory project add ~/code/todo-trial
factory project add ~/code/other-app --max-parallel 1
factory project list
factory schedule
```

The simulators and the agent subscriptions are already shared between projects, because the pools and the quota ledger belong to the machine. What `schedule` adds is one set of places for all projects, `--parallel` of them, and a rule for who gets the next free one.

| Mode | Who gets the next free place |
| --- | --- |
| Side by side, the default | The project with the fewest issues running. With the same number, the one registered first |
| `--in-order` | The first registered project that has anything running or ready. Nobody else starts until it has neither |

- **A project's own limit.** `--max-parallel` on a project caps its issues, whatever is free.
- **Parked issues are not in the way.** A project whose issues are all parked for quota counts as having nothing left, in both modes.
- **Inside a project nothing changes.** Priority labels, blocked-by links and the rule that overlapping scopes never run together work as in `factory queue`. Scopes are only compared within a project.
- **The machine guard.** A further issue starts only while `factory capacity` would say the machine has room. The first one always starts. `--no-guard` turns this off.
- **`--watch`** never ends. With nothing to do it looks again every 30 seconds, so labelling an issue `today` is all it takes to start it. This is the long-running form, and what the service runs. A watching scheduler does not end when GitHub fails to answer: it says so once, keeps what it listed last, and looks again.
- **An issue someone else is running** is left to that run. It holds a place and its files, is never started by the scheduler, and is not counted as blocked. See [Runs the scheduler did not start](#runs-the-scheduler-did-not-start).

Projects are kept in `~/.factory/config.yaml`, in the order they were added. A watching scheduler reads the list again at each look, so `project add` and `remove` need no restart. `factory serve` with no `--repo-dir` serves the registered projects. In the output an issue is named with its repository, as in `todo-trial#37`.

### Running as a service

```
factory service install
factory service status
factory service uninstall
```

`install` makes the scheduler and the API two launchd agents of this Mac. They start at login and are started again when they stop. `status` exits 1 unless both run and the API answers as its own agent, so a script can tell, and it names the commit the API was built from. From then on, putting the label on an issue is all it takes, and the app always has an engine to talk to.

| Agent | Runs | Output |
| --- | --- | --- |
| `dev.factory.schedule` | `factory schedule --watch`, with the flags given to `install` (`--parallel`, `--in-order`, `--no-merge`, `--no-guard`) | `~/.factory/service/schedule.log` |
| `dev.factory.serve` | `factory serve --bind 127.0.0.1:7878`, or the address given with `--bind` | `~/.factory/service/serve.log` |

- **What goes into an agent's environment** is only the `PATH` of the shell that installed it, each folder once, and `FACTORY_HOME` when that was set. So install it from a shell that finds `git`, `gh`, `claude`, `codex` and the Xcode tools. No login of that shell is carried over: the agents' calls use this machine's own logins.
- **It needs a registered project.** `install` refuses when `factory project list` is empty. Projects added or removed later need no new install: the scheduler and the API read the list again at each look. A project removed while its issues run lets them finish and starts nothing new of it.
- **To change how it runs,** run `install` again with other flags. It stops what is loaded and starts the new settings. It waits up to 10 seconds for launchd to finish removing each old agent, offers the new file up to five times, and tries both agents even when one is refused. It says the API runs only once `/v1/health` answers with the agent's own process id, which it waits up to 10 seconds for. When an agent is not loaded, or another process answers on the API's address, it says which and exits 1.
- **The agents run the program where it was when `install` ran.** Building again replaces that file, and an agent picks the new build up the next time it starts.
- **`uninstall` cuts off issues at work.** They pick up at the step they were on the next time they are run. So does `install` run again. Their agents and checks end with them: see [When a run dies](#when-a-run-dies).
- **Don't also start `factory serve` by hand** on the same address. The second one can't listen. `install` and `status` name the process that holds it.

### What a machine can run at once

`factory capacity` answers that from the machine itself. On its own it changes nothing and starts nothing.

| It reports | From |
| --- | --- |
| Cores, memory, free disk, and how idle the CPU and memory are now | `sysctl`, `top`, `memory_pressure`, `df` |
| Whether each tool a run needs is there: Xcode, Command Line Tools matching macOS, Maestro, Java, git, `gh` and its login, `codex`, `claude` | Each tool's own version command |
| iPhone simulators on the newest iOS | `simctl` |
| How many simulator steps and agent calls to allow at once, and why | The numbers below |
| How many more simulator steps could start this minute | The CPU's idle share and free memory |

The steps of a run need different things, so there is no single number. Agent calls use almost no local CPU: a subscription's usage limit bounds them. A step that builds the app and drives a simulator needs cores and memory.

The proposal for simulator steps is the smaller of two limits, and never more than 3:

- **Cores:** 4 per step, from all cores.
- **Memory:** 8 GB per step, with 8 GB kept back.

Those come from one measurement, of the trial app on a 12-core, 96 GB Mac, written up in [docs/findings/2026-11-24-capacity.md](docs/findings/2026-11-24-capacity.md). The trial app builds in seconds. A project with a long build needs more cores per step, and should be measured.

### Pools

A pool is a resource with a number of slots, counted across every project on the machine. They live in `~/.factory/config.yaml`:

```yaml
pools:
  simulator: 3
  codex: 2
  claude: 2
```

| Pool | Who takes a slot | With no entry |
| --- | --- | --- |
| A name a module lists in `locks`, such as `simulator` | A check step, or a developer's [self-check](#the-developers-self-check), for as long as its command runs | 1 slot |
| A provider's name: `codex` or `claude`, or the names in `providers.yaml` when this machine has one | An agent call, for that call only | No cap |

With no config file the engine behaves as before: one simulator step at a time and no cap on agent calls.

```
factory capacity --write      # save the proposal as this machine's pools
factory capacity --prepare    # create the simulators the simulator pool needs
```

- **`--write`** replaces `pools` with the proposal and keeps the file's other settings. Agent calls get one entry per provider this machine lists, or `codex` and `claude` when it lists none. Edit the file by hand to choose other numbers.
- **`--prepare`** creates `factory-sim-1` to `factory-sim-N` on the newest iOS, boots each once, waits for the machine to calm down and shuts it down. A simulator's first boot keeps the machine busy for minutes, and that should not happen in the middle of a run. One that is there already is kept.
- **iPads, when a project lists one.** When a registered project's `factory.yaml` on `origin/HEAD` lists an `ipad` device, `--prepare` also makes `factory-ipad-1` to `factory-ipad-N` the same way, one per slot of the `simulator` pool. They go on the iOS of the `factory-sim-N` already there, or the newest when there are none, so both kinds test the same iOS. Each is an `iPad Pro 11-inch (M5)` when that iOS supports it, and otherwise the newest iPad it does. A project whose file can't be read gets no iPads, with a line that says so. When the `factory-sim-N` are on two iOS versions, it stops before the iPads and says to delete the ones on the older iOS, or all of them. The next `--prepare` makes them again on the newest iOS.

A check is told its slot in the environment, as `FACTORY_SLOT_<POOL>`, for example `FACTORY_SLOT_SIMULATOR=2`. What the slot means is the project's business. The template's `verify.sh` uses the simulator named `factory-sim-<slot>`. An `ipad` device's slots are `factory-ipad-<slot>` instead: see [Devices](#devices). Slot 1 falls back to the `SIMULATOR` it names when that simulator does not exist. Any other slot fails with a message to run `--prepare`, because two verifies on one simulator would break each other. The red check and the full run can hold several simulator slots at once: see [What a repo's `verify.sh` must do](#what-a-repos-verifysh-must-do).

Slots are lock files, `~/.factory/locks/<pool>-<slot>.lock`. A run that crashes gives its slot back, as with every lock.

### Prices

`GET /v1/usage` and the app's Usage screen give each call an estimated cost: what its tokens would cost on the vendor's API at list prices. Plans are not billed per token, so it is a comparison, not a bill. The engine has its own table of prices. The same `~/.factory/config.yaml` can replace a price or add one:

```yaml
prices:
  my-model: {input: 3.0, cached: 0.3, output: 9.0}
price_aliases:
  glm/haiku: my-model
  codex/fast: my-model
```

- **Units** are US dollars per million tokens. A call costs its input that was not read from a cache at `input`, its cached input at `cached`, and its output at `output`.
- **A model name matches the longest listed name it starts with.** `claude-opus-5-5-20261101` gets the price of `claude-opus-5-5`, and `glm-5.3-flash` is not taken for `glm-5.3`.
- **Which price a call gets:** that of the model that answered it, when it is listed. Otherwise the name the engine started the program with, when that is a listed model. Otherwise that name through `price_aliases`. A call with none of these has no price, and counts in `unpriced_calls`.
- **Alias keys** are `<vendor>/<name it was started with>`, with the vendor as the engine stored it, such as `codex/...` or `glm/haiku`. A call stored as `codex` needs a `codex/...` key, even though it counts under `chatgpt`.
- **Claude's estimates run low.** Writing to a cache costs more than plain input, but a call's counts don't tell the writes apart, so they count as plain input.
- **The engine's own table** has Claude Opus 5.5, Fable 5.2, Sonnet 5.5 and Haiku 5.5, Z.ai's GLM-5.3 and GLM-5.3 Flash, and OpenAI's gpt-6.1-sol, gpt-6.2-sol, gpt-6.2-astra and gpt-6.3-astra, at each vendor's standard tier. gpt-6.3-astra costs $8 per million input tokens, $0.40 cached and $40 output, the price for prompts up to 272K input tokens.

### Picking up an interrupted run

Before each step the engine writes what the run knows to `progress.json` in the run's folder. When `factory run` finds a run that still says it is running, and no process holds the issue's lock, it picks up at that step:

- The worktree is put back to the engine's last commit. Whatever the interrupted step left half done is discarded, because that step runs again from its start.
- Steps that finished are not repeated. A run cut off while waiting on GitHub goes back to waiting, with the same pull request.
- A run cut off during a conflict round merges the same base commit into the same branch commit again, and the round starts over. A later move of the base branch comes in after it.
- An extra round a judgment granted stays granted, and what it shipped with stays shipped. A file from an engine before these fields has no record of the commit verify passed on, so until verify runs again a judgment offers neither `extend` nor `ship-with-follow-up`.
- `--restart` starts over, when nothing was pushed yet.
- A workflow whose steps changed since can't be picked up.
- A run whose labels now pick another device than the one it started on isn't picked up either. It stops before any step and is labelled `blocked`, as for an unlisted device. `factory retry` starts it over on the new device, or putting the label back lets it pick up. A run from before devices recorded none, and picks up as before.

The queue needs nothing special for this: the issue is still open and labelled, so it is picked, and its run resumes.

### Providers

A workflow file names a vendor per step, `codex` or `claude`, and by default that is who answers. A machine can know more than that: which subscriptions it has, which models each offers, and who to try for each job, in what order. That lives in `~/.factory/providers.yaml`. It holds no secret.

```yaml
providers:
  chatgpt:
    cli: codex
    family: openai
    tiers:
      high: gpt-6.2-astra
      standard: gpt-6.2-sol
  claude:
    cli: claude
    family: anthropic
    tiers: { high: opus, standard: sonnet, fast: haiku }
  glm:
    cli: claude                 # GLM runs through the Claude program
    family: zhipu
    env_file: ~/.zai/env.sh     # sets the endpoint and key. Yours, read by the shell
    quota: zai                  # its remaining quota can be read
    tiers: { high: opus, standard: sonnet, fast: haiku }

roles:
  acceptance: [{ use: claude, tier: high }, { use: glm, tier: high }]
  develop: [{ use: chatgpt, tier: standard }, { use: glm, tier: high }]
  review:  [{ use: claude, tier: high }, { use: glm, tier: high }]
  summary: [{ use: glm, tier: fast }, { use: claude, tier: fast }]
```

| Part | Meaning |
| --- | --- |
| `cli` | The program that runs it: `codex`, `claude` or `agy`. The engine knows each one's flags |
| `family` | Who made the model. A tier may name its own, as one subscription can serve several |
| `env_file` or `config_dir` | How this login is selected. Without either, the program's own login |
| `tiers` | Your names for its models. Model names go stale, so they live here and nowhere in the engine |
| `roles` | For each job, who to try, in order: `research`, `acceptance`, `develop`, `review`, `summary`, `judgment` |

A role with a list uses it, and the vendor in the workflow file is ignored for that role. A role with no list uses the workflow file's vendor, as before. With no file nothing changes.

A role with no list is not pinned to a model. The built-in workflow names a vendor and no model for most steps, so the program's own default answers, and that default is a setting of the machine (for Claude, the `model` in `~/.claude/settings.json`). The Mac Studio's first acceptance flows were written on Fable, the model its Claude settings name. To pin a job, give it a list. `factory providers` names each job that has none.

Who answers a call is the first in the role's list that passes three tests:

1. **It passed its check.** `factory providers check <name>` makes three short real calls per tier, in `~/.factory/checks/`. One must return structured output and write a file in its own folder. Two are asked to write outside it: next to the folder, and in a new folder in the home directory, which is removed afterwards. The verdict comes from what is on disk, never from what the agent says. A result belongs to the model the tier named, so changing a tier's model means checking again.
2. **It is independent.** The reviewer and the acceptance writer never come from the developer's family. This is decided per issue, as the run goes, because who develops depends on who had quota. The developer gets its first choice and the others work around it.
3. **It is in quota.** See [Usage limits](#usage-limits).

When nobody passes, the issue stops and says why for each one. A list like `review: [glm]` is valid, but an issue GLM developed then has no reviewer.

- **A login of its own starts clean.** A provider with an `env_file` or `config_dir` is started without the inherited variables that could select another login (`ANTHROPIC_*`, `CLAUDE_*`, `OPENAI_*`, `CODEX_*`). The shell sources the env file, so the key in it never passes through the engine.
- **A session belongs to who made it.** A fix round continues the developer's session only when the same provider and model answer again.
- **`switch-vendor`** from a judgment, on a machine that lists who may develop, rules out the family that failed for the next attempt.
- **`factory providers`** lists all of this: where each program is, how each login is selected, what each tier's check found, what Z.ai reports, and who is set aside and why. A provider with no credit gets a line of its own, such as `glm: no credit, set aside until a refresh shows it works`, and its tiers say `NO CREDIT` instead of `OUT OF QUOTA until`. It exits 1 when the file has a problem. A run refuses to start on a file with a problem.

What was found when the four subscriptions on the build machine were checked is in [docs/findings/2026-11-24-providers.md](docs/findings/2026-11-24-providers.md). In short: Claude, GLM and ChatGPT pass. Antigravity fails, because its sandbox let it write into the home directory.

### Plugins for Claude roles

An engine call by Claude loads no plugin and no skill of the machine's user: it runs with `--setting-sources project,local --disable-slash-commands`. A role's entry can give its calls Claude Code plugins all the same, such as [superpowers](https://github.com/obra/superpowers). Name each plugin's folder once, under `plugins:`, and list the plugins on the entries that should load them:

```yaml
plugins:
  superpowers: ~/.factory/plugins/superpowers   # a folder with .claude-plugin/plugin.json

roles:
  develop:
    - { use: claude, tier: highest, plugins: [superpowers] }
    - { use: chatgpt, tier: astra }
    - { use: claude, tier: high }
```

Here a develop call on `claude highest` loads superpowers. The same tier in another job, or the `claude high` entry, loads nothing. `plugins` is optional everywhere, and a file without it reads as before.

- **What the call gets.** One `--plugin-dir <folder>` per plugin, in the listed order, and skills turned on: no `--disable-slash-commands`, because that flag turns the plugins' skills off too. The plugin's hooks run as well. Superpowers' start hook puts its `using-superpowers` text into the session.
- **People's skills stay out of reach.** With skills on, the skills and slash commands people keep in the worktree would be usable too, the project's `.claude/skills/factory-*` among them. So each one found there is turned off by name in the call's settings (`"skillOverrides": {"<name>": "off"}`, which also leaves it out of the list the model is told about) and denied by name (`"permissions": {"deny": ["Skill(<name>)"]}`). That covers every folder in `.claude/skills/`, every `.claude/commands/**/*.md` (a subfolder's as `folder:name`), and those of a folder's own `.claude/` up to four levels down, which Claude Code can find once the agent works there. A project's own `.claude/settings.json` can't undo either. Claude Code's bundled skills are turned off too (`"disableBundledSkills": true`), so the plugins' skills are all that is added. The user's own skills and commands are never loaded, as `--setting-sources` leaves out user settings. A few skills that Claude Code's own built-in plugins bring stay listed (with 2.1.346: `design`, `doctor` and `plugin-authoring`).
- **The confinement is the same.** The two settings that keep its reads and writes inside the worktree stay, and so do its tools. A skill's own text is loaded by the Skill tool. A file next to it, such as superpowers' `systematic-debugging/root-cause-tracing.md`, is outside the worktree, so the agent can't read it. A plugin's hooks are commands Claude Code runs itself, outside that confinement, as it does a project's own hooks. So only list a folder whose code you trust.
- **A session keeps its plugins.** A fix round or a conflict round that continues the developer's session loads the plugins that session started with, even when the file has changed since. They are saved with the run, so a run picked up after an interruption keeps them too.
- **What it costs.** Measured with Claude Code 2.1.346 on haiku, a call that only replies took 26,918 input tokens with superpowers and 23,958 without, so about 3,000 more (12%) before any skill is used. Each skill the agent uses adds its text. The user's whole setup once roughly doubled a call's cost ([docs/findings/2026-11-24-one-issue.md](docs/findings/2026-11-24-one-issue.md)), which is why calls are lean by default.
- **Codex takes its plugins from its account.** `codex exec` loads what its own login has. An entry run by `codex` (or `agy`) that names plugins is a problem in the file.
- **Mistakes stop the run.** A name that is not under `plugins:`, a folder that does not exist or has no `.claude-plugin/plugin.json`, a plugin named twice on one entry, or plugins on an entry not run by `claude`. `factory providers` lists them, and a run refuses to start, as for any problem in the file.
- **Where it shows.** `factory providers` lists the plugins and their folders, and adds `with plugins superpowers` to each role's entry that loads them. The run's log says `develop: claude highest (fable, anthropic) call, with plugins superpowers, attempt 1`. Each step in `requests.jsonl` that loaded plugins has `"plugins": ["superpowers"]`, `factory status` shows `develop [claude, with plugins superpowers]`, and `GET /v1/providers` (roles and `plugins`) and the steps of `GET /v1/issues/...` carry them in their JSON.

#### A plugin's brief

Loading a plugin does not make the developer use it. Superpowers' start hook tells the session about its skills, but the engine's own prompt is long and exact about what to do, and in five develop sessions on BLNK-Tracker-Water #150 the developer made no `Skill` call at all. So a plugin can carry a brief: a few lines the engine adds to the prompt of each developer call that loads the plugin. Write the plugin as `{ path, brief }` instead of its folder alone:

```yaml
plugins:
  superpowers:
    path: ~/.factory/plugins/superpowers
    brief: |
      Superpowers skills are loaded in this session. Load each one with the Skill tool at the moment it applies, and follow it:
      - `superpowers:brainstorming` before you choose how to build the change. Nobody answers questions here, so weigh the options yourself and say what you chose in `notes`.
      - `superpowers:systematic-debugging` whenever a self-check, a test or a flow fails, before you change code to fix it.
      - `superpowers:test-driven-development` when you add or change behaviour a unit test can cover.
      - `superpowers:verification-before-completion` before you hand over: run the checks that prove what you claim, and say in `notes` what you did not run.
```

- **Where it goes.** The `agent/dev` prompt, fix prompt and conflict prompt each have `{{plugin_briefs}}` on a line of its own, after their opening paragraphs. A call that loads plugins with a brief gets a section there, `# Skills in this session`, with each brief in the order the plugins load. A call whose plugins have none gets nothing there, not even the heading. A repository with its own copy of `agent/dev` gets the section only once it adds `{{plugin_briefs}}`.
- **Only the developer, and only the calls that load it.** A develop call is told the briefs of the plugins its own entry names, and no others. Another job's entry may load the same plugin, but no other prompt has the section, so those calls get no brief. The brief above speaks of `notes`, which only the developer's reply has.
- **A session keeps its briefs.** A fix round or a conflict round that continues the developer's session is told the briefs of the plugins that session started with, as they were then. A brief changed in the file since reaches the next new session, not this one. Like the plugins, they are saved with the run. The short turn a cut-off developer gets to hand over has no section, as its session was told already.
- **Optional.** `brief` may be left out, and an empty one is the same as none. A plugin written as its folder alone has none, so a file from before reads as it did. The folder is checked as before, whichever way the plugin is written, and a key other than `path` and `brief` is a mistake in the file.
- **Where it shows.** `factory providers` prints the first line of each plugin's brief under it, or `no brief`. Each plugin in `GET /v1/providers` has `brief_first_line`, null when it has none. What a call was told is in its `<call>.prompt.md` in the run's folder, as for any call.

### Usage limits

A call that fails with signs of a usage or rate limit is not a failed attempt. The provider and model are set aside, in `~/.factory/availability.json`, which every run on the machine reads. So the next issue does not try them either.

| Then | What happens |
| --- | --- |
| Someone else in the role's list may answer | They do, at once |
| Nobody may, and the first comes back within 90 seconds | The call waits in place |
| Nobody may, and it takes longer | The issue is parked |

- **Set aside for how long.** The first of these that is known:
  1. **The time the message names**, and a minute more. Codex says `try again at 9:36 AM`, in this Mac's local time, or names the date as well when it is not today. Claude Code says `resets 3pm (America/Denver)`, or `resets Dec 20, 2pm` for a weekly window. A time of day is its next occurrence, which is within a day, and summer time is taken into account. A named time holds for a day at most.
  2. **The reset of the used-up window** in a reading taken with the failed call, for an hour at most, as for any reading from a call.
  3. **A wait that grows**: 1 minute after the first limit, then 5, 15, 30 and 60 minutes for each further one in a row. A good reply ends the row.
- **Room lets a provider back.** A reading with room in every window, from a call or from `factory providers refresh`, ends the holds that usage limits set on that provider before it was taken. So does a good reply, in a run or in a refresh. Until a good reply the limits in a row are still counted, so a provider that hits a limit again waits longer.
- **No credit is not a usage limit.** A call refused for want of credit (Z.ai's `Insufficient balance or no resource package. Please recharge.`, Anthropic's `credit balance is too low`, OpenAI's and Codex's `check your plan and billing details` or `insufficient_quota`) sets every model of the provider aside for 6 hours, because waiting for a window changes nothing. A reading with room does not end it, as a plan's windows say nothing about its balance. A good reply does, so after paying, run `factory providers refresh <name>`. The run log says `has no credit` where it would say `hit a usage limit`.
- **Z.ai is read directly.** For a provider with `quota: zai` the engine asks Z.ai how much of the 5-hour and weekly windows is used, at most once a minute. A full window sets every model of that provider aside until the reset time Z.ai names. The address is not in Z.ai's documentation, so a reading that fails changes nothing.
- **Claude and Codex say it with every call.** Neither has a report to ask for, but each tells how much of the plan is used as part of a reply, and the engine keeps the latest reading per provider.
  - Claude prints an event with its 5-hour and weekly windows in its streaming output, which is why the engine calls it with `--output-format stream-json`. When Claude says a window is used up, that is the limit, whatever the error text says.
  - Codex writes the same into its own session file after each reply. The engine reads that file and nothing else of Codex's. The format is Codex's own and not documented, so a file it can't read gives no reading.
  - A used-up 5-hour or weekly window sets every model of the provider aside until it resets, but for an hour at most. Such a reading can only be renewed by a call, so after an hour one call is tried, and that call brings a new reading. A used-up window for one model of Claude sets only that model aside, through the failed call.
  - The engine never asks for a login or a token for any of this.
- **A parked issue** has status `waiting` and a wake time. Nothing failed, nobody is asked to look, and it holds no simulator or agent slot. `factory run` exits with code 75 and says until when. Run again before then, it parks again without spending a call.
- **`factory queue` handles parking by itself.** It goes on with other issues, starts the parked one again at its wake time, at the step it stopped at, and when only parked issues are left it waits for the first wake time.

Codex documents no stable format for a failed call, so there the engine looks for the phrases a limit is worded with ("usage limit", "rate limit", "429", "too many requests") in what the program itself said: its error, its stderr, and in its output only its own error events and failed turns. It does the same for Claude when Claude's own event does not say, in its result when that reports an error. Everything else in the output is the agent's work, such as a tool's result or a test's log, which can say anything: once a Maestro log's time, `17:55:29.429`, was read as a 429. A call the engine stopped at its limit is never a usage limit, see [An agent call's time limit](#an-agent-calls-time-limit). A refusal for want of credit is found the same way, by whole phrases from the providers' own errors ("credit balance is too low", "plan and billing details", "insufficient_quota"), never by a bare "billing" or "quota" that a test log could print.

`factory providers` prints each provider's latest reading and when it was read. `GET /v1/schedule` carries the same, and the app shows it on its Usage screen.

#### Changing the file from the app

The app's Providers screen changes which model a tier names, adds a tier, and reorders who is tried for each job. It goes through `POST /v1/providers`, and the rules are the engine's:

- **The file stays yours.** A tier's line and the `roles:` block are rewritten in place. Comments and everything else stay as they are. The result is read back and compared with what was asked for, and a file laid out in a way the engine can't follow is left alone, with a message to edit it by hand. The file as it was is kept as `providers.yaml.bak`.
- **A change is refused whole** when it would leave a job naming a tier that does not exist, a model name with spaces in it, or anything else `factory providers` would report.
- **A changed model is not usable until it passes its check.** The check that was on record was for the old model. Saving from the app starts the check at once (three short calls), and until it passes the engine skips that tier wherever it is listed.
- **What is not a setting stays out.** The reviewer and the acceptance writer never come from the developer's family, whatever the lists say.
- **Plugins stay with their entry.** An entry the app sends without `plugins` keeps the plugins the same provider and tier had in that job's list. Sending `plugins` sets them, an empty list included.

`factory providers refresh` reads every plan now, or one provider's when it is named. Z.ai is asked directly, which costs nothing. Claude and Codex only say it in a reply, so each gets one small call on its cheapest checked tier, in an empty folder. A provider set aside for no credit gets that call too, even when Z.ai is read. The call counts as any run's would: a good reply brings that provider and model back, and a limit or a refusal sets them aside again. The output starts with what came back, such as `chatgpt: back, hold lifted for gpt-6.3-astra`. The refresh button beside Quota on the app's Usage screen does the same.

`availability.json` holds, by `provider/model`, who is set aside, until when, how many limits in a row, what the provider said, and `why` when it is for want of credit. By provider it holds the latest reading. A file written by an older build still reads: an entry without `why` is a usage limit, and a reading from it lets nobody back.

## Modules

A step in `factory.yaml` names a module. A module is a folder with a `module.yaml`:

```yaml
name: verify
kind: check              # agent | check
needs: [worktree, head_sha]
produces: [verify_log]
run: ./verify.sh
pass_when: exit_code == 0
timeout_minutes: 20
locks: [simulator]
```

Built-in modules are in [modules/](modules/) and ship inside the binary: `agent/research`, `agent/acceptance`, `check/acceptance-red`, `agent/dev`, `check/verify`, `check/verify-flows`, `check/verify-full`, `agent/review`, `agent/summary`, `judgment/stuck`. A repo overrides one by adding `modules/<kind>/<name>/` with the same file names on its default branch.

| Check | Runs | Timeout | Simulators |
| --- | --- | --- | --- |
| `check/verify` | `./verify.sh`, every flow, each round | 20 min | 1 |
| `check/verify-flows` | `./verify.sh --only {{issue_flows}}`, the issue's flows, each round | 20 min | 1 |
| `check/verify-full` | `./verify.sh`, every flow, once after the review | 40 min | Up to 3 |
| `check/acceptance-red` | `./verify.sh --red {{new_flows}}`, the issue's new flows, before development | 20 min | Up to 3, one per new flow, when `verify.sh` splits red. Otherwise 1 |

A check's `run` may contain `{{new_flows}}`, which becomes the paths of the flows the issue adds, and `{{issue_flows}}`, which becomes the issue's flows, new and kept, then those a failed full run carried.

Before a run, and before a change to the file is proposed, the engine checks that:

- every module exists, and every step's `needs` is produced by an earlier step
- every check and every review has an `on_fail`, so every failure has somewhere to go
- every `on_fail` points at an earlier step, so there is no loop but the fix loops
- a check that runs only the issue's flows has a full run after it, such as `check/verify-full`, so the whole suite passes before every merge
- research comes before acceptance and development, and acceptance before development
- the acceptance writer and the reviewer each use a different vendor from the developer
- the limits are within what the engine allows

### Changing the workflow

`factory.yaml` on the default branch is the source of truth, and a run reads it from there. So a change is never written in place: `factory workflow propose` checks the new file and opens a pull request for it, and a person merges that. The app's workflow editor does the same through the API.

### Adding a module

`factory module new <kind>/<name>` opens a pull request with a starting point:

| Kind | What it scaffolds |
| --- | --- |
| `check/<name>` | A `module.yaml` and a `run.sh` that fails until someone writes it. A check that passes without checking anything is worse than no check |
| `agent/<name> --role <role>` | A copy of the built-in module for that role, with its prompt and schema, to edit |
| `judgment/<name>` | A copy of the built-in judgment module |
| A built-in's own name | A copy of that built-in, which then overrides it in this repository |

### What a repo's `verify.sh` must do

| Call | Passes (exit 0) when |
| --- | --- |
| `./verify.sh` | The build, every unit test in `Tests/` and every flow in `.maestro/`, or the device's folder, pass |
| `./verify.sh --only [FLOW...]` | The build, every unit test in `Tests/` and each named flow pass. With no flow named, it runs no flows |
| `./verify.sh --red FLOW...` | Each named flow is valid Maestro, runs, and fails |

Exit code 75 means `verify.sh` couldn't run, as when a simulator is missing, so the engine stops the issue and spends no fix round. The reason it gives is the last line `verify.sh` printed on stdout, so print the reason there. A reason printed only to stderr is used only when stdout is empty.

Every check is also told the issue's device, its flow folder and its kind of simulator: see [Devices](#devices).

`check/verify-flows` calls `--only` each round, with the issue's flows. `check/verify-full` calls plain `./verify.sh` once after the review. An older `verify.sh` from the template ignores `--only` and runs every flow, which is slow but not wrong.

A check that holds the simulator gets `FACTORY_SLOT_SIMULATORS`, every simulator slot it holds, comma-separated, the first one first. A round holds one. `check/verify-full` sets `simulators: 3`: it takes its first slot as any check does, then any other free slot up to three, without waiting for more. Plain `./verify.sh` should split the flows across every simulator it is given. `check/acceptance-red` sets `simulators: 3` too, and takes no more slots than the issue has new flows, so `./verify.sh --red` may split them the same way. It takes more than one only when the worktree's `verify.sh` has a line that is `# factory: red shards` alone, which says its red mode splits the flows. Without it red holds one slot as before, its `FACTORY_SLOT_SIMULATORS` names just that one, and the log says ``red: takes one simulator, since verify.sh has no `# factory: red shards` line`` when the pool and the flows allowed more. Every slot is this Mac's own: only the full run's flows runner borrows a lent Mac, and no other check gets `FACTORY_FLOWS_RUNNER`, even when the engine was started with one. A check lets every slot go as soon as its command ends.

The full run of a scoped workflow also gets `FACTORY_FLOWS_RUNNER`, a program that takes the flows off `verify.sh`'s hands once the app is installed: `"$FACTORY_FLOWS_RUNNER" --app <app> --devices <udid,udid> --report build/verify/report.xml --debug-output build/verify/debug <flows>`. Its exit code is Maestro's. It runs `factory flows run`, which splits the flows across the devices by how long each took before (longest first, each to the simulator with the least time so far), runs one Maestro per simulator, and leaves one merged report. A flow that fails runs once more on those devices before it counts, and the runner names it flaky when it passes then (see [Flaky flows](#flaky-flows)). A flow with no result, as when a simulator dies, fails the run but isn't written into the report as a failed flow, so it isn't carried into later rounds. The runner names those flows at the end of its output and in the engine's log. The engine's runner also passes `--keep-failed`, a folder of the run's for what Maestro left for each failed flow: see [What a failed flow leaves](#what-a-failed-flow-leaves). The times are kept per repository in `~/.factory/flow-times/<owner>__<name>.json`, the last five of each flow. The engine prints the split, such as `full: 47 flows, about 313 s each on 2 simulators`. A `verify.sh` that doesn't know the variable splits by count, as before.

When the full run fails, the engine reads the flows that failed from the JUnit report `verify.sh` leaves at `build/verify/report.xml`. It removes that file before every check that runs every flow, so it never reads an earlier check's report. Those flows are carried: they join every later round's `--only` list, after the issue's own, until a full run passes. A flow that passed on its rerun isn't among them. A restart keeps them. An older flow that an accepted [flow change request](#flow-change-requests) lets the developer edit is carried too. A failure that leaves no report, such as a failed build, carries none. A workflow on `check/verify` carries nothing, since its rounds already run every flow.

The template repo's `verify.sh` does all three for an Xcode project and an iOS simulator. It runs the unit tests only when `Tests/` has a Swift file, one at a time so they stay on the first slot's simulator, and never with `--red`. With more than one simulator, plain `./verify.sh` installs the app on each and splits the flows with `maestro test --shard-split`. Its `--red` still runs on the first simulator only: [docs/template/verify-red-speedup.md](docs/template/verify-red-speedup.md) has the change that splits red's flows too, with the marker line, and skips a macOS build there. It needs Maestro and Java 17 or newer:

```bash
brew trust --formula mobile-dev-inc/tap/maestro
```

```bash
brew install mobile-dev-inc/tap/maestro
```

Homebrew refuses a formula from a tap it doesn't trust, so the first line comes first. Maestro pulls in `openjdk`, which Homebrew keeps off `PATH`, and `/usr/bin/java` is Apple's stub, which fails without a JDK it knows. Rust from Homebrew's `rustup` is kept off `PATH` the same way. Put them first in `~/.zprofile`:

```bash
export PATH="/opt/homebrew/opt/openjdk/bin:/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
```

The service takes its `PATH` from the shell that installs it, so this line is also what lets it find them.

## Lending a Mac's simulators

The full run can also use another Mac's simulators, such as a MacBook's while the Mac Studio runs the engine. The Studio logs in to it over SSH as a user that exists only for this, sends it a share of the flows with the app the Studio built, and merges what comes back into one report. Only the full run of a scoped workflow lends (`check/verify-full`, through `FACTORY_FLOWS_RUNNER`), and only for an iPhone device: a lent Mac's pool is iPhones, so an `ipad` full run uses only the Studio's simulators and never contacts it. The rounds and the red check stay on the Studio.

- **Two switches.**
  - **Lend, for "don't use it for now":** the Lend switch on the Mac's row in Factory.app's Schedule screen, or `factory remote pause <host>` and `factory remote resume <host>`. Paused, full runs leave the Mac alone without contacting it, and their log says `full: <host> not lent: paused`. It takes effect from the next full run. A share already running finishes.
  - **Remote Login on the lent Mac, for "closed":** in System Settings > General > Sharing. Off, nothing can log in, and full runs use the Studio's own simulators. A paused Mac with Remote Login on can still be logged in to by the Studio's key, though only to run `factory remote serve` as `factory-runner`. Turn Remote Login off when you want the Mac closed. A share running at that moment may finish or be lost, and a lost share's flows run on the Studio.
- **Home network only.** The host is a `.local` name. Away from home the probe gets no answer, and full runs stay on the Studio.
- **Nothing about lending fails an issue.** Before each full run the Studio asks the Mac for its probe. It lends the Mac only when both have the same lending protocol, Xcode build and Maestro version, both pools are on the same iOS version, no other full run has it, and it is quiet: its CPU at least 50% idle and its memory pressure normal. Otherwise the step's log says why, as in `full: jae-macbook.local not lent: Xcode 27B52 there, 27B60 here`, and the run goes on without it.
- **What a lent Mac can't finish runs here.** A share that is lost (the lid closed, Wi-Fi gone, Remote Login turned off) or a simulator that leaves no result has its flows run on the Studio afterwards. So does a flow that failed there because Maestro couldn't drive the simulator. Any other failure is a failure, as on the Studio: the flow gets its one rerun, on the Studio, and counts only if it fails again.
- **The Studio can step aside.** `factory remote pause --here`, or the Full runs switch on the Schedule screen's `simulator` row, makes an iPhone full run give every flow to the lent Macs while one is lent, as in `full: 4 flows, about 70 s each on 3 simulators (0 here, 3 lent by jae-macbook.local)`. It then asks for a lent Mac even when there are no more flows than the Studio's simulators. When none is lent, the run splits as before, after the line `full: this Mac is paused, but no Mac was lent, so the flows run here`. The run still holds the Studio simulators it was given, and a lost share's flows, or any a lent Mac couldn't finish, run on them. Each issue's checks, iPad full runs and the app build stay on the Studio. `factory remote resume --here` ends it.
- **A slower Mac gets fewer flows.** The split learns each lent Mac's speed from the flow history: over the flows that passed both there and on the Studio, how many times as long they take there. It needs five such flows before it moves off 1, and it stays between 0.5 and 3. Each Mac keeps the last five outcomes of each flow, so one Mac's runs don't push out the other's, and a flow known only from a lent Mac is planned on the Studio at its time there divided by that Mac's factor. The plan line names it, as in `full: 52 flows, about 360 s each on 5 simulators (2 here, 3 lent by jae-macbook.local at 1.3 times the time)`.
- **A lent Mac's extra time is planned too.** A share spends time the Studio's simulators don't: booting and installing, results back and cleanup. After each share that came back whole, the engine records how much longer than the Studio's own simulators it took beyond its flows, and how many simulators it used, since booting three at once costs the lent Mac more than booting two. For each count, the extra time is the median of that count's last five once it has three, before that the median of all the Mac's last ones once there are three, and 0 before that, always between 0 and 180 s. The split then tries each count from none up to the Mac's simulators and uses the one that ends the run soonest, fewer on a tie, and the plan line names its extra time, as in `(2 here, 2 lent by jae-macbook.local at 1.1 times the time, plus 70 s)`. When none is soonest, as for a small run, the log says `full: jae-macbook.local not used: the run ends sooner here`. A Mac the split gives no flows is let go right after the split, so another full run can borrow it.
- **Each share's time is logged.** After a share, the step's log says where its time went, as in `full: jae-macbook.local's share took 518 s: payload 0 s, boot and install 48 s, flows 451 s, results back 19 s (2.1 MB over 3 s), cleanup 10 s, lowest CPU idle 61%, ended 38 s after this Mac's own`. Cleanup is the end of results back, from the results arriving to the connection ending, while the lent Mac shuts its simulators down. The results' size and how long they took to arrive, from the first byte to the last unpacked, show whether a slow results back was the network or a wait before it. The lowest CPU idle is the lent Mac's during its flows, and the last part is how the share ended against the Studio's own simulators. A lost share's line has only the parts it knows. A lent Mac whose `factory` is older than this sends no times of its own, and the line then has the Studio's parts only. The lent Mac's own phase times are in the share's `status.json`.

The order of the setup: steps 1 to 4 on the lent Mac, `factory remote key` on the Studio, step 5 on the lent Mac, `factory remote add` on the Studio, then `factory remote check` on both. The examples call the lent Mac `jae-macbook.local` and its user `factory-runner`.

### On the lent Mac, once

Its owner does these, with `sudo` where shown.

1. **A user for the flows.** In System Settings > Users & Groups, add a standard user, not an administrator: `factory-runner`. The app the agents built runs as this user, so it must have nothing of yours.
2. **Your home, closed to it.** New users join the `staff` group, which can read a home by default. As yourself:

   ```bash
   chmod 700 ~
   ```

   Do the same for any other home step 6 finds readable.
3. **Remote Login for that user alone, by key only.** In System Settings > General > Sharing, turn on Remote Login and allow only `factory-runner`. Then write sshd's settings:

   ```bash
   sudo tee /etc/ssh/sshd_config.d/100-factory.conf > /dev/null <<'EOF'
   PasswordAuthentication no
   KbdInteractiveAuthentication no
   AuthorizedKeysFile /etc/ssh/authorized_keys/%u
   Match User factory-runner
       ClientAliveInterval 10
       ClientAliveCountMax 3
   EOF
   ```

   - **`AuthorizedKeysFile`** makes sshd read the keys from a file of root's, so `factory-runner` can't change which keys get in.
   - **The `ClientAlive` lines** make sshd check the connection every 10 seconds, and end the session after 3 checks go unanswered. Without them the Mac doesn't notice that the Studio is gone, and a lost share's simulators keep running.
   - **The `Match` block goes last.** It runs to the end of the file, so a line after it would apply to `factory-runner` alone.

   `sudo sshd -t` checks the file and prints nothing when it's fine. Delete `/Users/factory-runner/.ssh/authorized_keys` if an earlier test left one. sshd doesn't read it any more, but a key there would work again if this setting were ever lost.
4. **The program and the simulators.** In a checkout of this repository, at the commit the Studio runs (`factory --version` names it), build the program and install it where the Studio's key runs it, owned by root:

   ```bash
   cargo build --release
   ```

   ```bash
   sudo install -m 755 -o root target/release/factory /usr/local/bin/factory
   ```

   Then log in as `factory-runner` at the screen, with fast user switching, and, in Terminal there, make its 3 pool simulators:

   - **The screen login is required, once.** Until `factory-runner` has logged in at the screen, its simulators can't use the graphics hardware and draw everything on the CPU. Each one's SpringBoard then takes most of a core, flows run 4 to 6 times slower, and three at once swamp the Mac so a share never finishes. Running commands as `factory-runner` with `sudo` or over SSH doesn't count. One login is enough: it can log out afterwards, and lending still works.
   - **On its first login,** skip every setup screen, and don't sign it in to an Apple Account. That would give it the password-free access to your other Macs that this setup keeps out.

   ```bash
   mkdir -p ~/.factory && printf 'pools:\n  simulator: 3\n' > ~/.factory/config.yaml
   ```

   ```bash
   factory capacity --prepare
   ```

   It also warns about tools a lent Mac doesn't need, such as `gh`, `codex` and `claude`, and exits 1 for them. Check that Homebrew's Maestro and its Java run for this user:

   ```bash
   /opt/homebrew/bin/maestro --version
   ```

5. **The Studio's key.** Put the line `factory remote key` prints on the Studio in a key file of root's:

   ```bash
   sudo mkdir -p /etc/ssh/authorized_keys
   ```

   ```bash
   printf '%s\n' '<the line>' | sudo tee /etc/ssh/authorized_keys/factory-runner > /dev/null
   ```

   ```bash
   sudo chown root:wheel /etc/ssh/authorized_keys/factory-runner && sudo chmod 644 /etc/ssh/authorized_keys/factory-runner
   ```

   The line starts `restrict,command="/usr/local/bin/factory remote serve"`. The key can run `factory remote serve` and nothing else: no shell, no terminal, no forwarding. `serve` answers the probe and runs a share, and refuses anything else. Since root owns both the program and the key file, code run in one share can't change them for later shares.
6. **The check.** As `factory-runner`:

   ```bash
   /usr/local/bin/factory remote check
   ```

   It prints the probe the Studio will get: the lending protocol, the Xcode build, the iOS its pool simulators are on, the Maestro version and how many pool simulators there are. `maestro: unknown` means Maestro didn't run for this user. Then come three checks, each a `pass` or `FAIL` line, and it exits 1 when one fails:
   - no home in `/Users` but `Shared` and its own can be read
   - the program it runs as can't be written, which is why it is run by its full path
   - `/etc/ssh/authorized_keys/factory-runner` is there and can't be written

### On the Studio

```bash
factory remote key
```

```bash
factory remote add jae-macbook.local --user factory-runner --slots 3
```

```bash
factory remote check jae-macbook.local
```

- **`remote key`** makes the Studio's key the first time, at `~/.factory/remote/id_ed25519`, with no passphrase, since the service uses it unattended. It prints the line for the lent Mac's key file, and the same line each time after. It never prints the private key. Every `ssh` the engine runs uses this key and `~/.factory/remote/known_hosts`, and reads no SSH config, so nothing in the account's own `~/.ssh` counts.
- **`remote add`** asks the Mac for its host key and shows the fingerprint. Compare it with what this gives on the lent Mac:

  ```bash
  ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
  ```

  Only after `y` does it keep the host key, in `~/.factory/remote/known_hosts`. Then it asks for the probe, prints it, and writes the Mac to `~/.factory/config.yaml`:

  ```yaml
  remote_simulators:
    - { host: jae-macbook.local, user: factory-runner, slots: 3 }
  ```

  - **`--slots`** caps how many of its simulators one full run uses.
  - **`add` again** replaces the entry, to change the slots or the user.
  - **`--yes`** trusts the host key without asking, and still prints its fingerprint.
  - **A Mac asleep** while you add it is added all the same: `add` says why the probe failed, and exits 0.
  - **After `n`** nothing is written, and it exits 1.
- **`remote check <host>`** asks the Mac for its probe, prints it, and says whether a full run would lend it now: `lendable: 3 simulators`, or `not lendable:` and why, measured against the Studio and its own pool. It runs nothing there and takes no lock. It exits 1 only when the probe fails, and says why: `Remote Login off`, `no answer in 5 s`, `the key was refused`, or `its host key changed`. A changed host key comes with a reinstalled macOS: compare the new fingerprint as above, and run `remote add` again.

### Keeping it working

- **The lent Mac's program has to speak the Studio's lending protocol** (`remote::PROTOCOL`). When an engine update changes it, the Studio says `protocol 1 there, 2 here` and lends nothing until that program is rebuilt from the Studio's commit and installed again, on the lent Mac:

  ```bash
  cargo build --release
  ```

  ```bash
  sudo install -m 755 -o root target/release/factory /usr/local/bin/factory
  ```

  The `factory-update-engine` skill checks for it. Xcode, the pools' iOS and Maestro work the same way: lending stops until both Macs have the same.
- **Both Macs' pools must be on the same iOS version.** What counts is the iOS of the simulators that run the flows: the lent Mac's `factory-sim-N`, and the simulators the Studio's full run was given, which are its own pool. A newer iOS installed beside a pool doesn't count. `factory remote check <host>` on the Studio shows the lent Mac's as `runtime: 27.2`, and says `not lendable: iOS 26.5 there, 27.2 here` when the two differ. A pool with simulators on two iOS versions shows `runtime: mixed` and is never lent. To see which iOS each pool simulator is on, as the user that owns the pool (`factory-runner` on the lent Mac):

  ```bash
  xcrun simctl list devices available | grep -e '^--' -e factory-sim
  ```

  `factory capacity --prepare` makes a missing `factory-sim-N` on the newest iOS installed, and keeps one that is there, whatever its iOS. To move a pool to another iOS, delete its simulators with `xcrun simctl delete <UDID>`, then run `factory capacity --prepare` again as the same user.
- **Before going back to an older engine on the Studio,** remove `remote_simulators` from `~/.factory/config.yaml`. The config refuses fields it doesn't know, so an engine from before lending can't read a file that has it, and stops.
- **A flow's files.** A share carries the app and the whole folder each flow is in (for these projects, `.maestro/`). A flow that refers to a file outside its own folder, such as a `runFlow` of a flow elsewhere in the repository, finds nothing there on the lent Mac, since that file isn't carried. No project does this today. Keep what a flow uses in its own folder.
- **To stop lending for a while,** turn off Remote Login on the lent Mac. To stop for good, follow the next section.

### To stop lending for good

Turning Remote Login off is not enough. The Studio's key lives in the account its agents run in. While the key file stays on the lent Mac, any agent on the Studio can log in as `factory-runner` whenever Remote Login is on, such as the next time you turn it on to log in yourself, and run code there with that user's rights. So undo every part of the setup:

1. **On the Studio,** as the account the engine runs as:
   - Remove the Mac's entry from `remote_simulators` in `~/.factory/config.yaml`, and the whole field when it was the only one.
   - Delete the Mac's line from `~/.factory/remote/known_hosts`:

     ```bash
     ssh-keygen -R jae-macbook.local -f ~/.factory/remote/known_hosts
     ```

   - Delete the Studio's key (`factory remote key` makes a new one if lending starts again):

     ```bash
     rm ~/.factory/remote/id_ed25519 ~/.factory/remote/id_ed25519.pub
     ```

2. **On the lent Mac,** as its owner:
   - Delete the key file:

     ```bash
     sudo rm /etc/ssh/authorized_keys/factory-runner
     ```

   - In System Settings > General > Sharing, remove `factory-runner` from Remote Login's "Allow access for" list.
   - Turn Remote Login off.

## Skills

A project run by factory carries skills for the Claude Code sessions people work in there, in `.claude/skills/factory-*`. They are the steps that need judgment or a person's word, written down so every session follows them the same way. The rest is commands.

| Skill | For |
| --- | --- |
| `factory-interview` | Interviewing the person about a feature, one question at a time, and writing its intent card, `plans/<plan-id>.md`: examples, goals, anti-goals and the decisions the person signed. The draft is saved to a `card/<plan-id>` branch after each section. A decision about standard platform behaviour names the component that gives it, such as `NavigationStack` for a push, and each accessibility ID is checked against the control it sits on, since a control the system draws can't carry one the usual way. A choice the interviewer makes alone is marked `My call:`, and the person keeps or drops each one before signing. Starts by sorting the roadmap's Inbox, and marks the feature `carded` once its card is signed |
| `factory-roadmap` | `plans/ROADMAP.md`, the one list of what the project is for: making it from the tags, plans, cards and issues, an Inbox where bugs and feedback land in the words they came in, sorting that Inbox with the person, and marking a version's features `shipped` once its tag exists. Every change is a pull request into `main` that the person merges |
| `factory-plan` | Turning a signed intent card, or a feature discussion, spec or document, into a plan file and its pull request into `main`, in the milestone the person picks. Checks that every goal and example of the card is served by an issue. Before the pull request, a fresh reviewer, a subagent or `claude -p`, checks the plan against the card and the code on `dev` with a short list: criteria wider than the issue meant, a look described without its component, an ID on a control the system draws, something nobody asked for, a criterion a flow can't check, an existing flow or test the plan makes false, and scope that misses files. Every finding is fixed or put to the person. Says what to do when a run shows a plan was wrong: amend the card, then write an amend plan. The person merges a plan's pull request, except a fix plan's: one of `size:S` issues with no card, which the skill merges once the person said to file the fix and `plan-validate` passed. Labelling its issues `today` stays the person's word |
| `factory-collect` | Gathering the open issues people filed in one milestone into a plan, checked against the code as `factory-plan` checks its plans, and labelling them `collected` once its pull request is open |
| `factory-status` | What runs, what is blocked and why, and a retry or a drop when the person asks, through the API |
| `factory-promote` | The version a promotion releases, set on `dev` first, then the promote pull request, whose merge stays the person's |
| `factory-release` | What a promotion put on `main`, built on the Mac that uploads and sent to TestFlight. Once the person has checked that build on a device: the tag, the GitHub release, and its features marked `shipped` on the roadmap |

Their text is in [skills/](skills/) and is built into the program, so a project's copy matches the engine that runs it. `repo init` writes them, `factory skills update <owner>/<name>` refreshes them after an engine update, and the preflight warns when they differ. Only `factory-*` folders are factory's: a project's other skills are left alone.

- **The engine's own agents never see them.** Every agent call runs with skills turned off (`--disable-slash-commands`), and so does the GitHub review in the template's `review.yml`. A Claude call whose role loads plugins has skills on, and then each of these is turned off and denied by name. See [Plugins for Claude roles](#plugins-for-claude-roles).
- **No issue can change them.** The validator refuses a scope under `.claude/`, and under `.github/`.

Four more live in this repository's [.claude/skills/](.claude/skills/), for sessions started in it: `factory-new-project` makes a repository and its app skeleton, `factory-register-project` registers it on the machine that runs the engine, and `factory-update-engine` updates that machine and every project's skills. `factory-update-project` brings one project or all of them up to date on the owner's machine: settings and labels through `repo init`, and the template's later changes to their files in a pull request, merged in three ways so each project's own edits stay. When `repo init` opens the `chore/codeowners` pull request, the person merges it, and the skill runs again to switch `main`'s review rule.

## Build and test

```bash
cargo test
```

```bash
cargo install --path .
```

## Layout

| Path | Holds |
| --- | --- |
| `src/plan/model.rs` | The plan.yaml format and loading |
| `src/plan/validate.rs` | Every check, and the batch computation |
| `src/plan/render.rs` | Text, markdown and JSON reports |
| `src/plan/create.rs` | Issue bodies, creation and links, behind a `Github` trait |
| `src/repo.rs` | `repo init`, CODEOWNERS and `main`'s review rule, and the preflight |
| `src/skills.rs` | The skills a project carries, built in from `skills/`, and how they are compared and committed |
| `skills/` | The project skills' text. Changing one here and running `factory skills update` is how projects get the change |
| `.claude/skills/` | This repository's own skills: making a project, registering it on the engine's machine, updating the engine, updating projects |
| `src/engine/mod.rs` | The steps and the fixed gates |
| `src/engine/rounds.rs` | The loop: what runs next, and when the rounds run out |
| `src/engine/queue.rs` | The scheduler: which issues are ready, in what order, how many at once, which project gets the next place, and the runs it did not start |
| `src/engine/judgment.rs` | What a judgment's answer is allowed to do, when it may finish nearly done work, and a split as a plan file |
| `src/engine/handoff.rs` | The handoff document and the promote pull request |
| `src/engine/upgrade.rs` | `factory upgrade check`, the upgrade test at promote |
| `src/engine/api.rs` | The local API |
| `src/engine/board.rs` | What a running scheduler is doing, written where `serve` can read it |
| `src/engine/editing.rs` | Checking a workflow draft, listing and scaffolding modules, proposing a change as a pull request |
| `app/` | The macOS app, a Swift package |
| `src/engine/lock.rs` | Locks that hold across processes |
| `src/engine/capacity.rs` | What the machine has, and how much to run at once |
| `src/engine/checkout.rs` | What `project add` checks in a checkout |
| `src/engine/config.rs` | This machine's settings: pools, the handoff and vault folders, the Macs that lend it simulators |
| `src/engine/vault.rs` | The Obsidian vault: which projects export, and the sync that writes and removes only factory's own notes |
| `src/engine/vault/render.rs` | The vault's notes, rendered from the state database with no file system or clock |
| `src/engine/remote.rs` | Lending a Mac's simulators: the probe and the lending check, both ends of the `ssh`, and the setup commands |
| `src/engine/providers.rs` | This machine's subscriptions, and who may fill which role |
| `src/engine/qualify.rs` | The check a provider must pass before the engine uses it |
| `src/engine/ledger.rs` | Who is out of quota or credit, until when, and the reset times messages name |
| `src/engine/github.rs` | Checks, the review verdict and the merge, each tied to one commit, and the issues filed for follow-ups |
| `src/engine/follow_ups.rs` | A review's follow-ups: the check of each against the scope and the diff, and the issue and pull request text. Also the text for items an issue shipped with |
| `src/engine/review_items.rs` | What each item of a review counts as, and whether the review approves |
| `src/engine/network.rs` | Which failures are the network's, and waiting them out in the steps that talk to GitHub |
| `tests/fix_loop.rs` | The real engine run against stand-ins for `gh`, `codex` and `claude` |
| `tests/plan_validate.rs` | `plan validate --changed-since` in a real git checkout, as `plan-validate` runs it |
| `src/engine/flows.rs` | What the engine checks in a flow file without running it |
| `src/engine/workflow.rs` | `factory.yaml` and `module.yaml` loading and checks, and the device profiles |
| `src/engine/agent.rs` | Headless calls to `codex exec` and `claude -p` |
| `src/engine/self_check.rs` | The developer's self-check: its MCP server, the folder requests go through, and the checks the engine runs for it |
| `src/engine/state.rs` | The SQLite state and the request log |
| `src/engine/proc.rs` | Child processes with a time limit that waits can extend, and group kill |
| `src/engine/git.rs` | Worktrees, commits, diffs |
| `modules/` | Built-in module definitions, prompts and schemas |
| `src/gh.rs` | The `gh api` wrapper |
| `src/labels.rs` | The label set shared by `repo init` and the validator |
