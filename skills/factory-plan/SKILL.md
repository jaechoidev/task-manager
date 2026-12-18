---
name: factory-plan
description: Turn a feature discussion, spec or plan document into a factory plan file and open it as a pull request into main. Use when the person says "turn this into a plan", "make this a plan PR", "write the plan for this", or names a spec or doc to plan from. This repo's issues are run by factory, so plans follow its format.
---

# Turn a feature into a factory plan

This repository is run by `factory`. A plan is one YAML file in `plans/`, merged into `main`. After the merge, the `plan-create` workflow makes one GitHub issue per entry, and the machine that runs the engine works on the ones the person labels `today`. Nothing in a plan can be changed after it merges, so get it right in the pull request.

The thinking about what to build happens before this skill. For a feature, that is the `factory-interview` skill, which ends with a signed intent card, `plans/<plan-id>.md`. It can also happen in this conversation, a markdown file or a Claude doc. This skill is the last step: turning that into a plan that runs.

## Before writing

1. Read `plans/README.md` for the format and `AGENTS.md` for the accessibility ID rules. They are this repo's own copies and win over anything here.
2. Read the plans merged so far, which live on `main`: `git fetch origin && git ls-tree --name-only origin/main plans/`, then `git show origin/main:plans/<file>`. Read the code under `Sources/`, and `Tests/` if there is one, as it is on `origin/dev`, since scopes and IDs have to fit it. Read `factory.yaml` on `origin/main` too: when it lists two or more `devices`, follow [Devices](#devices).
3. Find the `factory` program: `command -v factory`, or `~/code/task-manager/target/release/factory`. If neither exists and `cargo` does, build it: `./scripts/install-factory.sh`, or `cargo install --git https://github.com/jaechoidev/task-manager --locked factory`. If it can't be built here, say so and go on: the `plan-validate` check on the pull request runs the same checks, so read its comment before telling the person the plan is valid.
4. Ask the person which milestone the plan targets. List the open ones (`gh` fills in `{owner}` and `{repo}` from this checkout):

   ```bash
   gh api repos/{owner}/{repo}/milestones --jq '.[].title'
   ```

   Suggest the most recent one, the highest version when the titles are versions. The person may pick another or name a new one, which `plan create` makes. Put the answer in `milestone:` at the top of the plan. If the person wants none, leave `milestone:` out. A card already names its version, so don't ask again.
5. Find the card. It is `plans/<plan-id>.md` on `main`, or on the branch `card/<plan-id>` when the interview just ended (`git ls-remote --heads origin 'card/*'`, then `git show origin/card/<plan-id>:plans/<plan-id>.md`). Its status line must say it is signed. If it says `draft, not signed`, or any line says `proposed, not signed`, go back to the `factory-interview` skill. A feature with no card gets one first, unless the person says to plan without it. A `size:S` change with no new decision needs none.

## Writing the plan

- **One issue is one change that can be tested and merged on its own.** Steps that can't land alone are acceptance criteria inside one issue. Prefer `size:S`. Those take about five minutes each.
- **Acceptance criteria are what a flow can check on screen.** A different agent turns each one into a Maestro flow before development, and the flow must fail on the app as it is. Write visible facts: exact text, counts, what a tap changes. Not taste ("looks clean"), not layout ("under the title"), which a flow can't check. A criterion with no UI, like storage, is checked by unit tests and says so.
- **Each criterion has one of the four shapes in [Acceptance criteria](#acceptance-criteria)** and names an accessibility ID or the exact text on screen.
- **An animated or gesture-driven screen needs a time.** When an issue changes one (a moving view behind other UI, a live material or glass effect, an edge swipe), a criterion says how quickly it must settle or respond, so a flow or unit test can check it: "After a pour, the app shall let the user tap Undo within 1 s". Maestro waits up to 3 s after each step for animations to end, so a screen that never settles makes any flow with a time window fail at random. On 2026-12-17, BLNK-Tracker-Water #98's live glass over the moving jar did exactly that. When the change makes an existing flow's check false, see [Existing flows](#existing-flows).
- **`accessibility_ids` lists every ID the flows will use.** Development implements exactly those. Format from `AGENTS.md`: `<feature>.<screen>.<element>`, lowercase, words joined by `-`. Reuse an existing ID when the element exists already. When the card has a Design section, use its A items as they are. An ID the plan needs and the card lacks goes into the card first, as a new A item the person signs.
- **`flows`:** `{file: name.yaml, new: true}` for a flow this issue adds. Name it after the plan ID and the issue key, joined by `_`, with every `-` turned into `_`: key `grid` in plan `0.2.0-albums` gives `0.2.0_albums_grid.yaml`.
- **Scope is every path development may change.** A change outside it fails the issue. When a change touches a model and a screen, list both folders. Never `.claude/`, `.github/`, `factory.yaml` or `.maestro/`: the validator refuses the first three, and flows are written by the acceptance step.
- **Scope covers the code behind every criterion.** For each criterion, above all one that keeps behaviour ("still", "keep", "never"), find the files that carry it on `origin/dev`, for example with `git grep` for the API or setting involved. Put them in the issue's scope, or move the criterion to its own issue with that scope, which the first one `depends_on` when the order matters. Otherwise the reviewer can block the issue on code it may not touch. On 2026-12-17, BLNK-Tracker-Water #101's "Reminders and Apple Health still ask for permission only after a tap in the list" depended on `Shared/Health/HealthSync.swift`, outside its scope. #101 stopped after its fix rounds, and the fix became a separate plan, `0.3.0-fixes-2`.
- **When the repo has `Tests/`, each source folder brings its test folder.** For every `Sources/<area>/` in an issue's scope, also list `Tests/<area>/`, even if that folder doesn't exist yet. `Sources/Model/` goes with `Tests/Model/`. Without it, development can't add or update a test, so an issue that changes tested behaviour on purpose fails. Test folders mirror source folders, so this adds no new overlap and no new `depends_on`.
- **Two issues whose scopes overlap need `depends_on`** on one of them, or the validator refuses the plan. Issues with separate scopes run side by side.
- **Labels:** `needs-sim` for anything with a flow, `needs-research` when it needs an API or library the agents may not know, `priority:high` or `priority:low` only when the order matters, and `device:<name>` as [Devices](#devices) says.
- Plan ID: `<version>-<name>`, the file `plans/<plan-id>.yaml`, unused so far. See [Naming](#naming).
- **An open question the card marks `spike: yes` gets its own issue,** labelled `needs-research`, that the issues waiting on the answer `depends_on`.

Show the person the plan in the conversation and change it until they are happy with it, before any pull request. Say which choices in it are yours and not in the card, such as exact button text. A control, a feature or a behaviour nobody asked for is not yours to add in the plan: it goes into the card first, as a `My call:` decision the person keeps or drops, as the `factory-interview` skill says.

## Acceptance criteria

Every criterion follows one EARS shape. The shapes are what a Maestro flow can check.

| Shape | Template | Example |
| --- | --- | --- |
| Event | When `<trigger>`, the app shall `<response>` | When the user taps `water.entry.add`, the app shall show 250 ml more in `water.entry.total` |
| State | While `<state>`, the app shall `<response>` | While the day's total is 0, the app shall show "No water yet" in `water.entry.empty` |
| Unwanted | If `<condition>`, then the app shall `<response>` | If the user enters 0 ml, then the app shall keep `water.entry.save` disabled |
| Always | The app shall `<response>` | The app shall keep entries after a relaunch (unit test) |

- A criterion with no UI ends with "(unit test)", so the acceptance step writes no flow for it.
- A criterion only a person can judge, such as a color or a gesture's feel, says who checks it: "A reviewer and a person check the color".
- One criterion checks one thing. Two responses are two criteria.

## From a card

When the plan has a card, every issue names the card items it serves or must respect, as a comment on its `key:` line:

```yaml
  - key: entry-ui                # refs: E1 E2 G1 AG1 D2
```

It is a comment because factory has no `refs:` field yet, and an unknown field is an error. Name an item's ID exactly as the card has it. Put the card's path in the plan's `summary:`, and bring its "Notes for the plan" into the issues they bear on.

**Check coverage before the pull request.** With `CARD=plans/<plan-id>.md` and `PLAN=plans/<plan-id>.yaml`:

```bash
ids()  { grep -oE "^- ($1)[0-9]+[: ]" "$CARD" | grep -oE '[A-Z]+[0-9]+' | sort -u; }
refs() { grep -E '^ *- key:.*# refs:' "$PLAN" | sed 's/.*# refs://' | tr ' ' '\n' | grep -E '^[A-Z]+[0-9]+$' | sort -u; }
comm -23 <(ids 'G|E|X') <(refs)                              # goals and examples no issue serves
comm -23 <(ids 'D') <(refs)                                  # decisions no issue names
comm -13 <(ids 'E|X|G|N|AG|D|F|A|Q|O') <(refs)               # refs the card doesn't have
```

- **A goal, example or counterexample no issue serves is a gap.** Add it to an issue, add an issue, or ask the person whether it moves to "Not doing". Don't open the pull request with one.
- **A ref the card doesn't have is a mistake.** Fix it. A struck-through item doesn't count as there: an issue can't serve a dropped item.
- **A decision no issue names is only listed** to the person, with the pull request. Some decisions, such as the version, belong to no issue.
- Every anti-goal should be named by each issue that could break it.
- Every accessibility ID in the plan should be an A item of the card, and every A item should be in some issue's `accessibility_ids`.

## Existing flows

No agent may edit a file in `.maestro/`, and every flow there runs after each issue. So a plan that changes what an existing flow asserts can never pass.

Read each flow in `.maestro/` against the plan, and the unit tests the same way. When the plan makes a flow's step false, such as a swipe to a second drink after the plan leaves only one:

1. Tell the person which flow and which steps.
2. With their word, open a small pull request into `dev` that removes or changes only those steps, cut from `origin/dev`. It must still pass on the app as it is, so it can merge before the plan's issues run. Say in it that `./verify.sh --only <flow>` is the person's to run.
3. Name that pull request in the plan's `summary:`, and wait for it to merge before the issue it unblocks is labelled `today`.

A unit test the plan makes false needs no setup pull request when its folder is in the issue's scope: development changes it.

## When a plan turns out wrong

A run can show that a plan was wrong: an issue is blocked because its criteria can't be met, contradict each other, or describe something the person no longer wants. factory has no step for this yet, so until it does, the order is the card, then a new plan. Never the merged plan, and never the issue's text.

1. **Find out why,** with the `factory-status` skill: the blocked issue's `judgment` and its pull request. Tell the person in plain words what the run found. What the code does is observed, not a new rule.
2. **Amend the card** as the `factory-interview` skill's "Changing a signed card" says: a pull request into `main` that edits only `plans/<plan-id>.md`, keeps every ID, and adds a line under `## Amendments`. The person decides the new wording and merges it.
3. **Write an amend plan,** `<plan-id>-amend`, then `-amend-2`, with new issues whose `# refs:` name the changed items. An issue that replaces the blocked one takes over its scope. Issues that already merged stay as they are: new work changes their code, it doesn't reopen them.
4. **Drop or retry the blocked issue,** with the person's word, through `factory-status`. Drop it when an amend issue replaces it. Retry it only when the card changed and the issue's own text is still right.

A small mistake in one flow is not this. Development reports a flow change request for that.

## Devices

This applies only when `factory.yaml` on `origin/main` lists two or more devices under `devices` (`git show origin/main:factory.yaml`). Plan checking reads the same file, so a device that is only on `dev` can't be used until a promote brings it to `main`. With no `devices`, or one, leave device labels out.

- **Every issue gets exactly one `device:<name>` label** from that list, as in `labels: ["size:S", "device:ipad"]`. The validator refuses an issue with none, with two, or with a device the file doesn't list. The engine runs the issue on that device only.
- **A feature that spans devices becomes one issue per device.** Give each its own key, such as `grid` and `grid-ipad`.
- **The shared part goes in the first issue.** Models, the renderer, canvas math and anything else every device uses go in one issue, labelled with the device it's checked on, usually `ios`. Unit tests cover the shared part, since that issue's flows run on one device only.
- **Each other device's issue builds on it.** It `depends_on` the first issue, its scope is that device's own code, and its `flows` are files in that device's folder.
- **A device's folder** is the `folder` it sets in `factory.yaml`. Without one, the first device listed keeps `.maestro/` and each other device gets `.maestro/<name>/`. A `flows` entry names only the file, and the validator looks for it in its issue's device folder.
- **An `ipad` issue's flows live in `.maestro/ipad/`,** or the iPad's own `folder`, and test only what differs on the iPad. The iPhone's flows don't run there, and the shared part has its unit tests.

## Naming

A plan is named after the release it ships in, version first, so a release's plans sort together: `0.2.0-albums`, not `albums-v2`. When the plan's milestone is a version, the version is its title without the leading `v`: `v0.2.0` gives `0.2.0`. Otherwise ask the person which version the plan ships in. `<name>` is the part of the release in plain words; the version already says which round it is.

| File | Plan | What it is |
| --- | --- | --- |
| `docs/0.2.0.md` | none | The release: what goes in, its parts and its decisions |
| `plans/0.2.0-<name>.md` | `plans/0.2.0-<name>.yaml` | One part of the release, such as `0.2.0-albums`. The file is its intent card |
| `docs/0.2.0-check.md` | none | The person's check of the release on a device, before the tag |
| none | `plans/0.2.0-fixes.yaml` | Fixes the check found, shipped in the same release. See [Fix plans](#fix-plans) |
| none | `plans/0.2.1-fixes.yaml` | A fix after the tag is the next patch release |

- A card lives in `plans/`, next to its plan and under the same name, because only plan files and promotions reach `main`. It merges in the plan's pull request, and unlike the plan it can be changed later, as the `factory-interview` skill says.
- The `docs/` files apply when the project keeps its release documents there. Planning documents kept elsewhere don't need these names.
- When an ID is taken, add `-2`, then `-3`: `0.2.0-fixes-2`.
- Plans that already merged keep their names. They can't change, and their issues link to them.
- Once `v0.2.0` is tagged (`git ls-remote --tags origin v0.2.0` answers), new work goes in a later version, never in `0.2.0`.

## Check the plan against the code

Required before every plan's pull request, a fix plan's included. Most plans that later needed the person went wrong in their words, and review found it only after several development rounds: a criterion wider than the issue meant, a decision that described a look but not the component, an ID on a control the system draws, a feature nobody asked for. A fresh reader with the plan, the card, the code and a short list finds most of these before anything runs.

Run it once `factory plan validate` and the coverage check pass, with the plan and the card in the working tree on `plan/<plan-id>` and `origin/dev` just fetched, as [Opening the pull request](#opening-the-pull-request) says.

1. **Start one fresh reviewer** that hasn't seen this conversation, since a planner reads its own words as it meant them. Use a subagent on this session's model, with the prompt below as its whole task. When this session can't start subagents, save the prompt to a file and run `claude -p` from the root of this checkout:

   ```bash
   claude -p --model opus --disable-slash-commands --allowedTools Read Grep Glob "Bash(git show:*)" "Bash(git grep:*)" "Bash(git ls-tree:*)" "Bash(git log:*)" "Bash(gh issue view:*)" < "$TMPDIR/plan-check-<plan-id>.md"
   ```

   It takes a few minutes, and a plan with twenty issues about fifteen, so run it in the background and wait for its report.

2. **The prompt** is this text with `<plan-id>` filled in. Add nothing to it: no summary of this conversation, and no hint of what you expect it to find.

   ```text
   Check a factory plan before its pull request opens. Change no file.

   A merged plan can't change. After the merge, an agent develops each issue, a reviewer reads the issue's criteria word for word and blocks it until each one holds, and Maestro flows check what is on screen. Wording that says more, or less, than the issue means costs development rounds and then the person's time. Find it now.

   Read:
   - The plan: plans/<plan-id>.yaml in this checkout.
   - The intent: the card plans/<plan-id>.md in this checkout, when it exists. Its items are what the person signed: examples (E), counterexamples (X), goals (G), not doing (N), anti-goals (AG), decisions (D), design (F, A), observed (O). The `# refs:` comment on each issue's key line names the items it serves. Without a card, the intent is the plan's summary, each issue's title and summary, and the GitHub issues its `from:` names (`gh issue view <n> --comments`).
   - The code on origin/dev, where development starts. The working tree is main, which lags behind dev, so read no source, test or flow from it. Use `git ls-tree -r --name-only origin/dev`, `git grep -n '<pattern>' origin/dev -- <path>` and `git show origin/dev:<path>`, for AGENTS.md and the flows in .maestro/ too.

   Check each issue, and the card items it names, against this list:

   1. Wider than the intent. Absolute words (never, always, every, all, any, only, exactly, equals) and phrases that reach past the issue's problem, such as other devices, every test, or code the issue doesn't touch. Read each criterion literally and ask what else it rules in or out. Then look on origin/dev for code outside the issue's scope that the words also cover, such as the app's startup, the unit test host, widgets or another platform: review blocks the issue on any of it that breaks the words, though the issue may not touch it. If a reviewer could use it to ask for work the issue isn't about, give narrower words that keep the intent. Example: a fix for a Health prompt that followed a synced setting said "keep this device's opt-in on this device only". Review read "only" as ruling out a backup restored onto another device, asked for the Keychain, and spent three rounds there without changing the fix.
   2. A look without its mechanism. A decision or criterion that describes standard platform behaviour by how it looks (a push, a sheet, a list with swipe actions, tabs, an edge swipe, a system picker) and doesn't name the component that gives it. The developer builds the look by hand, and each review finds a new defect. Example: "the list slides in from the right, the way iOS pushes a screen" never named NavigationStack, and two attempts hand-built the slide.
   3. An accessibility ID on a control the system draws: a navigation bar's Back, a swipe action, a tab bar item, an alert's button, a system picker's row. It takes no custom ID the usual way, so the developer replaces the system's control and loses what it does, such as the edge swipe back. Say how a flow can find it instead, such as by its text, or that the person has to decide. Example: the ID days.sheet.back on the list's Back.
   4. Something nobody asked for. A control, feature, timer or behaviour that no example, goal or signed decision asks for, a `My call:` the person hasn't approved, or anything that cuts across an anti-goal. Example: an "Undo" shown for 4 seconds next to the total, the planner's own call, though the anti-goals allowed nothing on the home screen beyond the jar and the total.
   5. A criterion a flow can't check. One with no "(unit test)" and no named reviewer or person check, which a Maestro flow can't check on screen: a race, storage, layout, a time window shorter than the screen takes to settle (Maestro waits up to 3 s after each step for animations to end), or a fact that already holds on the app as it is, so a new flow can't fail before development. Example: a flow had to tap Undo within its 4 seconds, and once the jar's glass kept the screen animating it failed 3 runs in 5.
   6. An existing flow or test the plan makes false. Read each flow in .maestro/ on origin/dev, and the unit tests in the folders the plan touches. No agent may edit .maestro/, and every flow runs after each issue, so a step the change makes false fails every run until a setup pull request into dev changes it, which the plan's summary must name. Example: "tapping the total opens nothing" made six flows false that opened Days by tapping the total.
   7. Scope that misses files the change needs. For each criterion, above all one that keeps behaviour ("still", "keep", "never"), find the code on origin/dev that carries it and check that the issue's scope holds it. Otherwise review blocks the issue on code it may not touch. Example: "Reminders and Apple Health still ask for permission only after a tap in the list" lived in Shared/Health/HealthSync.swift, outside the issue's scope.

   For each finding, write:
   - Item <number>, <issue key or card ID>: "<the exact words>"
     Problem: what development or review will do with them, naming the file on origin/dev when the code shows it.
     Fix: the narrower words, the component, the scope or setup pull request, or the question for the person.
     Weight: blocking, when it will likely cost a development round or can't pass, or minor, when it is only worth tightening.

   Report only what this list covers, and only where you can say what would go wrong. Leave out style, issue size and what `factory plan validate` checks. A plan with nothing to fix is a good result. End with one line for each item that found nothing: "<number>: nothing found".
   ```

3. **Act on every finding.** Fix the plan yourself when the finding is about its wording, scope or flows and the card stays as signed. Ask the person when it touches what they decided: a card line, a `My call:`, or what an issue is for. A signed card line changes only with their word, keeps its ID, and reads `approved by <person> on <date>` with today's date. A finding you think is wrong goes to the person too, with your reason. Drop none silently.
4. **Check again** with a new reviewer when the fixes added or split an issue or changed a decision. After two rounds, tell the person what is left and let them decide.
5. **Tell the person** what the reviewer found and what changed, and add a "Plan check" part to the pull request's body: one line per finding and what was done about it.

## Opening the pull request

Ask before this step, since it opens a pull request on GitHub.

```bash
git fetch origin
git switch -c plan/<plan-id> origin/main
```

Write `plans/<plan-id>.yaml`. When the card is on `card/<plan-id>`, bring it onto this branch, so both files merge together:

```bash
git checkout origin/card/<plan-id> -- plans/<plan-id>.md
```

Then check the plan. Fix every error before going on:

```bash
factory plan validate plans/
```

Run the coverage check from [From a card](#from-a-card) too. Then check the plan against the code, as [Check the plan against the code](#check-the-plan-against-the-code) says. Commit nothing until every finding is fixed or answered, and show the person what the fixes changed.

An "unknown field" error on `milestone` or `from` means the `factory` here is older than this skill. Stop, say so to the person, and never remove those fields.

Check that the `factory` label exists:

```bash
gh label list --search factory --json name
```

The search also matches descriptions, so look for a name that is exactly `factory`. If there is none, leave `--label factory` out below, and tell the person to run `factory repo init` for this repository, which adds the missing labels.

```bash
git add plans/<plan-id>.yaml plans/<plan-id>.md   # the card only when there is one
git commit -m "plan: add <plan-id>"
git push -u origin plan/<plan-id>
gh pr create --base main --head plan/<plan-id> --label factory --title "plan: add <plan-id>" --body "<one line per issue: its key and what it adds>"
```

Then switch the checkout back to the branch it was on.

## After the pull request

- The `plan-validate` check comments the batches it will run. Read it, and tell the person the pull request link and the batches. If `factory` couldn't run here, this comment is the first validation: fix what it reports before anything else.
- **The person merges it.** `main` needs the owner's review, which the owner may bypass, and merging is how they approve the work. Merge it yourself only when the person says so in this conversation, for this pull request, then `gh pr merge <number> --merge --admin --match-head-commit <sha>`. A fix plan's pull request is the one exception: see [Fix plans](#fix-plans).
- After the merge, `plan-create` comments the issue numbers on the pull request. Tell the person, and that labelling them `today` starts the work. Don't label them yourself unless asked.
- Once the card is on `main`, the branch `card/<plan-id>` is no longer needed. Ask before deleting it.

## Fix plans

A plan whose ID has `-fixes`, as in `0.3.0-fixes`, `0.3.0-fixes-2` or `0.3.0-fixes-amend`, is a fix plan. `main`'s CODEOWNERS gives `plans/*-fixes*.yaml` no owner, so its pull request needs no approval. Every other file still needs the owner's.

- **Every issue is `size:S`.** The validator refuses any other issue in a fix plan. A fix that needs more goes in a plan with another name, which the person merges.
- **It needs no card.** Its pull request holds the plan file and nothing else. Any other file in it needs the owner's review again.
- **It gets the same check against the code**, and needs it most, since nobody reviews its pull request. BLNK-Tracker-Water's #115 and #125 were fix plans whose criteria were wider than the fix.
- **Merge it yourself only when both hold:** the person said in this conversation to file this fix, and the `plan-validate` check passed on the pull request's head commit. Read the commit, check, then merge it as a merge commit:

  ```bash
  gh pr view <number> --json headRefOid --jq .headRefOid
  gh pr checks <number>
  gh pr merge <number> --merge --match-head-commit <sha>
  ```

  If GitHub refuses it for a missing review, this repository's `main` still needs 1 approval for everything. Tell the person, who merges it, and that `factory repo init` on the owner's machine sets up fix plans.
- **Then tell the person the new issue numbers,** once `plan-create` has commented them on the pull request.
- **Adding `today` still needs the person's word,** as for any plan.
