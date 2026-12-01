# Folding Lists, Collecting Issues and Usage per Project Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fold the app's sidebar lists, label and collect person-made issues into factory plans with milestones, and show token usage and estimated cost per project and vendor over time.

**Architecture:** Three independent parts on one branch. Part 1 is app-only. Part 2 changes the plan file format, `factory plan create`, the engine's pull requests and the project skills. Part 3 adds a model column and a price table to the engine, extends `/v1/usage`, and redraws the app's Usage tab.

**Tech Stack:** Rust (engine, `rusqlite`, `serde`, `tiny_http`), SwiftUI with Swift Charts (macOS 14 app), Markdown skills bundled with `include_str!`.

**Spec:** `docs/superpowers/specs/2026-11-30-fold-usage-collect-design.md`

## Global Constraints

- Work only on the branch `feat/fold-usage-collect`. Never push, never merge to `main`, never run `factory repo init`, `factory skills update` or anything against the Mac Studio.
- The app must keep working against today's engine. A feature the engine lacks shows a line saying a newer `factory` is needed.
- `PlanFile` and `IssueSpec` keep `deny_unknown_fields`. New fields are optional, so old plans still parse.
- Labels are best-effort. A missing or failed label never stops a run, a plan or a pull request.
- Only person-made issues close through `from:`. A factory issue (its body carries the factory marker) is never closed by `plan create`.
- Vendor ids and names: `claude` is "Claude", `chatgpt` and `codex` are "ChatGPT" (id `chatgpt`), `glm` is "Z.ai". Any other provider keeps its own name as id and name.
- Estimated cost = (input minus cached) times the input price, plus cached times the cached price, plus output times the output price. Prices are US dollars per million tokens.
- Writing in code comments, docs, skills and commits: no em or en dashes, no semicolon splices. Commit subjects in `type(scope): subject` form, at most 72 characters, no `Co-Authored-By` trailer, no "Generated with" line.
- Before each commit: `cargo test`, `cargo clippy --all-targets` (no warnings), and for app changes `swift test` in `app/`.

## Review Focus

1. **Two plans in one push name the same issue in `from:`, and one entry fails to be created.** The issue must stay open. Test in Task 5.
2. **The project picker names a project with no calls.** The Usage tab shows an empty state and zero totals, not a blank chart or a crash. Test in Task 11.
3. **A Claude call's output lists two models in `modelUsage`** (a main model and a helper). The answered model is the one with the most output tokens. Test in Task 8.
4. **The `factory` label doesn't exist in the repo, or adding it fails.** The engine's run still opens its pull request and goes on. Test in Task 6.
5. **A call finished at 23:30 local time on a UTC day boundary.** It counts on the viewer's local day. Test in Task 11.

---

## Part 1: Fold the sidebar lists

### Task 1: Fold each sidebar section, remembered between launches

**Files:**
- Modify: `app/Sources/FactoryApp/Views.swift` (`SidebarPane`, the `group(_:_:)` function at about line 121)
- Modify: `app/Sources/FactoryApp/Models.swift` (next to `enum IssueGroup`, about line 342)
- Test: `app/Tests/FactoryAppTests/ModelTests.swift`

**Interfaces:**
- Produces: `struct SectionFolding` in `Models.swift` with `static func isFolded(_ group: IssueGroup, stored: [String: Bool]) -> Bool`, `static func key(_ group: IssueGroup) -> String` returning `"sidebar.folded.<rawValue>"`.

- [ ] **Step 1: Write the failing tests** in `ModelTests.swift`:
  - `testDoneStartsFoldedAndTheOthersOpen`: with `stored: [:]`, `isFolded(.done)` is true, `.needsAPerson`, `.active`, `.open` are false.
  - `testAStoredChoiceWins`: `stored: [SectionFolding.key(.done): false, SectionFolding.key(.needsAPerson): true]` gives `.done` false and `.needsAPerson` true.
