# Folding lists, usage per project, and collecting issues

Date: 2026-11-30. Status: approved by Jae on 2026-11-30, built on `feat/fold-usage-collect`.

Three independent pieces of work, built in this order on the branch `feat/fold-usage-collect`:

1. Fold the sidebar lists in the app.
2. Collect person-made issues into factory plans: the `factory` and `collected` labels, milestones, and the `factory-collect` skill.
3. Usage per project, per vendor, with estimated costs, a chart over time and a CSV export.

## Constraints that cover all three

- **Nothing is installed.** The Mac Studio's factory is busy. The work stays on the branch until Jae says otherwise. Every project's GitHub workflows (`plan-validate`, `plan-create`) build `factory` from task-manager `main` on each run (`.github/actions/setup-factory`), so merging to `main` is the same as installing for those workflows. The Studio's engine and the projects' skills change only when someone runs the update there.
- **The app must keep working against today's engine.** The Studio will run the old engine for a while. Where the app needs a newer engine for a feature, it says so in place, as it already does elsewhere ("This engine does not report its schedule. Build a newer `factory`").
- **Plan files are strict.** `PlanFile` and `IssueSpec` use `deny_unknown_fields`. A plan that uses the new fields fails validation on an engine without them. The skills that write those fields must not reach a project before the engine that reads them is on `main`.
- **Only the engine and `plan create` write factory issues.** The skills draft plans and open plan pull requests. They don't create issues.
- Writing rules from Jae: no em or en dashes, no semicolon splices, short Conventional Commit subjects, no co-author trailers.

## Part 1: Fold the sidebar lists

**Why:** the sidebar lists every issue under four headings, and Done grows without end. Jae wants each list to fold.

**Today:** `SidebarPane` in `app/Sources/FactoryApp/Views.swift` draws the four `IssueGroup` sections: Needs you, Running and waiting, Pull request open, Done. Each header shows its name and a count. Nothing folds.

**Design:**

- Each section header is a button. A click folds or opens that section. A chevron at the start of the header shows which (right when folded, down when open).
- A folded section still shows its header and count, so a new issue in Needs you is still visible as a number.
- The choice is remembered per section between launches (`UserDefaults`, one key per section).
- First launch: Done starts folded. The other three start open.
- The filter field doesn't change folding. A folded section that has matches shows its count, and the person opens it to see them.
- Images drawn with `--render` (`Render.drawing`) ignore saved state and draw every section open, so the screenshots in the docs and tests stay the same.

**Approaches:** a SwiftUI `DisclosureGroup` per section, or a plain header button that hides the rows. The plain button keeps the current look and row spacing exactly, and `DisclosureGroup` brings its own indentation and triangle. Chosen: the plain header button (my call).

## Part 2: Collect person-made issues into factory plans

**Why:** people will file issues on GitHub by hand, with a milestone for the version they target. Jae wants to tell those apart from what factory made, gather the ones for a version into a factory plan, and sort everything by milestone.

### The `factory` label

Every issue and pull request factory makes carries the label `factory`. Anything without the label or the issue marker was made by a person. Older factory issues, and issues from runs where labelling failed, have the marker but no label.

Where it's added:

| What | Made by | Change |
|------|---------|--------|
| A plan's parent issue and its issues | `factory plan create` (the `plan-create` workflow) | pass `factory` with the plan's own labels |
| Issue pull requests, split-plan pull requests, promote pull requests, workflow-edit pull requests | the engine, all through `github::open_pr` | add `factory` to the pull request right after it opens |
| Plan pull requests | the `factory-plan` and `factory-collect` skills (`gh pr create`) | `--label factory` |

The engine never decides anything from this label. The issue marker stays the only thing that makes an issue runnable. The label is for people and for `factory-collect`.

### The `collected` label

A person-made issue that went into a plan carries `collected`. `factory-collect` adds it when it opens the plan pull request, so a second run doesn't take the same issue again.

Both labels join `LABELS` in `src/labels.rs` as labels a plan file can't set (`plan: false`). `factory repo init` creates them and `factory repo preflight` warns when they're missing. Existing repos get them by running `factory repo init` again, which converges an existing repository. That's a GitHub change and waits for Jae's word.

### Milestones

- A plan file gets an optional top-level `milestone:`, for example `milestone: v0.3.0`. Plans without it keep working.
- `plan validate` checks it's a non-empty string.
- `plan create` finds the milestone by title, open or closed, and creates it when it doesn't exist. It sets it on the parent issue and every new issue the run creates.
- The engine copies an issue's milestone to the pull request it opens for that issue, so pull requests sort the same way (my call).
- When the judgment step proposes a split, the plan it writes (`split_plan` in `src/engine/judgment.rs`) gets the split issue's milestone, so split work stays in its version (my call).
- The `factory-plan` skill asks the person which milestone the plan targets before writing it, and suggests the most recent open milestone.

### Where an issue came from: `from:`

- An entry in a plan file gets an optional `from:`, a list of issue numbers in the same repository, for example `from: [12, 15]`.
- `plan validate` checks they're positive whole numbers. It can't check GitHub.
- `plan create` adds a line to each new issue's body: "From #12, #15".

