//! The git operations the engine performs. Agents never run these.

use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Runs git and returns trimmed stdout. A non-zero exit is an error.
pub fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    if !output.status.success() {
        bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim_end().to_string())
}

pub fn head(worktree: &Path) -> Result<String> {
    git(worktree, &["rev-parse", "HEAD"])
}

/// Uncommitted and untracked paths, one per line. Empty when clean.
pub fn dirty(worktree: &Path) -> Result<String> {
    git(worktree, &["status", "--porcelain"])
}

/// A fresh worktree on a new branch at `base_ref`. An older worktree at the
/// same path is the engine's own leftover from an earlier run and is replaced.
pub fn fresh_worktree(repo: &Path, path: &Path, branch: &str, base_ref: &str) -> Result<()> {
    let shown = path.to_str().ok_or_else(|| anyhow!("worktree path is not valid UTF-8"))?;
    if path.exists() {
        git(repo, &["worktree", "remove", "--force", shown])?;
    }
    git(repo, &["worktree", "prune"])?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    git(repo, &["worktree", "add", "-B", branch, shown, base_ref])?;
    Ok(())
}

/// Files that differ between `base` and the work tree, committed or not.
pub fn changed_files(worktree: &Path, base: &str) -> Result<Vec<String>> {
    // Staging everything first makes new files show up in the diff.
    git(worktree, &["add", "-A"])?;
    let names = git(worktree, &["diff", "--cached", "--name-only", base])?;
    Ok(names.lines().map(str::to_string).filter(|l| !l.is_empty()).collect())
}

/// The files that differ from `base`, tracked or new, found without staging
/// anything or taking the index's lock, so an agent still at work finds the
/// index as it left it. A rename counts as both of its paths.
pub fn changed_now(worktree: &Path, base: &str) -> Result<Vec<String>> {
    let tracked = git(worktree, &["--no-optional-locks", "diff", "--name-only", "--no-renames", base])?;
    let new = git(worktree, &["--no-optional-locks", "ls-files", "--others", "--exclude-standard"])?;
    let mut names: Vec<String> = tracked.lines().chain(new.lines()).filter(|l| !l.is_empty()).map(str::to_string).collect();
    names.sort();
    names.dedup();
    Ok(names)
}

pub fn commit_all(worktree: &Path, subject: &str, body: &str) -> Result<String> {
    git(worktree, &["add", "-A"])?;
    git(worktree, &["commit", "-m", subject, "-m", body])?;
    head(worktree)
}

pub fn diff(worktree: &Path, base: &str, head: &str) -> Result<String> {
    git(worktree, &["diff", base, head])
}

/// What a diff changes, ignoring line numbers and whitespace: two diffs with
/// the same patch ID make the same change. Empty for an empty diff.
pub fn patch_id(worktree: &Path, diff: &str) -> Result<String> {
    use std::io::Write;
    let mut child = Command::new("git")
        .args(["patch-id", "--stable"])
        .current_dir(worktree)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .context("running git patch-id")?;
    child.stdin.take().context("git patch-id has no input")?.write_all(diff.as_bytes())?;
    let out = child.wait_with_output().context("running git patch-id")?;
    if !out.status.success() {
        bail!("git patch-id failed");
    }
    Ok(String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or("").to_string())
}

/// Whether `ancestor` is contained in `descendant`.
pub fn is_ancestor(worktree: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
    let status = Command::new("git")
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .current_dir(worktree)
        .status()
        .context("running git merge-base")?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        other => bail!("git merge-base failed with {other:?}"),
    }
}

