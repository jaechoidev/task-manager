---
name: factory-roadmap
description: Use when the person says "make the roadmap", "update the roadmap", "add this to the roadmap" or "to the inbox", "sort the inbox", "mark 0.2.0 shipped", or asks what is on the roadmap, in a repository run by factory. Also used by the factory-interview and factory-promote skills.
---

# Keep the roadmap

`plans/ROADMAP.md` on `main` is the one list of what the project is for: what came in, what is an idea, what has a card, what shipped. It changes only through a pull request into `main` that the person merges. During an interview, the `factory-interview` skill carries its changes on the `card/<plan-id>` branch instead.

## The file

Exactly this shape. No other sections, columns or status words, because the interview, `factory-plan` and `factory-promote` read it. An empty Inbox is its heading alone.

```markdown
# Roadmap

## Inbox
- 2026-12-15: <a bug or a piece of feedback, in the words it came in> (from <who said it, or where it came from>)

## Features
| Feature | Version | Status | Card |
| --- | --- | --- | --- |
| Custom drinks | 0.2.0 | carded | plans/0.2.0-custom-drinks.md |
| Siri and MCP support (#64) | 0.9.0 | idea | |
```

- **Feature** is what a person gets, in a few words, not a release name. Add the issue number in brackets when the row came from one issue.
- **Status** is `idea` (named, no card), `carded` (a card or a merged plan, not in a release tag yet) or `shipped` (in a release tag).
- **Version**, first found of: a plan's `milestone:`, its issues' milestone, the version its id starts with (`0.2.0-albums`), an issue's own milestone, a card's decision, a release document (`docs/<version>.md`) that names the plan. For an older plan with none of these, the first tag holding its work: `git tag --contains <sha> --sort=v:refname | head -1`, where `<sha>` is `git log origin/main -E --grep "Closes #<its last issue>([^0-9]|$)" --format=%H -1`. Leave it blank rather than guess.
- **Card** is `plans/<plan-id>.md` only. Design documents kept elsewhere, such as `docs/`, are not cards: leave Card blank.
- **Inbox** lines keep the words as they came, without the request itself ("add to the roadmap:"). Don't fix spelling or tone.
- The order of rows is the person's. Don't reorder or prioritise, and remove a row only when the person turns it down.

## Read what exists

```bash
git fetch origin
git show origin/main:plans/ROADMAP.md
git ls-tree --name-only origin/main plans/
git ls-remote --tags origin
gh api 'repos/{owner}/{repo}/milestones?state=all' --jq '.[] | "\(.title) \(.state)"'
gh issue list --state open --limit 200
```

## Make it, or bring it up to date

1. One row per feature, from the plans on `main`. A plan whose name or title says it splits or amends another (`-split-`, "Split of #25", an amend plan) joins that plan's row.
2. A plan that gathers filed issues (`collect-<version>`, or one named for fixes): each entry whose `from:` issue is labelled `enhancement` is its own row, with that issue's number. Its other entries are fixes and stay out: their issues are the record.
3. Status: `shipped` when the version has a tag `v<version>`, otherwise `carded`, a blank version included.
4. `idea` rows: each line of a card's "Not doing" or "Non-goals" section that says it comes later or gets its own card, and each open issue labelled `enhancement` that no plan covers. Open bugs stay out.
5. New file: rows by version, in the order their plans were added to `main` (`git log --diff-filter=A --format=%as origin/main -- plans/<plan-id>.yaml`), then ideas by version and issue number, with the Inbox empty. Existing file: keep every row and its place, and add the missing ones at the end.
6. Show the person the table, with a note after it saying where each row and each version came from. Ask one question: whether to save it, naming every blank version. On their yes, save.

## Add to the Inbox

Everything the person asks to add goes to the Inbox, even when it sounds like a feature. Sorting decides where it ends up. When an open issue already covers it, say so and add nothing. Otherwise add one line at the end of the Inbox, show it, and save on their yes.

## Sort the Inbox

Go line by line. Propose where each goes and let the person confirm:
- A small fix with no new decision becomes an issue in the version's milestone (`gh issue create --milestone <version>`), for the `factory-collect` skill.
- Something that needs decisions becomes an `idea` row under Features.
- Something the person turns down is removed. That is their call, not yours.

A line leaves the Inbox only when it has gone to one of those three places.

## Mark a version shipped

When `git ls-remote --tags origin v<version>` answers a line, set every row with that version to `shipped`, show the change, and save on their yes. When it answers nothing, change no row: tell the person `v<version>` isn't tagged yet, and that tagging belongs to the `factory-promote` skill.

## Save

At most one roadmap pull request is open at a time. Find it:

```bash
gh pr list --base main --json number,url,headRefName --jq '.[] | select(.headRefName | startswith("roadmap/"))'
```

When there is none, cut a branch from `main` in a worktree beside the checkout, since the checkout is usually on `dev`:

```bash
wt="../$(basename "$PWD")-roadmap"
git worktree add "$wt" -b roadmap/<what> origin/main
cd "$wt"
# write plans/ROADMAP.md
git add plans/ROADMAP.md
git diff --cached --stat   # only plans/ROADMAP.md
git commit -m "docs(roadmap): <what>"
git push -u origin roadmap/<what>
gh pr create --base main --title "docs(roadmap): <what>" --body "<the change, in a line or two>"
```

When one is open, make the worktree from its branch instead (`git fetch origin <its branch>`, then `git worktree add "$wt" <its branch>`), commit the change there, push, and add a line for it to the pull request's body with `gh pr edit`.

`<what>` is short, such as `make`, `inbox`, `sort-inbox` or `0.2.0-shipped`. Tell the person the link. The person merges it. Remove the worktree once the push is done.