### Closing collected issues: `plan create`

Decided with Jae: `factory plan create` closes them, because it runs right after the plan merges into `main`, which is when the new issues exist. The other places were ruled out: the session that ran `factory-collect` may be gone by the time the plan merges, and the engine never sees plans.

After creating issues and links, for each issue number named in any `from:` of the plans it processed:

- If every entry that names it now has an issue, and the issue is open, `plan create` comments "Planned in `<plan-id>` as #31, #32." and closes it as completed.
- An already closed issue is left alone, so a rerun is safe.
- A number that isn't an issue in the repository, is a pull request, or is a factory issue (its body carries the factory marker) is skipped with a line in the report the workflow comments on the plan pull request. Only person-made issues close this way.
- Split plans don't use `from:`. Their pull request keeps asking a person to close the issue that was split, as today (my call).

The workflow already has `issues: write`, so `plan-create.yml` doesn't change.

### The `factory-collect` skill

A new project skill in `skills/factory-collect/SKILL.md`, bundled into the binary like the other project skills and written to projects by `factory skills update`. The person says "factory-collect v0.3.0", or "collect the v0.3.0 issues".

1. List the open issues in the milestone with that title that carry neither `factory` nor `collected`. Pull requests are left out.
2. Also list open issues in that milestone that carry `collected` but no merged plan names them (their plan pull request was closed without merging). Ask the person whether to collect them again.
3. Read each issue, its comments and the code, as `factory-plan` does.
4. Draft one plan for the milestone, following `factory-plan`'s rules for writing a plan, with `milestone:` set to the version and `from:` on each entry. One person-made issue may become several entries, and several may become one.
5. Every listed issue ends up in some `from:`, or the person says to leave it out. Left-out issues are named back to the person and stay untouched.
6. Show the plan and change it until the person is happy, as `factory-plan` does.
7. On the person's yes, open the plan pull request into `main` with `--label factory`, then add `collected` to each collected issue with a comment linking the pull request.

The person merges the plan pull request, as with any plan. `plan create` then creates the issues and closes the collected ones.

**Approaches:** a separate skill, or a "collect" mode inside `factory-plan`. Jae named it `factory-collect`. A separate skill also keeps `factory-plan` short. It refers to `factory-plan` for the plan-writing rules rather than copying them (my call).

### Documents that change

- `docs/plan-format.md` and the README: `milestone:`, `from:`, the two labels, closing collected issues.
- `skills/factory-plan/SKILL.md`: ask for the milestone, `--label factory`.
- `app-template`'s `plans/README.md` and each project's copy also describe the plan format. Those are other repositories and wait for Jae's word, after the engine is on `main`.

## Part 3: Usage per project

**Why:** Jae wants to see how many tokens each project used with each vendor, what that would have cost, and how it moves over time. "All projects" shows totals, not a row per project. The data should be exportable, to edit later.

**Today:**

- `GET /v1/usage` (`usage_json` in `src/engine/api.rs`) sums calls and tokens per value of the `vendor` column, across all projects.
- It only reads each issue's latest run, so earlier attempts and retries are missing. That's a bug this part fixes.
- The `steps` table keeps every call with its repo, `vendor`, `model`, tokens (input with cached input included, cached, output) and `finished_at` in UTC. Rows are never deleted.
- Since `21cad00`, `vendor` holds the provider that answered (`glm`, `chatgpt`, `claude`). A job with no provider list holds the program's name instead (`codex`, `claude`). So GLM already has its own row today.
- `model` is the name the engine started the program with. It's often empty (a job with no list, and rows from before `cae1203`), and GLM calls are started as `haiku`, `sonnet` or `opus`, which Z.ai maps to `glm-5.3-flash` and `glm-5.3`. On this MacBook's own state, 72 of 84 agent calls have no model. So `model` can't price calls.
- Each call's output names the model that really answered. The token backfill already reads those output files.

**Design, engine:**

- **Vendor** comes from the `vendor` column with a fixed map: `claude` is Claude, `chatgpt` and `codex` are ChatGPT, `glm` is Z.ai. A provider the map doesn't know is shown by its own name. No schema change is needed for this.
- **The model that answered.** `steps` gets an `answered_model` column, filled from now on from the call's own output. On start, the engine backfills it for older rows from their output files where those still exist, the same way it backfilled tokens.
- **Which price a call gets:** its `answered_model` when there is one. Otherwise the provider and the name it was started with, through a small alias table (`glm` with `haiku` is `glm-5.3-flash`, `glm` with `sonnet` or `opus` is `glm-5.3`, `claude` with `opus` is the current Opus). Otherwise the call counts as "without a price", and the screen says how many.
- `/v1/usage` reads every row of `steps`, not just the latest run of each issue. It takes an optional `repo` parameter. It returns totals per vendor (calls, tokens in, cached, out, estimated cost, calls without a price) and hourly buckets per repo and vendor with the same numbers. The exact response shape is the builder's call, as long as today's app still shows its table.
- **Prices:** a table of list prices per model, in US dollars per million tokens, for input, cached input and output. Defaults are built into the binary, filled with each vendor's published API prices when this is built. The machine config on the Studio can override or add models. The config can also add aliases. A model is matched by its longest listed prefix.
- **Estimated cost** is what the same tokens would cost on the vendor's API at list price: fresh input times the input price, plus cached input times the cached price, plus output times the output price. Jae pays for plans, not tokens, so this is a comparison, not a bill. Anthropic's cache writes are counted as fresh input, so its estimate runs a little low.

