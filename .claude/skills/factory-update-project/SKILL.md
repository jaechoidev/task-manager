---
name: factory-update-project
description: Use when one or more factory project repositories need to catch up with a newer factory or app-template, for example after task-manager main was pushed, or when the person says "update the project", "sync the template", "bring owner/name up to date" or "update every project". Runs on the MacBook as the account that owns the repositories.
---

# Update a project

Brings a project's GitHub settings, labels and app-template files up to date. Run it in a session started in `~/code/task-manager` on the MacBook, with `gh` logged in as the account that owns the projects. `repo init` needs an admin, and the Studio's agent account isn't one.

It never merges, never force-pushes, never deletes a branch, and changes nothing on the Studio. Factory skills are only reported here. They are updated with the engine (`factory-update-engine`), because new skills can write plan fields an older engine can't read.

## 1. Pick the projects

The person names them as `owner/name`, or says "all". For "all", list the account's repositories that aren't templates:

```bash
gh repo list <owner> --limit 200 --json nameWithOwner,isTemplate --jq '.[] | select(.isTemplate | not) | .nameWithOwner'
```

Keep each one with a `factory.yaml` on its default branch. A 404 here means it isn't a factory project:

```bash
gh api repos/<owner>/<name>/contents/factory.yaml --jq .path
```

Say the list, then go on.

## 2. Build the latest factory

```bash
git -C ~/code/task-manager fetch origin
```

```bash
git -C ~/code/task-manager status -sb
```

Stop unless it is on `main`, with no changes, and neither ahead of nor behind `origin/main`: the projects' workflows build from `origin/main`, and this build must match it. Then:

```bash
cargo install --path ~/code/task-manager
```

Steps 3 to 7 run once per project.

## 3. Read its settings

```bash
factory repo preflight <owner>/<name>
```

Note each Fail and Warn.

## 4. Check the factory skills first

```bash
factory skills check <owner>/<name>
```

`repo init` ends by writing this build's factory skills to the project's default branch. They belong there only once the engine that runs the project is this version, and `factory-update-engine` writes them as its last step. So:

- They match: go on with step 5.
- They differ: the engine hasn't been updated for this project yet. Skip `repo init`: say that its settings and labels wait for the engine update, and go on with step 6. Run this skill again after `factory-update-engine`. Never update the skills here.

## 5. Converge settings and labels

`repo init` is safe to rerun on an existing repository. It creates missing labels and never removes a collaborator, but it sets each `--collaborator` it is given to write access. Pass only the collaborators who have write access now, so the preflight checks them:

```bash
gh api --paginate repos/<owner>/<name>/collaborators --jq '.[] | select(.login != "<owner>" and .role_name == "write") | .login'
```

```bash
factory repo init <owner>/<name> --collaborator <login>
```

Repeat `--collaborator` for each login. Name any other collaborator (admin, maintain, triage, read) in the report, and leave them as they are.

The first `repo init` after factory learned fix plans opens a `chore/codeowners` pull request into `main`, and says so. Until it merges, `main` keeps needing 1 approval for everything, and the preflight fails on CODEOWNERS and the review ruleset. Report the pull request. Never merge it: the person does, then this skill runs again, and `repo init` switches `main`'s review rule.

## 6. Sync the template's files

The template is the one GitHub recorded when the project was made:

```bash
gh api repos/<owner>/<name> --jq .template_repository.full_name
```

With none, skip to step 7 and say so. Otherwise clone both into a new scratch folder:

```bash
gh repo clone <template> <scratch>/template -- --quiet
```

```bash
gh repo clone <owner>/<name> <scratch>/project -- --quiet
```

**Base:** the template commit the project last took. Look for the newest sync line in the project's history:

```bash
git -C <scratch>/project log -1 --format=%B --grep '^chore(template): sync from <template>@' | grep -m1 -o '^chore(template): sync from <template>@[0-9a-f]*'
```

It prints `chore(template): sync from <template>@<sha7>` whether the sync pull request was squashed, merged with a merge commit or rebased. The base is that `<sha7>`. With nothing printed, the base is the last template commit before the project was made:

```bash
gh api repos/<owner>/<name> --jq .created_at
```

```bash
git -C <scratch>/template log --first-parent -1 --format=%H --before=<created_at>
```

**Head:** `git -C <scratch>/template rev-parse HEAD`, and `<sha7>` is its first seven characters. When the base is the head, there is nothing to carry: skip to step 7.

