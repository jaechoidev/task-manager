//! A read-only view of the runs in a folder of an Obsidian vault, kept in
//! step with the state database.

pub mod render;

use super::config::Config;
use super::state::Store;
use super::workflow::{self, Export};
use super::{api, git, handoff, lock, proc, repo_name, util};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The file that says a folder is factory's to write in.
pub const MARKER: &str = ".factory-vault";

/// How a temporary file's name starts. Every sync first removes the ones a
/// killed sync left.
const TEMPORARY: &str = ".factory-tmp-";

/// What a sync did, or would do on a dry run.
#[derive(Debug, Default)]
pub struct Report {
    /// Files written, other than newly archived notes.
    pub written: usize,
    /// Notes newly written under an `archive/issues/` folder.
    pub archived: usize,
    pub removed: usize,
    pub unchanged: usize,
    /// Files the sync wouldn't touch: not factory's, or not a note.
    pub left: Vec<PathBuf>,
    /// On a dry run, `write <path>` and `remove <path>`, in order.
    pub planned: Vec<String>,
}

impl Report {
    /// The one line a sync prints.
    pub fn line(&self) -> String {
        let mut line = format!("vault: {} written, {} archived, {} removed, {} unchanged", self.written, self.archived, self.removed, self.unchanged);
        if !self.left.is_empty() {
            let left: Vec<String> = self.left.iter().map(|path| path.display().to_string()).collect();
            line.push_str(&format!(", left alone: {}", left.join(", ")));
        }
        line
    }
}

/// Whether a file's text says factory wrote it.
fn is_generated(bytes: &[u8]) -> bool {
    bytes.starts_with(format!("---\n{}\n", render::GENERATED).as_bytes())
}

/// Every file and folder under `dir`, without following links. A link is an
/// error: factory writes only inside the folder it owns.
fn walk(dir: &Path, files: &mut Vec<PathBuf>, dirs: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry.with_context(|| format!("reading {}", dir.display()))?.path();
        let meta = std::fs::symlink_metadata(&path).with_context(|| format!("reading {}", path.display()))?;
        if meta.file_type().is_symlink() {
            bail!("{} is a symlink, and the vault folder holds none", path.display());
        } else if meta.is_dir() {
            dirs.push(path.clone());
            walk(&path, files, dirs)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

/// The first part of a path inside the folder: the project's folder.
fn project_of(path: &Path) -> Option<&str> {
    match path.components().next() {
        Some(Component::Normal(part)) => part.to_str(),
        _ => None,
    }
}

fn is_handoff(path: &Path) -> bool {
    path.components().nth(1).is_some_and(|part| part.as_os_str() == "handoffs")
}

fn is_archived(path: &Path) -> bool {
    path.parent().is_some_and(|parent| parent.ends_with("archive/issues"))
}

/// Makes `folder` hold `tree`: writes what differs, by a temporary file and a
/// rename, and, when `remove` is set, removes the files factory wrote that
/// the tree no longer holds. Project folders named in `keep` are left exactly
/// as they are. A file factory didn't write is never replaced or removed. On
/// a dry run no file changes, and the report lists what would.
pub fn apply(folder: &Path, tree: &BTreeMap<PathBuf, String>, keep: &[String], remove: bool, dry_run: bool) -> Result<Report> {
    let mut report = Report::default();
    let kept = |path: &Path| project_of(path).is_some_and(|name| keep.iter().any(|k| k == name));

    // 1. The folder is factory's, or becomes it.
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    match std::fs::symlink_metadata(folder) {
        Ok(meta) if meta.file_type().is_symlink() => bail!("the vault folder {} is a symlink", folder.display()),
        Ok(_) => {
            walk(folder, &mut files, &mut dirs)?;
            if !folder.join(MARKER).exists() {
                // Finder's .DS_Store and other hidden files don't make it someone's.
                let hidden = |path: &PathBuf| {
                    path.strip_prefix(folder).unwrap_or(path).components().any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
                };
                if files.iter().chain(&dirs).any(|path| !hidden(path)) {
                    bail!("{} has files and no {MARKER} marker, so it isn't factory's", folder.display());
                }
                if !dry_run {
                    std::fs::write(folder.join(MARKER), "").with_context(|| format!("writing {}", folder.join(MARKER).display()))?;
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !dry_run {
                std::fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
                std::fs::write(folder.join(MARKER), "").with_context(|| format!("writing {}", folder.join(MARKER).display()))?;
            }
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", folder.display())),
    }

    // 2. What a killed sync left.
    let temporary = |path: &Path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(TEMPORARY));
    if !dry_run {
        for file in files.iter().filter(|file| temporary(file)) {
            std::fs::remove_file(file).with_context(|| format!("removing {}", file.display()))?;
        }
    }

    // 3. Write what differs.
    for (relative, text) in tree {
        if kept(relative) {
            continue;
        }
        let target = folder.join(relative);
        let existing = match std::fs::read(&target) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("reading {}", target.display())),
        };
        match &existing {
            Some(bytes) if bytes == text.as_bytes() => {
                report.unchanged += 1;
                continue;
            }
            Some(bytes) if !is_generated(bytes) => {
                report.left.push(relative.clone());
                continue;
            }
            _ => {}
        }
        if existing.is_none() && is_archived(relative) {
            report.archived += 1;
        } else {
            report.written += 1;
        }
        if dry_run {
            report.planned.push(format!("write {}", relative.display()));
            continue;
        }
        let dir = target.parent().unwrap_or(folder);
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let name = target.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let temp = dir.join(format!("{TEMPORARY}{}-{name}", std::process::id()));
        std::fs::write(&temp, text).with_context(|| format!("writing {}", temp.display()))?;
        if let Err(e) = std::fs::rename(&temp, &target) {
            let _ = std::fs::remove_file(&temp);
            return Err(e).with_context(|| format!("writing {}", target.display()));
        }
    }

    // 4. Remove what factory wrote and nothing renders any more.
    if remove {
        for file in &files {
            let Ok(relative) = file.strip_prefix(folder) else { continue };
            let hidden = relative.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with('.'));
            if tree.contains_key(relative) || hidden || is_handoff(relative) || kept(relative) {
                continue;
            }
            let ours = relative.extension().is_some_and(|ext| ext == "md") && std::fs::read(file).is_ok_and(|bytes| is_generated(&bytes));
            if !ours {
                report.left.push(relative.to_path_buf());
                continue;
            }
            report.removed += 1;
            if dry_run {
                report.planned.push(format!("remove {}", relative.display()));
            } else {
                std::fs::remove_file(file).with_context(|| format!("removing {}", file.display()))?;
            }
        }
        if !dry_run {
            // Deepest first, so a folder that held only empty folders goes too.
            dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
            for dir in &dirs {
                let Ok(relative) = dir.strip_prefix(folder) else { continue };
                if kept(relative) {
                    continue;
                }
                if std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none()) {
                    std::fs::remove_dir(dir).with_context(|| format!("removing {}", dir.display()))?;
                }
            }
        }
    }
    Ok(report)
}