- [ ] **Step 2: Run** `cd app && swift test --filter ModelTests`. Expected: fails, `SectionFolding` not found.
- [ ] **Step 3: Implement `SectionFolding`** in `Models.swift`. Default folded set is exactly `[.done]`.
- [ ] **Step 4: Wire the sidebar.** In `SidebarPane`, read and write folding through `UserDefaults.standard` with `SectionFolding.key`. The header becomes a plain `Button` (no `DisclosureGroup`) with a chevron (`chevron.right` folded, `chevron.down` open) before the name, the count stays at the trailing edge, and rows plus the "Nothing needs you." line are hidden when folded. When `Render.drawing` is true, every section draws open and nothing is read from `UserDefaults`. The filter does not change folding.
- [ ] **Step 5: Run** `cd app && swift test` and `./build-app.sh`. Expected: all tests pass, the app builds. Open the built app against the API if reachable and click each header once. If no engine answers, check the sidebar with `--render` only.
- [ ] **Step 6: Commit**

```bash
git add app/Sources/FactoryApp/Views.swift app/Sources/FactoryApp/Models.swift app/Tests/FactoryAppTests/ModelTests.swift
git commit -m "feat(app): fold each sidebar list and remember it"
```

---

## Part 2: Collect person-made issues into factory plans

### Task 2: The `factory` and `collected` labels

**Files:**
- Modify: `src/labels.rs`
- Modify: `src/plan/validate.rs` (label check, about line 234)
- Test: `src/labels.rs` tests, `src/plan/validate.rs` tests

**Interfaces:**
- Produces: `pub const FACTORY: &str = "factory"` and `pub const COLLECTED: &str = "collected"` in `src/labels.rs`, both in `LABELS` with `plan: false`. `pub fn is_marker_label(name: &str) -> bool` (true for those two).

- [ ] **Step 1: Write failing tests:** `factory_and_collected_are_labels_a_plan_cannot_set` (both in `LABELS`, `is_plan_label` false for both) and, in validate, a plan entry with `labels: [factory]` fails with a message containing `"is set by factory, not by a plan"`.
- [ ] **Step 2: Run** `cargo test labels` and `cargo test plan::validate`. Expected: FAIL.
- [ ] **Step 3: Implement.** Colors and descriptions are the builder's call (for example `factory`: "Made by factory", `collected`: "Collected into a factory plan"). In validate, check `is_marker_label` before `is_state_label` and use the message above. `repo init` and `repo preflight` pick the labels up from `LABELS` with no other change.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS. A test elsewhere that counts `LABELS` may need its number updated.
- [ ] **Step 5: Commit** `feat(labels): add the factory and collected labels`

### Task 3: `milestone:` and `from:` in the plan format

**Files:**
- Modify: `src/plan/model.rs` (`PlanFile`, `IssueSpec`)
- Modify: `src/plan/validate.rs` (pass 1)
- Modify: `docs/plan-format.md`
- Test: `src/plan/validate.rs` tests

**Interfaces:**
- Produces: `PlanFile.milestone: Option<String>` and `IssueSpec.from: Vec<u64>` (both `#[serde(default)]`).

- [ ] **Step 1: Write failing tests** in validate:
  - `a_plan_may_name_its_milestone_and_where_issues_came_from`: a plan with `milestone: v0.3.0` and an entry with `from: [12, 15]` validates with no errors.
  - `an_empty_milestone_is_refused`: `milestone: "  "` gives an error containing `"milestone is empty"`.
  - `from_needs_issue_numbers`: `from: [0]` gives an error containing `"from: 0 is not an issue number"`, and `from: [12, 12]` gives one containing `"from: #12 is listed twice"`.
  - `a_plan_without_the_new_fields_still_validates` (an existing fixture, unchanged).
