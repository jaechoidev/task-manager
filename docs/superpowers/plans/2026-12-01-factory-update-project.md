# factory-update-project Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A skill that brings any factory project's settings, labels and app-template files up to date, plus the doc changes this rollout needs.

**Architecture:** The skill is a `SKILL.md` composed of existing commands (`repo preflight`, `repo init`, `skills check`) and a three-way file sync with `git merge-file`, run here on the MacBook. No Rust changes.

**Tech Stack:** Claude Code skills (Markdown), git, gh, the `factory` CLI.

**Spec:** `docs/superpowers/specs/2026-12-01-factory-update-project-design.md`

## Global Constraints

- The skill runs in a session started in `~/code/task-manager`, as the account that owns the repos.
- Sync commit and pull request title: `chore(template): sync from <template>@<sha7>`. Branch: `chore/template-sync-<sha7>`.
- No merging, no force-push, no branch deletion, nothing on the Studio.
- `README.md` is never synced. A file the template didn't change between base and head is never touched.
- Factory skills are reported only (`factory skills check`), never updated by this skill.
- Writing style: no em or en dashes, no semicolon splices. Commit subjects 72 chars or fewer, Conventional Commits, no Co-Authored-By trailer.

## Review Focus

1. A squash-merged sync PR's subject ends in ` (#N)`. The base finder must match the prefix `chore(template): sync from <template>@` and read the sha7 after it.
2. "all" must leave out template repos: app-template has a `factory.yaml` too.
3. A template change to a file the project deleted (`.maestro/sample.yaml` in every project) is skipped and named, never re-added.
4. A rerun while a sync PR for the same head is open finds it and reports it, without opening a second.
5. With no sync yet, the base is the last template commit strictly before the project's `created_at`, not the first after it.

Task 1's dry run checks items 3 and 5 on real repos. The skill text must state 1, 2 and 4 explicitly.

---

### Task 1: The factory-update-project skill

**Files:**
- Create: `.claude/skills/factory-update-project/SKILL.md`
- Modify: `README.md` (the paragraph listing this repo's own skills, "Three more live in this repository's .claude/skills/", and the `.claude/skills/` row of the files table)
- Modify: `docs/superpowers/specs/2026-12-01-factory-update-project-design.md` (Status line: approved, built)

**Interfaces:**
- Produces: the skill name `factory-update-project`, which Task 2's text refers to.

- [ ] **Step 1: Read superpowers:writing-skills** for the frontmatter and description rules, and `.claude/skills/factory-update-engine/SKILL.md` for this repo's skill style.

- [ ] **Step 2: Write `SKILL.md`** following the spec's Design section in order: targets (named, or "all" via `gh repo list` plus a `factory.yaml` check, skipping `is_template`), step 1 build, steps 2 to 6 per project, the file table from the spec verbatim, and the rules from Global Constraints. Description names the triggers: "update the project", "sync the template", "bring <repo> up to date".

- [ ] **Step 3: Dry run on my-favorite-thing, nothing pushed.** In a scratch worktree of `origin/dev`, follow the skill's base and head steps and run the merge for each file the template changed. Expected:
  - The base is the last app-template commit before 2026-11-27T04:03:33Z.
  - `.maestro/sample.yaml` is skipped as deleted by the project.
  - `AGENTS.md` keeps "## The app" and "## No comments in code".
  - `verify.sh` keeps `SCHEME="${SCHEME:-MyFavoriteThing}"`.
  - `README.md` is not touched.
  Fix the skill text for anything it left unclear. Remove the worktree after.

- [ ] **Step 4: Update `README.md`** to name four skills in `.claude/skills/`, adding one line on `factory-update-project`. Set the design's Status line to approved and built.

- [ ] **Step 5: Commit**

```bash
git add .claude/skills/factory-update-project/SKILL.md README.md docs/superpowers/specs/2026-12-01-factory-update-project-design.md
git commit -m "feat(skills): add factory-update-project"
```

### Task 2: Hold the queue in factory-update-engine

**Files:**
- Modify: `.claude/skills/factory-update-engine/SKILL.md` (step 1, and a closing line after step 4)

- [ ] **Step 1: Edit step 1** so the person chooses between three options when something runs: wait, go ahead and cut it off, or hold the queue. Holding means taking `today` off the waiting issues (not the ones `in-progress`), noting which, letting the running ones finish, and putting `today` back on exactly those after `factory service status` passes.

- [ ] **Step 2: Add after step 4** that project settings, labels and template files are `factory-update-project`'s job, run on the MacBook as the owner, and that project sessions pull their default branch and start fresh to load the new skills.

- [ ] **Step 3: Commit**

```bash
git add .claude/skills/factory-update-engine/SKILL.md
git commit -m "docs(skills): hold the queue during an engine update"
```

### Task 3: app-template's plans/README.md

**Files:**
- Modify: `~/code/app-template/plans/README.md`, on a branch `docs/plan-milestone-from` from `origin/main`, in a scratch worktree

- [ ] **Step 1: Edit.** In the Format example add `milestone: "0.2.0"` under `summary`, and `from: [12, 15]` to the first issue. In the field table add `milestone` (no, the milestone every issue goes in, made when missing) and `issues[].from` (no, person-made issues this entry came from. `plan create` closes each once every entry naming it has an issue). In the `labels` row add that `factory` and `collected` are set by factory and can't be used here. Wording matches task-manager `README.md`'s plan format paragraph.

- [ ] **Step 2: Check** that `factory plan validate` accepts the edited example, saved to a scratch `plans/` folder as `water-v1.yaml`, with the local main build: `cargo run -q -- plan validate <scratch>/plans/`. Expected: no errors.

- [ ] **Step 3: Commit, push the branch, open a PR into `main`.** Title: `docs(plans): describe milestone and from`. It is merged on Jae's word before the skill runs for the projects (rollout step 3), so their sync PRs carry it. Merging the template changes no project, and the sync PRs themselves wait until after the engine update.