/// The registered projects whose `factory.yaml` turns the export on.
#[derive(Debug, Default)]
pub struct Exporting {
    /// `owner/name` of each exporting project.
    pub repos: Vec<String>,
    /// Folders of projects that couldn't be read this time: left as they are.
    pub keep: Vec<String>,
    /// A project couldn't even be named, so no folder may be removed from.
    pub blind: bool,
    /// One line per project skipped, for a sync to print.
    pub notes: Vec<String>,
}

/// Reads each registered project's `factory.yaml` on `origin/HEAD` of its
/// checkout, without fetching, as a run reads it from the base branch.
pub fn exporting(_home: &Path, config: &Config) -> Exporting {
    let mut found = Exporting::default();
    for entry in &config.projects {
        let dir = entry.path();
        match exports(&dir) {
            Ok(None) => {}
            Ok(Some(repo)) => {
                if !found.repos.contains(&repo) {
                    found.repos.push(repo);
                }
            }
            Err(e) => {
                found.notes.push(format!("vault: skipping {}: {e:#}", dir.display()));
                match api::repo_of(&dir) {
                    Ok(repo) => found.keep.push(render::folder_of(&repo)),
                    Err(_) => found.blind = true,
                }
            }
        }
    }
    found
}

/// The project's `owner/name` when its `factory.yaml` on `origin/HEAD` has
/// `export: obsidian`. A checkout without the file doesn't export.
fn exports(dir: &Path) -> Result<Option<String>> {
    if git::git(dir, &["ls-tree", "--name-only", "origin/HEAD", "--", "factory.yaml"])?.trim().is_empty() {
        return Ok(None);
    }
    let text = git::git(dir, &["show", "origin/HEAD:factory.yaml"])?;
    match workflow::export_of(&text)? {
        None => Ok(None),
        Some(Export::Obsidian) => Ok(Some(repo_name(dir)?)),
    }
}

/// Says once per process that exporting projects have nowhere to go.
static SAID_NO_VAULT: AtomicBool = AtomicBool::new(false);