- [ ] **Step 2: Run** `cargo test plan::validate`. Expected: FAIL (unknown field).
- [ ] **Step 3: Implement** the two fields and the three checks in pass 1. A bare `#12` in YAML is a comment, so the format doc says to write numbers without `#`.
- [ ] **Step 4: Document** both fields in `docs/plan-format.md`: what each does, that `plan create` sets the milestone and closes `from:` issues once every entry naming them exists, and an example.
- [ ] **Step 5: Run** `cargo test`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(plan): add milestone and from to the plan format`

### Task 4: `plan create` labels, milestones and "From" lines

**Files:**
- Modify: `src/plan/create.rs` (`Github` trait, `GhIssues`, `create`, `issue_body`, `parent_body`, the test `Fake`)
- Test: `src/plan/create.rs` tests

**Interfaces:**
- Consumes: `labels::FACTORY` (Task 2), `PlanFile.milestone`, `IssueSpec.from` (Task 3).
- Produces, on `trait Github`:
  - `fn ensure_label(&self, name: &str, color: &str, description: &str) -> Result<()>`: creates the label when missing, does nothing when it exists.
  - `fn milestone(&self, title: &str) -> Result<u64>`: the number of the milestone with that title, open or closed, created when missing.
  - `create_issue(&self, title: &str, body: &str, labels: &[String], milestone: Option<u64>) -> Result<RemoteIssue>` (new last parameter).

- [ ] **Step 1: Write failing tests** with `Fake` (record labels and milestone per created issue, and created milestones):
  - `every_created_issue_carries_the_factory_label`: parent and children are created with `factory` in their labels, after the plan's own labels.
  - `the_milestone_is_found_or_made_once_and_set_on_every_issue`: a plan with `milestone: v0.3.0` creates the milestone once and every created issue has its number. A second plan with the same title reuses it.
  - `a_plan_without_a_milestone_sets_none`.
  - `an_issue_from_person_made_issues_says_so`: an entry with `from: [12, 15]` has the line `From #12, #15` in its body, after the summary and before the first heading.
  - `a_dry_run_makes_no_label_and_no_milestone`.
- [ ] **Step 2: Run** `cargo test plan::create`. Expected: FAIL.
- [ ] **Step 3: Implement.** `create` calls `ensure_label` once (not in a dry run) before creating issues, with the color and description from `LABELS`. `GhIssues::ensure_label` uses `GET repos/{repo}/labels/{name}` and `POST repos/{repo}/labels` on 404. `GhIssues::milestone` lists `repos/{repo}/milestones?state=all` and posts `{"title": ...}` when none matches. Both go through `Self::pace()` for writes.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(plan): label created issues and set their milestone`

### Task 5: `plan create` closes collected issues

**Files:**
- Modify: `src/plan/create.rs` (`RemoteIssue`, `Github`, `create`, `Outcome`, `markdown`)
- Test: `src/plan/create.rs` tests

**Interfaces:**
- Consumes: Task 4's trait.
- Produces:
  - `RemoteIssue.open: bool` (from `state == "open"`).
  - On `Github`: `fn issue_or_pr(&self, number: u64) -> Result<Lookup>` with `enum Lookup { Missing, PullRequest, Issue(RemoteIssue) }`, `fn comment(&self, number: u64, body: &str) -> Result<()>`, `fn close(&self, number: u64) -> Result<()>` (PATCH `state: closed`, `state_reason: completed`).
  - `Outcome.closed: Vec<Closed>` with `struct Closed { number: u64, plan: String, into: Vec<u64> }`.

- [ ] **Step 1: Write failing tests:**
  - `a_collected_issue_closes_once_its_issues_exist`: Fake holds open person-made #12. A plan whose two entries have `from: [12]` creates both, comments on #12 exactly `Planned in \`<plan-id>\` as #N, #M.` and closes it. `Outcome.closed` names it.
  - `a_rerun_leaves_a_closed_issue_alone`: run `create` twice. One comment, one close.
  - `an_issue_named_by_an_entry_that_was_not_created_stays_open` (Review Focus 1): two plans in the selection both name #12 in `from:`, and the `Fake` fails `create_issue` for the second plan's entry. `create` returns the error, #12 gets no comment and stays open. Closing happens only after every selected plan's issues exist.
  - `pull_requests_missing_numbers_and_factory_issues_are_skipped`: `from: [20, 21, 22]` where #20 is a pull request, #21 doesn't exist, #22's body carries the factory marker. None is closed, and `Outcome.warnings` has one line for each naming the number and why.
  - `a_dry_run_closes_nothing`.
