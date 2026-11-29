---
name: factory-implement
description: Use when asked to run the software factory's implement loop - to take planned CityLoom issues through their worktree, tests, code, review and evidence to a pull request that the product owner accepts or that waits for a person's approval - or to see what the factory is building. One pass per run; /loop /factory-implement keeps it going.
---

# Factory implement: from the plan to a PR ready to merge or to be approved

One pass of the factory's implement loop (README, **Four loops**): every planned issue moves on by as many stations as it can, side by side, from its worktree to a pull request that is green, `CLEAN`, and either accepted by the product owner or waiting for a person's approval (`factory-accept` says which). It starts at the `**Factory · plan**` record (posted by `factory-intake`) and ends when the issue is in `linear.states.review`, where the merge loop (`factory-merge`) takes it. Read `.claude/factory/README.md` first. It keeps no state: each pass reads Linear, Git and GitHub again.

**Unattended**: `/loop /factory-implement`, in its own session beside the other loops. While agents or gates run, the next pass starts when they finish; with nothing to do but wait for a person or CI, wait about ten minutes. Needs its tool permissions settled beforehand (auto mode, or an allow list) and the workspace trusted, since the guard is a project hook.

## 0. Before anything

README, **Before a pass**, steps 1 to 5: the configuration, the App's token, `git fetch` and the database, Linear, and Node.

## 1. Read where everything is

List the team's issues in `linear.states.working` that have a `**Factory · plan**` record. For each, read its labels and comments and its worktree, and place it by README **Where an issue is** (steps 2 to 8). Leave alone those waiting for a person (step 2). Write the list down before acting: key, worktree, port, place, what it waits for.

## 2. Issues in flight

Every issue that waits for no person runs down the line at once, each on its own (README, **Side by side**): start the station its place names for each of them, and keep each one going down the line while its stations pass:

| Place | Station |
| --- | --- |
| planned, no worktree | `factory-plan` step 4, then `factory-build` (from the test-writer, or the writer in the docs flow) |
| planned, worktree | `factory-build` (from the test-writer, or the writer in the docs flow) |
| red, not green | `factory-build` step 3 |
| docs flow, commits but no `docs` record at the head | `factory-build` step D2 |
| tests flow, commits but no `tests` record at the head | `factory-build` step T2 |
| green (docs flow: `docs` record; tests flow: `tests` record), not reviewed at the head | `factory-review` |
| reviewed and passed at the head, no PR | `factory-evidence` |
| PR open and issue in `linear.states.working`: rejected, not built (README **Where an issue is**, step 3a) | `factory-build`, **A rejection round** |
| the same: review findings at the head (3b) | `factory-build` step 3 with them (docs flow: D1; tests flow: T1) |
| the same: a review owed (3c) | `factory-review`, or `factory-build`'s gate first when no green record names the head; then `factory-evidence` from step 1 |
| the same: none of those (3d), an accepted PR not yet moved, an unfinished judgment and a deferred PR among them | `factory-evidence` step 5 (the `merge` agent, the gate and the evidence if the head needs them, then `factory-accept`) |

The last four rows are also how a PR comes back from the merge loop: when `main` moved under it or a check went red while it was not approved, `factory-merge` moves its issue back to `linear.states.working`, and this loop places it again. `factory-accept` moves the issue to `linear.states.review` (accepted, deferred, or not eligible) or sends it back to the build (rejected, or review findings); a deferred PR is the person's, and `factory-accept` only moves it back. Only `factory-evidence` step 5 and `factory-build`'s **A rejection round** lead to it.

**One judgment of an issue at a time.** While `factory-accept` runs for an issue, its `product-owner` agent in the background included, run no other station, agent or gate for that issue, and no second `factory-accept`. A judgment that ended with no recorded answer is never asked again: the next run defers the PR to the person.

A station that hands back ends that issue's turn; the others go on. Do not do a station's work yourself: each station's skill dispatches its own agent.

**How to run them side by side.** Subagents cannot dispatch subagents, so the issues are not handed to one agent each: you run every issue's stations yourself, interleaved. Dispatch each station's agent in the background and run each gate (`gate.py`, `just e2e`, captures) as a background command, so that no issue waits on another's agent or gate. When one finishes, take that issue's next step and dispatch it the same way. Keep a line per issue (key, worktree, port, station, round) and update it at each step: the rounds a station counts are per issue. The pass ends when every issue has stopped: handed back, waiting for CI, or in `linear.states.review`.

**Opening PRs.** `factory-evidence` opens a PR only while fewer than `caps.awaitingApproval` factory PRs are open; an issue reviewed and passed beyond that waits at its place for the next pass.

## 3. Report

The table of every issue: key, title, where it is, what it waits for and what this pass did to it; the PRs opened or prepared again, each with what `factory-accept` said (accepted, rejected, deferred, not eligible and why) and the ideas it listed; where each issue now is; the hand-backs with their reasons; the bugs filed by the tests flow. When nothing moved and nothing is running, say the implement loop is idle. Then print the status (README, **Status**) with `implement` as its loop, as the last thing of the run, also when the pass stopped before it began.

## Red flags

| Thought | Reality |
| --- | --- |
| "The gate is wrong here, I'll pass it on" | Only `PASS` goes on. A gate you believe is wrong is a hand-back with its output. |
| "It's a one-line fix, I'll make it myself" | Stations dispatch their agents. The orchestrator writes no test and no code. |
| "The test is clearly wrong, let the implementer fix it" | A dispute goes to a person. Nobody but the test-writer changes a test. |
| "It's documentation, it needs no gate" | The docs flow has its own: only the docs gate's `PASS` goes on. |
| "This doc issue also needs a small code change" | Then it is the code flow's. The docs flow changes only documentation. |
| "This test caught no fault; the faults are wrong, I'll pass it" | Only the tests gate's `PASS` goes on. The planner may revise the faults once; after that it is a hand-back. |
| "The PR is open, I'll move the issue to review now" | Only `factory-accept` moves it, run once the `merge` agent has handed it back green and `CLEAN` (`factory-evidence` step 5): the state tells the merge loop it may take it. |
| "It was rejected, but the rebase made a new head, so I'll prepare it and have it judged" | A rejection holds on every head until its findings are built: they go to the build first. |
| "This issue has no plan yet, I'll plan it here" | Triage and plan are the intake loop's. |
| "This issue's e2e can use the usual port" | Every issue has its own `E2E_PORT`: a server on another's port would be reused, serving the wrong build. |
