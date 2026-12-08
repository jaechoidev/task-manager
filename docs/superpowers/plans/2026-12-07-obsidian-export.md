# Obsidian Export Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Factory keeps a read-only, synced view of each exporting project's issues, overview, archive and handoffs in a folder of Jae's Obsidian vault.

**Architecture:** A pure renderer turns the state database and run files into a tree (relative path to text). An applier reconciles a folder with that tree: it writes only what differs, atomically, and removes only files it wrote. The sync runs wherever the handoff is written, after `factory status --refresh`, and by hand as `factory vault sync`.

**Tech Stack:** Rust (the `factory` crate), serde, SQLite through `state::Store`, the existing stub-based runner tests in `tests/fix_loop.rs`.

**Spec:** `docs/superpowers/specs/2026-12-07-obsidian-export-design.md`

## Global Constraints

- The switch is `export: obsidian` on the `summary:` block of `factory.yaml`, and only there. `export` on a workflow step or on `judgment:` stays an unknown field.
- The machine setting is `vault:` in `~/.factory/config.yaml`, `~` expanded, never written when absent (`skip_serializing_if = "Option::is_none"`).
- The folder's marker file is `.factory-vault`. The lock is `lock::acquire(&home, "vault", ...)`, which is `~/.factory/locks/vault.lock`.
- Every rendered file starts with `---\ngenerated: factory\n`, ends its frontmatter with `---\n\n`, and then has the line `> Written by factory. Edits here are replaced at the next sync.`
- Layout under the folder: `INDEX.md`, `<name>/_overview.md`, `<name>/issues/<n>-<key>.md`, `<name>/archive/issues/<n>-<key>.md`, `<name>/archive/_index.md`, `<name>/handoffs/<YYYY-MM-DD>.md`, where `<name>` is the part of `owner/name` after the `/`.
- No `#` in any file name. Dates are UTC. A rendered file holds no time of its own: same state, same bytes.
- Links between rendered files are relative Markdown links (`[text](../_overview.md)`), never wikilinks: Obsidian resolves a wikilink's folder path from the vault's root, which factory doesn't know.
- Nothing secret in a note: no prompt, agent reply, environment or log text beyond the failure's first line and the judgment line.
- A sync that can't run prints one line starting `warning: could not sync the vault:` and the run goes on. No issue's state changes because of the vault.
- No em-dashes and no semicolon-joined sentences in comments, docs, notes or log lines. Commit subjects are Conventional Commits, at most 72 characters, with no `Co-Authored-By` trailer.

## Review Focus

1. A file of Jae's at a path the sync renders (a hand-made `_overview.md` without `generated: factory`) must never be overwritten: it is left and logged. Test in Task 3.
2. A vault folder that can't be written (iCloud trouble, a read-only folder), or whose access hangs on a macOS privacy prompt, must fail no issue and hold no run: one warning line, the queue ends as it would have. Tests in Task 4.
3. An issue key or plan with characters unsafe in a path (`/`, `#`, `..`, spaces) must still give a file inside its project's folder. Test in Task 2.
4. Text in frontmatter (a key, plan or status containing `:` or `"`) must not break the YAML. Every string value is double-quoted with `\` and `"` escaped. Test in Task 2.
5. A sync killed between writing a temporary file and renaming it must not leave clutter forever: temporary files are named `.factory-tmp-*` and every sync first removes the ones under the folder. Test in Task 3.

---

### Task 1: The switch and the setting

**Files:**
- Modify: `src/engine/workflow.rs` (`FactoryFile.summary`, `Workflow`, `parse`, tests)
- Modify: `src/engine/mod.rs:2326` (the `Workflow { .. }` destructure gains `export: _`)
- Modify: `src/engine/config.rs` (`Config`, tests)

**Interfaces:**
- Produces: `pub enum Export { Obsidian }` in `workflow.rs` (derive `Debug, Clone, Copy, PartialEq, Eq, Deserialize`, `#[serde(rename_all = "lowercase")]`).
- Produces: `pub export: Option<Export>` on `Workflow`.
- Produces: `pub fn export_of(text: &str) -> Result<Option<Export>>` in `workflow.rs`: reads only the `summary:` block's `export` from a `factory.yaml` text, ignoring every other field, so it needs no module files. An unknown value is an error.
- Produces: `pub vault: Option<String>` on `Config`, and `pub fn vault_dir(&self) -> Option<PathBuf>` returning it with `~` expanded (`providers::expand`, as `ProjectEntry::path` does).

