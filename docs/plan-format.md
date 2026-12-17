# Plan format

A plan is one YAML file in a project's `plans/` folder. It describes a parent issue and its child issues. Nothing here calls an LLM.

1. Open a pull request into `main` that adds `plans/<plan-id>.yaml`.
2. `plan-validate` checks it and comments the batches, the dependency graph and any errors. The check is required, so a plan that fails can't merge.
3. After the merge, `plan-create` creates the issues, the parent links and the blocked-by links, then comments the issue numbers on the pull request.

Check a plan locally before opening the pull request:

```bash
factory plan validate plans/
```

## Format

```yaml
plan: 0.3.0-water               # plan ID. Must match the file name: plans/0.3.0-water.yaml
title: Water tracker            # title of the parent issue
summary: Track daily water intake.   # optional
milestone: v0.3.0               # optional. The GitHub milestone for every issue
issues:
  - key: model                  # unique in this plan. Its global name is 0.3.0-water/model
    title: Water intake model and storage
    summary: Optional longer description.
    scope: [Sources/Model/]     # paths this issue may change
    accept:                     # acceptance criteria
      - Unit tests cover add, undo and the daily total
    labels: ["size:S"]

  - key: entry-ui
    title: Add-water screen
    scope: [Sources/UI/Entry/]
    accept:
      - Adding a glass updates the total on screen
    flows:                      # Maestro flows that must pass
      - {file: 0.3.0_water_entry_ui.yaml, new: true}   # written for this issue, before development
    accessibility_ids: [water.entry.add, water.entry.total]
    depends_on: [model]
    labels: ["size:M", needs-sim]
```

| Field | Required | Meaning |
| --- | --- | --- |
| `plan` | yes | Plan ID: `a-z`, `0-9`, `-`, `_`, `.`. Named version first, after the release it ships in: `0.3.0-water`. See [Naming plans](#naming-plans) |
| `title` | yes | Parent issue title |
| `milestone` | no | Title of the GitHub milestone the issues go in, for example `v0.3.0` |
| `issues[].key` | yes | `a-z`, `0-9`, `-`, `_` |
| `issues[].title` | yes | Issue title |
| `issues[].scope` | yes | Paths relative to the repo root. A directory covers everything below it. No patterns |
| `issues[].accept` | yes | Acceptance criteria, one per line |
| `issues[].flows` | no | A file name in its device's flow folder (`.maestro/` in a project without devices), or `{file, new: true}` for a flow this issue adds |
| `issues[].accessibility_ids` | no | IDs the flows use. Development must implement exactly these |
| `issues[].depends_on` | no | A key in this plan, `other-plan/key`, or an issue number written `"#42"` |
| `issues[].labels` | no | `size:S`, `size:M`, `needs-sim`, `needs-research`, `priority:high`, `priority:normal`, `priority:low`, and `device:<name>` for a device `factory.yaml` lists |
| `issues[].from` | no | Numbers of person-made issues this entry was collected from, written `[12, 15]` |

An unknown field is an error, so a typo like `depend_on` is caught.

## Naming plans

A plan is named after the release it ships in, version first: `<version>-<name>`, as in `0.3.0-water`. A release's plans then sort together in `plans/`. The version matches the milestone, without its `v`.

- `<version>-fixes`, as in `0.3.0-fixes`, holds the fixes a release's check finds before it is tagged. Every issue in it is `size:S`, and it needs no card. A pull request that changes only fix plans merges once `plan-validate` passes, with no review, in a repository whose `main` has CODEOWNERS (see the README).
- A fix after the tag goes in the next patch version: `0.3.1-fixes`.
- A plan's intent card sits next to it under the same name, `plans/0.3.0-water.md`. The `factory-interview` skill writes it. A project that keeps release documents in `docs/` names the release `docs/0.3.0.md`.
- A new flow is named after the plan ID and the issue key, joined by `_`, with every `-` turned into `_`: `0.3.0_water_entry_ui.yaml`.
- Plans that already merged keep the names they have.

The `factory-plan` skill has the full rule. The validator only checks the characters, so older names like `water-v1` still pass.

## Milestones and collected issues

`milestone:` names the version a plan targets. `plan create` finds the milestone with that title, open or closed, and creates it when it doesn't exist. It sets it on every new issue the run creates.

`from:` names the issues a person filed by hand that an entry turns into work. One filed issue may become several entries, and several may become one entry. Write the numbers without `#`, because an unquoted `#12` is a YAML comment.

```yaml
plan: collect-v0.3.0
title: Collected for v0.3.0
milestone: v0.3.0
issues:
  - key: export-csv
    title: Export history as CSV
    scope: [Sources/Export/]
    accept:
      - The share sheet offers a CSV of every day
    from: [12, 15]              # issues #12 and #15

  - key: export-button
    title: Export button on the history screen
    scope: [Sources/UI/History/]
    accept:
      - Tapping Export opens the share sheet
    depends_on: [export-csv]
    from: [12]                  # #12 also needs this entry
```

After the merge, `plan create` writes a line like "From #12, #15" in each new issue's body. It closes each issue named in `from:` once every entry that names it has an issue. Here #15 closes once `export-csv` exists, and #12 once both entries exist. Before closing, it comments which issues the plan made. An issue that is already closed is left alone. A factory issue is never closed this way. A `from:` number that is a pull request, doesn't exist, or is a factory issue is skipped, with a line about it in the report on the plan's pull request.

## How to split work

- One child issue per change that can be tested and merged on its own.
- Steps that can't land alone stay as acceptance criteria inside one issue.
- Two issues that touch the same paths need an order. Add `depends_on` to one of them.

## What the validator checks

| Check | Catches |
| --- | --- |
| Required fields | An issue without acceptance criteria or scope |
| Unique keys | `model` defined twice |
| References | `depends_on: [modle]` |
| Cycles | `a → b → a`: neither can ever start |
| Scope overlap | Two unordered issues that both edit `Sources/UI/Shared/` |
| Paths people keep | A scope under `.claude/` (the skills people's sessions follow) or `.github/` (the workflows that check every pull request), or one that covers `factory.yaml` (the workflow that judges every issue) |
| Flow files | A flow that doesn't exist in its issue's device folder, isn't marked new, and isn't created by a dependency |
| Labels | A label outside the allowed set |
| Device labels | With two or more devices in `factory.yaml`, an issue with no `device:` label in a plan the pull request changes. In a plan merged before, that's only a warning, and the issue runs on the first device. In any project, an issue with two, or with one naming a device the file doesn't list (`ios` is the only one when it lists none) |
| Milestone and `from:` | `milestone: ""`, `from: [0]`, or `from: [12, 12]` |
| File name | `plans/a.yaml` holding `plan: b` |
| Fix plans | An issue without `size:S` in a plan whose ID has `-fixes`, such as `0.3.0-fixes` or `0.3.0-fixes-2`, in a plan the pull request changes. In a plan merged before, that's only a warning |
| Merged plans stay | A plan file the pull request deletes or renames, with `--changed-since` as `plan-validate` runs it. Its issues link to it |

It can't check a dependency you forgot when scopes don't overlap, whether an issue is the right size, or whether the acceptance criteria are good. Review the batch list for those.

## After the merge

Created issues are never edited by `factory`. Changing a merged plan file does not change its issues. To add work, add issues to the plan under new keys, or write a new plan.
