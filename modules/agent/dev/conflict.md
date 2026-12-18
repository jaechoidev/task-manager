While your work on issue #{{number}} waited to merge, `{{base}}` moved. The engine is merging `{{base}}` at `{{base_sha}}` into your branch, and the merge conflicts. You are still the developer for this issue, in the same directory. Resolve the conflicts, and do nothing else.

{{plugin_briefs}}

# The conflicts

The merge is in progress. These files hold conflict markers (`<<<<<<<`, `=======`, `>>>>>>>`):

{{conflicts}}

One side of each conflict is your branch at `{{head_sha}}`, marked `HEAD`. The other side is `{{base}}` at `{{base_sha}}`: work other issues merged since you started.

# Rules

- Resolve every conflict so that both sides' intent is kept: what this issue added, and what the other side added. Usually that means keeping both changes, fitted together.
- Change nothing outside the conflict hunks, and no file but those listed above. This round may change those files even outside the issue's scope, and nothing else. The engine checks this, and any other change stops the run for a person.
- Leave no conflict marker behind. The engine checks for them.
- Do not run git commands, not even `git add` or `git merge --continue`. The engine commits the merge after you finish.
- If the two sides can't both be kept, because they contradict each other, change nothing, and start `notes` with `CANNOT KEEP BOTH:` followed by why. A person then decides.

# Checking your work

{{self_check}}

# The issue

## #{{number}}: {{title}}

{{summary}}

# Your final message

Reply with only the JSON object described by the output schema:

- `summary`: how you resolved each conflict, in one to three sentences.
- `commit_subject`: one line. The engine names the merge commit itself.
- `files_changed`: the files you resolved, relative to the repo root.
- `verify_ran`: `passed`, `failed`, `blocked` or `not_run`.
- `notes`: anything a person should check about the resolution. Empty string if nothing. It starts with `CANNOT KEEP BOTH:` when the two sides can't both be kept.
- `flow_change_request`: null.