- [ ] **Step 1: Write the failing tests**

In `workflow.rs` tests:

```rust
#[test]
fn the_summary_block_turns_on_the_obsidian_export() {
    let with = format!("{GOOD}summary: {{ module: agent/summary, vendor: claude, export: obsidian }}\n");
    assert_eq!(parse(&with, &builtin).unwrap().export, Some(Export::Obsidian));
    assert_eq!(parse(GOOD, &builtin).unwrap().export, None);
    assert_eq!(export_of(&with).unwrap(), Some(Export::Obsidian));
    assert_eq!(export_of(GOOD).unwrap(), None);
    // One value, and only on the summary block.
    assert!(errors(&with.replace("export: obsidian", "export: notion")).contains("obsidian"), "{}", errors(&with.replace("export: obsidian", "export: notion")));
    assert!(export_of(&with.replace("export: obsidian", "export: notion")).is_err());
    let on_a_step = GOOD.replace("module: check/verify }", "module: check/verify, export: obsidian }");
    assert!(errors(&on_a_step).contains("unknown field `export`"), "{}", errors(&on_a_step));
}
```

In `config.rs` tests:

```rust
#[test]
fn the_vault_is_read_expanded_and_not_written_when_absent() {
    let home = std::env::temp_dir().join(format!("factory-config-vault-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    Config::default().save(&home).unwrap();
    assert!(!std::fs::read_to_string(home.join("config.yaml")).unwrap().contains("vault"));
    let config = Config { vault: Some("~/Notes/Factory".into()), ..Config::default() };
    config.save(&home).unwrap();
    let loaded = Config::load(&home).unwrap();
    assert_eq!(loaded.vault.as_deref(), Some("~/Notes/Factory"));
    assert_eq!(loaded.vault_dir(), Some(std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("Notes/Factory")));
    let _ = std::fs::remove_dir_all(&home);
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --bin factory -- the_summary_block_turns_on the_vault_is_read`
Expected: compile errors naming `Export`, `export_of`, `export` and `vault`.

- [ ] **Step 3: Implement**

`FactoryFile.summary` becomes `Option<SummarySpec>`, a new `#[serde(deny_unknown_fields)]` struct with `module`, `vendor`, `model` and `export: Option<Export>`. Pass `side_step` a `StepSpec` built from its first three fields. `judgment:` keeps `StepSpec`. Add `export` to `Workflow` and to the `Workflow { .. }` in `parse` and the destructure at `mod.rs:2326`. Add the `vault` field to `Config` beside `handoffs`, with a doc comment saying it is factory's own folder inside the vault.

- [ ] **Step 4: Run them to see them pass, then the crate's unit tests**

Run: `cargo test --bin factory`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/engine/workflow.rs src/engine/mod.rs src/engine/config.rs
git commit -m "feat(engine): add the export switch and the vault setting"
```

---

### Task 2: Rendering the tree

**Files:**
- Create: `src/engine/vault/render.rs` (pure: no file system, no clock, no network)
- Create: `src/engine/vault.rs` with `pub mod render;` only, for now
- Modify: `src/engine/mod.rs` (`pub mod vault;`)
- Modify: `src/engine/state.rs` (`IssueRow.plan`, `Ran.finished_at`, the two `SELECT`s)
- Modify: `src/engine/handoff.rs` (tests' `IssueRow` literal gains `plan`), `src/engine/queue.rs` (same, in its tests)

**Interfaces:**
- Consumes: `state::IssueRow`, `state::Ran`, `engine::Summary`.
- Produces in `state.rs`: `pub plan: String` on `IssueRow` and `pub finished_at: String` on `Ran`, read by `Store::issues` and `Store::steps`.
- Produces in `render.rs`:
  - `pub const GENERATED: &str = "generated: factory";`
  - `pub struct Issue { pub row: IssueRow, pub steps: Vec<Ran>, pub summary: Option<Summary> }`
  - `pub struct Project { pub repo: String, pub issues: Vec<Issue>, pub handoff: Option<String> }`. `handoff` is today's text from `handoff::render`, `None` when nothing of the project changed today.
  - `pub fn tree(projects: &[Project], today: &str) -> BTreeMap<PathBuf, String>`. Keys are relative to the vault folder. `INDEX.md` is always present when `projects` isn't empty.
  - `pub fn is_closed(row: &IssueRow) -> bool`: stage `merged` or status `dropped`.
  - `pub fn folder_of(repo: &str) -> String`: the part after `/`, made safe.
  - `pub fn note_path(repo: &str, row: &IssueRow) -> PathBuf`: `<name>/issues/<n>-<key>.md` or `<name>/archive/issues/<n>-<key>.md`.

Safe names: keep ASCII letters, digits, `-` and `_`, and replace anything else with `-`, so no name can hold `.`, `/` or `#` and none can climb out of its folder. Frontmatter strings are double-quoted with `\` and `"` escaped. Numbers (`issue`) are bare.