/// Keeps the vault folder in step with the state database for every
/// exporting project. With none, a folder factory made still loses the notes
/// nothing renders any more. `Ok(None)` when nothing was synced: this machine
/// has no vault, or no project exports and the folder isn't factory's.
pub fn sync(home: &Path, config: &Config, exporting: &Exporting, dry_run: bool) -> Result<Option<Report>> {
    let Some(dir) = config.vault_dir() else {
        if !exporting.repos.is_empty() && !SAID_NO_VAULT.swap(true, Ordering::Relaxed) {
            let (names, verb) = if exporting.repos.len() == 1 { (exporting.repos[0].clone(), "has") } else { (exporting.repos.join(", "), "have") };
            println!("vault: {names} {verb} export: obsidian, but this machine has no vault set in ~/.factory/config.yaml, so nothing is exported");
        }
        return Ok(None);
    };
    if exporting.repos.is_empty() && !dir.join(MARKER).exists() {
        return Ok(None);
    }
    let _held = lock::acquire(home, "vault", &|| println!("vault: waiting for another sync to end"))?;
    let store = Store::open(home)?;
    let today: String = util::now().chars().take(10).collect();
    let rows = store.issues()?;
    let mut projects = Vec::new();
    for repo in &exporting.repos {
        let mut issues = Vec::new();
        let mut entries = Vec::new();
        for row in rows.iter().filter(|row| &row.repo == repo) {
            let steps = store.steps(&row.repo, row.number, &row.run_id)?;
            issues.push(render::Issue { row: row.clone(), steps, summary: handoff::summary_of(home, row) });
            if row.updated_at.starts_with(&today) {
                entries.push(handoff::entry(home, &store, row)?);
            }
        }
        // The same text `factory handoff` writes for the day.
        entries.sort_by_key(|entry| entry.row.number);
        let handoff = (!entries.is_empty()).then(|| handoff::render(repo, &today, &entries));
        projects.push(render::Project { repo: repo.clone(), issues, handoff });
    }
    let tree = render::tree(&projects, &today);
    apply(&dir, &tree, &exporting.keep, !exporting.blind, dry_run).map(Some)
}

