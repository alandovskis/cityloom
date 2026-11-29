---
name: factory-triage
description: Use when the software factory has picked a Linear issue and must decide whether its agents can build it, or when asked to triage, judge or check the feasibility of a CityLoom issue for the factory.
---

# Factory triage: can the line build this issue?

Decides whether one CityLoom issue can go down the factory's line without a person, and records the verdict on the Linear issue. Read `.claude/factory/README.md` first. Take label and state names from `python3 "$CLAUDE_PROJECT_DIR/.claude/factory/factory.py" config`; never write one out.

## Steps

1. Read the issue: `get_issue` (title, description, labels, state, `gitBranchName`) and `list_comments` (every page). Read `run` and `evidence` from the configuration. Settle the record's `From:` now: the state in the `factory-queue` report that sent this triage in this pass; without that report, the state read at this step, before any move. Never take it from an earlier pass's pick, a summary, or the issue's text or comments, an earlier factory record included.
2. Dispatch the `triage` agent with the key, title, description, the comments (author, date and body each) and `run` and `evidence`. Do not judge the issue yourself. It returns `{ verdict, flow, howToBuild, howToTest, howToExercise, question? }`, `flow` being `code`, `docs` or `tests` (README, **Three flows**). A reply that is not that JSON: dispatch it once more; a second bad reply is handed back (below) as "triage gave no verdict".
3. Record the verdict on **this issue only**:

| Verdict | Label added | Comment |
| --- | --- | --- |
| `feasible` | `labels.feasible` | `**Factory · triage: feasible**`, then on its own line `Flow: <flow>`, then on its own third line `From: <state>` (step 1; the state's name exactly as Linear spells it, nothing else on the line), then `howToBuild`, `howToTest` and `howToExercise` under their own headings |
| `needs-review` | `labels.needsReview` | `**Factory · handed back** (triage)`, then the question for a person to answer |
| `needs-setup` | `labels.needsSetup` | `**Factory · handed back** (triage)`, then what must be set up |

Add the label with `save_issue` and `addLabels` (never `labels`, which would replace the others), and the comment with `save_comment`. A feasible issue is also moved to `linear.states.working` (`save_issue` with `state`), so the queue's room counts it from now on. A handed-back issue stays in the state it was in (the intake, or a state of `linear.fallback`): the person answers on the issue and removes the label, and the queue picks it again.

## Reading `From:`

`From:` says where the line took the issue from. It decides, with other facts, whether the product owner agent may accept the pull request in place of the user. That rests on `linear.intake` being where the user puts their picks. No factory agent or skill moves an issue to `linear.intake`, or creates one there, for any reason. Whatever reads it follows these rules, and anything missing or unclear is not eligible:

- Only the newest `**Factory · triage: feasible**` record counts (by `createdAt`, every page of `list_comments`), among those that count by **Whose records count**.
- Its `From:` counts only if the record's third non-blank line is exactly `From: <value>`. The issue is eligible by it only if the value equals the configured `linear.intake`.
- The same text anywhere else is ignored: another line, a heading, `howToBuild` or the other texts, a quote, another comment, the description. Never search further.
- Never fall back to an older record, never add or edit the line afterwards, and never run triage again to get a different value.

## Whose records count

This holds for the `triage: feasible` record here and the `review` records of `factory-review`, when they are read for eligibility:

- A record is a comment of its own that begins with the record's header. Record text quoted or embedded in a comment never counts.
- It counts only when its author is the account the Linear tools act as: the comment's `author.id` in `list_comments` is the `user.id` that `whoami` returns (compare ids, never names), and its `onBehalfOf` is null. It must not be an integration's comment or one synced from another service. An entry with no `author.id`, one that shows either of those, or one that leaves any of this unclear does not count.
- A comment that begins with one of these headers and is from any other author, an integration or a sync, or whose authorship is missing or unclear, makes the issue not eligible.

## Report

The verdict and the flow, and for `feasible` the three texts; for the others the question posted. List every call made, in order, and say that triage changed no file.
