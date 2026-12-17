//! `factory repo init`: repository settings a template can't carry.
//!
//! Every step converges, so running it again on an existing repo is safe.
//! It ends with a preflight that reads each setting back from GitHub.
//!
//! `main` asks for the owner's review through CODEOWNERS, which leaves fix
//! plans without an owner, so they merge once `plan-validate` passes. That
//! rule is set only once CODEOWNERS reads back from `main`. Until then, and
//! always in an organization's repository, `main` needs 1 approval.

use crate::gh::{self, ApiError};
use crate::labels::{is_marker_label, LABELS};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

/// `main`'s review rule once CODEOWNERS is on `main`: the owner reviews
/// every file but fix plans.
const RS_MAIN_REVIEW: &str = "main: pull request, code owner review";
/// `main`'s review rule before that, and in an organization's repository.
/// `repo init` renames the one review ruleset between the two names.
const RS_MAIN_REVIEW_ONE: &str = "main: pull request with 1 approval";
const REVIEW_NAMES: &[&str] = &[RS_MAIN_REVIEW, RS_MAIN_REVIEW_ONE];
const RS_MAIN_GUARD: &str = "main: no force push, no deletion, plan-validate";
const RS_DEV_GUARD: &str = "dev: no force push, no deletion";

/// The check `plan-validate.yml` reports. The job name must match.
pub const REQUIRED_CHECK: &str = "plan-validate";
/// GitHub Actions' app ID, so no other app can report the required check.
const ACTIONS_APP_ID: u64 = 15368;

const WORKFLOWS: &[&str] = &[".github/workflows/plan-validate.yml", ".github/workflows/plan-create.yml"];

/// Where `repo init` writes the code owners. GitHub looks here first.
const CODEOWNERS: &str = ".github/CODEOWNERS";
/// The branch of the pull request that brings CODEOWNERS to an existing `main`.
const CODEOWNERS_BRANCH: &str = "chore/codeowners";
const CODEOWNERS_TITLE: &str = "chore: add CODEOWNERS so fix plans merge on plan-validate";

/// What `.github/CODEOWNERS` on `main` holds. A pull request reads the copy
/// on its base branch. The last matching line wins, and a line with no
/// owner leaves its files without one. So a pull request that changes only
/// fix plans needs no approval, and any other file needs the owner's.
fn codeowners(owner: &str) -> String {
    format!("# Everything on main needs the owner's review, except fix plans.\n* @{owner}\n/plans/*-fixes*.yaml\n")
}

/// How `main` reviews pull requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Review {
    /// Every pull request needs 1 approval, which the owner may bypass.
    OneApproval,
    /// A pull request needs the owner's approval only when it changes a file
    /// CODEOWNERS gives an owner. It must be on `main` first.
    CodeOwners,
}

impl Review {
    fn name(self) -> &'static str {
        match self {
            Review::OneApproval => RS_MAIN_REVIEW_ONE,
            Review::CodeOwners => RS_MAIN_REVIEW,
        }
    }
}

pub struct Options {
    /// `owner/name` of the repo to create or converge.
    pub repo: String,
    /// `owner/name` of the template repo.
    pub template: Option<String>,
    pub collaborators: Vec<String>,
    pub description: Option<String>,
    /// Secrets the workflows need. They are checked, never written.
    pub secrets: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone)]
pub struct Check {
    pub status: Status,
    pub name: String,
    pub detail: String,
}

fn step(message: &str) {
    println!("  {message}");
}

fn split(repo: &str) -> Result<(&str, &str)> {
    repo.split_once('/')
        .filter(|(owner, name)| !owner.is_empty() && !name.is_empty() && !name.contains('/'))
        .ok_or_else(|| anyhow!("'{repo}' must be written owner/name"))
}

/// The account that owns a repository, as its rules need it.
struct Owner {
    /// An organization can't be a code owner, only its people and teams can.
    /// Its repositories keep 1 approval on `main` and get no CODEOWNERS.
    org: bool,
    /// Who may bypass the review rule on a pull request.
    bypass: Value,
}

fn owner_of(login: &str) -> Result<Owner> {
    owner_from(login, &gh::api("GET", &format!("users/{login}"), None)?)
}

/// The owner of a personal repo may bypass the review rule on a pull
/// request, and in an organization the admin role may.
fn owner_from(login: &str, account: &Value) -> Result<Owner> {
    if account.get("type").and_then(Value::as_str) == Some("Organization") {
        let bypass = json!({ "actor_id": 5, "actor_type": "RepositoryRole", "bypass_mode": "pull_request" });
        return Ok(Owner { org: true, bypass });
    }
    let id = account.get("id").and_then(Value::as_u64).ok_or_else(|| anyhow!("no id for user {login}"))?;
    Ok(Owner { org: false, bypass: json!({ "actor_id": id, "actor_type": "User", "bypass_mode": "pull_request" }) })
}