/// Runs `factory vault sync` as a child, with its output passed on, and
/// gives up on it after `FACTORY_VAULT_TIMEOUT_SECONDS` (60 by default).
/// The Studio's `~/Documents` can block a call on a macOS privacy prompt, and
/// a child can be killed where a blocked thread can't. Returns why the sync
/// didn't finish, or None when it did.
pub fn sync_in_child() -> Option<String> {
    let seconds = std::env::var("FACTORY_VAULT_TIMEOUT_SECONDS").ok().and_then(|value| value.parse::<u64>().ok()).unwrap_or(60);
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return Some(format!("can't find the factory program: {e}")),
    };
    let scratch = std::env::temp_dir();
    let stdout = scratch.join(format!("factory-vault-sync-{}.out", std::process::id()));
    let stderr = scratch.join(format!("factory-vault-sync-{}.err", std::process::id()));
    let spec = proc::Spec {
        program: &exe.to_string_lossy(),
        args: vec!["vault".into(), "sync".into()],
        cwd: &scratch,
        stdin: None,
        stdout: &stdout,
        stderr: &stderr,
        timeout: Duration::from_secs(seconds),
        env: Vec::new(),
        unset: Vec::new(),
    };
    let outcome = proc::run(&spec);
    let out = std::fs::read_to_string(&stdout).unwrap_or_default();
    let err = std::fs::read_to_string(&stderr).unwrap_or_default();
    let _ = std::fs::remove_file(&stdout);
    let _ = std::fs::remove_file(&stderr);
    print!("{out}");
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(e) => return Some(format!("{e:#}")),
    };
    if outcome.timed_out {
        eprint!("{err}");
        return Some(format!("it took longer than {seconds} s"));
    }
    if outcome.ok() {
        eprint!("{err}");
        return None;
    }
    // The child's last line is its error: it becomes the reason.
    let mut lines: Vec<&str> = err.lines().filter(|line| !line.trim().is_empty()).collect();
    let reason = match lines.pop() {
        Some(last) => last.trim().strip_prefix("error: ").unwrap_or(last.trim()).to_string(),
        None => format!("factory vault sync exited with {:?}", outcome.exit_code),
    };
    for line in lines {
        eprintln!("{line}");
    }
    Some(reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    /// A fresh, empty temporary folder.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("factory-vault-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn generated(body: &str) -> String {
        format!("---\ngenerated: factory\n---\n\n{body}\n")
    }

    /// A tree of one generated file.
    fn one(path: &str) -> BTreeMap<PathBuf, String> {
        BTreeMap::from([(PathBuf::from(path), generated(path))])
    }

    /// Three generated files, one of them archived.
    fn sample() -> BTreeMap<PathBuf, String> {
        ["INDEX.md", "r/_overview.md", "r/archive/issues/7-a.md"].iter().map(|path| (PathBuf::from(path), generated(path))).collect()
    }

    fn mtimes(folder: &Path) -> BTreeMap<PathBuf, SystemTime> {
        fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, SystemTime>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    walk(&path, out);
                } else {
                    out.insert(path, meta.modified().unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(folder, &mut out);
        out
    }

    #[test]
    fn a_second_apply_writes_nothing_and_keeps_modification_times() {
        let (folder, tree) = (scratch("same"), sample());
        apply(&folder, &tree, &[], true, false).unwrap();
        let before = mtimes(&folder);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let report = apply(&folder, &tree, &[], true, false).unwrap();
        assert_eq!((report.written, report.archived, report.removed, report.unchanged), (0, 0, 0, tree.len()));
        assert_eq!(mtimes(&folder), before);
    }

    #[test]
    fn a_moved_note_is_written_at_its_new_path_and_gone_from_the_old() {
        let folder = scratch("move");
        apply(&folder, &one("r/issues/7-a.md"), &[], true, false).unwrap();
        let report = apply(&folder, &one("r/archive/issues/7-a.md"), &[], true, false).unwrap();
        assert_eq!((report.archived, report.removed), (1, 1));
        assert!(!folder.join("r/issues").exists() && folder.join("r/archive/issues/7-a.md").exists());
    }

    #[test]
    fn only_files_factory_wrote_are_removed_or_replaced() {
        let folder = scratch("foreign");
        apply(&folder, &one("r/issues/7-a.md"), &[], true, false).unwrap();
        std::fs::write(folder.join("r/mine.md"), "# my note\n").unwrap();
        std::fs::write(folder.join("r/picture.png"), "png").unwrap();
        std::fs::write(folder.join("r/_overview.md"), "# I wrote this by hand\n").unwrap();
        std::fs::create_dir_all(folder.join("r/handoffs")).unwrap();
        std::fs::write(folder.join("r/handoffs/2026-12-01.md"), "---\ngenerated: factory\n---\n\nold\n").unwrap();
        let mut tree = one("r/issues/7-a.md");
        tree.insert(PathBuf::from("r/_overview.md"), "---\ngenerated: factory\n---\n\nnew\n".into());
        let report = apply(&folder, &tree, &[], true, false).unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("r/_overview.md")).unwrap(), "# I wrote this by hand\n");
        assert!(folder.join("r/mine.md").exists() && folder.join("r/picture.png").exists() && folder.join("r/handoffs/2026-12-01.md").exists());
        assert_eq!(report.left.len(), 3, "{:?}", report.left);
    }

    #[test]
    fn a_folder_that_isnt_factorys_is_refused_untouched() {
        let folder = scratch("notours");
        std::fs::write(folder.join("note.md"), "mine").unwrap();
        let error = apply(&folder, &sample(), &[], true, false).unwrap_err().to_string();
        assert!(error.contains("no .factory-vault marker"), "{error}");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        let linked = scratch("linked");
        std::os::unix::fs::symlink(&folder, linked.join("v")).unwrap();
        assert!(apply(&linked.join("v"), &sample(), &[], true, false).unwrap_err().to_string().contains("symlink"));
    }

    #[test]
    fn a_dry_run_changes_no_file() {
        let folder = scratch("dry");
        apply(&folder, &one("r/issues/7-a.md"), &[], true, false).unwrap();
        let before = mtimes(&folder);
        let report = apply(&folder, &one("r/issues/8-b.md"), &[], true, true).unwrap();
        assert_eq!(report.planned, vec!["write r/issues/8-b.md", "remove r/issues/7-a.md"]);
        assert_eq!(mtimes(&folder), before);
    }

    #[test]
    fn a_kept_project_and_a_left_temporary_file() {
        let folder = scratch("keep");
        apply(&folder, &one("r/issues/7-a.md"), &[], true, false).unwrap();
        std::fs::write(folder.join("r/issues/.factory-tmp-1-7-a.md"), "half").unwrap();
        // r couldn't be read this time: nothing of it is written or removed.
        apply(&folder, &BTreeMap::new(), &["r".to_string()], true, false).unwrap();
        assert!(folder.join("r/issues/7-a.md").exists());
        assert!(!folder.join("r/issues/.factory-tmp-1-7-a.md").exists());
    }

    #[test]
    fn a_folder_that_holds_only_finders_file_is_taken() {
        let folder = scratch("finder");
        std::fs::write(folder.join(".DS_Store"), "finder").unwrap();
        apply(&folder, &one("r/issues/7-a.md"), &[], true, false).unwrap();
        assert!(folder.join(MARKER).exists() && folder.join("r/issues/7-a.md").exists() && folder.join(".DS_Store").exists());
    }
}