**An earlier sync still open.** List the project's open sync pull requests, for any head:

```bash
gh pr list -R <owner>/<name> --state open --json number,headRefName,url --jq '.[] | select(.headRefName | startswith("chore/template-sync-")) | .url'
```

- One for this `<sha7>`: this sync is already open. Report it and skip to step 7.
- One for another head: report it and stop for this project. The person merges or closes it first, because the next sync starts from what merged.

**Files:** every path the template changed:

```bash
git -C <scratch>/template diff --name-status --no-renames <base> HEAD
```

Skip the root `README.md`: it is the project's own. `plans/README.md` is synced like any other file. Files the template didn't change are never touched, even when they differ. For each other path:

| Template change | Project has the file | Action |
|---|---|---|
| Modified (M) | Yes | Merge, below |
| Modified (M) | No | Left out: the project deleted it. Name it in the pull request |
| Added (A) | No | Add the template's file |
| Added (A) | Yes, different | Leave it, name it in the pull request |
| Deleted (D) | Same as at the base | Delete it |
| Deleted (D) | Edited | Keep it, name it in the pull request |

**Merge** a modified file in three ways, from the base to the template's head, onto the project's copy:

```bash
git -C <scratch>/template show <base>:<path> > <scratch>/base.txt
```

```bash
git -C <scratch>/template show HEAD:<path> > <scratch>/head.txt
```

```bash
git merge-file -L project -L base -L template <scratch>/project/<path> <scratch>/base.txt <scratch>/head.txt
```

Exit 0 is a clean merge. A higher exit is the number of conflicts, marked in the file. Settle each one by reading both sides:

- When the project already made the template's change in its own words, keep the project's version.
- Otherwise keep the project's own wording and additions, and bring in what the template's change is for.
- Remove every marker, then check none is left: `grep -nE '^(<<<<<<<|=======|>>>>>>>)' <scratch>/project/<path>` prints nothing.

A clean merge can still be wrong. When the project already made the template's change somewhere else in the file, in its own words, the merge adds it a second time, for example a second `## Unit tests` section. Read every merged file's change with `git -C <scratch>/project diff <path>`, and remove what the project already had. Count that as a conflict settled.

Write down each conflict and how it was settled.

**Pull request.** With nothing changed after the merges, there is nothing to carry: skip to step 7. Otherwise check that no branch is left from an earlier run:

```bash
git -C <scratch>/project ls-remote --heads origin chore/template-sync-<sha7>
```

When it prints a line, that branch has no open pull request. Report it and stop for this project: never push over it. Otherwise:

```bash
git -C <scratch>/project switch -c chore/template-sync-<sha7>
```

```bash
git -C <scratch>/project add -A
```

```bash
git -C <scratch>/project commit -m "chore(template): sync from <template>@<sha7>"
```

```bash
git -C <scratch>/project push -u origin chore/template-sync-<sha7>
```

Open it into the project's default branch with the same title. The next sync reads its base from that title:

```bash
gh pr create -R <owner>/<name> --base <default-branch> --head chore/template-sync-<sha7> --title "chore(template): sync from <template>@<sha7>" --body-file <scratch>/body.md
```

The body lists, in order: the template commits carried (`git -C <scratch>/template log --oneline <base>..HEAD`), each file and what was done to it, each conflict and how it was settled, and each file left out. Don't merge it: it waits for the person's word. Delete the scratch folder after.

## 7. Check again

```bash
factory repo preflight <owner>/<name>
```

## Report

Per project: the skills check and whether `repo init` ran, the settings and labels it changed, the collaborators left alone, the pull request (or "nothing to carry", or the earlier one that stopped it), each conflict and how it was settled, the files left out, and the final preflight.

## Common mistakes

| Mistake | What happens | Instead |
|---|---|---|
| Copying the template's file over the project's | The project's own sections and values are lost | Merge from the base |
| Syncing every file that differs | Project edits the template never touched get reverted | Only paths the template changed since the base |
| Re-adding a file the project deleted | Removed flows or docs come back | Leave it out and name it |
| Running `factory skills update` here | An older engine meets plan fields it can't read | Report only. `factory-update-engine` updates them |
| Running `repo init` while the skills differ | It writes the new skills before the engine can read their plans | Check the skills first (step 4) |
| Passing every collaborator to `repo init` | Admins lose admin, readers gain write | Pass only those with write access |
| Merging the pull request | The person loses the review | Leave it open |