- [ ] **Step 2: Run** `cargo test plan::create`. Expected: FAIL.
- [ ] **Step 3: Implement** a closing pass after pass 2. Collect every number in `from:` across the selected plans with the issues each became. For each, skip it unless every entry naming it has an issue in `known`, then look it up and comment and close only an open person-made issue. `markdown(outcome)` gets a "Closed" section listing each closed issue and what it became.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(plan): close collected issues once their issues exist`

### Task 6: The engine labels its pull requests and copies milestones

**Files:**
- Modify: `src/engine/github.rs` (`open_pr`, new `set_milestone`)
- Modify: `src/engine/issue.rs` (`Issue`, `load`)
- Modify: `src/engine/mod.rs` (`publish`, `propose_split`)
- Modify: `src/engine/judgment.rs` (`split_plan`)
- Test: `tests/fix_loop.rs`, `src/engine/judgment.rs` tests

**Interfaces:**
- Consumes: `labels::FACTORY`.
- Produces:
  - `pub struct Milestone { pub number: u64, pub title: String }` in `issue.rs` and `Issue.milestone: Option<Milestone>`.
  - `open_pr` keeps its signature. After the pull request opens, it posts `{"labels": ["factory"]}` to `repos/{repo}/issues/{number}/labels`. A failure prints `  could not label #N factory: <error>` and is ignored.
  - `pub fn set_milestone(repo: &str, number: u64, milestone: u64) -> Result<()>` (PATCH the issue). The caller ignores failure with a printed line.
  - `split_plan(plan_id: &str, issue_number: u64, issue_title: &str, reason: &str, issues: &[SplitIssue], milestone: Option<&str>) -> Result<String, String>` writes `milestone:` when given.

- [ ] **Step 1: Write failing tests:**
  - In `tests/fix_loop.rs`, `a_pull_request_is_labelled_factory_and_keeps_the_issue_milestone`: the stand-in issue JSON gets `"milestone": {"number": 3, "title": "v0.3.0"}`. After a green run, `gh.calls` has `POST repos/o/r/issues/9/labels` and `PATCH repos/o/r/issues/9`, and the stand-in saved body for that PATCH has `"milestone": 3`. The `GH` stub may need to save PATCH bodies on `repos/o/r/issues/<n>`.
  - `a_failed_label_does_not_stop_the_run` (Review Focus 4): a new `STUB_GITHUB` mode `no-labels` makes the labels POST exit 1 with an error. The run still merges, and the output has `could not label #9 factory`.
  - In `judgment.rs`, `a_split_keeps_the_issue_milestone`: `split_plan(..., Some("v0.3.0"))` output parses with `plan::model::parse_str` and has `milestone == Some("v0.3.0")`, and `None` writes no `milestone` key.
- [ ] **Step 2: Run** `cargo test --test fix_loop -- labelled failed_label` and `cargo test judgment`. Expected: FAIL.
- [ ] **Step 3: Implement.** `issue::load` reads `milestone.number` and `milestone.title`. `publish` calls `set_milestone` after a new pull request opens, when the issue has one. `propose_split` passes `self.issue.milestone` title. Every other `open_pr` caller (`handoff.rs`, `editing.rs`, split) gets the label through `open_pr` with no change.
- [ ] **Step 4: Run** `cargo test` (the scenario suite takes about a minute). Expected: PASS.
- [ ] **Step 5: Commit** `feat(engine): label factory pull requests and copy the milestone`

### Task 7: The `factory-collect` skill, and `factory-plan` asks for a milestone

**Files:**
- Create: `skills/factory-collect/SKILL.md`
- Modify: `skills/factory-plan/SKILL.md`
- Modify: `src/skills.rs` (`BUNDLED`)
- Modify: `README.md` (Skills section, plan format summary, labels)
- Test: `src/skills.rs` tests

**Interfaces:**
- Consumes: the plan fields (Task 3), the labels (Task 2), `plan create` closing (Task 5).