An issue note's body, in order: `# #<n> <title>`, a line of links (`[Overview](../_overview.md)`, from an archived note `../../_overview.md`, then `[Issue](https://github.com/<repo>/issues/<n>)`, then `[Pull request](<pr_url>)` when there is one), `## Needs a person` when status is `failed` or `stopped` (the failure's first line, and the text after `\n\nJudgment: ` as `Judgment: ...`, as `handoff::render` splits it), `## Summary` when there is one (`what_changed`, `how_it_went`, then `for_a_human` as bullets), `## Steps` as a table (`| Step | Who | Model | Result | Seconds | Round |`, `|` in any cell replaced by `/`, round shown from 1), `## Handoffs` linking each distinct UTC date of the steps' `finished_at` (first 10 characters), oldest first, to `../handoffs/<date>.md` (or `../../handoffs/<date>.md`).

`_overview.md`: frontmatter `generated` and `repo`, the note line, `# <repo>`, then `## Needs a person` (failed, stopped), `## Waiting` (waiting), `## Running` (every other open issue, with its stage), `## Recently closed` (the 10 closed issues with the latest `updated_at`, ties by number), and a link `[The archive](archive/_index.md)`. Each issue is a link to its note. An empty section says `Nothing.`

`archive/_index.md`: every closed issue, latest `updated_at` first, ties by number, each linked as `issues/<n>-<key>.md`.

`handoffs/<today>.md`, when `handoff` is `Some`: frontmatter `generated`, `repo`, `date`, the note line, the handoff text unchanged, then `## Notes` with one link per issue whose `updated_at` starts with `today`, to `../issues/...` or `../archive/issues/...`.

`INDEX.md`: frontmatter `generated`, the note line, `# Factory`, then one line per project, sorted by repo: `- [<repo>](<name>/_overview.md): <open> open, <needs> need a person, <closed> closed`.

- [ ] **Step 1: Write the failing tests** in `render.rs`, with a small `row(number, key, stage, status, updated_at)` helper and a fixed `today` of `"2026-12-07"`:

