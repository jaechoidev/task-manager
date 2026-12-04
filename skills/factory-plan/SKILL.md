---
name: factory-plan
description: Turn a feature discussion, spec or plan document into a factory plan file and open it as a pull request into main. Use when the person says "turn this into a plan", "make this a plan PR", "write the plan for this", or names a spec or doc to plan from. This repo's issues are run by factory, so plans follow its format.
---

# Turn a feature into a factory plan

This repository is run by `factory`. A plan is one YAML file in `plans/`, merged into `main`. After the merge, the `plan-create` workflow makes one GitHub issue per entry, and the machine that runs the engine works on the ones the person labels `today`. Nothing in a plan can be changed after it merges, so get it right in the pull request.

The thinking about what to build can happen anywhere: in this conversation, with another planning skill, in a markdown file or a Claude doc. This skill is the last step: turning that into a plan that runs.

## Before writing

1. Read `plans/README.md` for the format and `AGENTS.md` for the accessibility ID rules. They are this repo's own copies and win over anything here.
2. Read the plans merged so far, which live on `main`: `git fetch origin && git ls-tree --name-only origin/main plans/`, then `git show origin/main:plans/<file>`. Read the code under `Sources/`, and `Tests/` if there is one, as it is on `origin/dev`, since scopes and IDs have to fit it. Read `factory.yaml` on `origin/main` too: when it lists two or more `devices`, follow [Devices](#devices).
3. Find the `factory` program: `command -v factory`, or `~/code/task-manager/target/release/factory`. If neither exists, say so and stop.
4. Ask the person which milestone the plan targets. List the open ones (`gh` fills in `{owner}` and `{repo}` from this checkout):

   ```bash
   gh api repos/{owner}/{repo}/milestones --jq '.[].title'
   ```

   Suggest the most recent one, the highest version when the titles are versions. The person may pick another or name a new one, which `plan create` makes. Put the answer in `milestone:` at the top of the plan. If the person wants none, leave `milestone:` out.

## Writing the plan

- **One issue is one change that can be tested and merged on its own.** Steps that can't land alone are acceptance criteria inside one issue. Prefer `size:S`. Those take about five minutes each.
- **Acceptance criteria are what a flow can check on screen.** A different agent turns each one into a Maestro flow before development, and the flow must fail on the app as it is. Write visible facts: exact text, counts, what a tap changes. Not taste ("looks clean"), not layout ("under the title"), which a flow can't check. A criterion with no UI, like storage, is checked by unit tests and says so.
- **`accessibility_ids` lists every ID the flows will use.** Development implements exactly those. Format from `AGENTS.md`: `<feature>.<screen>.<element>`, lowercase, words joined by `-`. Reuse an existing ID when the element exists already.
- **`flows`:** `{file: name.yaml, new: true}` for a flow this issue adds. Name it after the plan ID and the issue key, joined by `_`, with every `-` turned into `_`: key `grid` in plan `0.2.0-albums` gives `0.2.0_albums_grid.yaml`.
- **Scope is every path development may change.** A change outside it fails the issue. When a change touches a model and a screen, list both folders. Never `.claude/`, `.github/`, `factory.yaml` or `.maestro/`: the validator refuses the first three, and flows are written by the acceptance step.
- **When the repo has `Tests/`, each source folder brings its test folder.** For every `Sources/<area>/` in an issue's scope, also list `Tests/<area>/`, even if that folder doesn't exist yet. `Sources/Model/` goes with `Tests/Model/`. Without it, development can't add or update a test, so an issue that changes tested behaviour on purpose fails. Test folders mirror source folders, so this adds no new overlap and no new `depends_on`.
- **Two issues whose scopes overlap need `depends_on`** on one of them, or the validator refuses the plan. Issues with separate scopes run side by side.
- **Labels:** `needs-sim` for anything with a flow, `needs-research` when it needs an API or library the agents may not know, `priority:high` or `priority:low` only when the order matters, and `device:<name>` as [Devices](#devices) says.
- Plan ID: `<version>-<name>`, the file `plans/<plan-id>.yaml`, unused so far. See [Naming](#naming).

Show the person the plan in the conversation and change it until they are happy with it, before any pull request.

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
| `docs/0.2.0-<name>.md` | `plans/0.2.0-<name>.yaml` | One part of the release, such as `0.2.0-albums` |
| `docs/0.2.0-check.md` | none | The person's check of the release on a device, before the tag |
| `docs/0.2.0-fixes.md` | `plans/0.2.0-fixes.yaml` | Fixes the check found, shipped in the same release |
| `docs/0.2.1-fixes.md` | `plans/0.2.1-fixes.yaml` | A fix after the tag is the next patch release |

- The `docs/` files apply when the project keeps its plan documents there. Name a document after the plan it becomes. Planning documents kept elsewhere don't need these names.
- When an ID is taken, add `-2`, then `-3`: `0.2.0-fixes-2`.
- Plans that already merged keep their names. They can't change, and their issues link to them.
- Once `v0.2.0` is tagged (`git ls-remote --tags origin v0.2.0` answers), new work goes in a later version, never in `0.2.0`.

## Opening the pull request

Ask before this step, since it opens a pull request on GitHub.

```bash
git fetch origin
git switch -c plan/<plan-id> origin/main
```

Write `plans/<plan-id>.yaml`, then check it. Fix every error before going on:

```bash
factory plan validate plans/
```

An "unknown field" error on `milestone` or `from` means the `factory` here is older than this skill. Stop, say so to the person, and never remove those fields.

Check that the `factory` label exists:

```bash
gh label list --search factory --json name
```

The search also matches descriptions, so look for a name that is exactly `factory`. If there is none, leave `--label factory` out below, and tell the person to run `factory repo init` for this repository, which adds the missing labels.

```bash
git add plans/<plan-id>.yaml
git commit -m "plan: add <plan-id>"
git push -u origin plan/<plan-id>
gh pr create --base main --head plan/<plan-id> --label factory --title "plan: add <plan-id>" --body "<one line per issue: its key and what it adds>"
```

Then switch the checkout back to the branch it was on.

## After the pull request

- The `plan-validate` check comments the batches it will run. Read it, and tell the person the pull request link and the batches.
- **The person merges it.** `main` needs an approval the owner may bypass, and merging is how they approve the work. Merge it yourself only when the person says so in this conversation, for this pull request, then `gh pr merge <number> --merge --admin --match-head-commit <sha>`.
- After the merge, `plan-create` comments the issue numbers on the pull request. Tell the person, and that labelling them `today` starts the work. Don't label them yourself unless asked.
