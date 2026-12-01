# factory-update-project: bring project repos up to date

Status: approved and built, 2026-12-01.

## Why

Rolling out a new factory touches three places. The Studio's engine is covered by the `factory-update-engine` skill, which also refreshes each project's factory skills. Two project-side parts have no tool:

- Repository settings and labels. `factory repo init` converges them, but only an admin can run it, and the Studio's agent account isn't one.
- Files that came from app-template: workflows, `AGENTS.md`, `verify.sh`, `plans/README.md` and the rest. Projects edit some of them, and nothing carries later template changes. On 2026-12-01 one review.yml change took four hand-made PRs, and counter-trial and todo-trial still lack the template's unit-test rules.

Projects can be several, so the skill takes any of them.

## Goals

- One skill, run here on the MacBook in a session started in `~/code/task-manager`, as the account that owns the repos.
- Targets: the projects the person names (`owner/name`), or "all": every repo of that account with a `factory.yaml` on its default branch, except template repos.
- Per project: settings and labels through `repo init`, then one pull request that carries the template's changes into the project's files, keeping the project's own edits.
- Factory skills are reported only. Updating them belongs to the engine update (see the rollout order).

## Non-goals and anti-goals

- No merging. Every pull request waits for the person's word.
- No force-push, no branch deletion, nothing on the Studio.
- A project's own edits must never be lost to a template change. When the two touch the same lines, the session merges them by judgment and lists each case in the pull request.
- `README.md` is the project's own and is never synced.

## Approaches

1. **Three-way merge (chosen by Jae).** Take only what the template changed since the template commit the project last took, and apply it to the project's file with `git merge-file`.
2. Copy the template file over and put back known project values. Rejected: it erases project edits such as my-favorite-thing's own `AGENTS.md` sections.
3. Judge each file by hand with no common base. Rejected: without the base it can't tell a template addition the project never got from a part the project removed on purpose.

## Design

### Base and head

- The template is the one GitHub records for the project (`template_repository`).
- **Base:** the template commit named by the newest sync commit on the project's default branch, whose subject reads `chore(template): sync from <template>@<sha7>`. With no sync yet, the last template commit before the project's `created_at`.
- **Head:** the template's default branch now.

### Per file changed in the template between base and head

| Template change | Project has the file | Action |
|---|---|---|
| Modified | Yes | `git merge-file <project> <base> <head>`. Conflicts are settled by judgment, keeping the project's edits and the template's intent, and listed in the pull request |
| Modified | No | Left out: the project deleted it. Named in the pull request |
| Added | No | Added |
| Added | Yes, different | Left as is, named in the pull request |
| Deleted | Same as base | Deleted |
| Deleted | Edited | Kept, named in the pull request |

`README.md` is skipped. Files the template didn't change are never touched, even when they differ.

### Steps

1. Build the latest factory: `git -C ~/code/task-manager pull --ff-only`, then `cargo install --path ~/code/task-manager`.
2. `factory repo preflight <repo>`, and report what fails or warns.
3. `factory skills check <repo>`. `repo init` ends by writing the factory skills, so when they differ (the engine hasn't been updated yet) step 4 is skipped and the report says so.
4. `factory repo init <repo>` with the collaborators who have write access now (it sets each one it is given to write). It adds missing labels and converges settings.
5. The file sync, in a temporary git worktree from the project's default branch, on a branch `chore/template-sync-<sha7>`. One commit and one pull request into the default branch, both titled `chore(template): sync from <template>@<sha7>`. The body lists each file and how it was handled. With nothing to carry, no pull request.
6. `factory repo preflight <repo>` again. Report per project: settings changed, the pull request, conflicts, skills drift.

## Rollout order this time

1. Build this skill, update app-template's `plans/README.md` for `milestone:` and `from:` (a pull request into app-template `main`), and add a "hold the queue" option to `factory-update-engine` step 1: take `today` off the waiting issues, put it back after the restart.
2. Push task-manager `main`, on Jae's word.
3. Run this skill for every project. It opens the sync pull requests, which stay open, and skips `repo init` because the skills still differ.
4. NEO-TaskManager runs `factory-update-engine` on the Studio at a cut point Jae picks, which also updates every project's factory skills.
4b. Run this skill again for every project. The skills now match, so `repo init` adds the labels and converges settings. The open sync pull requests are found and reported, not opened twice.
5. Merge the sync pull requests, on Jae's word. Waiting until after step 4 keeps the `milestone:` docs away from projects until the engine can read them.
6. Tell PROJ-myfavoritething to pull `dev` and start a fresh session, so it loads the new skills.
7. Plans may use `milestone:` and `from:`.

## Left to the builder

- The skill's wording, and how it lists files in the pull request body.
- How the session picks the collaborator list from GitHub's answer.
