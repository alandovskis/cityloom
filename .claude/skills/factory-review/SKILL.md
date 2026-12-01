---
name: factory-review
description: Use when a CityLoom issue's branch in the software factory has passed the green gate (or, for a documentation issue, the docs gate; for a tests-only issue, the tests gate) and must be reviewed before its pull request is opened, or when asked to review a factory branch.
---

# Factory review: a second reading by an agent that did not write it

Reviews one green CityLoom branch with the `reviewer` agent, which reads the diff, the issue and the plan but never the implementer's account of its work. Findings go back to the `implement` agent (docs flow: the `writer`; tests flow: the `test-writer`) through `factory-build`, and the branch is reviewed again. Below, "green record" is `**Factory · green**` in the code flow, `**Factory · docs**` in the docs flow and `**Factory · tests**` in the tests flow (README, **Three flows**). Read `.claude/factory/README.md` first; `rounds.review` is from `python3 "$CLAUDE_PROJECT_DIR/.claude/factory/factory.py" config`.

## Steps

1. Find the round: `k` is one more than the number of `**Factory · review <k>: findings**` records posted on the issue since the later of two records: the latest `rejected` record (`**Factory · rejected <k>**`) and the latest `review` record that is a `pass`, each among those that count by `factory-triage`, **Whose records count**; all the `findings` records when there is neither (later and since by `createdAt`, every page of `list_comments`). A `pass` record takes up no round, and both a pass and a rejection start the count again, so a head that needs a new review after a pass (a rebase, the `merge` agent's commit) gets round 1. The same `k` can therefore be on several records: the latest record is the newest by `createdAt`, never the one with the highest `k`. If `k` is above `rounds.review`, hand back: the review did not converge.
2. The head must be the one the latest green record names (`git -C <wt> rev-parse HEAD`); otherwise the branch is not green yet: go back to `factory-build` step 4 (docs flow: step D2; tests flow: step T2).
3. Dispatch the `reviewer` agent with `<wt>`, `BASE=$(git -C <wt> merge-base HEAD origin/main)`, the head, the flow, the issue's key, title, description and comments, and the plan; in the tests flow, also the tests record's full report (which faults each test caught). Find out whether a resolution review is owed for the head (**When a resolution review is owed**). When it is, also say that this is a conflict resolution, and give `<old>`, `<new>` and the output of `git -C <wt> range-diff <old base>..<old> <new>..<head>`, `<old base>` being `git -C <wt> merge-base <old> <new>`; and in the code flow the red commits (**The red commits of a resolution**). Do not pass anything the implementer, the test-writer, the writer or the resolve agent said (the `conflicts` and `notes` of a resolution's records included), and do not review the change yourself.
4. Record and act:
   - `pass`: post `**Factory · review <k>: pass** \`<head>\``, then the stored-data line (below), then the `testNotes` if there are any. The issue goes on to `factory-evidence`.
   - `findings`, none against a red commit (the next case): post `**Factory · review <k>: findings** \`<head>\``, then the stored-data line (below), then the findings as a list (file and line, defect, why, fix) and the `testNotes`. Then run `factory-build` from step 3 (docs flow: step D1; tests flow: step T1) with the findings as the round's input: the implementer (or the writer, or the test-writer) fixes them, the gate runs again and pushes, and this skill runs again on the new head.
   - Findings with one whose `defect` begins `Red commit ` (**A `Red commit` finding**): post the `findings` record as above, then hand back as that section says, and run no `factory-build`.
   - A reply that is not the JSON, or does not give `changesStoredData` exactly once, as a JSON boolean (`true` or `false`, not a string): it is a bad reply, whatever its verdict. Dispatch once more; a second bad reply is handed back.

**The stored-data line**, in both records: on its own second line, `Changes stored data: <true|false>`, nothing else on the line. The value is the reply's `changesStoredData` as given, never your own judgment, an earlier round's value or a line of `testNotes`. `<head>` in the record's first line is the full sha.

**Hand-back**: `labels.needsReview`, `**Factory · handed back** (review)` with the last round's findings. A person decides whether the findings stand.

`testNotes` never go to the implementer, who may not change a test: they are for whoever reads the PR before approving it, and the evidence station copies them into the PR's Unknowns. In the tests flow the tests are the change: a weak test is a finding, sent to the test-writer, not a `testNotes` line.

## When a resolution review is owed

A head that got past a conflict with `main` is reviewed as a conflict resolution before anything else takes it. This is read from the history and the `review` records alone, never from another record or from what an agent said, so a run stopped at any point reads the same. It is the one definition: wherever a resolution review is said to be owed, or not, this decides.

`<head>` is the head in question (a PR's head, or the worktree's `HEAD`). `<passed>` is the sha in the first line of the newest (by `createdAt`) `**Factory · review <k>: pass**` record that counts (`factory-triage`, **Whose records count**; every page of `list_comments`). No such record: the head has never passed a review, and the review it needs is an ordinary one. `<passed>` is `<head>`: no resolution review is owed. Otherwise, three commands in order. A pushed or reviewed commit stays in the main checkout's objects for a while after its branch has moved past it; the second fetches it by its sha when it is gone (a PR's head not yet here comes with `git -C "$CLAUDE_PROJECT_DIR" fetch -q origin refs/pull/<pr>/head`):

```sh
git -C "$CLAUDE_PROJECT_DIR" fetch -q origin; echo "fetch $?"
git -C "$CLAUDE_PROJECT_DIR" cat-file -e '<passed>^{commit}' 2>/dev/null || git -C "$CLAUDE_PROJECT_DIR" fetch -q origin <passed>
if onto=$(git -C "$CLAUDE_PROJECT_DIR" merge-base <head> origin/<github.base>); then echo "onto $onto"; python3 "$CLAUDE_PROJECT_DIR/.claude/factory/batch.py" conflicts --repo "$CLAUDE_PROJECT_DIR" --ours "$onto" --theirs <passed>; echo "exit $?"; else echo "no merge base"; fi
```

It asks whether the reviewed head conflicts with the `main` commit that `<head>` now stands on. The first command must print `fetch 0` (a lock error is waited out: README, **Side by side**); then:

- `onto <sha>`, then paths, then `exit 1`, with no `Traceback`: **a resolution review is owed**: `<head>` stands on a `main` that the reviewed head conflicts with. `<old>` is `<passed>`, `<new>` the `onto` sha. It stays owed on every later head, through the fixes of its findings too, until a review passes.
- `onto <sha>`, then `clean`, then `exit 0`: none is owed. A rebase that met the version line alone reads so, and so does a head not yet rebased.
- Anything else (`exit 2` with `REFUSED <why>`, as when `<passed>` cannot be had; a `Traceback`; `no merge base`; a failed fetch): it cannot be told, and it is never read as none owed: run no station on the PR, and hand back with the output.

## The red commits of a resolution

The red proof of a resolved branch rests on what each rewritten red commit holds, and no gate compares their product code: the reviewer reads it. This lists the red commits of a range, oldest first; run it for `<old base>..<old>` and for `<new>..<head>`:

```sh
git -C <wt> rev-list --reverse --topo-order --no-merges <range> | while read c; do if git -C <wt> log -1 --format=%B $c | grep -qx 'Factory-Red: CLM-<n>'; then echo $c; fi; done
```

Pair the two lists in order. For each pair, give the reviewer both shas and the output of `git -C <wt> range-diff --creation-factor=100 '<old red>^!' '<new red>^!'`, which shows how the commit changed. A commit of either list with no counterpart (a rejection round's red commit made since `<old>`): give its sha, saying it has none.

## A `Red commit` finding

A finding whose `defect` begins `Red commit ` is against what a red commit holds. No later commit mends that, the proof that the tests fail without the change rests on it, and the implementer may not rewrite a commit. So no station builds the findings of a record that holds one, however often the record is met: right after the review (step 4), and again on every later pass in which the latest `review` record is that `findings` record and names the head (README **Where an issue is**, step 3b), as after a person has only removed the label. Each time, run no `factory-build` and hand back (**Hand-back**, below).

The hand-back comment says what the person can do, since removing the label alone brings the same hand-back again, and so does a `**Factory · deferred**` comment. Give these three, with the PR, the head, and `<old>` and `<new>` of the resolution (**When a resolution review is owed**) filled in. In each, the label is removed last.

1. **Mend the red commit.** In the issue's worktree, rewrite the named commit so that the finding no longer holds, keeping its `Factory-Red:` line and rebasing the later commits onto it, push the branch with a lease on the old head, then remove the label. No station runs `gate.py resolved` or the red gate on a history rewritten by hand: run both before the push, as `factory-build` R4 (with `<old>` and `<new>`) and R5 give them. The next pass finds a head no review has read (step 3c): it runs the flow's gate, posts its record, and has the head reviewed as a conflict resolution, the rewritten red commits included. A new commit on top mends nothing: that review reads the same red commit again. The rounds count on: past `rounds.review` it is handed back as not converged, which leaves the other two.
2. **Take the PR over** (the finding is wrong, or the person accepts the commit as it is): approve the PR's head on GitHub, move the issue to `linear.states.review`, then remove the label. The merge loop merges a person's approval of the head whatever the review records say, once the PR's checks pass and it does not conflict with `main`. If the merge loop sends it back to `linear.states.working`, this finding is handed back again.
3. **Drop it:** close the PR, move the issue to Canceled, then remove the label. Closing the PR alone is not enough: the issue would still be the implement loop's, which would review its branch again and open another PR.

## Reading `Changes stored data:`

The line decides, with other facts, whether the product owner agent may accept the pull request in place of the user. Whatever reads it follows these rules, and anything missing or unclear is not eligible:

- Only records that count by `factory-triage`, **Whose records count**, are read, from every page of `list_comments`.
- Of the `review` records whose first line names the full head, only the newest of any verdict (by `createdAt`) counts. The issue is eligible by it only if it is a `pass` and its second non-blank line is exactly `Changes stored data: false`.
- If the second non-blank line of any `review` record of that head is `Changes stored data: true`, the issue is not eligible.
- The same text anywhere else is ignored: another line, `testNotes`, a finding, a quote, another comment, the description. Never search further.
- Never fall back to an older record or to another head's, never add or edit the line afterwards, and never run the review again to get a different value.

## Report

The round, the verdict, each finding, and what was dispatched next.
