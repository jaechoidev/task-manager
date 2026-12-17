//! `factory plan validate --changed-since`, as the `plan-validate` workflow
//! runs it on a pull request: in a real git checkout, against the base
//! commit. A fix plan merges with no review, so a changed one must hold only
//! `size:S` issues, and no pull request may delete or rename a merged plan.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const WATER: &str = "plan: 0.2.0-water\ntitle: Water\nissues:\n  - {key: model, title: Model, scope: [Sources/Model/], accept: [x], labels: [\"size:M\"]}\n";
const FIXES: &str = "plan: 0.2.0-fixes\ntitle: Fixes\nissues:\n  - {key: limit, title: Limit, scope: [Sources/UI/], accept: [x], labels: [\"size:S\"]}\n";

/// A checkout whose base commit holds two merged plans, a card and a README.
struct Checkout {
    dir: PathBuf,
    base: String,
}

impl Checkout {
    fn new(name: &str) -> Checkout {
        let dir = std::env::temp_dir().join(format!("factory-plan-validate-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("plans")).unwrap();
        git(&dir, &["init", "--quiet", "-b", "main"]);
        fs::write(dir.join("plans/0.2.0-water.yaml"), WATER).unwrap();
        fs::write(dir.join("plans/0.2.0-water.md"), "# Water\n").unwrap();
        fs::write(dir.join("plans/0.2.0-fixes.yaml"), FIXES).unwrap();
        fs::write(dir.join("plans/README.md"), "# Plans\n").unwrap();
        commit(&dir, "base");
        let base = git(&dir, &["rev-parse", "HEAD"]);
        git(&dir, &["switch", "--quiet", "-c", "plan/change"]);
        Checkout { dir, base }
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.dir.join(path), text).unwrap();
    }

    /// Commits what changed, then validates it against the base commit.
    fn validate(&self) -> (bool, String) {
        commit(&self.dir, "change");
        let output = Command::new(env!("CARGO_BIN_EXE_factory"))
            .args(["plan", "validate", "plans/", "--changed-since", &self.base])
            .current_dir(&self.dir)
            .output()
            .unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(matches!(output.status.code(), Some(0 | 1)), "{text}");
        (output.status.success(), text)
    }
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git").args(["-c", "user.name=Bench", "-c", "user.email=bench@example.invalid"]).args(args).current_dir(cwd).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn commit(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "--quiet", "--allow-empty", "-m", message]);
}

#[test]
fn a_new_fix_plan_with_a_larger_issue_fails() {
    let checkout = Checkout::new("fix-large");
    checkout.write(
        "plans/0.3.0-fixes.yaml",
        "plan: 0.3.0-fixes\ntitle: Fixes\nissues:\n  - {key: undo, title: Undo, scope: [Sources/Undo/], accept: [x], labels: [\"size:M\"]}\n",
    );
    let (ok, text) = checkout.validate();
    assert!(!ok, "{text}");
    assert!(
        text.contains("ERROR 0.3.0-fixes/undo: is in a fix plan, which merges without the owner's review, so it must be labelled size:S"),
        "{text}"
    );
}

#[test]
fn a_new_fix_plan_of_small_issues_passes() {
    let checkout = Checkout::new("fix-small");
    checkout.write(
        "plans/0.3.0-fixes.yaml",
        "plan: 0.3.0-fixes\ntitle: Fixes\nissues:\n  - {key: undo, title: Undo, scope: [Sources/Undo/], accept: [x], labels: [\"size:S\", needs-sim]}\n",
    );
    let (ok, text) = checkout.validate();
    assert!(ok, "{text}");
    assert!(text.contains("changed plans: 1"), "{text}");
}

#[test]
fn a_larger_issue_in_a_merged_fix_plan_only_warns() {
    // As if it merged before the rule: it can't change now, so it only warns.
    let checkout = Checkout::new("fix-merged");
    checkout.write("plans/0.2.0-fixes.yaml", &FIXES.replace("size:S", "size:M"));
    commit(&checkout.dir, "an older fix plan");
    let base = git(&checkout.dir, &["rev-parse", "HEAD"]);
    let checkout = Checkout { base, ..checkout };
    checkout.write("plans/0.3.0-milk.yaml", "plan: 0.3.0-milk\ntitle: Milk\nissues:\n  - {key: add, title: Add, scope: [Sources/Milk/], accept: [x]}\n");
    let (ok, text) = checkout.validate();
    // The warning is in the report. The text shows only changed plans in full.
    assert!(ok, "{text}");
    assert!(!text.contains("ERROR"), "{text}");
}

#[test]
fn deleting_a_merged_plan_fails() {
    let checkout = Checkout::new("delete");
    fs::remove_file(checkout.dir.join("plans/0.2.0-fixes.yaml")).unwrap();
    let (ok, text) = checkout.validate();
    assert!(!ok, "{text}");
    assert!(text.contains("ERROR plans/0.2.0-fixes.yaml: is deleted, but a merged plan stays"), "{text}");
}

#[test]
fn renaming_a_merged_plan_fails() {
    let checkout = Checkout::new("rename");
    git(&checkout.dir, &["mv", "plans/0.2.0-fixes.yaml", "plans/0.2.0-fixes-2.yaml"]);
    checkout.write("plans/0.2.0-fixes-2.yaml", &FIXES.replace("0.2.0-fixes", "0.2.0-fixes-2"));
    let (ok, text) = checkout.validate();
    assert!(!ok, "{text}");
    assert!(text.contains("ERROR plans/0.2.0-fixes.yaml: is renamed to plans/0.2.0-fixes-2.yaml"), "{text}");
}

#[test]
fn deleting_a_file_that_is_not_a_plan_passes() {
    // Cards and other files under plans/ have an owner, who reviews their change.
    let checkout = Checkout::new("delete-card");
    fs::remove_file(checkout.dir.join("plans/0.2.0-water.md")).unwrap();
    fs::remove_file(checkout.dir.join("plans/README.md")).unwrap();
    let (ok, text) = checkout.validate();
    assert!(ok, "{text}");
}

#[test]
fn a_base_commit_that_cant_be_read_fails() {
    let checkout = Checkout { base: "0123456789abcdef0123456789abcdef01234567".into(), ..Checkout::new("unknown-base") };
    let (ok, text) = checkout.validate();
    assert!(!ok, "{text}");
    assert!(text.contains("could not diff against 0123456789abcdef0123456789abcdef01234567, so deleted plans can't be listed"), "{text}");
}