**Design, app, the Usage tab:**

- Quota stays at the top, unchanged.
- The usage section follows the project picker in the toolbar. "All projects" shows totals across every project. One project shows only that project.
- A table per vendor: calls, tokens in, cached, out, and estimated cost. Costs show as "about $12.40" and the section says they're at API list prices.
- A chart of tokens per day, stacked by vendor, using Swift Charts (the app targets macOS 14). A switch shows cost per day instead of tokens. A range picker: 7 days, 30 days, 90 days, everything. Days are the viewer's local days, summed from the hourly buckets.
- **Export CSV:** a button saves one row per day, project and vendor, with calls, tokens in, cached, out and estimated cost, for the chosen range. The project column stays even under "All projects", so a spreadsheet or Claude can slice it later (my call).
- Against an engine without the new `/v1/usage`, the section shows today's table and a line saying the per-project view needs a newer `factory`.

**Approaches:**

- *Where the numbers are summed.* In the engine, from `steps`, or in the app from raw call rows. Summing in the engine keeps the price table and the vendor rules in one place, next to the data, and keeps the response small. Chosen: the engine.
- *Export.* A CSV saved from the app, or a Claude artifact published from the data. The app can't publish an artifact itself. A CSV opens anywhere, and handing it to Claude makes an artifact in one step. Chosen: CSV from the app (my call). A skill that publishes an artifact can come later if Jae wants it.

## Labels are best-effort

The labels are for people. A missing label never stops a run, a plan or a plan pull request:

- The engine adds `factory` to its pull request after opening it. If that fails, it prints a warning and goes on.
- `plan create` passes `factory` when creating issues. If the label is missing, it creates it first, since the workflow can write labels.
- The skills check the label exists before `gh pr create --label factory`. If it doesn't, they open the pull request without it and tell the person to run `factory repo init`.

## Rollout order, later

Not part of this work, written down so the code can rely on it:

1. Merge the branch to task-manager `main`, on Jae's word.
2. Run `factory repo init` for each project, so the labels exist.
3. Update the Studio's engine and run `factory skills update`, together.
4. Only then may a plan use `milestone:` or `from:`. Until the Studio runs the new engine, a plan with those fields on a project's `main` would stop the old engine from proposing splits there, because it parses every plan.

## Non-goals

- Changing how the engine picks issues. `today` and the issue marker still decide what runs.
- Backfilling `factory` onto issues and pull requests that already exist in todo-trial, counter-trial and my-favorite-thing. It can be a one-off later, on Jae's word.
- Real billing. Costs are estimates at list prices.
- Installing anything on the Studio, updating skills in projects, or changing `app-template` in this work.

## Anti-goals

- A collected issue closing before its new issues exist, or closing when some entries that name it failed to be created.
- The engine treating an issue as runnable because of a label.
- The app breaking against the engine the Studio runs today.

## Tests

- Rust unit tests: labels, plan validate and plan create for `milestone:` and `from:` (create.rs already has a stand-in GitHub), closing collected issues and the rerun case, vendor rules, prices and cost, the usage query across several runs and repos.
- The scenario tests in `tests/fix_loop.rs`: the engine labels its pull request `factory` and copies the milestone.
- App tests in `app/Tests`: section folding state, usage parsing for both response shapes, CSV rows.
- `cargo test`, `cargo clippy --all-targets` and the app's `swift test` pass before any commit.

## Left to the builder

- The exact `/v1/usage` response shape and the CSV column names.
- Label colors and descriptions.
- How the hourly buckets are stored or computed (a query is fine at today's size).
- The milestone suggestion's wording in `factory-plan`.

## Calls I made (for Jae to check)

1. Sidebar: a plain header button, Done folded on first launch, the filter doesn't open sections.
2. The engine copies an issue's milestone to its pull request.
3. `factory-collect` is its own skill that refers to `factory-plan` for the writing rules.
4. `factory-collect` asks about `collected` issues whose plan pull request was closed without merging.
5. A collected issue closes as completed, with a comment naming its new issues.
6. Vendors come from the `vendor` column: Claude, ChatGPT (including `codex`), Z.ai.
7. Costs are list-price estimates, priced by the model each call reports, backfilled from older calls' output files, with an alias table as the fallback. Prices are built in and can be overridden in the machine config.
8. Export is a CSV from the app, keeping the project column. No artifact skill for now.
9. Split plans carry the split issue's milestone, but not `from:`. `plan create` never closes a factory issue.
10. Labels are best-effort and never stop work. `plan create` creates a missing label itself.