fn rulesets(bypass: &Value, review: Review) -> Vec<Value> {
    let branch = |name: &str| json!({ "ref_name": { "include": [format!("refs/heads/{name}")], "exclude": [] } });
    // With code owners, only an owned file needs an approval. GitHub asks for
    // one on the latest push whenever require_last_push_approval is on, even
    // at 0 approvals, so it is off there. Stale approvals are still dismissed.
    let (approvals, code_owners, last_push) = match review {
        Review::OneApproval => (1, false, true),
        Review::CodeOwners => (0, true, false),
    };
    vec![
        json!({
            "name": review.name(),
            "target": "branch",
            "enforcement": "active",
            "bypass_actors": [bypass],
            "conditions": branch("main"),
            "rules": [{
                "type": "pull_request",
                "parameters": {
                    "required_approving_review_count": approvals,
                    "dismiss_stale_reviews_on_push": true,
                    "require_last_push_approval": last_push,
                    "require_code_owner_review": code_owners,
                    "required_review_thread_resolution": false,
                    "allowed_merge_methods": ["merge", "squash", "rebase"]
                }
            }]
        }),
        // No bypass here: not even the owner merges a plan that fails validation.
        json!({
            "name": RS_MAIN_GUARD,
            "target": "branch",
            "enforcement": "active",
            "bypass_actors": [],
            "conditions": branch("main"),
            "rules": [
                { "type": "non_fast_forward" },
                { "type": "deletion" },
                {
                    "type": "required_status_checks",
                    "parameters": {
                        "strict_required_status_checks_policy": false,
                        "do_not_enforce_on_create": false,
                        "required_status_checks": [{ "context": REQUIRED_CHECK, "integration_id": ACTIONS_APP_ID }]
                    }
                }
            ]
        }),
        json!({
            "name": RS_DEV_GUARD,
            "target": "branch",
            "enforcement": "active",
            "bypass_actors": [],
            "conditions": branch("dev"),
            "rules": [{ "type": "non_fast_forward" }, { "type": "deletion" }]
        }),
    ]
}

/// The rulesets that hold the rule `wanted` names, as id and name: the one
/// by that name first, then the review ruleset under its other name.
fn matching(summaries: &[Value], wanted: &str) -> Vec<(u64, String)> {
    let names: &[&str] = if REVIEW_NAMES.contains(&wanted) { REVIEW_NAMES } else { &[] };
    let mut found: Vec<(u64, String)> = summaries
        .iter()
        .filter_map(|r| Some((r.get("id")?.as_u64()?, r.get("name")?.as_str()?.to_string())))
        .filter(|(_, name)| name == wanted || names.contains(&name.as_str()))
        .collect();
    found.sort_by_key(|(_, name)| name != wanted);
    found
}

/// What differs between a ruleset as `repo init` sets it and as GitHub has it.
fn ruleset_problems(wanted: &Value, live: &Value) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    if live.get("enforcement").and_then(Value::as_str) != Some("active") {
        problems.push(format!("enforcement is {}", live["enforcement"]));
    }
    if live.pointer("/conditions/ref_name/include") != wanted.pointer("/conditions/ref_name/include") {
        problems.push("targets a different branch".into());
    }
    let live_rules = live.get("rules").and_then(Value::as_array).cloned().unwrap_or_default();
    for rule in wanted["rules"].as_array().into_iter().flatten() {
        let kind = rule["type"].as_str().unwrap_or_default();
        let Some(found) = has_rule(&live_rules, kind) else {
            problems.push(format!("rule {kind} is missing"));
            continue;
        };
        // Every parameter we set must read back with the same value.
        for (param, value) in rule.get("parameters").and_then(Value::as_object).into_iter().flatten() {
            let got = found.pointer(&format!("/parameters/{param}"));
            let same = match (param.as_str(), got) {
                ("required_status_checks", Some(got)) => got.pointer("/0/context") == value.pointer("/0/context"),
                (_, got) => got == Some(value),
            };
            if !same {
                problems.push(format!("{kind}.{param} is {}", got.unwrap_or(&Value::Null)));
            }
        }
    }
    let wanted_bypass = wanted["bypass_actors"].as_array().cloned().unwrap_or_default();
    let live_bypass = live.get("bypass_actors").and_then(Value::as_array).cloned().unwrap_or_default();
    if wanted_bypass != live_bypass {
        problems.push(format!("bypass list is {}", Value::Array(live_bypass)));
    }
    problems
}

/// Where CODEOWNERS stands on `main`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum OnMain {
    Missing,
    /// There, but not what `repo init` writes.
    Differs,
    /// What `repo init` writes, but GitHub skips these lines.
    Skipped(Vec<String>),
    /// What `repo init` writes, and GitHub reads every line.
    Ready,
}

fn on_main(found: Option<&str>, wanted: &str, errors: &[String]) -> OnMain {
    match found {
        None => OnMain::Missing,
        Some(sha) if sha != wanted => OnMain::Differs,
        Some(_) if !errors.is_empty() => OnMain::Skipped(errors.to_vec()),
        Some(_) => OnMain::Ready,
    }
}

/// The blob sha of a file on a branch, or None when it isn't there.
fn file_sha(repo: &str, branch: &str, path: &str) -> Result<Option<String>> {
    let found = exists(gh::api("GET", &format!("repos/{repo}/contents/{path}?ref={}", gh::encode(branch)), None))?;
    Ok(found.and_then(|file| file.get("sha").and_then(Value::as_str).map(str::to_string)))
}

/// The CODEOWNERS lines GitHub skips on `main`, each as "line N: why".
/// Skipping the `*` line would leave every file without an owner.
fn codeowners_errors(repo: &str) -> Result<Vec<String>> {
    let reply = exists(gh::api("GET", &format!("repos/{repo}/codeowners/errors?ref=main"), None))?;
    Ok(reply.as_ref().map(describe_codeowners_errors).unwrap_or_default())
}

fn describe_codeowners_errors(reply: &Value) -> Vec<String> {
    reply
        .get("errors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|e| {
            let line = e.get("line").and_then(Value::as_u64).unwrap_or(0);
            let kind = e.get("kind").and_then(Value::as_str).unwrap_or("error");
            format!("line {line}: {kind}")
        })
        .collect()
}