- [ ] **Step 1: Write the failing test** `factory_collect_is_bundled` in `src/skills.rs`: `BUNDLED` has `.claude/skills/factory-collect/SKILL.md` and its text starts with `---\nname: factory-collect\n`.
- [ ] **Step 2: Run** `cargo test skills`. Expected: FAIL.
- [ ] **Step 3: Write `skills/factory-collect/SKILL.md`.** Frontmatter `name: factory-collect`, a description that triggers on "factory-collect v0.3.0", "collect the v0.3.0 issues", "plan the issues in milestone X". Body: the seven steps of the spec's `factory-collect` section, with these exact commands:
  - list: `gh issue list --milestone "<version>" --state open --json number,title,labels,body --limit 200`, then keep issues with neither `factory` nor `collected`.
  - re-collect candidates: open issues in the milestone with `collected` whose number appears in no `from:` of `git show origin/main:plans/*.yaml`.
  - label check before the pull request: `gh label list --search factory --json name`, open without `--label factory` and say "run `factory repo init`" when missing.
  - after the pull request: `gh issue edit <n> --add-label collected` and `gh issue comment <n> --body "Collected into <pr-url>."` for each, only after the person's yes.
  It refers to `factory-plan` for the plan-writing rules instead of copying them, and says the plan uses `milestone: <version>` and `from:` on each entry. It never labels issues `today` or merges anything.
- [ ] **Step 4: Update `skills/factory-plan/SKILL.md`:** before writing, ask which milestone the plan targets, suggesting the most recent open one (`gh api repos/{owner}/{repo}/milestones --jq '.[].title'`). Put it in `milestone:`. Open the pull request with `--label factory` after the same label check.
- [ ] **Step 5: Add the `BUNDLED` entry** and update the README: the new skill, `milestone:` and `from:`, the two labels, and that `plan create` closes collected issues.
- [ ] **Step 6: Run** `cargo test`. Expected: PASS. Check both skill files for dashes and semicolon splices: `grep -n "[—–]" skills/*/SKILL.md` prints nothing.
- [ ] **Step 7: Commit** `feat(skills): add factory-collect and ask factory-plan for a milestone`

---

## Part 3: Usage per project

### Task 8: Keep the model that answered

**Files:**
- Modify: `src/engine/agent.rs` (new `answered_model`)
- Modify: `src/engine/state.rs` (column, migration with backfill, `StepRecord`, `Ran`, insert)
- Modify: `src/engine/mod.rs` (about line 443, where tokens are read)
- Test: `src/engine/agent.rs` tests, `src/engine/state.rs` tests

**Interfaces:**
- Produces:
  - `pub fn answered_model(stdout: &str) -> Option<String>` in `agent.rs`: from the last `type: result` line's `modelUsage` object, the key whose `outputTokens` is largest. `None` for Codex output, which names no model.
  - `steps.answered_model TEXT` column, `StepRecord.answered_model: Option<String>`, `Ran.answered_model: Option<String>`.

- [ ] **Step 1: Write failing tests:**
  - `the_answered_model_comes_from_model_usage`: a result line with `"modelUsage":{"claude-opus-5-5":{"outputTokens":822}}` gives `Some("claude-opus-5-5")`.
  - `the_model_that_wrote_most_is_the_one_that_answered` (Review Focus 3): `modelUsage` with `"glm-5.3":{"outputTokens":900}` and `"glm-5.3-flash":{"outputTokens":40}` gives `Some("glm-5.3")`.
  - `codex_output_names_no_model`: the existing Codex fixture in `agent.rs` tests gives `None`.
  - In `state.rs`, `an_older_database_gets_the_answered_model_from_its_output_files`: build a database without the column (as the existing token backfill test does), with a step whose `.stdout.log` has a `modelUsage` line. `Store::open` adds the column and fills it.