```rust
#[test]
fn the_same_state_renders_the_same_bytes() {
    let projects = vec![project("o/r", vec![issue(7, "a", "review", "running", "2026-12-07T10:00:00Z")], None)];
    assert_eq!(tree(&projects, "2026-12-07"), tree(&projects, "2026-12-07"));
}

#[test]
fn a_changed_row_changes_only_its_note_its_overview_and_the_index() {
    let before = tree(&[project("o/r", vec![issue(7, "a", "review", "running", "2026-12-06T10:00:00Z"), issue(8, "b", "review", "running", "2026-12-06T10:00:00Z")], None)], "2026-12-07");
    let after = tree(&[project("o/r", vec![issue(7, "a", "review", "failed", "2026-12-06T11:00:00Z"), issue(8, "b", "review", "running", "2026-12-06T10:00:00Z")], None)], "2026-12-07");
    let changed: Vec<&PathBuf> = after.keys().filter(|k| before.get(*k) != after.get(*k)).collect();
    assert_eq!(changed, vec![Path::new("INDEX.md"), Path::new("r/_overview.md"), Path::new("r/issues/7-a.md")]);
}

#[test]
fn a_closed_issue_lives_in_the_archive_and_a_retried_one_comes_back() {
    let merged = tree(&[project("o/r", vec![issue(7, "a", "merged", "passed", "2026-12-07T10:00:00Z")], None)], "2026-12-07");
    assert!(merged.contains_key(Path::new("r/archive/issues/7-a.md")) && !merged.contains_key(Path::new("r/issues/7-a.md")));
    assert!(merged[Path::new("r/archive/_index.md")].contains("[#7 "));
    assert!(merged[Path::new("r/archive/issues/7-a.md")].contains("](../../_overview.md)"));
    let retried = tree(&[project("o/r", vec![issue(7, "a", "develop", "running", "2026-12-07T11:00:00Z")], None)], "2026-12-07");
    assert!(retried.contains_key(Path::new("r/issues/7-a.md")) && !retried.contains_key(Path::new("r/archive/issues/7-a.md")));
}

#[test]
fn every_file_is_marked_and_quoted() {
    let mut odd = issue(7, "a: \"b\"", "review", "running", "2026-12-07T10:00:00Z");
    odd.row.plan = "0.2: \"x\"".into();
    let files = tree(&[project("o/r", vec![odd], Some("# Handoff: o/r, 2026-12-07\n".into()))], "2026-12-07");
    for (path, text) in &files {
        assert!(text.starts_with("---\ngenerated: factory\n"), "{}", path.display());
        assert!(text.contains("---\n\n> Written by factory. Edits here are replaced at the next sync.\n"), "{}", path.display());
        assert!(!path.to_string_lossy().contains('#'), "{}", path.display());
    }
    let note = files.iter().find(|(p, _)| p.starts_with("r/issues")).unwrap().1;
    assert!(note.contains("key: \"a: \\\"b\\\"\"\n") && note.contains("plan: \"0.2: \\\"x\\\"\"\n"), "{note}");
}

#[test]
fn an_unsafe_key_stays_inside_its_project() {
    let files = tree(&[project("o/r", vec![issue(7, "../../x #y", "review", "running", "2026-12-07T10:00:00Z")], None)], "2026-12-07");
    let note = files.keys().find(|p| p.starts_with("r/issues")).unwrap();
    assert_eq!(note, &PathBuf::from(format!("r/issues/7-{}x--y.md", "-".repeat(6))));
}

#[test]
fn todays_handoff_links_the_issues_it_mentions() {
    let files = tree(&[project("o/r", vec![issue(7, "a", "merged", "passed", "2026-12-07T10:00:00Z"), issue(8, "b", "review", "running", "2026-12-06T10:00:00Z")], Some("# Handoff: o/r, 2026-12-07\n".into()))], "2026-12-07");
    let handoff = &files[Path::new("r/handoffs/2026-12-07.md")];
    assert!(handoff.contains("# Handoff: o/r, 2026-12-07\n") && handoff.contains("](../archive/issues/7-a.md)"), "{handoff}");
    assert!(!handoff.contains("8-b.md"), "{handoff}");
}

#[test]
fn an_issue_note_carries_what_needs_a_person_its_steps_and_its_days() {
    let mut stuck = issue(7, "a", "verify", "failed", "2026-12-07T10:00:00Z");
    stuck.row.failure = Some("verify failed: 2 flows\nmore log\n\nJudgment: split it into two".into());
    stuck.steps = vec![ran("develop", "2026-12-06T23:59:00Z"), ran("verify", "2026-12-07T00:10:00Z")];
    let files = tree(&[project("o/r", vec![stuck], None)], "2026-12-07");
    let note = &files[Path::new("r/issues/7-a.md")];
    assert!(note.contains("## Needs a person\n") && note.contains("verify failed: 2 flows") && !note.contains("more log"), "{note}");
    assert!(note.contains("Judgment: split it into two"), "{note}");
    assert!(note.contains("| develop |") && note.contains("](../handoffs/2026-12-06.md)") && note.contains("](../handoffs/2026-12-07.md)"), "{note}");
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --bin factory vault::render`
Expected: compile errors for the missing module, types and fields.

