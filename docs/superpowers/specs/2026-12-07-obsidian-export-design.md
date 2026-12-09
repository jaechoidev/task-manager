# Exporting runs to an Obsidian vault

Status: approved by Jae on 2026-12-07 ("Yes, as written"). The full design, with its reasoning, is the "Obsidian export" tab of the Claude doc "Improving factory with lessons from OMH and Hermes" (https://claude.ai/artifact/6uTU8o5UN9vBEeJrh3oy6r). This file restates it for the plan and adds the calls made while planning, marked as such.

## Intent

Factory writes a read-only view of its runs into Jae's Obsidian vault, one folder per project, and keeps it in sync: closed issues move to an archive, and anything a later sync no longer produces is removed. `state.db`, the run files and GitHub stay the only sources of truth.

Today the handoff comes close but covers one day, has no frontmatter or links, and never removes anything. OMH's `memory_wiki_export.py` is the reference for the shape (one-way, deterministic, index, frontmatter, wikilinks, no model call, safe writes). This design adds the sync OMH lacks.

## Goals

- One switch per project, next to the summary, in `factory.yaml`. The vault's path is a setting of the machine.
- One note per issue, with frontmatter Obsidian can query and links to its project, its handoffs and its pull request.
- A project overview (running, waiting, needs a person, recently closed) and an index of every exporting project.
- The handoffs of exporting projects move into the vault, under their project, with links to the issues they mention.
- Sync, not just export: every sync leaves the folder as the engine's state says.
- Read-only in Obsidian: a hand edit is replaced at the next sync, and each note says so.

## Non-goals

- Reading anything back from the vault.
- A model call during export. The summary module's text is used when it exists, never generated for the export.
- The memory module's notes (`memory/` is left for its own design).
- Exporting on a machine that doesn't run the engine.
- Depending on an Obsidian plugin.

## Anti-goals

- An issue that fails, waits or slows down because of the vault. A sync that can't write prints one line and the run goes on.
- A note of Jae's lost. The engine deletes only files it wrote, inside the folder it owns.
- A sync that rewrites every file. An unchanged note keeps its bytes and its modification time, because iCloud uploads every change.
- A secret in the vault. The vault syncs off the machine.

## Constraints

- `factory.yaml` rejects unknown fields, and `StepSpec` (`src/engine/workflow.rs`) is shared by every step and the `judgment:` and `summary:` blocks. The summary block gets its own spec type. The engine ships before any project's file uses the field.
- `~/.factory/config.yaml` rejects unknown fields (`Config`, `src/engine/config.rs`). A new `vault` setting means an older engine can't read the file: engine first. It is never written when absent.
- The handoff is written by `write_handoff()` in `src/engine/queue.rs`, at the end of `queue` and `schedule`, and under `--watch` when the scheduler goes idle after an issue ended. It goes to `--out`, else `handoffs:`, else `~/.factory/handoffs`, with a plain `std::fs::write`.
- Per issue the engine has the `issues` row, its `steps` rows (each with `finished_at`) and the run folder, where `summary.json` holds `what_changed`, `how_it_went` and `for_a_human`.
- An issue ends at stage `merged` or status `dropped`. A pull request a person merged or closed by hand reaches the row only through `factory status --refresh`.
- The service runs as `jae` in `gui/501` and writes to the vault as that user.

## Approaches

1. **Regenerate the whole view, then reconcile (chosen).** Every sync renders the complete tree in memory, compares it with the folder, writes only what differs and removes what is no longer rendered. One code path covers new, changed, archived and deleted notes.
2. Write each note when its issue changes. Rejected: every place that changes a row would need a hook, and removal still needs a full pass.
3. Append-only export, as OMH does. Rejected: a merged issue would stay among the open ones.
4. A two-way vault. Rejected for now: two sources of truth need conflict rules.

## Design

### The switch

```yaml
summary: { module: agent/summary, vendor: claude, export: obsidian }
```

- `export` takes one value, `obsidian`. Absent, nothing is exported for the project.
- The summary block gets its own spec type with this field. `export` on any workflow step, or on `judgment:`, is still an unknown field.
- The export doesn't wait on the summary call. A note is written whether the summary succeeded, failed or never ran.

In `~/.factory/config.yaml`:

```yaml
vault: ~/Documents/Atlas/Neo/Factory
```

- `vault` is the folder factory owns, not the vault's root. Everything under it is factory's. (Neo is a folder in Jae's Atlas vault, `~/Documents/Atlas`, synced through iCloud.)
- A project with `export: obsidian` on a machine with no `vault` exports nothing, and one line says so, once per process.
- With `vault` set, an exporting project's handoff goes into the vault, and `handoffs:` is used only for projects that don't export.

### Layout

```
<vault>/
  .factory-vault                  # marker: this folder is factory's
  INDEX.md                        # every exporting project
  <project>/
    _overview.md                  # running, waiting, needs a person, recently closed
    issues/<n>-<key>.md           # open issues
    handoffs/<YYYY-MM-DD>.md
    archive/issues/<n>-<key>.md   # merged and dropped issues
    archive/_index.md
```

- `<project>` is the repository's name, as the handoff uses it today.
- File names never contain `#`. The title inside the note keeps `#174`.
- Dates in names are UTC.

### A note

Every note starts with frontmatter (`generated: factory` first) and the line `> Written by factory. Edits here are replaced at the next sync.` An issue note's frontmatter carries repo, issue, key, plan, stage, status, device, pr, head and updated (the row's `updated_at`).

The body of an issue note, in order: the title with links to `[[_overview]]` and the issue and pull request on GitHub; what needs a person, when something does (the failure, and the judgment's action and reason); the summary's three parts, when there is one; the steps as a table (step, vendor, model, verdict, seconds, round); links to the handoffs of the days the issue ran.

- **Same state, same bytes.** A note holds no time of its own.
- **Nothing secret.** Only what the handoff and the pull request body already show. No prompt, no agent reply, no environment, no log text beyond the failure line.

### The sync

`vault::sync` holds a lock (`~/.factory/locks/vault.lock`) so two syncs never overlap:

1. **Check the folder.** Absent: create it with the marker. Present without the marker and not empty: refuse with one line. A symlink anywhere on the way: refuse.
2. **Render the tree** in memory, path to bytes, for every exporting project.
3. **Write what differs.** Equal: leave it. Different or missing: write a temporary file in the same folder and rename it over the target.
4. **Remove what is gone.** A file the tree doesn't hold is deleted only when it is a `.md` whose frontmatter says `generated: factory`. Anything else is left and named once in the log. Folders left empty are removed.
5. **Report** one line: notes written, archived, removed, left alone.

A failed sync changes nothing about any issue. It prints one line and returns, as `write_handoff()` does today.

### Archiving

- An issue is archived when its stage is `merged` or its status is `dropped`. Its note is rendered under `archive/issues/` instead of `issues/`, and the reconcile step removes the old path.
- A pull request a person merged or closed by hand is archived after `factory status --refresh` records it.
- `archive/_index.md` lists archived issues newest first. `_overview.md` shows the last 10 closed and links the archive.
- A dropped issue that is retried comes back under `issues/` by the same rule.

### When it syncs

- Wherever `write_handoff()` runs today. One call does both, handoffs first.
- After `factory status --refresh`.
- By hand: `factory vault sync`, and `factory vault sync --dry-run`, which prints what it would write and remove and changes no file.

## Calls made while planning (Claude, 2026-12-07)

- **Handoffs are dated records.** A past day's handoff can't be rendered again: `handoff::export` keeps the rows whose `updated_at` falls on that day, and a row keeps only its latest `updated_at`. So each sync renders today's handoff for each exporting project (the same text `factory handoff` writes, with frontmatter and the issue numbers linked), and the remove step never deletes under `<project>/handoffs/`. Cost if wrong: old handoffs pile up, which is what the folder does today.
- **The days an issue ran** are the UTC dates of its current run's steps' `finished_at`. A day whose handoff was never written gives an unresolved link, which Obsidian shows and ignores.
- **Which projects export** is read from each registered project's `factory.yaml` on `origin/HEAD` of its checkout, without fetching, as a run reads it from the base branch. Its `owner/name` comes from `repo_name` (the `gh` call the scheduler already makes). A project that can't be read is skipped for that sync with one line, and its folder is left exactly as it was: nothing of it is written or removed. Cost if wrong: a stale folder until the project reads again.
- **A project that stops exporting** loses its folder's generated files at the next sync, the same as any file nothing produces.
- **Links are relative Markdown links**, not wikilinks. Obsidian resolves a wikilink's folder path from the vault's root, and factory knows only its own folder. A past handoff's link to an issue that was archived later stops resolving.
- **A sync can't hold a run.** The Studio's `~/Documents` is behind macOS privacy (TCC): NEO found on 2026-12-07 that a first listing there blocks on a prompt until someone answers it. So the automatic syncs run `factory vault sync` as a child process with a time limit (60 s, `FACTORY_VAULT_TIMEOUT_SECONDS`) and kill it when it runs over, with one warning line. Writes are a temporary file and a rename, so a killed sync leaves at most temporary files, which the next sync removes.

## Tests

- Rendering the same state twice gives the same bytes. A changed row changes only its own note, its overview and the index.
- A sync over an unchanged folder writes nothing: every file keeps its modification time.
- A merged issue's note moves to `archive/issues/`, and the old path is gone. A dropped then retried issue moves back.
- A file without `generated: factory`, and any file that isn't `.md`, survives a sync. So does every handoff.
- A folder without the marker that isn't empty is refused, and nothing in it changes. So is a symlinked folder or file.
- `export: obsidian` with no `vault` exports nothing, prints one line, and the issue runs as before.
- A vault that can't be written fails no issue: a scenario test runs an issue to the merge with the vault read-only.
- A sync that hangs is given up after its time limit, and the run ends as it would have.
- `export` on a step other than the summary is refused as an unknown field.
- `--dry-run` changes no file.

## Rollout

1. Ship the engine with the summary spec, `vault` and `factory vault sync`. No project uses them yet. The lent MacBook needs nothing: the lending protocol doesn't change.
2. On the Studio, Jae decides whether to give the service's `factory` binary access to the Documents folder (System Settings, Privacy & Security). The service runs `target/release/factory`, which is ad-hoc signed, so NEO checks whether the grant survives the next engine rebuild. Then set `vault`, run `factory vault sync --dry-run`, then a real sync.
3. Turn it on for one project with `factory workflow propose`, then the others.
4. Update the README's Documents section and the `factory-status` skill's mention of handoffs.

## Left to the builder

Module and type names, frontmatter keys beyond `generated`, the overview's wording, and the log lines.