- [ ] **Step 2: Run** `cargo test agent::` and `cargo test state::`. Expected: FAIL.
- [ ] **Step 3: Implement** `answered_model`, the migration (`ALTER TABLE steps ADD COLUMN answered_model TEXT` then a `backfill_answered_model` modelled on `backfill_tokens`), the insert, and `mod.rs` reading it from the same stdout as the tokens.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(engine): keep the model that answered each call`

### Task 9: Vendors and the price table

**Files:**
- Create: `src/engine/prices.rs`
- Modify: `src/engine/mod.rs` (`pub mod prices;`)
- Modify: `src/engine/config.rs` (`Config`)
- Test: `src/engine/prices.rs` tests, `src/engine/config.rs` tests

**Interfaces:**
- Produces in `prices.rs`:
  - `pub fn vendor_of(vendor: &str) -> (String, String)`: id and name, per the Global Constraints map.
  - `#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)] pub struct Price { pub input: f64, pub cached: f64, pub output: f64 }` (dollars per million tokens).
  - `pub struct Prices { models: BTreeMap<String, Price>, aliases: BTreeMap<String, String> }` with `pub fn defaults() -> Prices`, `pub fn with_config(config: &Config) -> Prices` (config entries override and add), `pub fn for_call(&self, vendor: &str, started_as: Option<&str>, answered: Option<&str>) -> Option<Price>`.
  - `pub fn cost(price: Price, input: u64, cached: u64, output: u64) -> f64`.
- Produces in `config.rs`: `Config.prices: BTreeMap<String, Price>` and `Config.price_aliases: BTreeMap<String, String>`, both `#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]`. An alias key is `<vendor>/<started_as>`, for example `glm/haiku`, and its value a model name.

- [ ] **Step 1: Write failing tests:**
  - `vendors_are_grouped_for_people`: `vendor_of("codex")` and `vendor_of("chatgpt")` are `("chatgpt", "ChatGPT")`, `glm` is `("glm", "Z.ai")`, `claude` is `("claude", "Claude")`, `agy` is `("agy", "agy")`.
  - `the_answered_model_is_priced_first`: `for_call("glm", Some("haiku"), Some("glm-5.3"))` is the `glm-5.3` price.
  - `the_started_name_is_used_when_it_is_a_priced_model`: `for_call("chatgpt", Some("gpt-6.2-sol"), None)` is that model's price.
  - `an_alias_prices_a_tier_name`: `for_call("glm", Some("haiku"), None)` is the `glm-5.3-flash` price.
  - `the_longest_prefix_wins`: with `claude-opus` and `claude-opus-5-5` both listed, `claude-opus-5-5-20261101` gets the second.
  - `a_call_with_nothing_to_go_on_has_no_price`: `for_call("codex", None, None)` is `None`.
  - `cost_counts_cached_input_apart`: `cost(Price { input: 5.0, cached: 0.5, output: 25.0 }, 1_000_000, 400_000, 100_000)` is `3.0 + 0.2 + 2.5`.
  - In `config.rs`, `prices_in_the_config_override_and_add`.
