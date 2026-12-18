---
name: factory-interview
description: Interview the person about a feature and write its intent card, the signed record of examples, goals, anti-goals and decisions that a factory plan is written from. Use when the person says "interview me", "let's plan a feature", "make an intent card", "what should we build next", or starts planning a feature or a release, in a repository run by factory. Run it before factory-plan.
---

# Interview the person and write an intent card

A factory plan says what to build. It doesn't say why, what is out, or what must never happen, and the agents that build an issue only see the plan. An intent card holds that: one page the person signs before any plan is written. The `factory-plan` skill writes the plan from it.

The person talks, you write. They may be on a voice call and not looking at a screen, so every question has to work read aloud.

## 1. Say where the project stands

Before any question, read what exists and tell the person:

- The roadmap, `plans/ROADMAP.md` on `main`, when there is one. See [The roadmap](#the-roadmap).
- The plans and cards on `main`: `git fetch origin && git ls-tree --name-only origin/main plans/`, then `git show origin/main:plans/<file>`.
- Open and closed issues and the milestones: `gh issue list --state all --limit 200`, `gh api repos/{owner}/{repo}/milestones`.
- The code on `origin/dev`, `AGENTS.md`, and the flows in `.maestro/`.
- The tags: `git ls-remote --tags origin`.

Report three lists: what is done, what is planned, and what is missing or was put off on purpose. Then read out the roadmap's Inbox and sort it with the person, as the `factory-roadmap` skill's "Sort the Inbox" says. The person picks a feature from all of it or names a new one.

If there is no roadmap, make one as the `factory-roadmap` skill's "Make it" says, and show it to the person before saving it. It is observed, so the person corrects it first.

**What you read from the code is observed, not decided.** Say "observed: the app does X today", never "the rule is X". A behaviour found in code may be a bug. It becomes a rule only when the person signs it as a decision.

## 2. Propose the size

Say which of these the work is, and why. The person confirms or changes it, since skipping the card is a decision too.

| Size | What it gets |
| --- | --- |
| A `size:S` change with no new decision | No card. It becomes an issue in the version's milestone, which the `factory-collect` skill plans |
| A feature | One card |
| A release with several features | One card per feature, interviewed one at a time. Never two features in one card |

Ask which version the card ships in. The card's ID is the plan's ID, `<version>-<name>`, as the `factory-plan` skill names plans. Once `v<version>` is tagged, the work goes in a later version.

## 3. Look for an interview to resume

A draft card lives on a branch named `card/<plan-id>`:

```bash
git ls-remote --heads origin 'card/*'
```

If one matches the feature, read it (`git show origin/card/<plan-id>:plans/<plan-id>.md`), tell the person which sections are filled, and go on from the first empty one. Otherwise tell the person once that the draft will be saved to a branch on GitHub as you go, and start it at the end of the first section:

```bash
git fetch origin
git switch -c card/<plan-id> origin/main
```

## 4. Interview

- **One question at a time.** Short enough to answer aloud. Write nothing into the card as the person's until they have said it.
- **Open questions first.** Ask them to describe a real situation. Offer choices only when a fork has choices you can name, or when they say they're not sure. Then give two or three concrete candidates to accept or reject.
- **Build each question on their last answer** or on something you found in the code.

Go through the sections in this order:

1. **Examples.** At least three "when this, the person does that, the screen shows this" cases, and at least one counterexample: something that must not happen.
2. **Boundaries.** What this change will not do, and the anti-goals: outcomes that are never acceptable even when a goal is met. Bring the anti-goals of earlier cards that still apply.
3. **Decisions.** Every fork the examples exposed. Edge cases are where they hide: the limit, the empty state, deleting something that is in use, each device, what happens to old data.

   **A decision about standard platform behaviour names the component.** A push, a sheet, a list with swipe actions, tabs, an edge swipe or a system picker: the decision says which platform component gives it, as in "the list is pushed with SwiftUI's `NavigationStack`", not only how it looks. A decision that names only the look leaves the developer to build it by hand. On 2026-12-17, card 0.3.0-list's D4 said the list slides in "the way iOS pushes a screen", both attempts of BLNK-Tracker-Water #101 hand-built the slide, and each review found new defects that the system's push doesn't have. When you don't know the component, say so and make it an open question.
4. **Design.** Ask for the Figma frame of each screen or state the examples touch, and write its link down. With a Figma tool connected, read the frame and name its elements from it. Then list the accessibility ID of every element an example taps or reads, in the format `AGENTS.md` gives, reusing the ID of an element that exists already. When there is no design, say so in the card and name the IDs from the examples. A screen nobody has designed is an open question, not something to invent.

   **Check that each ID can live on its element.** A control the system draws, such as a navigation bar's Back, a swipe action, a tab bar item, an alert's button or a system picker's row, takes no custom ID the usual way. A custom control that carries one replaces the system's and what it does: hiding the system Back also turns off its edge swipe. For an A item on such a control, write how flows find it instead, usually by its text, or make the custom control a decision the person signs. Card 0.3.0-list's A10 put `days.sheet.back` on the list's system Back.
5. **Open questions.** Anything still unknown. One that blocks the plan becomes a spike issue in the plan.

When a topic turns out to be its own feature, say so and move it to its own card. Leave a line under "Not doing" that names it.

**After each section, save the draft.** Write the card with its status line reading `Status: draft, not signed`, then:

```bash
git add -- plans/<plan-id>.md
git commit -m "card: draft <plan-id>, <section>" -- plans/<plan-id>.md
git push -u origin card/<plan-id>
```

A call that drops or a session that ends then loses nothing. Switch the checkout back to the branch it was on when the interview ends.

## 5. The card

`plans/<plan-id>.md`, next to the plan it becomes.

```markdown
# <plan-id>: intent

Status: draft, not signed

Intent: <one sentence: who gets what, and why now>

## Examples
- E1: When <situation>, <the person's action> shows <visible result>.
- X1: When <situation>, <thing that must not happen>.

## Goals
- G1: ...

## Not doing
- N1: ...

## Anti-goals
- AG1: <outcome that is never acceptable, even if a goal is met>

## Decisions
- D1: <choice> — approved by <person> on <date>
- D2: <choice> — proposed, not signed

## Design
- F1: <screen or state> <Figma frame link, or "no design: built from E1 and E2">
- A1: `<feature>.<screen>.<element>`, <what it is, and the frame it is in>

## Observed
- O1: <what the app does today, and the file it was read from>

## Open questions
- Q1: ... (spike: yes/no)

## Notes for the plan
<What the code makes hard: data that has to move, an existing flow the change breaks, a platform limit.>
```

Rules for the items:

- **Every item is one line that starts `- <ID>:`.** factory reads the IDs from those lines, so the card stays plain markdown. The letters say what an item is: E an example, X a counterexample, G a goal, N not doing, AG an anti-goal, D a decision, F a design frame, A an accessibility ID, O observed, Q an open question.
- **An ID never changes and is never reused.** No renumbering, even when an item is dropped or the order looks odd.
- **A dropped item is struck through with its date, never deleted:** `- ~~D4: A new drink goes first~~ (dropped 2026-12-20: replaced by D9)`. Plans and comments that name D4 still find it.
- **Only what the person said is theirs.** A decision they made reads `approved by <person> on <date>`. A choice you filled in is a decision too, with its own D number from the start, and reads `proposed, not signed`.
- **A design choice you make on your own starts with `My call:`.** That is anything the person never brought up: a control, a feature, a timer, a default, a behaviour. It is always a D item, never folded into an example or a goal, and reads `proposed, not signed` like any choice you fill in: `- D6: My call: a small "Undo" shows next to the total for 4 seconds after a drop`. Say which anti-goal or example it touches. BLNK-Tracker-Water's first design added that Undo as "My call" though its anti-goals allowed nothing on the home screen beyond the jar and the total. Nobody confirmed it, and its 4-second window later failed flows at random.
- **Observed items stay observed** until the person makes one a decision. Then add the decision and point at it: `- O1: ... (signed as D7)`.
- **Accessibility IDs are part of what is signed.** Flows find elements by them, so the plan's criteria and its `accessibility_ids` use exactly the A items.

## 6. Sign

First ask about each `My call:` line on its own, one at a time: what it adds, which example or anti-goal it touches, and whether to keep it or drop it. Strike through each one they drop. A kept one reads `approved by <person> on <date>` and keeps its `My call:`.

Then read the person every other line that says `proposed, not signed`, in one message, and ask whether they hold. For each one they accept, change it to `approved by <person> on <date>`. Strike through each one they reject, and add the decision they give in its place under a new number.

The card is signed when no line says `proposed, not signed` and every open question is either answered or marked as a spike. Change the status line to `Status: signed by <person> on <date>`, and set the feature's row in `plans/ROADMAP.md` to `carded` with the card's path, adding the row if it has none. Save both files once more as in step 4, adding `plans/ROADMAP.md` to the `git add` and the `git commit`. Tell the person what is in the card: how many examples, the anti-goals, and the decisions.

Then hand over to the `factory-plan` skill, which writes the plan from the card and opens one pull request into `main` with both files. Ask before starting it.

## The roadmap

`plans/ROADMAP.md` is the one list of what the project is for. Its shape, its status words (`idea`, `carded`, `shipped`) and how its Inbox is sorted are in the `factory-roadmap` skill. Follow it, with two differences during an interview:

- **This skill sets `carded`.** When the card is signed (step 6), set the feature's row to `carded` with the card's path, adding the row if it has none.
- **Its changes ride with the card.** Keep the sorted roadmap in the working tree until the `card/<plan-id>` branch exists, and save it there with the card's first section, so it merges with the plan. When the session ends with no card, because everything was small, save it on its own as the `factory-roadmap` skill's "Save" says, as `docs(roadmap): sort-inbox`. Ask first.

## Changing a signed card

A plan can't change after it merges. Its card can, through a pull request into `main` that edits only `plans/<plan-id>.md`, which the person merges.

- Update the item's line in place and keep its ID.
- Add a line under an `## Amendments` section at the end: the date, the IDs that changed, why, and the issue that showed it.
- Never edit the plan's YAML in the same pull request. New work the change needs goes in a new plan, such as `<plan-id>-amend`, whose issues name the changed items.
- An agent proposes a change. Only the person merges it.
