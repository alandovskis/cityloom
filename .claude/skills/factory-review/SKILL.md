---
name: factory-review
description: Use when a CityLoom issue's branch in the software factory has passed the green gate (or, for a documentation issue, the docs gate; for a tests-only issue, the tests gate) and must be reviewed before its pull request is opened, or when asked to review a factory branch.
---

# Factory review: a second reading by an agent that did not write it

Reviews one green CityLoom branch with the `reviewer` agent, which reads the diff, the issue and the plan but never the implementer's account of its work. Findings go back to the `implement` agent (docs flow: the `writer`; tests flow: the `test-writer`) through `factory-build`, and the branch is reviewed again. Below, "green record" is `**Factory · green**` in the code flow, `**Factory · docs**` in the docs flow and `**Factory · tests**` in the tests flow (README, **Three flows**). Read `.claude/factory/README.md` first; `rounds.review` is from `python3 "$CLAUDE_PROJECT_DIR/.claude/factory/factory.py" config`.

## Steps

1. Find the round: `k` is one more than the number of `**Factory · review <k>: findings**` records posted on the issue since the later of two records: the latest `rejected` record (`**Factory · rejected <k>**`) and the latest `review` record that is a `pass`, each among those that count by `factory-triage`, **Whose records count**; all the `findings` records when there is neither (later and since by `createdAt`, every page of `list_comments`). A `pass` record takes up no round, and both a pass and a rejection start the count again, so a head that needs a new review after a pass (a rebase, the `merge` agent's commit) gets round 1. The same `k` can therefore be on several records: the latest record is the newest by `createdAt`, never the one with the highest `k`. If `k` is above `rounds.review`, hand back: the review did not converge.
2. The head must be the one the latest green record names (`git -C <wt> rev-parse HEAD`); otherwise the branch is not green yet: go back to `factory-build` step 4 (docs flow: step D2; tests flow: step T2).
3. Dispatch the `reviewer` agent with `<wt>`, `BASE=$(git -C <wt> merge-base HEAD origin/main)`, the head, the flow, the issue's key, title, description and comments, and the plan; in the tests flow, also the tests record's full report (which faults each test caught). When the green record of the head holds a line `Conflict resolution: \`<old>\` onto \`<new>\`` (`factory-build`, **Resolving a conflict**), also say that this is a conflict resolution, and give `<old>`, `<new>` and the output of `git -C <wt> range-diff <old base>..<old> <new>..<head>`, `<old base>` being `git -C <wt> merge-base <old> <new>`. Do not pass anything the implementer, the test-writer, the writer or the resolve agent said (that record's `conflicts` and `notes` included), and do not review the change yourself.
4. Record and act:
   - `pass`: post `**Factory · review <k>: pass** \`<head>\``, then the stored-data line (below), then the `testNotes` if there are any. The issue goes on to `factory-evidence`.
   - `findings`: post `**Factory · review <k>: findings** \`<head>\``, then the stored-data line (below), then the findings as a list (file and line, defect, why, fix) and the `testNotes`. Then run `factory-build` from step 3 (docs flow: step D1; tests flow: step T1) with the findings as the round's input: the implementer (or the writer, or the test-writer) fixes them, the gate runs again and pushes, and this skill runs again on the new head.
   - A reply that is not the JSON, or does not give `changesStoredData` exactly once, as a JSON boolean (`true` or `false`, not a string): it is a bad reply, whatever its verdict. Dispatch once more; a second bad reply is handed back.

**The stored-data line**, in both records: on its own second line, `Changes stored data: <true|false>`, nothing else on the line. The value is the reply's `changesStoredData` as given, never your own judgment, an earlier round's value or a line of `testNotes`. `<head>` in the record's first line is the full sha.

**Hand-back**: `labels.needsReview`, `**Factory · handed back** (review)` with the last round's findings. A person decides whether the findings stand.

`testNotes` never go to the implementer, who may not change a test: they are for whoever reads the PR before approving it, and the evidence station copies them into the PR's Unknowns. In the tests flow the tests are the change: a weak test is a finding, sent to the test-writer, not a `testNotes` line.

## Reading `Changes stored data:`

The line decides, with other facts, whether the product owner agent may accept the pull request in place of the user. Whatever reads it follows these rules, and anything missing or unclear is not eligible:

- Only records that count by `factory-triage`, **Whose records count**, are read, from every page of `list_comments`.
- Of the `review` records whose first line names the full head, only the newest of any verdict (by `createdAt`) counts. The issue is eligible by it only if it is a `pass` and its second non-blank line is exactly `Changes stored data: false`.
- If the second non-blank line of any `review` record of that head is `Changes stored data: true`, the issue is not eligible.
- The same text anywhere else is ignored: another line, `testNotes`, a finding, a quote, another comment, the description. Never search further.
- Never fall back to an older record or to another head's, never add or edit the line afterwards, and never run the review again to get a different value.

## Report

The round, the verdict, each finding, and what was dispatched next.