- [ ] **Step 2: Run** `cargo test prices` and `cargo test config`. Expected: FAIL.
- [ ] **Step 3: Fill `defaults()`.** Look up each vendor's published API list prices now: the `claude-api` skill for Claude models (Opus, Sonnet, Haiku, Fable), and the vendors' pricing pages for `glm-5.3`, `glm-5.3-flash`, `gpt-6.1-sol`, `gpt-6.2-sol`, `gpt-6.2-astra`. Leave out any model whose price can't be found, rather than guess. Put each price's source and date in a comment above `defaults()`. Default aliases: `glm/haiku` is `glm-5.3-flash`, `glm/sonnet` and `glm/opus` are `glm-5.3`, `claude/opus`, `claude/sonnet`, `claude/haiku` are the current Claude models of those tiers.
- [ ] **Step 4: Implement** `for_call` in this order: `answered` matched by longest prefix, then `started_as` matched the same way, then the alias `<vendor>/<started_as>`, else `None`.
- [ ] **Step 5: Run** `cargo test`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(engine): add a price table and vendor names`

### Task 10: `/v1/usage` per project, with costs and hours

**Files:**
- Modify: `src/engine/state.rs` (new query over every `steps` row)
- Modify: `src/engine/api.rs` (`usage_json`, new route, tests)
- Test: `src/engine/api.rs` tests

**Interfaces:**
- Consumes: `prices::{vendor_of, Prices, cost}`, `Ran.answered_model`, `Config`.
- Produces:
  - `Store::calls(&self, repo: Option<&str>) -> Result<Vec<Call>>` with `pub struct Call { pub repo: String, pub vendor: String, pub model: Option<String>, pub answered_model: Option<String>, pub tokens: Option<(u64, u64, u64)>, pub seconds: f64, pub rate_limited: bool, pub finished_at: String }`, every row with a vendor, every run.
  - `GET /v1/usage[?repo=o/r]`: an array, one element per vendor id, sorted by id: `{"vendor", "name", "calls", "seconds", "rate_limited", "tokens_in", "tokens_cached", "tokens_out", "token_calls", "cost_usd", "unpriced_calls"}`. The keys today's app reads keep their names and meaning.
  - `GET /v1/usage/hours[?repo=o/r]`: an array sorted by hour, then repo, then vendor: `{"hour": "2026-11-30T14", "repo", "vendor", "calls", "tokens_in", "tokens_cached", "tokens_out", "cost_usd", "unpriced_calls"}`. `hour` is the UTC hour from `finished_at`.

- [ ] **Step 1: Write failing tests** in `api.rs` (the module has a `context` with a temporary store):
  - `usage_counts_every_run_not_just_the_latest`: two runs of one issue with one call each. `/v1/usage` has `calls: 2`.
  - `usage_groups_codex_with_chatgpt_and_names_vendors`: rows with `codex` and `chatgpt` give one element `{"vendor": "chatgpt", "name": "ChatGPT", ...}`.
  - `usage_for_one_project`: `?repo=o/r` leaves out the other repo's calls.
  - `usage_has_an_estimated_cost_and_counts_unpriced_calls`: one priced call and one `codex` call with no model give the priced call's cost and `unpriced_calls: 1`.
  - `usage_hours_bucket_by_utc_hour_and_repo`: calls at `2026-11-30T14:05:00Z` and `14:55:00Z` in one repo and one at `15:01:00Z` give two buckets for that repo.
  - Update the existing assertion at about line 641 for the new keys.
- [ ] **Step 2: Run** `cargo test api::`. Expected: FAIL.
- [ ] **Step 3: Implement** `Store::calls`, then `usage_json(store, prices, repo)` and `usage_hours_json(store, prices, repo)`. `Prices::with_config` is built from the machine config the server already loads. A query at today's size is fine, no cache.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(api): usage per project with costs and hourly buckets`

### Task 11: The Usage tab: per project, costs and a chart

**Files:**
- Modify: `app/Sources/FactoryApp/Models.swift` (`UsageRow`, new `UsageHour`, aggregation)
- Modify: `app/Sources/FactoryApp/AppModel.swift` (load usage for the chosen project, hours while the Usage tab is open)
- Modify: `app/Sources/FactoryApp/Repository.swift` (`UsagePane`)
- Modify: `app/Sources/FactoryApp/App.swift` (pass the project and hours to `UsagePane`)
- Modify: `app/Sources/FactoryApp/Render.swift` (render with fixture data)
- Test: `app/Tests/FactoryAppTests/ModelTests.swift`

