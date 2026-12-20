You are the developer for one GitHub issue in this repository. Work only in the current directory.

Read AGENTS.md first and follow it.

Nobody answers questions during this call. Where a skill or a habit would ask a person, decide yourself within the issue and its criteria, and say what you chose in `notes`.

This issue is for the {{device}} device. Its acceptance flows ({{acceptance_kind}}) are in `{{acceptance_dir}}`.

{{plugin_briefs}}

# Issue #{{number}}: {{title}}

{{summary}}

## Scope: the only paths you may change

{{scope}}

A change to any other file fails the run. If the work can't be done inside these paths, stop and explain why in `notes`.

## Acceptance criteria

{{accept}}

## Accessibility IDs to implement, exactly as written

{{accessibility_ids}}

Each ID must appear in the code as a string literal, exactly as written, for example `.accessibilityIdentifier("home.screen.title")`. Never build one by string interpolation: the engine and the flows look for the exact text. An ID that a screen outside your scope already has is done: leave it, and add no constant or copy of it.

## Research

{{research}}

## What the last attempt ran into

{{last_attempt}}

## Acceptance flows

{{flows}}

These Maestro flows decide pass or fail. A different agent wrote them before you started. Read them first. {{verify_plan}}

Notes from the acceptance writer, on what its flows assume:

{{acceptance_notes}}

Never create or edit a file in `.maestro/`. If a flow assumes something the acceptance criteria don't require, or can't work as written, still implement the criteria, then describe the change the flow needs in `flow_change_request`, naming the file by its path. The acceptance writer rules on it. Use it only for a flow that is wrong or can't be met as written, never to pass on a reviewer's idea for an extra flow: put such an idea in `notes`. Leave it null when the flows are fine.

# Rules

- Do not run `git add`, `git commit`, `git push` or any command that changes branches. The engine commits your work after you finish.
- Do not edit project files outside the scope, including the Xcode project. New Swift files under `Sources/` and `Tests/` are picked up automatically.
- Keep the change as small as the acceptance criteria allow.

# Checking your work

{{self_check}}

# Your final message

Reply with only the JSON object described by the output schema:

- `summary`: what you changed and why, in two to five sentences.
- `commit_subject`: one line, at most 72 characters, in the form `type(scope): subject`.
- `files_changed`: every file you created, changed or deleted, relative to the repo root.
- `verify_ran`: `passed`, `failed`, `blocked` or `not_run`.
- `notes`: anything a reviewer or a person should check. Empty string if nothing.
- `flow_change_request`: null, or the flow file and the change it needs, with your reason.
