---
name: factory-collect
description: Gather the issues people filed by hand in one milestone into a factory plan, and open it as a pull request into main. Use when the person says "factory-collect v0.3.0", "collect the v0.3.0 issues", or "plan the issues in milestone X", in a repository run by factory.
---

# Collect a milestone's issues into a factory plan

People file issues on GitHub by hand, with a milestone for the version they target. This skill turns the open ones in one milestone into one factory plan. Read the `factory-plan` skill first (`.claude/skills/factory-plan/SKILL.md`). Its rules for writing a plan apply here, and this skill doesn't repeat them.

Two labels tell the issues apart:

- `factory` is on every issue and pull request factory makes. An issue without the label or the issue marker was made by a person.
- `collected` is on a person-made issue that already went into a plan, so it isn't collected twice.

The person names the milestone by its title, for example `v0.3.0`. Below, that is `<version>`.

## 1. List the issues to collect

First check that the milestone exists. `gh issue list --milestone` answers an empty list for a title that doesn't exist, not an error. So list the titles (`gh` fills in `{owner}` and `{repo}` from this checkout):

```bash
gh api --paginate 'repos/{owner}/{repo}/milestones?state=all' --jq '.[].title'
```

One title must be exactly `<version>`. If none is, name the closest titles to the person and stop.

```bash
gh issue list --milestone "<version>" --state open --json number,title,labels,body --limit 200
```

Keep the issues that carry neither `factory` nor `collected`. Also leave out every issue whose body contains `<!-- factory:issue`. That marker makes it a factory issue even without the label. Factory issues made before the label existed, or in a run where labelling failed, carry no label. `gh issue list` lists no pull requests.

If exactly 200 issues come back, there may be more. Say so.

## 2. Ask about issues collected before

An issue can carry `collected` while no merged plan names it, because its plan pull request was closed without merging.

1. From what step 1's command printed, take the issues that carry `collected`.
2. Read every `from:` in the plans on `main`:

   ```bash
   git fetch origin
   git ls-tree --name-only origin/main plans/
   git show origin/main:plans/<file>
   ```

3. An issue whose number is in no `from:` is a candidate. Its comment "Collected into <pr-url>." names its pull request. Read its comments:

   ```bash
   gh issue view <n> --json comments
   ```

   Take the newest comment that starts with "Collected into", the one with the latest `createdAt`. If there is none, ask the person what to do with the issue. Check the pull request it names with `gh pr view <pr-url> --json state --jq .state`. If it says `OPEN`, the plan still waits for a merge, so leave the issue alone. Otherwise ask the person whether to collect it again.

## 3. Read the issues

Do `factory-plan`'s steps before writing: read `plans/README.md` and `AGENTS.md`, the plans merged so far and the code, and find the `factory` program. The milestone is `<version>`, so don't ask for one. Then read each issue with its comments: `gh issue view <n> --comments`.

## 4. Draft one plan

Write one plan for the milestone, by `factory-plan`'s rules for writing a plan. On top of them:

- `milestone: <version>` at the top.
- `from:` on each entry, with the numbers of the issues it was collected from, for example `from: [12, 15]`. Write them without `#`, because an unquoted `#12` is a YAML comment.
- One issue may become several entries, and several issues may become one entry. Split by what can be tested and merged on its own, not by how people filed it.
- Plan ID: `collect-` and the milestone title made into a valid ID. Lowercase the title, and turn every character other than a-z, 0-9, `-`, `_` and `.` into `-`. `v0.3.0` gives `collect-v0.3.0`, and `Sprint 4` gives `collect-sprint-4`. Below, that is `<base-id>`. The plan ID must be unused: no `plans/<plan-id>.yaml` on `origin/main`, and no `plan/<plan-id>` branch on origin or in this checkout. A closed pull request leaves its branch behind, and an open one still has it. List them with `<base-id>`, not the raw `<version>`:

  ```bash
  git ls-remote --heads origin 'plan/<base-id>*'
  git branch --list 'plan/<base-id>*'
  ```

  If `<base-id>` is taken, add `-2`, then `-3`, and so on, until one is free. That free ID is `<plan-id>`.

## 5. Account for every issue

Every listed issue ends up in some `from:`, or the person says to leave it out. Ask about an issue that is unclear or not ready, rather than guess. Name the left-out issues back to the person. They stay untouched, with no label and no comment.

## 6. Show the plan

Show the person the plan in the conversation, with the issues each entry collects, and change it until they are happy with it, as `factory-plan` does. Nothing goes to GitHub before that.

## 7. Open the pull request, then mark the issues

Ask before this step. It opens a pull request, and adds a label and a comment to each collected issue. Name those issues in the question, and do none of it without the person's yes.

Check that the `factory` label exists:

```bash
gh label list --search factory --json name
```

The search also matches descriptions, so look for a name that is exactly `factory`. If there is none, leave `--label factory` out below, and tell the person to run `factory repo init` for this repository, which adds the missing labels.

This skill never deletes a branch and never force-pushes. If `git switch -c` or `git push` below fails because the branch exists, or `git push` is rejected as "non-fast-forward", take the next free plan ID from step 4, change `plan:` and the file name to match, and start again from `git switch -c`. Never `git pull` the old branch into the new one.

```bash
git fetch origin
git switch -c plan/<plan-id> origin/main
```

Write `plans/<plan-id>.yaml`, then check it. Fix every error before going on:

```bash
factory plan validate plans/
```

An "unknown field" error on `milestone` or `from` means the `factory` here is older than this skill. Stop, say so to the person, and never remove those fields.

Then check the plan against the code, as `factory-plan`'s "Check the plan against the code" says. The reviewer reads the collected issues through each entry's `from:`. Commit nothing until every finding is fixed or answered.

```bash
git add plans/<plan-id>.yaml
git commit -m "plan: add <plan-id>"
git push -u origin plan/<plan-id>
gh pr create --base main --head plan/<plan-id> --label factory --title "plan: add <plan-id>" --body "<one line per entry: its key, what it adds, and the issues it collects>"
```

Then switch the checkout back to the branch it was on. Then, for each collected issue:

```bash
gh issue edit <n> --add-label collected
gh issue comment <n> --body "Collected into <pr-url>."
```

If `collected` can't be added because the label is missing, still comment, and tell the person to run `factory repo init`. Until then, a second run lists the issue again.

## After the pull request

- The `plan-validate` check comments the batches it will run. Read it, and tell the person the pull request link, the batches, the issues collected and the issues left out.
- **The person merges it.** This skill never merges anything.
- After the merge, `plan create` makes the issues in the milestone, writes "From #12" in each one's body, and comments the issue numbers on the pull request. It closes each collected issue once every entry that names it has an issue. Tell the person, and that labelling the new issues `today` starts the work. Never label them `today` yourself.