- [ ] **Step 3: Implement** the `state.rs` fields and selects, the test literals in `handoff.rs` and `queue.rs`, `vault.rs` with `pub mod render;`, and `render.rs` to the shapes above.

- [ ] **Step 4: Run them to see them pass, then the crate's unit tests**

Run: `cargo test --bin factory`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/engine/vault.rs src/engine/vault/render.rs src/engine/mod.rs src/engine/state.rs src/engine/handoff.rs src/engine/queue.rs
git commit -m "feat(engine): render the vault's notes from the state database"
```

---

### Task 3: Applying a tree to a folder

**Files:**
- Modify: `src/engine/vault.rs`

**Interfaces:**
- Consumes: `render::GENERATED`.
- Produces:
  - `pub struct Report { pub written: usize, pub archived: usize, pub removed: usize, pub unchanged: usize, pub left: Vec<PathBuf>, pub planned: Vec<String> }`. `archived` counts files newly created under any `archive/issues/`, `written` every other write. `left` is files the sync wouldn't touch (named once each in the line). `planned` is filled only on a dry run: `write <path>` and `remove <path>` lines.
  - `pub fn apply(folder: &Path, tree: &BTreeMap<PathBuf, String>, keep: &[String], remove: bool, dry_run: bool) -> Result<Report>`. `keep` is project folder names to leave exactly as they are. `remove` false skips the remove step.
  - `impl Report { pub fn line(&self) -> String }`: `vault: <w> written, <a> archived, <r> removed, <u> unchanged` plus `, left alone: <paths>` when any.

Order inside `apply`:
1. The folder itself a symlink: error `the vault folder <path> is a symlink`. Absent: create it and the marker (not on a dry run). Present, not empty, without `.factory-vault`: error `<path> has files and no .factory-vault marker, so it isn't factory's`. Any symlink inside: error naming it.
2. Remove every `.factory-tmp-*` file under the folder (not on a dry run).
3. For each tree entry not under a `keep` folder: equal bytes on disk, count `unchanged` and don't touch it. Missing or different: if the file exists and doesn't start with `---\ngenerated: factory\n`, push it to `left` and don't touch it. Otherwise write `.factory-tmp-<pid>-<file name>` in the same folder (creating parents) and rename it over the target.
4. When `remove`: every file under the folder not in the tree, not the marker, not under `<name>/handoffs/`, not under a `keep` folder: a `.md` starting with `---\ngenerated: factory\n` is deleted. Anything else goes to `left`. Then empty folders, deepest first, are removed (never the folder itself).

- [ ] **Step 1: Write the failing tests** in `vault.rs`, each in its own temp folder:

```rust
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
```

with helpers `scratch(name) -> PathBuf` (a fresh empty temp folder), `one(path) -> BTreeMap` (one generated file), `sample()` (three generated files, one under `r/archive/issues/`) and `mtimes(folder) -> BTreeMap<PathBuf, SystemTime>`.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --bin factory vault::tests`
Expected: compile errors for `apply` and `Report`.

- [ ] **Step 3: Implement `apply` and `Report::line`** to the order above.

- [ ] **Step 4: Run them to see them pass**

Run: `cargo test --bin factory vault::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/engine/vault.rs
git commit -m "feat(engine): keep a vault folder in step with a rendered tree"
```

---

### Task 4: Syncing from the engine, the command, and the docs

**Files:**
- Modify: `src/engine/vault.rs` (`exporting`, `sync`)
- Modify: `src/engine/handoff.rs` (`HandoffOptions.skip`, a shared `entry` helper)
- Modify: `src/engine/queue.rs` (`write_handoff`)
- Modify: `src/main.rs` (`Top::Vault`, `Top::Status`, `Top::Handoff` passes `skip: Vec::new()`)
- Modify: `README.md` (the commands table, the config keys, the Documents section), `skills/factory-status/SKILL.md` (where handoffs are)
- Test: `tests/fix_loop.rs`