/// CODEOWNERS on `main`, read back from GitHub.
fn codeowners_on_main(repo: &str, wanted_sha: &str) -> Result<OnMain> {
    let found = file_sha(repo, "main", CODEOWNERS)?;
    let errors = if found.is_some() { codeowners_errors(repo)? } else { Vec::new() };
    Ok(on_main(found.as_deref(), wanted_sha, &errors))
}

/// The open pull request from the CODEOWNERS branch into `main`.
fn codeowners_pull_request(repo: &str, owner: &str) -> Result<Option<u64>> {
    let open = gh::api_list(&format!("repos/{repo}/pulls?state=open&base=main&head={owner}:{CODEOWNERS_BRANCH}"))?;
    Ok(open.first().and_then(|pr| pr.get("number")).and_then(Value::as_u64))
}

/// A commit that sets one file on top of `parent`, made through GitHub. No
/// branch moves.
fn commit_file(repo: &str, parent: &str, path: &str, text: &str, message: &str) -> Result<String> {
    let tree = gh::api("GET", &format!("repos/{repo}/git/commits/{parent}"), None)?
        .pointer("/tree/sha")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("no tree for {repo} {parent}"))?
        .to_string();
    let entry = json!({ "path": path, "mode": "100644", "type": "blob", "content": text });
    let tree = gh::api("POST", &format!("repos/{repo}/git/trees"), Some(&json!({ "base_tree": tree, "tree": [entry] })))?;
    let tree = tree.get("sha").and_then(Value::as_str).ok_or_else(|| anyhow!("GitHub made no tree"))?;
    let commit = gh::api("POST", &format!("repos/{repo}/git/commits"), Some(&json!({ "message": message, "tree": tree, "parents": [parent] })))?;
    Ok(commit.get("sha").and_then(Value::as_str).ok_or_else(|| anyhow!("GitHub made no commit"))?.to_string())
}

/// Where the pull request that brings CODEOWNERS to `main` stands.
enum Proposal {
    Open(u64),
    /// The branch is there with no open pull request. It is left alone.
    StaleBranch,
}

/// Finds or opens the pull request that brings CODEOWNERS to `main`. It
/// never merges it: the owner does. `main`'s rules refuse a direct commit.
fn propose_codeowners(repo: &str, owner: &str, text: &str, sha: &str) -> Result<Proposal> {
    let branch = CODEOWNERS_BRANCH;
    let reference = exists(gh::api("GET", &format!("repos/{repo}/git/ref/heads/{branch}"), None))?;
    if let Some(number) = codeowners_pull_request(repo, owner)? {
        if file_sha(repo, branch, CODEOWNERS)?.as_deref() != Some(sha) {
            let head = reference.as_ref().and_then(|r| r.pointer("/object/sha")).and_then(Value::as_str);
            let head = head.ok_or_else(|| anyhow!("pull request #{number} has no {branch} branch"))?;
            let commit = commit_file(repo, head, CODEOWNERS, text, CODEOWNERS_TITLE)?;
            // Not forced: if the branch moved meanwhile, this fails, and running it again is safe.
            gh::api("PATCH", &format!("repos/{repo}/git/refs/heads/{branch}"), Some(&json!({ "sha": commit, "force": false })))?;
        }
        return Ok(Proposal::Open(number));
    }
    if reference.is_some() {
        return Ok(Proposal::StaleBranch);
    }
    let main = gh::api("GET", &format!("repos/{repo}/git/ref/heads/main"), None)?;
    let main = main.pointer("/object/sha").and_then(Value::as_str).ok_or_else(|| anyhow!("no commit for {repo} main"))?;
    let commit = commit_file(repo, main, CODEOWNERS, text, CODEOWNERS_TITLE)?;
    gh::api("POST", &format!("repos/{repo}/git/refs"), Some(&json!({ "ref": format!("refs/heads/{branch}"), "sha": commit })))?;
    let body = format!(
        "Adds `{CODEOWNERS}` to `main`. It makes the owner the code owner of every file but fix plans (`plans/*-fixes*.yaml`).\n\n\
         Merge it as a merge commit, bypassing the approval. Then run `factory repo init {repo}` again: it switches `main`'s review rule from 1 approval to code owner review, so a fix plan merges once `plan-validate` passes and every other change still needs the owner.\n"
    );
    let request = json!({ "title": CODEOWNERS_TITLE, "head": branch, "base": "main", "body": body });
    let reply = gh::api("POST", &format!("repos/{repo}/pulls"), Some(&request))?;
    let number = reply.get("number").and_then(Value::as_u64).ok_or_else(|| anyhow!("GitHub opened no pull request"))?;
    // Best-effort, as on every pull request factory makes.
    let _ = gh::api("POST", &format!("repos/{repo}/issues/{number}/labels"), Some(&json!({ "labels": [crate::labels::FACTORY] })));
    Ok(Proposal::Open(number))
}

/// Why this account can't check or converge the repo, when it isn't an admin
/// of it. The bypass list, invitations, Actions settings and secrets are
/// shown only to an admin, so an account with less would see half of them
/// and fail on the rest.
fn not_admin(repo: &str, info: &Value) -> Option<String> {
    let can = |what: &str| info.pointer(&format!("/permissions/{what}")).and_then(Value::as_bool) == Some(true);
    if can("admin") {
        return None;
    }
    let access = if can("maintain") {
        "maintain"
    } else if can("push") {
        "write"
    } else if can("triage") {
        "triage"
    } else {
        "read"
    };
    Some(format!(
        "{repo}: the account gh is using has {access} access, not admin. Some settings checked here (the rulesets' bypass list, invitations, Actions settings, secrets) are shown only to an admin. Run this as the repository's owner"
    ))
}

