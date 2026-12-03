---
name: factory-promote
description: Promote what factory merged into dev to main, through the promote pull request, and finish the release with its version, tag and GitHub release. Use when the person says "promote", "ship dev to main", "release what's on dev", "release 0.2.0", "tag the release", or asks what would go to main, in a repository run by factory.
---

# Promote dev to main

Issues merge into `dev`, the default branch. `main` gets work only through the promote pull request, and merging that is the person's decision. Think of `main` as what would be released.

A promotion can finish a release: the version set on `dev` before it, and the tag and GitHub release after it. Each of those steps waits for the person's word, like the merge. When the person only wants `dev` on `main`, skip steps 2, 6 and 7.

1. Find the `factory` program: `command -v factory`, or `~/code/task-manager/target/release/factory`.
2. **The version.** Ask the person which version this promotion releases. Suggest the open milestone with the lowest version (`gh api repos/{owner}/{repo}/milestones --jq '.[].title'`), and the plans named after it on `main` (`git ls-tree --name-only origin/main plans/`, version first, as in `0.2.0-albums.yaml`). The tag must not exist yet: `git ls-remote --tags origin v<version>` answers nothing.

   Read what `dev` says now:

   ```bash
   git fetch origin
   git show origin/dev:<App>.xcodeproj/project.pbxproj | grep MARKETING_VERSION
   ```

   When every line already says `<version>`, go to step 3. Otherwise set it through a pull request into `dev`. **Ask** before pushing:

   ```bash
   git switch -c release/<version> origin/dev
   sed -i '' 's/MARKETING_VERSION = [^;]*;/MARKETING_VERSION = <version>;/' <App>.xcodeproj/project.pbxproj
   git diff
   ```

   The diff changes only `MARKETING_VERSION` lines, every one to `<version>`. Then:

   ```bash
   git commit -am "chore: set the version to <version>"
   git push -u origin release/<version>
   gh pr create --base dev --head release/<version> --title "chore: set the version to <version>" --body "Sets MARKETING_VERSION to <version> before promoting it to main."
   ```

   The person merges it, or says to and you run `gh pr merge <number> --squash --match-head-commit <head sha>`. Switch the checkout back to the branch it was on, and promote only once it has merged.
3. Open the pull request, or refresh the open one, from this checkout. It uses only git and GitHub, so any machine with a checkout can run it:

   ```bash
   factory promote --repo-dir .
   ```

   It lists every change merged since the last promotion. Tell the person the link and how many changes it holds.
4. **The person merges it.** In GitHub, as a merge commit, ticking the box that bypasses the approval rule. Not a squash: a merge commit keeps `dev`'s history, so the next promotion lists only newer changes. Merge it yourself only when the person says so in this conversation, for this pull request:

   ```bash
   gh pr merge <number> --merge --admin --match-head-commit <head sha>
   ```

   Then check that `main` holds everything on `dev`: `gh api repos/<owner>/<name>/compare/main...dev --jq .ahead_by` answers 0.
5. A plan's parent issue is not closed by factory. When the person asks, close each one whose sub-issues are all closed: `gh api repos/<owner>/<name>/issues/<parent>/sub_issues --jq 'map(.state)'` shows them, then `gh issue close <parent> --reason completed`.
6. **The tag.** When the project has a check of the release on a device (`docs/<version>-check.md`), ask the person whether it passed. Fixes it found ship in this release, as `<version>-fixes`, before the tag. Then **ask** before tagging the promote pull request's merge commit:

   ```bash
   git fetch origin
   sha=$(gh api repos/{owner}/{repo}/pulls/<number> --jq .merge_commit_sha)
   git show "$sha:<App>.xcodeproj/project.pbxproj" | grep MARKETING_VERSION
   git tag -a v<version> "$sha" -m "v<version>"
   git push origin v<version>
   ```

   Every `MARKETING_VERSION` line must say `<version>` before the tag. A tag is never moved or deleted: a fix after it is the next patch version.
7. **The GitHub release.** Draft the notes from the promote pull request's list of changes, and the release's document (`docs/<version>.md`) when the project has one. Show the person the notes, and **ask** before publishing:

   ```bash
   gh release create v<version> --verify-tag --title "v<version>" --notes-file <notes file>
   ```

   Tell the person the release link.
