//! What the engine checks in an acceptance flow without running it.
//!
//! Maestro itself judges whether a flow passes. These checks only keep the
//! gate deterministic and the accessibility IDs under contract.

use std::path::Path;

use serde_json::Value;

/// Commands that may not appear in a flow. AI commands would put an LLM in
/// the verify gate, and scripts could do anything.
const FORBIDDEN: &[&str] = &["runScript", "evalScript"];

/// A plain file name inside a device's flow folder, safe to hand to a shell.
pub fn safe_name(file: &str) -> bool {
    let stem_ok = |name: &str| {
        !name.is_empty()
            && !name.starts_with('.')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    };
    (file.ends_with(".yaml") || file.ends_with(".yml")) && stem_ok(file)
}

/// The path of a flow in a device's folder, such as `.maestro/ipad`,
/// relative to the repository root.
pub fn path_in(folder: &str, file: &str) -> String {
    format!("{folder}/{file}")
}

/// The value of one attribute in the inside of an XML start tag, with the
/// usual entities read back.
pub(crate) fn attribute(tag: &str, key: &str) -> Option<String> {
    let mut rest = tag;
    loop {
        let equals = rest.find('=')?;
        let name = rest[..equals].trim();
        rest = rest[equals + 1..].trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let end = rest[1..].find(quote)? + 1;
        if name == key {
            return Some(unescape(&rest[1..end]));
        }
        rest = &rest[end + 1..];
    }
}

/// XML text with the usual entities read back.
pub(crate) fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// Where `verify.sh` leaves Maestro's JUnit report, relative to the worktree.
pub const REPORT: &str = "build/verify/report.xml";

/// The flows a Maestro JUnit report says failed, by the names it gives them:
/// each `<testcase>` whose `status` is there and isn't `SUCCESS`, or that
/// holds a `<failure` or an `<error`. A report cut short gives what it has.
pub fn failed_in_report(xml: &str) -> Vec<String> {
    let mut failed: Vec<String> = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find("<testcase") {
        rest = &rest[at + "<testcase".len()..];
        // Not another element whose name starts the same way.
        if !rest.starts_with(|c: char| c.is_whitespace() || c == '/' || c == '>') {
            continue;
        }
        // The start tag ends at the first `>` outside quotes.
        let mut quote = None;
        let Some(close) = rest.char_indices().find_map(|(i, c)| match (quote, c) {
            (None, '"' | '\'') => {
                quote = Some(c);
                None
            }
            (Some(open), _) if c == open => {
                quote = None;
                None
            }
            (None, '>') => Some(i),
            _ => None,
        }) else {
            break;
        };
        let tag = &rest[..close];
        rest = &rest[close + 1..];
        let body = if tag.ends_with('/') {
            ""
        } else {
            let end = rest.find("</testcase").unwrap_or(rest.len());
            let body = &rest[..end];
            rest = &rest[end..];
            body
        };
        let attributes = tag.trim_end_matches('/');
        let Some(name) = attribute(attributes, "name") else { continue };
        let status_failed = attribute(attributes, "status").is_some_and(|status| status != "SUCCESS");
        if (status_failed || body.contains("<failure") || body.contains("<error")) && !failed.contains(&name) {
            failed.push(name);
        }
    }
    failed
}

/// The `name:` in a flow's first document, which Maestro reports it by.
pub(crate) fn flow_name(text: &str) -> Option<String> {
    let documents = crate::yaml::documents(text).ok()?;
    documents.first()?.get("name")?.as_str().map(|name| name.trim().to_string())
}