**Interfaces:**
- Consumes: `workflow::export_of`, `Config::vault_dir`, `render::{Project, Issue, tree, folder_of}`, `apply`, `Report`, `handoff::render`, `repo_name` (engine `mod.rs`).
- Produces:
  - `pub fn entry(home: &Path, store: &Store, row: &IssueRow) -> Result<Entry>` in `handoff.rs`, used by `export` and by the sync (the steps and the run folder's `summary.json`).
  - `pub skip: Vec<String>` on `HandoffOptions`: repos `export` leaves out.
  - `pub struct Exporting { pub repos: Vec<String>, pub keep: Vec<String>, pub blind: bool }` and `pub fn exporting(home: &Path, config: &Config) -> Exporting`. For each registered project: `git show origin/HEAD:factory.yaml` in its folder, no fetch. No such file: not exporting. Read or `export_of` failing: one line `vault: skipping <dir>: <reason>`, and its folder name (from `api::repo_of`, no network) goes to `keep`, or `blind` is set when even that fails. Exporting: `repo_name` names it, and a failure there is treated the same way.
  - `pub fn sync(home: &Path, config: &Config, exporting: &Exporting, dry_run: bool) -> Result<Option<Report>>`. `Ok(None)` when no project exports. With exporting projects and no `vault`, it prints once per process `vault: <repo> has export: obsidian, but this machine has no vault set in ~/.factory/config.yaml, so nothing is exported` and returns `Ok(None)`. Otherwise it takes the `vault` lock, builds one `render::Project` per exporting repo from `Store::issues` (that repo's rows) with `handoff::entry` for steps and summary, and today's `handoff::render` text when a row's `updated_at` starts with today, then `apply(dir, &tree, &keep, !blind, dry_run)`.
  - `pub fn sync_in_child() -> Option<String>`: runs `std::env::current_exe()` with `vault sync`, passing its output through, and kills it after `FACTORY_VAULT_TIMEOUT_SECONDS` (default 60). Returns `Some(reason)` when it exited non-zero or was killed (`it took longer than <n> s`), `None` otherwise. The Studio's `~/Documents` can block a call on a macOS privacy prompt, and a child can be killed where a blocked thread can't.
- `write_handoff()` becomes: load the config, compute `exporting`, run `handoff::export` with `skip` set to `exporting.repos` only when `vault` is set (so a project with the switch and no vault still writes its handoff to `handoffs:`), then `sync_in_child()` when `vault` is set, or `sync` in process when it isn't (that only prints the no-vault line). A reason becomes `warning: could not sync the vault: <reason>`. Nothing returns an error from here.
- `factory status --refresh` runs `sync_in_child()` after `reconcile` when `vault` is set, with the same warning.
- `factory vault sync [--dry-run]`: the `planned` lines on a dry run, then the report line. No `vault` set: an error `no vault is set in ~/.factory/config.yaml`. No exporting project: `vault: no registered project has export: obsidian`. Exit 1 on an error.

- [ ] **Step 1: Write the failing runner tests** in `tests/fix_loop.rs`, using a helper `exporting_trial(name: &str, vault: Option<&Path>) -> Trial`: `Trial::build(name, &exporting_workflow(), ISSUE_BODY)`, where `exporting_workflow()` is `github_workflow(2)` plus `summary: { module: agent/summary, vendor: claude, export: obsidian }\n`, then `.with_issues(&[(7, "a", "Sources/", &["today"], &[])])`, then `home/config.yaml` written to register `repo` and, when given, `vault:`:

```rust
#[test]
fn a_merged_issue_shows_in_the_vault_and_its_handoff_moves_there() {
    let vault = std::env::temp_dir().join(format!("factory-vault-merged-{}", std::process::id()));
    let _ = fs::remove_dir_all(&vault);
    let trial = exporting_trial("vault-merged", Some(&vault));
    let (output, text) = trial.queue(&[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("vault: ") && text.contains(" written,"), "{text}");
    assert!(vault.join(".factory-vault").exists() && vault.join("INDEX.md").exists() && vault.join("r/_overview.md").exists());
    let note = fs::read_to_string(vault.join("r/archive/issues/7-a.md")).unwrap();
    assert!(note.contains("stage: \"merged\"") && note.contains("Adds the marker file."), "{note}");
    assert_eq!(fs::read_dir(vault.join("r/handoffs")).unwrap().count(), 1);
    assert!(!trial.dir.join("home/handoffs/r").exists(), "the handoff went to the vault only");
    // A second sync has nothing to change, and a dry run says so.
    let (output, dry) = trial.cli(&["vault", "sync", "--dry-run"], &[]);
    assert!(output.status.success() && dry.contains("0 written, 0 archived, 0 removed"), "{dry}");
}

#[test]
fn a_vault_that_cant_be_written_fails_no_issue() {
    let vault = std::env::temp_dir().join(format!("factory-vault-readonly-{}", std::process::id()));
    let _ = fs::remove_dir_all(&vault);
    fs::create_dir_all(&vault).unwrap();
    fs::write(vault.join(".factory-vault"), "").unwrap();
    fs::set_permissions(&vault, std::os::unix::fs::PermissionsExt::from_mode(0o555)).unwrap();
    let trial = exporting_trial("vault-readonly", Some(&vault));
    let (output, text) = trial.queue(&[]);
    fs::set_permissions(&vault, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    assert!(output.status.success(), "{text}");
    assert!(text.contains("MERGED into dev") && text.contains("warning: could not sync the vault:"), "{text}");
}

#[test]
fn a_sync_that_hangs_is_given_up_without_holding_the_run() {
    // A named pipe where a note goes blocks the sync's read, as a privacy prompt would.
    let vault = std::env::temp_dir().join(format!("factory-vault-hang-{}", std::process::id()));
    let _ = fs::remove_dir_all(&vault);
    fs::create_dir_all(vault.join("r")).unwrap();
    fs::write(vault.join(".factory-vault"), "").unwrap();
    assert!(Command::new("mkfifo").arg(vault.join("r/_overview.md")).status().unwrap().success());
    let trial = exporting_trial("vault-hang", Some(&vault));
    let started = std::time::Instant::now();
    let (output, text) = trial.queue_with(&[], &[("FACTORY_VAULT_TIMEOUT_SECONDS", "2")]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("warning: could not sync the vault: it took longer than 2 s"), "{text}");
    assert!(started.elapsed() < std::time::Duration::from_secs(60), "{text}");
}

#[test]
fn the_switch_without_a_vault_exports_nothing_and_says_so_once() {
    let trial = exporting_trial("vault-none", None);
    let (output, text) = trial.queue(&[]);
    assert!(output.status.success(), "{text}");
    assert_eq!(text.matches("has export: obsidian, but this machine has no vault set").count(), 1, "{text}");
    assert!(trial.dir.join("home/handoffs/r").exists(), "without a vault the handoff stays where it was");
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --test fix_loop vault`
Expected: all four fail: no vault files, no warning lines, no no-vault line. `factory vault` is an unknown command.

- [ ] **Step 3: Implement** `handoff::entry` and `skip` (with `export` using `entry`), `exporting`, `sync` and `sync_in_child`, the new `write_handoff`, the `status --refresh` sync, and `Top::Vault { command: VaultCommand::Sync { dry_run } }` in `main.rs`.

- [ ] **Step 4: Run them to see them pass, then the whole suite and clippy**

Run: `cargo test --test fix_loop vault`, then `cargo test` (in the background: it takes over two minutes), then `cargo clippy --all-targets`
Expected: all pass, clippy clean.

- [ ] **Step 5: Update the docs**

README: `vault sync [--dry-run]` in the commands table, `vault:` beside `handoffs:` in the config description, and in the Documents section what the vault folder holds, that its notes are read-only and replaced at each sync, that only files marked `generated: factory` are ever removed, and that an exporting project's handoff goes to the vault. `skills/factory-status/SKILL.md`: where it mentions handoffs, add that an exporting project's handoffs are under `<vault>/<name>/handoffs/`.

- [ ] **Step 6: Commit**

```bash
git add src/engine/vault.rs src/engine/handoff.rs src/engine/queue.rs src/main.rs README.md skills/factory-status/SKILL.md tests/fix_loop.rs
git commit -m "feat(engine): sync exporting projects to the Obsidian vault"
```