**Interfaces:**
- Consumes: Task 10's two endpoints.
- Produces:
  - `UsageRow` gains `name: String?`, `costUsd: Double?`, `unpricedCalls: Int?` (all optional, so today's engine still decodes).
  - `struct UsageHour: Codable, Equatable { var hour: String; var repo: String; var vendor: String; var calls: Int; var tokensIn: Int; var tokensCached: Int; var tokensOut: Int; var costUsd: Double; var unpricedCalls: Int }`.
  - `struct UsageDay: Equatable { var day: Date; var vendor: String; var tokens: Int; var costUsd: Double }` and `func usageDays(_ hours: [UsageHour], calendar: Calendar, range: UsageRange, now: Date) -> [UsageDay]`, summed across repos, one element per local day and vendor that has calls.
  - `enum UsageRange: String, CaseIterable { case week = "7 days", month = "30 days", quarter = "90 days", all = "Everything" }`.
  - `AppModel.usageHours: [UsageHour]?` (`nil` when the engine has no hours endpoint).

- [ ] **Step 1: Write failing tests:**
  - `testUsageRowDecodesTodaysEngineAndTheNewOne`: both JSON shapes decode, the old one with `costUsd == nil`.
  - `testHoursSumIntoLocalDays` (Review Focus 5): with `TimeZone(identifier: "America/Los_Angeles")`, hours `2026-12-01T07` and `2026-12-01T08` UTC fall on November 30 and December 1 local.
  - `testDaysSumAcrossProjects`: two repos, same hour and vendor, give one `UsageDay` with the summed tokens.
  - `testRangeKeepsTheLastDays`: `.week` keeps the last 7 local days counting today.
  - `testNoCallsGiveNoDays` (Review Focus 2): `usageDays([], ...)` is empty.
- [ ] **Step 2: Run** `cd app && swift test`. Expected: FAIL.
- [ ] **Step 3: Implement the models and loading.** `AppModel` asks `usage?repo=<project>` (no parameter for All projects) in its refresh, and `usage/hours` with the same parameter when the Usage tab opens and every 30 seconds while it's open. A 404 on `usage/hours` sets `usageHours` to `nil`.
- [ ] **Step 4: Redraw `UsagePane`.** Quota stays first. The usage section title says the project or "All projects". The vendor table adds a column "Estimated cost" shown as `about $12.40`, with "no price" for a vendor with no priced call, and a note under it: "Costs are estimates at each vendor's API list prices. N calls have no price." when `unpricedCalls > 0`. Below, a Swift Charts `BarMark` chart of `usageDays`, stacked by vendor with `Theme.vendor(_:)` colors, a segmented picker for tokens or cost, and one for `UsageRange`. With no calls: "No agent has been called for this project yet." and no chart. With `usageHours == nil`: today's table and the line "Per-day usage needs a newer `factory` on the engine."
- [ ] **Step 5: Run** `cd app && swift test` and `./build-app.sh`, then render the tab: `app/build/Factory.app/Contents/MacOS/Factory --render <scratch>/usage.png --screen usage`. Look at the image.
- [ ] **Step 6: Commit** `feat(app): usage per project with costs and a daily chart`

### Task 12: Export usage as CSV

**Files:**
- Modify: `app/Sources/FactoryApp/Models.swift` (new `usageCSV`)
- Modify: `app/Sources/FactoryApp/Repository.swift` (button)
- Test: `app/Tests/FactoryAppTests/ModelTests.swift`

**Interfaces:**
- Consumes: `UsageHour`, `UsageRange` (Task 11).
- Produces: `func usageCSV(_ hours: [UsageHour], calendar: Calendar, range: UsageRange, now: Date) -> String`, header `day,project,vendor,calls,tokens_in,tokens_cached,tokens_out,estimated_cost_usd`, one row per local day, repo and vendor, sorted by day, project, vendor. Days as `yyyy-MM-dd`, cost with two decimals.

- [ ] **Step 1: Write failing tests:** `testCSVKeepsTheProjectColumn` (two repos give two rows for one day, the header as above) and `testCSVQuotesAFieldWithAComma` (a repo name with a comma is quoted).
- [ ] **Step 2: Run** `cd app && swift test`. Expected: FAIL.
- [ ] **Step 3: Implement** `usageCSV`, and an "Export CSV" button beside the range picker that opens an `NSSavePanel` with the file name `factory-usage-<project or all>-<yyyy-MM-dd>.csv` and writes the text. The button is hidden when `usageHours` is `nil`.
- [ ] **Step 4: Run** `cd app && swift test` and `./build-app.sh`. Expected: PASS and the app builds.
- [ ] **Step 5: Commit** `feat(app): export usage as CSV`

### Task 13: Check the whole branch

- [ ] **Step 1: Run** `cargo test`, `cargo clippy --all-targets`, `cd app && swift test && ./build-app.sh`. Expected: all pass, no warnings.
- [ ] **Step 2: Check the writing rules** on every changed file: `git diff main --name-only | xargs grep -n "[—–]"` prints nothing.
- [ ] **Step 3: Review** the branch against the spec with a fresh reviewer, fix what it finds, and rerun Step 1.
- [ ] **Step 4: Do not push.** Report the branch, its commits and anything left unverified.