/// The flows directly in `<worktree>/<folder>/` that a report named, as repo
/// paths, and the names that match none. A name matches a file by its name
/// without the extension, or by the flow's `name:`. Only files that pass
/// `safe_name` count, because the paths go into a shell command.
pub fn files_named(worktree: &Path, folder: &str, names: &[String]) -> (Vec<String>, Vec<String>) {
    let dir = worktree.join(folder);
    let mut files: Vec<(String, Option<String>)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .filter(|file| safe_name(file) && dir.join(file).is_file())
        .map(|file| {
            let name = std::fs::read_to_string(dir.join(&file)).ok().and_then(|text| flow_name(&text));
            (file, name)
        })
        .collect();
    files.sort();
    let (mut paths, mut unmatched): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for name in names {
        let wanted = name.trim();
        let mut found = false;
        for (file, flow) in &files {
            let stem = file.rsplit_once('.').map_or(file.as_str(), |(stem, _)| stem);
            if stem == wanted || flow.as_deref() == Some(wanted) {
                found = true;
                let path = path_in(folder, file);
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
        if !found && !unmatched.contains(name) {
            unmatched.push(name.clone());
        }
    }
    (paths, unmatched)
}

/// The folder every Maestro flow is under.
const MAESTRO: &str = ".maestro";

/// The flow files a text such as a flow change request names, as repo paths,
/// each once and in order: a path to a flow under `.maestro/`, or a flow's
/// bare file name, taken as a file in `folder`. A path whose folders climb
/// out of `.maestro/` or are hidden never counts.
pub fn named_in(text: &str, folder: &str) -> Vec<String> {
    let safe_folder = |part: &str| !part.is_empty() && !part.starts_with('.') && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    let mut paths: Vec<String> = Vec::new();
    for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))) {
        // A sentence may end right after a name.
        let word = word.trim_start_matches("./").trim_end_matches('.');
        let path = if word.contains('/') { word.to_string() } else { path_in(folder, word) };
        let Some((dir, file)) = path.rsplit_once('/') else {
            continue;
        };
        let mut folders = dir.split('/');
        let inside = folders.next() == Some(MAESTRO) && folders.all(safe_folder);
        if inside && safe_name(file) && !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// `<part>.<part>[.<part>...]`, lowercase, words inside a part joined by `-`.
pub fn valid_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

fn forbidden(name: &str) -> bool {
    name.ends_with("WithAI") || FORBIDDEN.contains(&name)
}

fn walk(value: &Value, ids: &mut Vec<String>, banned: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                if forbidden(key) && !banned.contains(key) {
                    banned.push(key.clone());
                }
                match inner {
                    Value::String(id) if key == "id" => {
                        if !ids.contains(id) {
                            ids.push(id.clone());
                        }
                    }
                    _ => walk(inner, ids, banned),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                // A command with no arguments is a bare string in the list.
                if let Value::String(command) = item {
                    if forbidden(command) && !banned.contains(command) {
                        banned.push(command.clone());
                    }
                }
                walk(item, ids, banned);
            }
        }
        _ => {}
    }
}

#[derive(Debug)]
pub struct Flow {
    /// Every accessibility ID the flow looks for, in order of first use.
    pub ids: Vec<String>,
    /// Forbidden commands the flow uses.
    pub banned: Vec<String>,
}

