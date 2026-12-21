//! Keeps what Maestro left for each failed flow in the run's folder.
//!
//! Maestro writes a flow's log, screenshots and screen hierarchy under the
//! worktree's `build/verify/debug`, and the worktree goes when the issue
//! merges or is dropped. A flow that failed and then passed on its rerun, or
//! failed for good, could then no longer be looked into. So after a check,
//! the folder Maestro left for each failed attempt is copied to
//! `failed-flows/<check>/<where it ran>/<flow>/` in the run's folder, next to
//! the Maestro logs of the run it was part of. Videos stay behind, and a run
//! keeps at most `MOST` bytes in all, the smallest files first.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};

/// Where `verify.sh` leaves Maestro's debug output, relative to the worktree.
pub const DEBUG: &str = "build/verify/debug";

/// The folder of a run's folder that keeps them.
pub const FOLDER: &str = "failed-flows";

/// The most a run keeps, over all its checks: 200 MB.
pub const MOST: u64 = 200 * 1024 * 1024;

/// What lists the files left out, in a check's folder.
const LEFT_OUT: &str = "left-out.txt";

/// Files never kept: a video is large, and the screenshots show the same.
const VIDEOS: &[&str] = &["mp4", "mov", "m4v", "webm", "mkv", "avi"];

/// One run of Maestro whose output is wanted: where it ran, as the kept
/// folder names it, its folder under `.maestro/tests/`, and the flows of it
/// that failed or left no result.
#[derive(Debug, Clone, PartialEq)]
pub struct Wanted {
    pub place: String,
    pub stamp: PathBuf,
    pub flows: Vec<String>,
}

/// The name Maestro gives a flow's folder, from the flow's name.
fn folder_name(name: &str) -> String {
    name.trim().chars().map(|c| if c.is_whitespace() || matches!(c, '/' | '\\' | ':') { '_' } else { c }).collect()
}

/// Whether a folder Maestro left is the one of this flow.
fn same_flow(folder: &str, name: &str) -> bool {
    folder == name || folder == folder_name(name)
}

/// The folders under `root` where Maestro ran: each `.maestro/tests/<stamp>`
/// in `root` or up to three folders below it, with the path from `root` to
/// it, `` when it is `root`'s own. Only those changed at or after `since`,
/// when given, so an earlier check's are left out. In path order.
pub fn stamps(root: &Path, since: Option<SystemTime>) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let mut dirs = vec![(root.to_path_buf(), String::new(), 0)];
    while let Some((dir, place, depth)) = dirs.pop() {
        let tests = dir.join(".maestro").join("tests");
        for stamp in subdirs(&tests) {
            let fresh = since.is_none_or(|since| modified(&stamp).is_some_and(|at| at >= since));
            if fresh {
                found.push((place.clone(), stamp));
            }
        }
        if depth < 3 {
            for sub in subdirs(&dir) {
                let name = sub.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let place = if place.is_empty() { name } else { format!("{place}/{name}") };
                dirs.push((sub, place, depth + 1));
            }
        }
    }
    found.sort();
    found
}

/// The folders directly in `dir`, not following links, in name order.
fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| entry.path()).collect();
    found.sort();
    found
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::symlink_metadata(path).and_then(|meta| meta.modified()).ok()
}

/// Every plain file under `dir`, not following links, with its size.
fn files(dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                dirs.push(entry.path());
            } else if kind.is_file() {
                found.push((entry.path(), entry.metadata().map(|meta| meta.len()).unwrap_or(0)));
            }
        }
    }
    found
}

/// The bytes under `dir`, 0 when it is not there.
fn size_of(dir: &Path) -> u64 {
    files(dir).iter().map(|(_, size)| size).sum()
}