fn exists(result: Result<Value, ApiError>) -> Result<Option<Value>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.is(404) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn init(opts: &Options) -> Result<Vec<Check>> {
    let (owner, name) = split(&opts.repo)?;
    let repo = &opts.repo;
    println!("repo init {repo}");

    // 1. The repository itself.
    let created = if let Some(info) = exists(gh::api("GET", &format!("repos/{repo}"), None))? {
        if let Some(why) = not_admin(repo, &info) {
            bail!(why);
        }
        step("repository already exists, settings will be converged");
        false
    } else {
        let template = opts
            .template
            .as_deref()
            .ok_or_else(|| anyhow!("{repo} does not exist; pass --template owner/name to create it"))?;
        split(template)?;
        let mut request = json!({ "owner": owner, "name": name, "private": true, "include_all_branches": false });
        if let Some(description) = &opts.description {
            request["description"] = json!(description);
        }
        gh::api("POST", &format!("repos/{template}/generate"), Some(&request))
            .with_context(|| format!("creating {repo} from template {template}"))?;
        step(&format!("created private repository from {template}"));
        true
    };
    let account = owner_of(owner)?;
    let wanted_codeowners = codeowners(owner);
    let codeowners_sha = crate::skills::blob_sha(&wanted_codeowners)?;

    // 2. Branches. A repo made from a template fills in a moment later.
    // Until the copy lands, GitHub answers 409 "Git Repository is empty".
    let mut main_sha = None;
    for _ in 0..30 {
        match gh::api("GET", &format!("repos/{repo}/git/ref/heads/main"), None) {
            Ok(reference) => {
                main_sha = reference.pointer("/object/sha").and_then(Value::as_str).map(str::to_string);
                break;
            }
            Err(e) if e.is(404) || e.is(409) => std::thread::sleep(Duration::from_secs(2)),
            Err(e) => return Err(e.into()),
        }
    }
    let mut main_sha = main_sha.ok_or_else(|| anyhow!("{repo} has no main branch after 60 seconds"))?;

    // A new repository has no rules yet, so CODEOWNERS goes straight onto
    // main, before dev is cut from it and before the rulesets.
    if created && !account.org && file_sha(repo, "main", CODEOWNERS)?.as_deref() != Some(codeowners_sha.as_str()) {
        let commit = commit_file(repo, &main_sha, CODEOWNERS, &wanted_codeowners, CODEOWNERS_TITLE)?;
        gh::api("PATCH", &format!("repos/{repo}/git/refs/heads/main"), Some(&json!({ "sha": commit, "force": false })))?;
        main_sha = commit;
        step("wrote .github/CODEOWNERS to main");
    }

    if exists(gh::api("GET", &format!("repos/{repo}/git/ref/heads/dev"), None))?.is_none() {
        let request = json!({ "ref": "refs/heads/dev", "sha": main_sha });
        gh::api("POST", &format!("repos/{repo}/git/refs"), Some(&request))?;
        step("created branch dev from main");
    }
    gh::api("PATCH", &format!("repos/{repo}"), Some(&json!({ "default_branch": "dev" })))?;
    step("default branch is dev");

    // 3. CODEOWNERS on main decides how main reviews. Until it reads back
    // as written, every pull request into main keeps needing 1 approval:
    // with no owners, code owner review would ask for none at all.
    let review = if account.org {
        step("the owner is an organization, which can't be a code owner: no CODEOWNERS, and every pull request into main keeps needing 1 approval");
        Review::OneApproval
    } else {
        let pending = "Until then, every pull request into main keeps needing 1 approval";
        match codeowners_on_main(repo, &codeowners_sha)? {
            OnMain::Ready => {
                step("CODEOWNERS on main gives the owner every file but fix plans");
                Review::CodeOwners
            }
            OnMain::Skipped(lines) => {
                step(&format!("CODEOWNERS on main is as written, but GitHub skips {}. {pending}", lines.join(", ")));
                Review::OneApproval
            }
            state => {
                let what = if state == OnMain::Missing { "is missing" } else { "differs" };
                match propose_codeowners(repo, owner, &wanted_codeowners, &codeowners_sha)? {
                    Proposal::Open(number) => step(&format!(
                        "CODEOWNERS on main {what}: pull request #{number} brings it, for the owner to merge. {pending}. After the merge, run `factory repo init {repo}` again"
                    )),
                    Proposal::StaleBranch => step(&format!(
                        "CODEOWNERS on main {what}, and the branch {CODEOWNERS_BRANCH} has no open pull request. Delete the branch or open its pull request into main, then run `factory repo init {repo}` again. {pending}"
                    )),
                }
                Review::OneApproval
            }
        }
    };

    // 4. Rulesets, matched by name. The review ruleset is found under either
    // of its names and renamed in place, so main has only one.
    let current = gh::api_list(&format!("repos/{repo}/rulesets"))?;
    for ruleset in rulesets(&account.bypass, review) {
        let wanted = ruleset["name"].as_str().unwrap_or_default();
        let found = matching(&current, wanted);
        match found.first() {
            Some((id, _)) => gh::api("PUT", &format!("repos/{repo}/rulesets/{id}"), Some(&ruleset))?,
            None => gh::api("POST", &format!("repos/{repo}/rulesets"), Some(&ruleset))?,
        };
        for (id, name) in found.iter().skip(1) {
            gh::api("DELETE", &format!("repos/{repo}/rulesets/{id}"), None)?;
            step(&format!("removed ruleset \"{name}\", which \"{wanted}\" replaces"));
        }
        step(&format!("ruleset \"{wanted}\" is active"));
    }

    // 5. Collaborators. A new one gets an invitation to accept.
    for login in &opts.collaborators {
        let path = format!("repos/{repo}/collaborators/{}", gh::encode(login));
        let reply = gh::api("PUT", &path, Some(&json!({ "permission": "push" })))?;
        if reply.is_null() {
            step(&format!("{login} already has access"));
        } else {
            step(&format!("invited {login} with write access"));
        }
    }

    // 6. Labels.
    for label in LABELS {
        let request = json!({ "name": label.name, "color": label.color, "description": label.description });
        match gh::api("POST", &format!("repos/{repo}/labels"), Some(&request)) {
            Ok(_) => {}
            Err(e) if e.is(422) => {
                let path = format!("repos/{repo}/labels/{}", gh::encode(label.name));
                let update = json!({ "color": label.color, "description": label.description });
                gh::api("PATCH", &path, Some(&update))?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    step(&format!("{} labels are in place", LABELS.len()));

    // 7. Actions: on, read-only token by default, and it can't approve pull
    // requests, so a workflow can never supply the required approval.
    let actions = json!({ "enabled": true, "allowed_actions": "all" });
    gh::api("PUT", &format!("repos/{repo}/actions/permissions"), Some(&actions))?;
    let workflow = json!({ "default_workflow_permissions": "read", "can_approve_pull_request_reviews": false });
    gh::api("PUT", &format!("repos/{repo}/actions/permissions/workflow"), Some(&workflow))?;
    step("Actions enabled with a read-only default token");

    // 8. The skills people's sessions follow in the project, on the
    // default branch, where a checkout has them.
    match crate::skills::update(repo)? {
        None => step("factory skills already match this program's"),
        Some((commit, _)) => step(&format!("wrote the factory skills to the default branch, commit {}", &commit[..7.min(commit.len())])),
    }

    preflight(opts)
}

fn has_rule<'a>(rules: &'a [Value], kind: &str) -> Option<&'a Value> {
    rules.iter().find(|r| r.get("type").and_then(Value::as_str) == Some(kind))
}

/// Reads every setting back from GitHub. Nothing is changed.
pub fn preflight(opts: &Options) -> Result<Vec<Check>> {
    let (owner, _) = split(&opts.repo)?;
    let repo = &opts.repo;
    let mut checks: Vec<Check> = Vec::new();
    let mut add = |ok: bool, name: &str, detail: String| {
        let status = if ok { Status::Pass } else { Status::Fail };
        checks.push(Check { status, name: name.to_string(), detail });
    };

    let Some(info) = exists(gh::api("GET", &format!("repos/{repo}"), None))? else {
        bail!("{repo} does not exist or is not visible to this account");
    };
    if let Some(why) = not_admin(repo, &info) {
        bail!(why);
    }
    let private = info.get("private").and_then(Value::as_bool) == Some(true);
    add(private, "repository is private", format!("visibility: {}", info["visibility"].as_str().unwrap_or("?")));
    let default = info.get("default_branch").and_then(Value::as_str).unwrap_or("?");
    add(default == "dev", "default branch is dev", format!("default branch: {default}"));

    for branch in ["main", "dev"] {
        let found = exists(gh::api("GET", &format!("repos/{repo}/git/ref/heads/{branch}"), None))?.is_some();
        add(found, &format!("branch {branch} exists"), if found { "found".into() } else { "missing".into() });
    }

    // CODEOWNERS on main, which code owner review reads.
    let account = owner_of(owner)?;
    let review = if account.org {
        add(true, "CODEOWNERS", "not used: an organization can't be a code owner, so every pull request into main needs 1 approval".into());
        Review::OneApproval
    } else {
        let state = codeowners_on_main(repo, &crate::skills::blob_sha(&codeowners(owner))?)?;
        let proposal = if state == OnMain::Ready { None } else { codeowners_pull_request(repo, owner)? };
        for check in codeowners_checks(repo, &state, proposal) {
            add(check.status == Status::Pass, &check.name, check.detail);
        }
        Review::CodeOwners
    };

    // Rulesets as configured.
    let summaries = gh::api_list(&format!("repos/{repo}/rulesets"))?;
    for ruleset in &rulesets(&account.bypass, review) {
        let name = ruleset["name"].as_str().unwrap_or_default();
        let row = format!("ruleset \"{name}\"");
        let found = matching(&summaries, name);
        match found.first() {
            None => add(false, &row, "missing".into()),
            Some((_, other)) if other != name => add(
                false,
                &row,
                format!("missing: main still has \"{other}\". Once CODEOWNERS is on main, `factory repo init {repo}` switches it"),
            ),
            Some((id, _)) => {
                let live = gh::api("GET", &format!("repos/{repo}/rulesets/{id}"), None)?;
                let mut problems = ruleset_problems(ruleset, &live);
                for (_, other) in found.iter().skip(1) {
                    problems.push(format!("\"{other}\" is there too, and `factory repo init {repo}` removes it"));
                }
                let detail = if problems.is_empty() { format!("active, id {id}") } else { problems.join("; ") };
                add(problems.is_empty(), &row, detail);
            }
        }
    }

    // Rules as GitHub applies them to each branch. This is the proof they took.
    for (branch, kinds) in [
        ("main", vec!["pull_request", "non_fast_forward", "deletion", "required_status_checks"]),
        ("dev", vec!["non_fast_forward", "deletion"]),
    ] {
        let applied = gh::api_list(&format!("repos/{repo}/rules/branches/{branch}"))?;
        let missing: Vec<&str> = kinds.iter().copied().filter(|k| has_rule(&applied, k).is_none()).collect();
        let detail = if missing.is_empty() { kinds.join(", ") } else { format!("not applied: {}", missing.join(", ")) };
        add(missing.is_empty(), &format!("rules applied to {branch}"), detail);
    }

    // Collaborators.
    let members = gh::api_list(&format!("repos/{repo}/collaborators?affiliation=all"))?;
    let invited = gh::api_list(&format!("repos/{repo}/invitations"))?;
    let mut pending: Vec<String> = Vec::new();
    for login in &opts.collaborators {
        let is = |v: &Value, pointer: &str| {
            v.pointer(pointer).and_then(Value::as_str).is_some_and(|l| l.eq_ignore_ascii_case(login))
        };
        if let Some(member) = members.iter().find(|m| is(m, "/login")) {
            let can_push = member.pointer("/permissions/push").and_then(Value::as_bool) == Some(true);
            let role = member.get("role_name").and_then(Value::as_str).unwrap_or("?");
            add(can_push, &format!("{login} has write access"), format!("role: {role}"));
        } else if invited.iter().any(|i| is(i, "/invitee/login")) {
            pending.push(login.clone());
        } else {
            add(false, &format!("{login} has write access"), "not a collaborator and not invited".into());
        }
    }

    // Actions.
    let actions = gh::api("GET", &format!("repos/{repo}/actions/permissions"), None)?;
    let enabled = actions.get("enabled").and_then(Value::as_bool) == Some(true);
    add(enabled, "Actions enabled", format!("enabled: {enabled}"));
    let workflow = gh::api("GET", &format!("repos/{repo}/actions/permissions/workflow"), None)?;
    let token = workflow.get("default_workflow_permissions").and_then(Value::as_str).unwrap_or("?");
    let approves = workflow.get("can_approve_pull_request_reviews").and_then(Value::as_bool).unwrap_or(true);
    add(
        token == "read" && !approves,
        "Actions token is read-only and can't approve pull requests",
        format!("default: {token}, can approve: {approves}"),
    );

    // Workflow files, on the branch plan pull requests target.
    for file in WORKFLOWS {
        let found = exists(gh::api("GET", &format!("repos/{repo}/contents/{file}?ref=main"), None))?.is_some();
        add(found, &format!("{file} on main"), if found { "found".into() } else { "missing".into() });
    }

    // Labels.
    let live_labels = gh::api_list(&format!("repos/{repo}/labels"))?;
    checks.extend(label_checks(repo, &live_labels));

    // The skills people's sessions follow. Out of date warns: no run depends on them.
    let (status, name, detail) = match crate::skills::status(repo) {
        Ok((branch, drift)) if drift.is_empty() => (Status::Pass, format!("factory skills on {branch}"), "match this program's".to_string()),
        Ok((branch, drift)) => (Status::Warn, format!("factory skills on {branch}"), format!("{}. Run `factory skills update {repo}`", drift.describe())),
        Err(e) => (Status::Warn, "factory skills".to_string(), format!("could not compare: {e:#}")),
    };
    checks.push(Check { status, name, detail });

    // Things only a person can finish. These warn and don't fail.
    for login in pending {
        checks.push(Check {
            status: Status::Warn,
            name: format!("{login} has write access"),
            detail: "invited, not accepted yet".into(),
        });
    }
    if !opts.secrets.is_empty() {
        let reply = gh::api("GET", &format!("repos/{repo}/actions/secrets"), None)?;
        let names: Vec<&str> = reply
            .get("secrets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|s| s.get("name").and_then(Value::as_str))
            .collect();
        for secret in &opts.secrets {
            let found = names.contains(&secret.as_str());
            checks.push(Check {
                status: if found { Status::Pass } else { Status::Warn },
                name: format!("secret {secret}"),
                detail: if found { "set".into() } else { "missing; add it in the repository settings".into() },
            });
        }
    }

    Ok(checks)
}

/// The CODEOWNERS rows of a preflight for a person's repository. Both fail
/// until the file on `main` is what `repo init` writes and GitHub reads
/// every line, since until then main needs 1 approval for everything.
fn codeowners_checks(repo: &str, state: &OnMain, proposal: Option<u64>) -> Vec<Check> {
    let check = |ok: bool, name: &str, detail: String| Check {
        status: if ok { Status::Pass } else { Status::Fail },
        name: name.to_string(),
        detail,
    };
    let file = format!("{CODEOWNERS} on main");
    let lines = "CODEOWNERS lines GitHub reads";
    let next = match proposal {
        Some(number) => format!("The owner merges pull request #{number}, then runs `factory repo init {repo}` again"),
        None => format!("Run `factory repo init {repo}`"),
    };
    match state {
        OnMain::Missing => vec![check(false, &file, format!("missing. {next}"))],
        OnMain::Differs => vec![check(false, &file, format!("differs from what `factory repo init` writes. {next}"))],
        OnMain::Skipped(skipped) => vec![check(true, &file, "as written".into()), check(false, lines, format!("skips {}", skipped.join(", ")))],
        OnMain::Ready => vec![check(true, &file, "as written".into()), check(true, lines, "every line".into())],
    }
}

/// The label rows of a preflight, from the labels the repository has.
/// A missing `factory`, `collected` or `follow-up` label only warns: no run
/// depends on it.
fn label_checks(repo: &str, live: &[Value]) -> Vec<Check> {
    let missing = |marker: bool| -> Vec<&str> {
        LABELS
            .iter()
            .map(|l| l.name)
            .filter(|name| is_marker_label(name) == marker)
            .filter(|name| !live.iter().any(|l| l.get("name").and_then(Value::as_str) == Some(name)))
            .collect()
    };
    let (needed, markers) = (missing(false), missing(true));
    let mut checks = vec![if needed.is_empty() {
        Check { status: Status::Pass, name: "labels".into(), detail: format!("{} present", LABELS.len() - markers.len()) }
    } else {
        Check { status: Status::Fail, name: "labels".into(), detail: format!("missing: {}", needed.join(", ")) }
    }];
    if !markers.is_empty() {
        checks.push(Check {
            status: Status::Warn,
            name: "labels".into(),
            detail: format!("missing: {}. Run `factory repo init {repo}` again", markers.join(", ")),
        });
    }
    checks
}

pub fn passed(checks: &[Check]) -> bool {
    checks.iter().all(|c| c.status != Status::Fail)
}

pub fn report(repo: &str, checks: &[Check]) -> String {
    let mut out = format!("preflight {repo}\n");
    for check in checks {
        let tag = match check.status {
            Status::Pass => "PASS",
            Status::Warn => "WARN",
            Status::Fail => "FAIL",
        };
        out.push_str(&format!("  {tag}  {:<58} {}\n", check.name, check.detail));
    }
    let count = |s: Status| checks.iter().filter(|c| c.status == s).count();
    out.push_str(&format!(
        "preflight {}: {} passed, {} warnings, {} failed\n",
        if passed(checks) { "passed" } else { "FAILED" },
        count(Status::Pass),
        count(Status::Warn),
        count(Status::Fail)
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_admin_may_check_or_converge_a_repo() {
        let owner = json!({ "permissions": { "admin": true, "maintain": true, "push": true, "triage": true, "pull": true } });
        assert_eq!(not_admin("o/r", &owner), None);
        let agent = json!({ "permissions": { "admin": false, "maintain": false, "push": true, "triage": true, "pull": true } });
        let why = not_admin("o/r", &agent).unwrap();
        assert!(why.contains("write access, not admin"), "{why}");
        assert!(why.contains("owner"), "{why}");
        let reader = json!({ "permissions": { "admin": false, "pull": true } });
        assert!(not_admin("o/r", &reader).unwrap().contains("read access"));
        // A reply without permissions, as GitHub gives to no login at all.
        assert!(not_admin("o/r", &json!({})).is_some());
    }

    /// The labels GitHub lists for a repo that has every label but `skip`.
    fn live_labels(skip: &[&str]) -> Vec<Value> {
        LABELS.iter().filter(|l| !skip.contains(&l.name)).map(|l| json!({ "name": l.name })).collect()
    }

    #[test]
    fn a_repo_without_the_factory_and_collected_labels_warns_and_passes() {
        let checks = label_checks("o/r", &live_labels(&["factory", "collected"]));
        let warnings: Vec<&Check> = checks.iter().filter(|c| c.status == Status::Warn).collect();
        assert_eq!(warnings.len(), 1, "{checks:?}");
        assert_eq!(warnings[0].detail, "missing: factory, collected. Run `factory repo init o/r` again");
        assert!(passed(&checks), "{checks:?}");

        // A repo made before the engine filed follow-ups.
        let checks = label_checks("o/r", &live_labels(&["follow-up"]));
        assert_eq!(checks.iter().filter(|c| c.status == Status::Warn).map(|c| c.detail.as_str()).collect::<Vec<_>>(), vec!["missing: follow-up. Run `factory repo init o/r` again"]);
        assert!(passed(&checks), "{checks:?}");

        let complete = label_checks("o/r", &live_labels(&[]));
        assert!(complete.iter().all(|c| c.status == Status::Pass), "{complete:?}");
    }

    fn user() -> Owner {
        owner_from("jae", &json!({ "type": "User", "id": 42 })).unwrap()
    }

    fn review_parameters(review: Review) -> Value {
        let all = rulesets(&user().bypass, review);
        assert_eq!(all[0]["name"], review.name());
        all[0]["rules"][0]["parameters"].clone()
    }

    #[test]
    fn code_owner_review_asks_for_no_approval_but_the_owners() {
        assert_eq!(
            review_parameters(Review::CodeOwners),
            json!({
                "required_approving_review_count": 0,
                "dismiss_stale_reviews_on_push": true,
                "require_last_push_approval": false,
                "require_code_owner_review": true,
                "required_review_thread_resolution": false,
                "allowed_merge_methods": ["merge", "squash", "rebase"]
            })
        );
        // Until CODEOWNERS is on main, and in an organization's repository.
        assert_eq!(
            review_parameters(Review::OneApproval),
            json!({
                "required_approving_review_count": 1,
                "dismiss_stale_reviews_on_push": true,
                "require_last_push_approval": true,
                "require_code_owner_review": false,
                "required_review_thread_resolution": false,
                "allowed_merge_methods": ["merge", "squash", "rebase"]
            })
        );
        let all = rulesets(&user().bypass, Review::CodeOwners);
        assert_eq!(all[0]["name"], "main: pull request, code owner review");
        assert_eq!(all[0]["bypass_actors"], json!([{ "actor_id": 42, "actor_type": "User", "bypass_mode": "pull_request" }]));
        // The guards don't change with the review.
        assert_eq!(all[1..], rulesets(&user().bypass, Review::OneApproval)[1..]);
    }

    #[test]
    fn an_organization_keeps_one_approval() {
        let org = owner_from("studio", &json!({ "type": "Organization", "id": 7 })).unwrap();
        assert!(org.org);
        assert_eq!(org.bypass, json!({ "actor_id": 5, "actor_type": "RepositoryRole", "bypass_mode": "pull_request" }));
        assert!(!user().org);
    }

    #[test]
    fn codeowners_gives_the_owner_everything_but_fix_plans() {
        assert_eq!(
            codeowners("jaechoidev"),
            "# Everything on main needs the owner's review, except fix plans.\n* @jaechoidev\n/plans/*-fixes*.yaml\n"
        );
        // The last line has no owner, and the last match wins.
        let last = codeowners("jaechoidev").lines().last().unwrap().to_string();
        assert_eq!(last.split_whitespace().count(), 1, "{last}");
    }

    #[test]
    fn main_reviews_by_code_owner_only_once_codeowners_reads_back() {
        assert_eq!(on_main(None, "abc", &[]), OnMain::Missing);
        assert_eq!(on_main(Some("old"), "abc", &[]), OnMain::Differs);
        assert_eq!(on_main(Some("abc"), "abc", &["line 2: Unknown owner".into()]), OnMain::Skipped(vec!["line 2: Unknown owner".into()]));
        assert_eq!(on_main(Some("abc"), "abc", &[]), OnMain::Ready);
        let reply = json!({ "errors": [{ "line": 2, "column": 3, "kind": "Unknown owner", "path": ".github/CODEOWNERS" }] });
        assert_eq!(describe_codeowners_errors(&reply), vec!["line 2: Unknown owner"]);
        assert!(describe_codeowners_errors(&json!({ "errors": [] })).is_empty());
    }

    #[test]
    fn a_missing_or_different_codeowners_fails_the_preflight() {
        let missing = codeowners_checks("o/r", &OnMain::Missing, Some(12));
        assert!(!passed(&missing), "{missing:?}");
        assert_eq!(missing[0].name, ".github/CODEOWNERS on main");
        assert_eq!(missing[0].detail, "missing. The owner merges pull request #12, then runs `factory repo init o/r` again");

        let differs = codeowners_checks("o/r", &OnMain::Differs, None);
        assert!(!passed(&differs), "{differs:?}");
        assert!(differs[0].detail.ends_with("Run `factory repo init o/r`"), "{differs:?}");

        let skipped = codeowners_checks("o/r", &OnMain::Skipped(vec!["line 2: Unknown owner".into()]), None);
        assert!(!passed(&skipped), "{skipped:?}");
        assert_eq!(skipped[1].detail, "skips line 2: Unknown owner");

        let ready = codeowners_checks("o/r", &OnMain::Ready, None);
        assert!(ready.iter().all(|c| c.status == Status::Pass), "{ready:?}");
    }

    #[test]
    fn the_old_review_ruleset_fails_the_preflight() {
        let bypass = user().bypass;
        let wanted = &rulesets(&bypass, Review::CodeOwners)[0];
        // GitHub's copy of the ruleset as earlier versions set it.
        let mut live = rulesets(&bypass, Review::OneApproval)[0].clone();
        live["id"] = json!(9);
        let problems = ruleset_problems(wanted, &live);
        assert_eq!(
            problems,
            vec![
                "pull_request.require_code_owner_review is false",
                "pull_request.require_last_push_approval is true",
                "pull_request.required_approving_review_count is 1",
            ]
        );
        let mut current = wanted.clone();
        current["id"] = json!(9);
        assert!(ruleset_problems(wanted, &current).is_empty());
    }

    #[test]
    fn the_review_ruleset_is_found_under_either_name() {
        let summaries = vec![
            json!({ "id": 1, "name": "main: pull request with 1 approval" }),
            json!({ "id": 2, "name": "main: no force push, no deletion, plan-validate" }),
        ];
        // Renamed in place: the old one is the one to update.
        assert_eq!(matching(&summaries, RS_MAIN_REVIEW), vec![(1, RS_MAIN_REVIEW_ONE.to_string())]);
        assert_eq!(matching(&summaries, RS_MAIN_GUARD), vec![(2, RS_MAIN_GUARD.to_string())]);
        assert!(matching(&summaries, RS_DEV_GUARD).is_empty());
        // With both, the one by the wanted name comes first, and the other is extra.
        let both = [summaries.clone(), vec![json!({ "id": 3, "name": "main: pull request, code owner review" })]].concat();
        assert_eq!(matching(&both, RS_MAIN_REVIEW), vec![(3, RS_MAIN_REVIEW.to_string()), (1, RS_MAIN_REVIEW_ONE.to_string())]);
        assert_eq!(matching(&both, RS_MAIN_REVIEW_ONE), vec![(1, RS_MAIN_REVIEW_ONE.to_string()), (3, RS_MAIN_REVIEW.to_string())]);
    }

    #[test]
    fn a_repo_without_any_other_label_fails() {
        let checks = label_checks("o/r", &live_labels(&["today", "factory"]));
        assert!(!passed(&checks), "{checks:?}");
        let failures: Vec<&Check> = checks.iter().filter(|c| c.status == Status::Fail).collect();
        assert_eq!(failures.len(), 1, "{checks:?}");
        assert_eq!(failures[0].detail, "missing: today");
    }
}