/// Reads a flow file: a config document, then a list of commands.
pub fn read(text: &str) -> Result<Flow, String> {
    let documents = crate::yaml::documents(text).map_err(|e| format!("not valid YAML: {e}"))?;
    let [config, commands] = documents.as_slice() else {
        return Err(format!("a flow has two YAML documents (config, then commands), but this file has {}", documents.len()));
    };
    if config.get("appId").and_then(Value::as_str).is_none_or(|id| id.trim().is_empty()) {
        return Err("the first document needs an appId".into());
    }
    if commands.as_array().is_none_or(|list| list.is_empty()) {
        return Err("the second document must be a non-empty list of commands".into());
    }
    let mut ids = Vec::new();
    let mut banned = Vec::new();
    walk(commands, &mut ids, &mut banned);
    Ok(Flow { ids, banned })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLOW: &str = "
# Covers: adding a todo
appId: com.example.todotrial
---
- launchApp:
    clearState: true
- tapOn:
    id: \"todo.add.button\"
- inputText: \"Buy milk\"
- tapOn: { id: todo.add.save }
- assertVisible: \"Buy milk\"
- assertVisible:
    id: \"todo.add.button\"
";

    #[test]
    fn ids_are_collected_once_in_order() {
        let flow = read(FLOW).unwrap();
        assert_eq!(flow.ids, vec!["todo.add.button", "todo.add.save"]);
        assert!(flow.banned.is_empty());
    }

    #[test]
    fn ai_and_script_commands_are_found() {
        let text = format!("{FLOW}- assertWithAI:\n    assertion: the list looks right\n- assertNoDefectsWithAI\n- runScript: steal.js\n");
        let flow = read(&text).unwrap();
        assert_eq!(flow.banned, vec!["assertWithAI", "assertNoDefectsWithAI", "runScript"]);
    }

    #[test]
    fn malformed_flows_are_rejected() {
        assert!(read("- launchApp\n").unwrap_err().contains("two YAML documents"));
        assert!(read("name: x\n---\n- launchApp\n").unwrap_err().contains("appId"));
        assert!(read("appId: a.b\n---\n[]\n").unwrap_err().contains("non-empty list"));
        assert!(read("appId: [\n---\n- launchApp\n").unwrap_err().contains("not valid YAML"));
    }

    #[test]
    fn failed_flows_come_from_a_maestro_junit_report() {
        let report = r#"<?xml version='1.0' encoding='UTF-8'?>
<testsuites>
  <testsuite name="Test Suite" device="iPhone 17" tests="3" failures="2">
    <testcase id="a" name="a" classname="a" time="1.0" status="SUCCESS"/>
    <testcase classname="b" id="b" name="b" time="2.0">
      <failure>Element not found: Id matching regex: a.b</failure>
    </testcase>
    <testcase id="c" name="c" classname="c" time="0.5" status="ERROR"/>
  </testsuite>
</testsuites>
"#;
        assert_eq!(failed_in_report(report), vec!["b", "c"]);
        assert_eq!(failed_in_report(""), Vec::<String>::new());
    }

    #[test]
    fn failed_names_map_to_flow_files_by_stem_or_name() {
        let dir = std::env::temp_dir().join(format!("factory-flows-named-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".maestro")).unwrap();
        std::fs::write(dir.join(".maestro/b.yaml"), "appId: a.b\n---\n- launchApp\n").unwrap();
        std::fs::write(dir.join(".maestro/x.yaml"), "appId: a.b\nname: Swipe back\n---\n- launchApp\n").unwrap();
        let names = ["b", "Swipe back", "gone"].map(String::from);
        let (paths, unmatched) = files_named(&dir, ".maestro", &names);
        assert_eq!(paths, vec![".maestro/b.yaml", ".maestro/x.yaml"]);
        assert_eq!(unmatched, vec!["gone"]);
        // A file whose name is unsafe in a shell command is never matched.
        std::fs::write(dir.join(".maestro/it's.yaml"), "appId: a.b\n---\n- launchApp\n").unwrap();
        assert_eq!(files_named(&dir, ".maestro", &["it's".to_string()]), (Vec::new(), vec!["it's".to_string()]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_names_map_to_flow_files_in_the_devices_folder_only() {
        let dir = std::env::temp_dir().join(format!("factory-flows-named-ipad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".maestro/ipad")).unwrap();
        std::fs::write(dir.join(".maestro/a.yaml"), "appId: a.b\n---\n- launchApp\n").unwrap();
        std::fs::write(dir.join(".maestro/ipad/b.yaml"), "appId: a.b\nname: Swipe back\n---\n- launchApp\n").unwrap();
        let names = ["b", "Swipe back", "a"].map(String::from);
        let (paths, unmatched) = files_named(&dir, ".maestro/ipad", &names);
        // Found by its stem and by its name, once. The iPhone's flow is not the iPad's.
        assert_eq!(paths, vec![".maestro/ipad/b.yaml"]);
        assert_eq!(unmatched, vec!["a"]);
        assert_eq!(path_in(".maestro/ipad", "b.yaml"), ".maestro/ipad/b.yaml");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_request_names_flow_files_by_path_or_by_file_name() {
        // As the developer asked on BLNK-Swipe #231, then a second flow by
        // its name and an iPad flow, each once.
        let request = "`.maestro/0.2.0_edit_screenshots.yaml`: before the `tapOn` for `edit.tools.row` with text \"Screenshots.*\", add a scroll. collect_0.2.1_edit_done.yaml may need the same, and so may ./.maestro/ipad/b.yml. Nothing else in .maestro/0.2.0_edit_screenshots.yaml.";
        assert_eq!(
            named_in(request, ".maestro"),
            vec![".maestro/0.2.0_edit_screenshots.yaml", ".maestro/collect_0.2.1_edit_done.yaml", ".maestro/ipad/b.yml"]
        );
        // A bare name is a file in the device's folder.
        assert_eq!(named_in("a.yaml: drop the last assertion", ".maestro/ipad"), vec![".maestro/ipad/a.yaml"]);
        // Nothing outside .maestro/, nothing that climbs out of it or hides in
        // it, and nothing that isn't a flow file.
        let elsewhere = "Sources/A.yaml, .maestro/../verify.yaml, .maestro/.hidden/a.yaml, .maestro//a.yaml, AGENTS.md, edit.tools.row, .maestro/";
        assert_eq!(named_in(elsewhere, ".maestro"), Vec::<String>::new());
        assert_eq!(named_in("a.yaml", "UITests"), Vec::<String>::new());
    }

    #[test]
    fn names_and_ids_follow_the_rules() {
        assert!(safe_name("add_todo.yaml"));
        assert!(!safe_name("../add.yaml"));
        assert!(!safe_name("add todo.yaml"));
        assert!(!safe_name("add.yaml; rm -rf x"));
        assert!(!safe_name("notes.md"));
        assert!(valid_id("todo.list"));
        assert!(valid_id("settings.theme.dark-toggle"));
        assert!(!valid_id("todo"));
        assert!(!valid_id("Todo.Add"));
        assert!(!valid_id("todo..add"));
        assert!(!valid_id("todo.add button"));
    }
}