fn is_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|ext| VIDEOS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// `path`, or the first of `path-2`, `path-3`... that is neither there nor
/// taken. The number goes before a file's extension.
fn fresh(path: &Path, taken: &BTreeSet<PathBuf>) -> PathBuf {
    let free = |candidate: &Path| !candidate.exists() && !taken.contains(candidate);
    if free(path) {
        return path.to_path_buf();
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
    let ext = path.extension().and_then(|e| e.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    (2..).map(|n| path.with_file_name(format!("{stem}-{n}{ext}"))).find(|candidate| free(candidate)).expect("some number is free")
}

/// `12.3 MB`, `200 MB`, or `45 KB` under a megabyte.
pub fn size_text(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        return format!("{} KB", bytes.div_ceil(1024));
    }
    let text = format!("{:.1}", bytes as f64 / (1024.0 * 1024.0));
    format!("{} MB", text.strip_suffix(".0").unwrap_or(&text))
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// Copies what Maestro left for the wanted flows into `base`, a folder of
/// the run's `failed-flows`, or `base-2` and so on when a check of that name
/// already kept some, as a resumed run's does. For each place: each wanted
/// flow's folder, and the logs of that whole Maestro run when it left a
/// folder of a wanted flow, or none at all, as when it died early. Files go
/// smallest first while the run's `failed-flows` stays within `most` bytes.
/// Videos and what would pass `most` are left out, and listed in
/// `left-out.txt`.
///
/// The line for the flows summary log that says where they went and what
/// was left out, or None when Maestro left nothing for these flows.
pub fn keep(base: &Path, label: &str, wanted: &[Wanted], most: u64) -> Result<Option<String>> {
    let all = base.parent().context("the folder of a check's failed flows is inside the run's")?;
    let batch = fresh(base, &BTreeSet::new());
    let mut taken: BTreeSet<PathBuf> = BTreeSet::new();
    // Each file to copy, as where it is and where it goes.
    let mut plan: Vec<(PathBuf, PathBuf, u64)> = Vec::new();
    let mut attempts = 0;
    let (mut asked, mut found): (BTreeSet<String>, BTreeSet<String>) = (BTreeSet::new(), BTreeSet::new());
    for want in wanted {
        let place = batch.join(&want.place);
        let folders = subdirs(&want.stamp);
        let mut theirs: Vec<&PathBuf> = Vec::new();
        for flow in &want.flows {
            asked.insert(flow.clone());
            if let Some(folder) = folders.iter().find(|folder| folder.file_name().and_then(|n| n.to_str()).is_some_and(|name| same_flow(name, flow))) {
                found.insert(flow.clone());
                if !theirs.contains(&folder) {
                    theirs.push(folder);
                }
            }
        }
        // A Maestro run whose flows all passed tells nothing about these.
        if theirs.is_empty() && !folders.is_empty() {
            continue;
        }
        // The logs of Maestro's whole run, next to its flows' folders.
        let mut logs: Vec<(PathBuf, u64)> = std::fs::read_dir(&want.stamp)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .map(|entry| (entry.path(), entry.metadata().map(|meta| meta.len()).unwrap_or(0)))
            .collect();
        logs.sort();
        for (from, size) in logs {
            let to = fresh(&place.join(from.file_name().unwrap_or_default()), &taken);
            taken.insert(to.clone());
            plan.push((from, to, size));
        }
        for folder in theirs {
            attempts += 1;
            let to = fresh(&place.join(folder.file_name().unwrap_or_default()), &taken);
            taken.insert(to.clone());
            for (from, size) in files(folder) {
                let inside = from.strip_prefix(folder).unwrap_or(&from).to_path_buf();
                plan.push((from, to.join(inside), size));
            }
        }
    }
    let missing: Vec<String> = asked.difference(&found).cloned().collect();
    if plan.is_empty() {
        return Ok(None);
    }

    let mut used = size_of(all);
    let (mut kept, mut videos, mut past) = (0u64, 0usize, Vec::new());
    let mut left_out: Vec<String> = Vec::new();
    plan.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.1.cmp(&b.1)));
    for (from, to, size) in &plan {
        let shown = to.strip_prefix(&batch).unwrap_or(to).display().to_string();
        if is_video(from) {
            videos += 1;
            left_out.push(format!("{shown}\t{}\ta video", size_text(*size)));
            continue;
        }
        if used + size > most {
            past.push(*size);
            left_out.push(format!("{shown}\t{}\tpast the run's {} cap", size_text(*size), size_text(most)));
            continue;
        }
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        std::fs::copy(from, to).with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
        used += size;
        kept += size;
    }
    if !left_out.is_empty() {
        std::fs::create_dir_all(&batch).with_context(|| format!("creating {}", batch.display()))?;
        let list = batch.join(LEFT_OUT);
        std::fs::write(&list, left_out.join("\n") + "\n").with_context(|| format!("writing {}", list.display()))?;
    }

    let mut line = if attempts > 0 {
        format!("{label}: kept Maestro's output of {} in {} ({})", plural(attempts, "failed flow attempt"), batch.display(), size_text(kept))
    } else {
        format!("{label}: kept Maestro's logs in {} ({}), with no folder of a failed flow", batch.display(), size_text(kept))
    };
    if videos > 0 {
        line.push_str(&format!(". Left out {}", plural(videos, "video")));
    }
    if !past.is_empty() {
        line.push_str(&format!(". Left out {} ({}) past the run's {} cap, listed in {LEFT_OUT}", plural(past.len(), "file"), size_text(past.iter().sum()), size_text(most)));
    }
    if !missing.is_empty() {
        line.push_str(&format!(". Maestro left no folder for {}", missing.join(", ")));
    }
    Ok(Some(line))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("factory-failed-flows-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A Maestro run's folder under `debug`, with a flow folder for each name.
    fn maestro_run(debug: &Path, stamp: &str, flows: &[&str]) -> PathBuf {
        let dir = debug.join(".maestro/tests").join(stamp);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("maestro.log"), "the whole run\n").unwrap();
        for flow in flows {
            let folder = dir.join(flow);
            for sub in ["logs", "screenshots", "screen-hierarchy"] {
                std::fs::create_dir_all(folder.join(sub)).unwrap();
            }
            std::fs::write(folder.join("commands.json"), "[]").unwrap();
            std::fs::write(folder.join("logs/maestro.log"), format!("{flow} failed\n")).unwrap();
            std::fs::write(folder.join("screenshots/step-3-tap.png"), "png").unwrap();
            std::fs::write(folder.join("screen-hierarchy/step-3-tap.json"), "{}").unwrap();
        }
        dir
    }

    #[test]
    fn stamps_are_found_at_the_root_and_below_it() {
        let debug = scratch("stamps");
        maestro_run(&debug, "2026-12-20_201304", &["a"]);
        maestro_run(&debug.join("sim-2"), "2026-12-20_201305", &["b"]);
        maestro_run(&debug.join("m-share/slot-1/debug"), "2026-12-20_191401", &["c"]);
        let found: Vec<(String, String)> = stamps(&debug, None).into_iter().map(|(place, stamp)| (place, stamp.file_name().unwrap().to_string_lossy().to_string())).collect();
        assert_eq!(
            found,
            [
                ("".to_string(), "2026-12-20_201304".to_string()),
                ("m-share/slot-1/debug".to_string(), "2026-12-20_191401".to_string()),
                ("sim-2".to_string(), "2026-12-20_201305".to_string())
            ]
        );
        // Only what changed since a check began is that check's.
        let later = SystemTime::now() + Duration::from_secs(60);
        assert!(stamps(&debug, Some(later)).is_empty());
        assert_eq!(stamps(&debug, Some(SystemTime::now() - Duration::from_secs(60))).len(), 3);
        // No debug folder at all finds nothing.
        assert!(stamps(&debug.join("none"), None).is_empty());
    }

    #[test]
    fn a_failed_flows_folder_and_its_runs_logs_are_kept() {
        let dir = scratch("keep");
        let debug = dir.join("debug");
        let first = maestro_run(&debug.join("sim-1"), "2026-12-20_201304", &["a", "b", "launch"]);
        let again = maestro_run(&debug.join("again-1"), "2026-12-20_201450", &["b"]);
        let base = dir.join("run/failed-flows/07-full-r1");
        let wanted = [
            Wanted { place: "sim-1".into(), stamp: first, flows: vec!["b".into(), "gone".into()] },
            Wanted { place: "again-1".into(), stamp: again, flows: vec!["b".into()] },
        ];
        let line = keep(&base, "full", &wanted, MOST).unwrap().unwrap();
        assert_eq!(line, format!("full: kept Maestro's output of 2 failed flow attempts in {} (1 KB). Maestro left no folder for gone", base.display()));
        for file in ["sim-1/maestro.log", "sim-1/b/commands.json", "sim-1/b/logs/maestro.log", "sim-1/b/screenshots/step-3-tap.png", "sim-1/b/screen-hierarchy/step-3-tap.json", "again-1/b/logs/maestro.log"] {
            assert!(base.join(file).is_file(), "{file} was not kept");
        }
        // Only the failed flows: not the ones that passed beside them.
        assert!(!base.join("sim-1/a").exists() && !base.join("sim-1/launch").exists());
        assert!(!base.join(LEFT_OUT).exists());
        // A resumed run's check of the same name keeps its own beside it.
        let line = keep(&base, "full", &wanted[1..], MOST).unwrap().unwrap();
        assert!(line.contains(&format!("in {}-2 ", base.display())), "{line}");
        assert!(base.join("again-1/b").is_dir() && dir.join("run/failed-flows/07-full-r1-2/again-1/b").is_dir());
        // Nothing wanted, nothing kept, no line.
        assert_eq!(keep(&dir.join("run/failed-flows/08-full-r2"), "full", &[], MOST).unwrap(), None);
        assert!(!dir.join("run/failed-flows/08-full-r2").exists());
    }

    #[test]
    fn videos_and_what_passes_the_cap_are_left_out_smallest_kept_first() {
        let dir = scratch("cap");
        let stamp = maestro_run(&dir.join("debug"), "s", &["b"]);
        std::fs::write(stamp.join("b/recording.MP4"), vec![0u8; 10]).unwrap();
        std::fs::write(stamp.join("b/logs/device-simulator.log"), vec![b'x'; 5000]).unwrap();
        // Another check of the run already kept 1000 bytes.
        let run = dir.join("run/failed-flows");
        std::fs::create_dir_all(run.join("05-verify-r1")).unwrap();
        std::fs::write(run.join("05-verify-r1/kept.log"), vec![b'k'; 1000]).unwrap();
        let wanted = [Wanted { place: "sim-1".into(), stamp, flows: vec!["b".into()] }];
        let line = keep(&run.join("07-full-r1"), "full", &wanted, 3000).unwrap().unwrap();
        assert!(line.contains("kept Maestro's output of 1 failed flow attempt in "), "{line}");
        assert!(line.ends_with(". Left out 1 video. Left out 1 file (5 KB) past the run's 3 KB cap, listed in left-out.txt"), "{line}");
        let kept = run.join("07-full-r1/sim-1");
        assert!(kept.join("b/logs/maestro.log").is_file() && kept.join("b/screenshots/step-3-tap.png").is_file() && kept.join("maestro.log").is_file());
        assert!(!kept.join("b/recording.MP4").exists() && !kept.join("b/logs/device-simulator.log").exists());
        let list = std::fs::read_to_string(run.join("07-full-r1/left-out.txt")).unwrap();
        assert!(list.contains("sim-1/b/recording.MP4\t1 KB\ta video") && list.contains("sim-1/b/logs/device-simulator.log\t5 KB\tpast the run's 3 KB cap"), "{list}");
    }

    #[test]
    fn a_maestro_run_with_no_folder_for_its_flows_keeps_its_logs() {
        let dir = scratch("logs-only");
        let stamp = maestro_run(&dir.join("debug"), "s", &[]);
        let wanted = [Wanted { place: "m-1".into(), stamp, flows: vec!["c".into()] }];
        let line = keep(&dir.join("run/failed-flows/07-full"), "full", &wanted, MOST).unwrap().unwrap();
        assert!(line.contains("kept Maestro's logs in ") && line.ends_with("with no folder of a failed flow. Maestro left no folder for c"), "{line}");
        assert!(dir.join("run/failed-flows/07-full/m-1/maestro.log").is_file());
    }

    #[test]
    fn of_several_maestro_runs_only_those_with_a_failed_flow_are_kept() {
        // As a verify.sh that splits its flows itself: two runs, b failed in the second.
        let dir = scratch("several");
        let one = maestro_run(&dir.join("debug/sim-1"), "s1", &["a"]);
        let two = maestro_run(&dir.join("debug/sim-2"), "s2", &["b"]);
        let flows = vec!["b".to_string()];
        let wanted = [Wanted { place: "sim-1".into(), stamp: one, flows: flows.clone() }, Wanted { place: "sim-2".into(), stamp: two, flows }];
        let base = dir.join("run/failed-flows/05-verify");
        let line = keep(&base, "verify", &wanted, MOST).unwrap().unwrap();
        // b was found, so it is not named as missing for the run without it.
        assert!(line.starts_with("verify: kept Maestro's output of 1 failed flow attempt in ") && !line.contains("no folder"), "{line}");
        assert!(base.join("sim-2/b/logs/maestro.log").is_file() && base.join("sim-2/maestro.log").is_file());
        assert!(!base.join("sim-1").exists());
    }

    #[test]
    fn a_flow_s_folder_is_found_by_the_name_maestro_gives_it() {
        assert!(same_flow("launch", "launch"));
        assert!(same_flow("Add_a_ref", "Add a ref"));
        assert!(same_flow("a_b", "a/b"));
        assert!(!same_flow("launch-2", "launch"));
        assert_eq!(size_text(0), "0 KB");
        assert_eq!(size_text(1500), "2 KB");
        assert_eq!(size_text(MOST), "200 MB");
        assert_eq!(size_text(MOST + MOST / 10), "220 MB");
        assert_eq!(size_text(1024 * 1024 * 3 / 2), "1.5 MB");
    }
}
