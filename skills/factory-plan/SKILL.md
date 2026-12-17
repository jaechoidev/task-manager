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

Show the person the plan in the conversation and change it until they are happy with it, before any pull request. Say which choices in it are yours and not in the card, such as exact button text.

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

Run the coverage check from [From a card](#from-a-card) too.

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
- **Merge it yourself only when both hold:** the person said in this conversation to file this fix, and the `plan-validate` check passed on the pull request's head commit. Read the commit, check, then merge it as a merge commit:

  ```bash
  gh pr view <number> --json headRefOid --jq .headRefOid
  gh pr checks <number>
  gh pr merge <number> --merge --match-head-commit <sha>
  ```

  If GitHub refuses it for a missing review, this repository's `main` still needs 1 approval for everything. Tell the person, who merges it, and that `factory repo init` on the owner's machine sets up fix plans.
- **Then tell the person the new issue numbers,** once `plan-create` has commented them on the pull request.
- **Adding `today` still needs the person's word,** as for any plan.
