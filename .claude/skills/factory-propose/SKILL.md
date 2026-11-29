---
name: factory-propose
description: Use only when the user asks for new CityLoom feature proposals from the product owner. Files at most five as Linear issues in the Proposed state, which no factory loop reads. Never run by a loop, a station or a schedule.
---

# Factory propose: features for the user to pick from

Has the `product-owner` agent propose new features and files them in Linear, where the user picks: moving a proposal to `linear.intake` accepts it, canceling it rejects it. Run it only when the user asks: no loop, station or schedule calls it, and no other skill runs it on its own. Read `.claude/factory/README.md` first. Take names from `python3 "$CLAUDE_PROJECT_DIR/.claude/factory/factory.py" config`; any problem it lists stops the run.

## Steps

1. **The state exists.** `list_issue_statuses` for `linear.team`: a state named exactly `linear.proposed` must be there. If it is not, stop and tell the user to create it in Linear (a backlog-type status of the team). Do not use another state, and file nothing.
2. **Read every issue** of the team, in every state, canceled ones included: `list_issues` with `team: linear.team` and `includeArchived: true`, every page (follow `cursor` while `hasNextPage`), with key, title, description, state and labels. Where a listed description is cut short, read it with `get_issue`. If a page cannot be read, stop: a partial list would let a turned-down idea come back.
3. **Dispatch** the `product-owner` agent to **propose**, with those issues as text (key, state, title, description each). Do not propose anything yourself. It returns a JSON array of at most 5 `{ title, problem, whyNow, doneWhen, outOfScope, evidence }`, possibly empty. A reply that is not that (more than 5, a missing or blank field, an empty `doneWhen`): dispatch once more; a second bad reply stops the run with nothing filed. An empty array is an answer: report it and stop, without asking for more.
4. **Drop duplicates**: a proposal that asks for what an issue in any state already asks for (done, canceled and duplicate included), or what an earlier proposal of the reply does. When unsure, drop it and say so. Do not rewrite, merge or add to the proposals.
5. **File each one left** with `save_issue`, never passing an `id`: `team: linear.team`, `state: linear.proposed`, `labels: ["C-enhancement · amélioration"]`, the proposal's `title`, and a `description` of its texts, as given, under the headings `## Problem`, `## Why now`, `## Done when` (a list), `## Out of scope` and `## Evidence`. Set nothing else: no priority, assignee, project or relation. Check that the answer shows the issue in `linear.proposed` with that label. If an issue this run just created landed in another state, make one corrective save on it: `save_issue` with its `id` and `state: linear.proposed`, nothing else. If that fails or its answer does not show `linear.proposed`, add `labels.blocked` to it (`save_issue`, `addLabels`), so that the queue skips it. After any wrong answer (the state, even once corrected, or the label), or a call that leaves unclear whether the issue was made, file no more and report it with its key, if known, for the user to look at.

A proposal is never filed in another state: `linear.intake` is where only the user puts their picks, and the factory also takes issues from `linear.fallback`. `linear.proposed` is a backlog-type status, and Linear's `state` filter also matches a status type, so a listing by `Backlog` can return proposals: the queue (`factory-queue`) filters by the exact status name. Apart from the two exceptions of step 5, both on an issue this run just created (the corrective save of its state, and the save that adds `labels.blocked` when that one fails), this skill never moves, edits, relabels, comments on, closes or reprioritises an issue, and it posts no factory record.

## Report

Each issue filed, with its key and title; each proposal dropped, with the issue or proposal it repeats; or that there was nothing to propose. Say that the user accepts one by moving it to `linear.intake` and rejects it by canceling it, and that the factory takes none until then. List every call made, in order.