/// Merges `other` into the current branch and returns the new commit. When
/// the merge conflicts, it is left in progress, conflict markers and all,
/// and the conflicting files are returned. A merge that fails without a
/// conflict is undone, and is an error.
pub fn merge_in(worktree: &Path, other: &str, message: &str) -> Result<std::result::Result<String, Vec<String>>> {
    let failed = match git(worktree, &["merge", "--quiet", "--no-edit", "-m", message, other]) {
        Ok(_) => return Ok(Ok(head(worktree)?)),
        Err(e) => e,
    };
    let conflicts: Vec<String> = git(worktree, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default().lines().map(str::to_string).filter(|l| !l.is_empty()).collect();
    if conflicts.is_empty() {
        let _ = git(worktree, &["merge", "--abort"]);
        return Err(failed);
    }
    Ok(Err(conflicts))
}

/// The commit a merge in progress is taking in. None when no merge is in
/// progress.
pub fn merging(worktree: &Path) -> Option<String> {
    git(worktree, &["rev-parse", "--quiet", "--verify", "MERGE_HEAD"]).ok()
}

/// Undoes a merge in progress: tracked files go back to HEAD. New files
/// someone wrote during the merge stay. Nothing happens without a merge.
pub fn abort_merge(worktree: &Path) -> Result<()> {
    if merging(worktree).is_some() {
        git(worktree, &["merge", "--abort"])?;
    }
    Ok(())
}

/// The work tree as it is now, as a tree object: every tracked file and
/// every new one that isn't ignored, conflict markers and all. It is written
/// through a copy of the index, so the index, its lock and a merge in
/// progress stay as they are, as an agent at work left them.
pub fn snapshot(worktree: &Path) -> Result<String> {
    let index = PathBuf::from(git(worktree, &["rev-parse", "--git-path", "index"])?);
    let index = if index.is_absolute() { index } else { worktree.join(index) };
    let copy = index.with_file_name(format!("factory-snapshot-{}", std::process::id()));
    std::fs::copy(&index, &copy).with_context(|| format!("copying {}", index.display()))?;
    let with_copy = |args: &[&str]| -> Result<String> {
        let output = Command::new("git")
            .args(args)
            .current_dir(worktree)
            .env("GIT_INDEX_FILE", &copy)
            .output()
            .with_context(|| format!("running git {}", args.join(" ")))?;
        if !output.status.success() {
            bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    let tree = with_copy(&["add", "-A"]).and_then(|_| with_copy(&["write-tree"]));
    let _ = std::fs::remove_file(&copy);
    tree
}

/// The files that differ between two trees. A rename counts as both of its
/// paths.
pub fn changed_between(worktree: &Path, from: &str, to: &str) -> Result<Vec<String>> {
    let names = git(worktree, &["diff-tree", "-r", "--name-only", "--no-renames", from, to])?;
    Ok(names.lines().map(str::to_string).filter(|l| !l.is_empty()).collect())
}

/// Whether a text still holds a conflict marker, as `git diff --check` finds
/// one: a line that starts with seven of `<`, `=`, `>` or `|`, followed by a
/// space or the end of the line.
pub fn has_markers(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_end_matches('\r');
        ["<<<<<<<", "=======", ">>>>>>>", "|||||||"]
            .iter()
            .any(|marker| line.strip_prefix(marker).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')))
    })
}

/// The files among `files` that still hold a conflict marker. A file that
/// is gone holds none.
pub fn with_markers(worktree: &Path, files: &[String]) -> Vec<String> {
    files
        .iter()
        .filter(|file| std::fs::read(worktree.join(file)).is_ok_and(|bytes| has_markers(&String::from_utf8_lossy(&bytes))))
        .cloned()
        .collect()
}

/// Applies the change commit `sha` made to the work tree and the index,
/// without committing it. When that conflicts or fails, the work tree is put
/// back to HEAD and the conflicting files are returned, which may be none.
pub fn pick(worktree: &Path, sha: &str) -> Result<std::result::Result<(), Vec<String>>> {
    if git(worktree, &["cherry-pick", "--no-commit", sha]).is_ok() {
        return Ok(Ok(()));
    }
    let conflicts = git(worktree, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
    let _ = git(worktree, &["cherry-pick", "--abort"]);
    git(worktree, &["reset", "--quiet", "--hard", "HEAD"])?;
    git(worktree, &["clean", "--quiet", "-fd"])?;
    Ok(Err(conflicts.lines().map(str::to_string).filter(|l| !l.is_empty()).collect()))
}

pub fn remote_branch_exists(repo: &Path, branch: &str) -> Result<bool> {
    let found = git(repo, &["ls-remote", "--heads", "origin", branch])?;
    Ok(!found.trim().is_empty())
}

/// Whether a tracked or staged file under `paths` contains `needle`. With no
/// paths, every file counts except flows, plans and prose, which name IDs
/// without implementing them.
pub fn in_code(worktree: &Path, needle: &str, paths: &[String]) -> Result<bool> {
    let mut args: Vec<String> = ["grep", "-q", "-F", "-e", needle, "--"].iter().map(|s| s.to_string()).collect();
    if paths.is_empty() {
        args.extend([".", ":(exclude).maestro", ":(exclude)plans", ":(exclude)*.md"].iter().map(|s| s.to_string()));
    } else {
        args.extend(paths.iter().map(|p| p.trim().trim_start_matches("./").trim_end_matches('/').to_string()));
    }
    let status = Command::new("git")
        .args(&args)
        .current_dir(worktree)
        .status()
        .context("running git grep")?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        other => bail!("git grep failed with {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_patch_id_names_the_change_whatever_its_line_numbers() {
        let at = |line: usize, text: &str| format!("diff --git a/A.swift b/A.swift\n--- a/A.swift\n+++ b/A.swift\n@@ -{line},1 +{line},2 @@\n context\n+{text}\n");
        let dir = std::env::temp_dir();
        let one = patch_id(&dir, &at(3, "let a = 1")).unwrap();
        assert!(!one.is_empty());
        // The same change, moved down by lines another merge added.
        assert_eq!(patch_id(&dir, &at(40, "let a = 1")).unwrap(), one);
        assert_ne!(patch_id(&dir, &at(3, "let a = 2")).unwrap(), one);
        assert_eq!(patch_id(&dir, "").unwrap(), "");
    }

    #[test]
    fn a_picked_commit_is_applied_uncommitted_and_a_conflict_leaves_nothing_behind() {
        let dir = std::env::temp_dir().join(format!("factory-git-pick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| git(&dir, &["-c", "user.name=T", "-c", "user.email=t@example.invalid"].iter().chain(args).copied().collect::<Vec<_>>()).unwrap();
        run(&["init", "--quiet", "-b", "dev"]);
        std::fs::write(dir.join("README"), "start\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "--quiet", "-m", "start"]);
        let start = head(&dir).unwrap();
        std::fs::create_dir_all(dir.join(".maestro")).unwrap();
        std::fs::write(dir.join(".maestro/a.yaml"), "- launchApp\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "--quiet", "-m", "test(acceptance): flows for #7"]);
        let flows = head(&dir).unwrap();

        // On a base that moved elsewhere, the flows come over and nothing is committed.
        run(&["checkout", "--quiet", "-b", "moved", &start]);
        std::fs::write(dir.join("Other.txt"), "another issue\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "--quiet", "-m", "another issue"]);
        let moved = head(&dir).unwrap();
        assert_eq!(pick(&dir, &flows).unwrap(), Ok(()));
        assert_eq!(head(&dir).unwrap(), moved);
        assert_eq!(std::fs::read_to_string(dir.join(".maestro/a.yaml")).unwrap(), "- launchApp\n");
        run(&["reset", "--quiet", "--hard", "HEAD"]);

        // On a base that has its own file there, it conflicts and the tree is clean again.
        run(&["checkout", "--quiet", "-b", "taken", &start]);
        std::fs::create_dir_all(dir.join(".maestro")).unwrap();
        std::fs::write(dir.join(".maestro/a.yaml"), "- tapOn: other\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "--quiet", "-m", "another a.yaml"]);
        assert_eq!(pick(&dir, &flows).unwrap(), Err(vec![".maestro/a.yaml".to_string()]));
        assert_eq!(dirty(&dir).unwrap(), "");
        assert_eq!(std::fs::read_to_string(dir.join(".maestro/a.yaml")).unwrap(), "- tapOn: other\n");
        // A commit that isn't there fails the same way, with no file to name.
        assert_eq!(pick(&dir, &"0".repeat(40)).unwrap(), Err(Vec::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_conflicting_merge_is_left_in_progress_and_a_snapshot_leaves_it_so() {
        let dir = std::env::temp_dir().join(format!("factory-git-conflict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Sources")).unwrap();
        let run = |args: &[&str]| git(&dir, &["-c", "user.name=T", "-c", "user.email=t@example.invalid"].iter().chain(args).copied().collect::<Vec<_>>()).unwrap();
        let lines = |extra: &str| format!("one\ntwo\n{extra}three\n");
        std::fs::write(dir.join("Sources/A.swift"), lines("")).unwrap();
        std::fs::write(dir.join("Sources/B.swift"), "b\n").unwrap();
        run(&["init", "--quiet", "-b", "dev"]);
        run(&["add", "-A"]);
        run(&["commit", "--quiet", "-m", "start"]);
        run(&["checkout", "--quiet", "-b", "issue"]);
        std::fs::write(dir.join("Sources/A.swift"), lines("issue\n")).unwrap();
        run(&["commit", "--quiet", "-am", "issue"]);
        let ours = head(&dir).unwrap();
        run(&["checkout", "--quiet", "dev"]);
        std::fs::write(dir.join("Sources/A.swift"), lines("dev\n")).unwrap();
        std::fs::write(dir.join("Sources/B.swift"), "b, changed on dev\n").unwrap();
        run(&["commit", "--quiet", "-am", "dev"]);
        let theirs = head(&dir).unwrap();
        run(&["checkout", "--quiet", "issue"]);

        // The conflict stays, markers and all, with what merged cleanly.
        assert_eq!(merge_in(&dir, "dev", "merge: dev into issue").unwrap(), Err(vec!["Sources/A.swift".to_string()]));
        assert_eq!(merging(&dir).as_deref(), Some(theirs.as_str()));
        assert_eq!(head(&dir).unwrap(), ours);
        assert_eq!(with_markers(&dir, &["Sources/A.swift".to_string(), "Sources/B.swift".to_string()]), ["Sources/A.swift"]);

        // A snapshot is taken twice the same, and leaves the merge as it was.
        let left = snapshot(&dir).unwrap();
        assert_eq!(snapshot(&dir).unwrap(), left);
        assert_eq!(git(&dir, &["diff", "--name-only", "--diff-filter=U"]).unwrap(), "Sources/A.swift");
        assert_eq!(merging(&dir).as_deref(), Some(theirs.as_str()));

        // Resolving the file changes only it. Another file, new or not, shows.
        std::fs::write(dir.join("Sources/A.swift"), lines("issue\ndev\n")).unwrap();
        assert!(with_markers(&dir, &["Sources/A.swift".to_string()]).is_empty());
        assert_eq!(changed_between(&dir, &left, &snapshot(&dir).unwrap()).unwrap(), ["Sources/A.swift"]);
        std::fs::write(dir.join("Sources/C.swift"), "c\n").unwrap();
        assert_eq!(changed_between(&dir, &left, &snapshot(&dir).unwrap()).unwrap(), ["Sources/A.swift", "Sources/C.swift"]);

        // Undone, the tracked files are as they were before the merge.
        abort_merge(&dir).unwrap();
        assert_eq!(merging(&dir), None);
        assert_eq!(std::fs::read_to_string(dir.join("Sources/A.swift")).unwrap(), lines("issue\n"));
        assert_eq!(std::fs::read_to_string(dir.join("Sources/B.swift")).unwrap(), "b\n");
        abort_merge(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn conflict_markers_are_found_as_git_finds_them() {
        assert!(has_markers("a\n<<<<<<< HEAD\nb\n=======\nc\n>>>>>>> dev\n"));
        assert!(has_markers("a\n=======\n"));
        assert!(has_markers("a\r\n>>>>>>> origin/dev:Shared/A.swift\r\n"));
        assert!(has_markers("||||||| merged common ancestors\n"));
        // Longer runs, other text after the marker, and indented ones are not markers.
        assert!(!has_markers("========\n<<<<<<<<\n"));
        assert!(!has_markers("=======x\n  <<<<<<< HEAD\n"));
        assert!(!has_markers("let a = 1\n"));
    }

    #[test]
    fn ids_are_found_in_code_but_not_in_flows_plans_or_prose() {
        let dir = std::env::temp_dir().join(format!("factory-git-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["Sources/UI/Add", "Sources/UI/List", ".maestro", "plans"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(dir.join("Sources/UI/Add/AddView.swift"), "Button(\"Save\").accessibilityIdentifier(\"todo.add.save\")").unwrap();
        std::fs::write(dir.join("Sources/UI/List/ListView.swift"), "List {}.accessibilityIdentifier(\"todo.list\")").unwrap();
        std::fs::write(dir.join(".maestro/add.yaml"), "- tapOn:\n    id: \"todo.add.field\"\n").unwrap();
        std::fs::write(dir.join("plans/p.yaml"), "accessibility_ids: [\"todo.add.field\"]\n").unwrap();
        std::fs::write(dir.join("NOTES.md"), "Uses \"todo.add.field\".\n").unwrap();
        git(&dir, &["init", "--quiet"]).unwrap();
        git(&dir, &["add", "-A"]).unwrap();

        let anywhere: &[String] = &[];
        assert!(in_code(&dir, "\"todo.add.save\"", anywhere).unwrap());
        assert!(in_code(&dir, "\"todo.list\"", anywhere).unwrap());
        // Named in a flow, a plan and a note, but implemented nowhere.
        assert!(!in_code(&dir, "\"todo.add.field\"", anywhere).unwrap());
        // A longer ID does not satisfy a shorter one, and scope narrows the search.
        assert!(!in_code(&dir, "\"todo.add\"", anywhere).unwrap());
        let scope = vec!["./Sources/UI/Add/".to_string()];
        assert!(in_code(&dir, "\"todo.add.save\"", &scope).unwrap());
        assert!(!in_code(&dir, "\"todo.list\"", &scope).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn changes_are_found_without_touching_the_index() {
        let dir = std::env::temp_dir().join(format!("factory-git-now-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Sources")).unwrap();
        std::fs::write(dir.join("Sources/A.swift"), "let a = 1\n").unwrap();
        std::fs::write(dir.join("verify.sh"), "exit 0\n").unwrap();
        std::fs::write(dir.join(".gitignore"), "build/\n").unwrap();
        git(&dir, &["init", "--quiet"]).unwrap();
        git(&dir, &["add", "-A"]).unwrap();
        git(&dir, &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "--quiet", "-m", "start"]).unwrap();
        let base = head(&dir).unwrap();
        assert!(changed_now(&dir, &base).unwrap().is_empty());
        // A changed file, a new one, a renamed one, and output that is ignored.
        std::fs::write(dir.join("Sources/A.swift"), "let a = 2\n").unwrap();
        std::fs::write(dir.join("Sources/B.swift"), "let b = 1\n").unwrap();
        git(&dir, &["mv", "verify.sh", "Sources/verify.sh"]).unwrap();
        std::fs::create_dir_all(dir.join("build")).unwrap();
        std::fs::write(dir.join("build/log"), "x").unwrap();
        assert_eq!(changed_now(&dir, &base).unwrap(), ["Sources/A.swift", "Sources/B.swift", "Sources/verify.sh", "verify.sh"]);
        // Only the rename was staged, by the agent's own `git mv`. Nothing else was.
        assert_eq!(git(&dir, &["diff", "--cached", "--name-only", "--no-renames"]).unwrap(), "Sources/verify.sh\nverify.sh");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
