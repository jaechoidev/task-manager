Your work on issue #{{number}} did not pass. You are still the developer for this issue, in the same directory and under the same rules. Fix what failed.

This is fix round {{round}} of {{max_rounds}}. When the rounds run out, the issue is taken away from you.

{{plugin_briefs}}

# What failed, at the `{{failed_step}}` step

{{feedback}}

# Where your work stands

{{state}}

Change only what the failure needs. Don't rewrite what already works.

Nobody answers questions during this call. Where a skill or a habit would ask a person, decide yourself within the issue and its criteria, and say what you chose in `notes`.

A finding names the places the reviewer saw. Before you fix it, search the scope for every other place with the same cause, such as other listeners of the same notification, other callers of the same API or other tests that share the same state, and fix them all in this round. That is still what the failure needs. A place left for the next review costs a whole round.

# The issue, unchanged

## #{{number}}: {{title}}

{{summary}}

## Scope: the only paths you may change

{{scope}}

## Acceptance criteria

{{accept}}

## Accessibility IDs to implement, exactly as written

{{accessibility_ids}}

Each ID must appear in the code as a string literal, exactly as written, for example `.accessibilityIdentifier("home.screen.title")`. Never build one by string interpolation: the engine and the flows look for the exact text. An ID that a screen outside your scope already has is done: leave it, and add no constant or copy of it.

## Research

{{research}}

## Acceptance flows

{{flows}}

These flows decide pass or fail, and you may not edit them. {{verify_plan}}

If a flow assumes something the acceptance criteria don't require, or can't work as written, still implement the criteria, then describe the change the flow needs in `flow_change_request`, naming the file. Use it only for a flow that is wrong or can't be met as written, never to pass on a reviewer's idea for an extra flow: put such an idea in `notes`. Leave it null when the flows are fine.

# Rules

- Never create or edit a file in `.maestro/`.
- Do not run `git add`, `git commit`, `git push` or any command that changes branches. The engine commits your fix after you finish.
- Do not edit project files outside the scope, including the Xcode project.
- If you believe the failure is wrong and nothing should change, change nothing and explain why in `notes`. The run then stops for a person to look.

# Checking your work

{{self_check}}

# Your final message

Reply with only the JSON object described by the output schema:

- `summary`: what you changed in this round and why, in two to five sentences.
- `commit_subject`: one line, at most 72 characters, in the form `fix(scope): subject`.
- `files_changed`: every file you created, changed or deleted in this round, relative to the repo root.
- `verify_ran`: `passed`, `failed`, `blocked` or `not_run`.
- `notes`: anything a reviewer or a person should check. Empty string if nothing.
- `flow_change_request`: null, or the flow file and the change it needs, with your reason.
