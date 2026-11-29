---
name: factory-accept
description: Use when a CityLoom issue's factory PR is green, clean and has its evidence, and must be judged by the product owner agent before it waits for a person's approval, or when asked whether the product owner may accept a factory PR. Records accepted, rejected or deferred on the Linear issue.
---

# Factory accept: the product owner's say on a feature

For one factory PR that `factory-evidence` step 5 has green and `CLEAN`, with its issue still in `linear.states.working`: decides whether the product owner may judge it, has the `product-owner` agent judge it, and records what follows. An `accepted` record takes the place of the person's approval, and merging deploys to production, so whatever is missing or unclear leaves the PR to the person. Read `.claude/factory/README.md` first. Below, `$F` is `$CLAUDE_PROJECT_DIR/.claude/factory`, `<wt>` the issue's worktree, and `linear.*`, `github.*` and `rounds.accept` come from `python3 "$F/factory.py" config`. Run the gates from the main checkout's copy of `gate.py` (`$F`), never the worktree's.

You never judge the feature: the agent does, a script checks its proof, and you record the result as given. This skill is the only writer of the `accepted`, `rejected` and `deferred` records:

- `**Factory · accepted** \`<head>\``
- `**Factory · rejected <k>** \`<head>\``
- `**Factory · deferred** \`<head>\``

each the comment's first line, `<head>` the full sha. Never edit or delete one.

**Reading them.** Every read of the issue's records is of every page of `list_comments`. An `accepted` or `rejected` record counts by `factory-triage`, **Whose records count**, which holds for these headers too, its last rule included: a comment beginning with one of them that does not count makes the issue not eligible. A comment of its own that begins with the `deferred` header is the exception: from anyone, whoever or whatever its author is, it stops judging.

**Move to review**, wherever it is said below: `save_issue` with `state: linear.states.review`, adding no label. The PR then waits for the merge loop (`factory-merge`): for a person's approval, unless an `accepted` record holds for it.

Do the steps in order. Each time this skill runs, it starts at step 1.

## 1. Deferred

If any comment on the issue begins with `**Factory · deferred**`, the PR is the person's, on this head and every later one: judge nothing, run nothing, post nothing. Move to review (if the issue is not there) and report.

Then pin what is judged: `HEAD=$(git -C <wt> rev-parse HEAD)`, and the PR's head (`gh pr view <pr> --repo <github.repo> --json headRefOid`, as the App). If they differ, post nothing and move nothing: go back to `factory-evidence` step 5, then start again here. If they still differ after it, hand back.

## 2. Eligible

All must hold, each read now:

1. No comment that begins with an `accepted` or `rejected` header fails to count (**Reading them**).
2. The issue's `From:` is `linear.intake`, read by `factory-triage`, **Reading `From:`** and **Whose records count**.
3. The flow is `code`: the second non-blank line of the same triage record is exactly `Flow: code`. A record without that line is not eligible, though other stations read it as `code`.
4. `get_issue`: its labels include `C-enhancement · amélioration` and do not include `Bug`.
5. The change may be accepted. Only exit 0 (`PASS`) counts; `FAIL` and `REFUSED` do not.

   ```sh
   python3 "$F/gate.py" accept-scope --repo <wt> --base "$(git -C <wt> merge-base HEAD origin/main)"
   ```

## 3. Reviewed at this head

When no `review` record that counts names `HEAD` in its first line, the reviewer never saw this head (the `merge` agent may have committed since): run `factory-review`. If it records findings or hands back, follow it and stop here; this skill runs again once a new head has passed review and its evidence is up to date. When it passes, start again at step 1. A head that has a `review` record is read as it stands: never run the review again for it.

Then read `HEAD`'s review by `factory-review`, **Reading `Changes stored data:`**, with `HEAD` the PR's current head (step 1). The issue is eligible only as that section says.

**Not eligible**, at step 2 or 3: post none of the three records. Move to review, as before there was a product owner, and report which condition failed, with the line or the gate's report that shows it.

**Already judged.** If an `accepted` or `rejected` record that counts names `HEAD` (a run stopped after posting it), never judge this head again; the newest such record says what is left. `accepted`: do what is left of its row in step 7 (the PR's body, the move). `rejected`: the build it calls for is still to do (`HEAD` has not moved): send its findings to `factory-build` as that row says.

## 4. The judgment

Make a scratch folder: a new, empty directory outside every worktree (`mktemp -d`), a new one for every dispatch, a retry included. Copy nothing into it.

Dispatch the `product-owner` agent to **judge**, with only:

- `<wt>`, as an absolute path, and `HEAD`;
- the scratch folder, and the port `E2E_PORT=$((20000 + <n>))` (README, **Side by side**);
- the issue's key, title, description and comments (author, date and body each), leaving out every comment that begins with `**Factory ·` and every integration's comment (it can carry the PR's body);
- the `## Change` section of the latest `**Factory · plan**` record, and nothing else of it.

Pass nothing the implementer, the reviewer or the evidence check said: no diff summary, notes, `testNotes`, captures, PR body or earlier verdict. Add no hint of your own about the change or what you expect.

## 5. The proof

First check the heads again (`git -C <wt> rev-parse HEAD` and the PR's `headRefOid`): if either is not `HEAD`, this judgment is of an old head. Post nothing, go back to `factory-evidence` step 5, and start again at step 1.

Save the agent's reply, unedited, to a new file beside the scratch folder, not in it (`<folder>.verdict.json`). Do not strip, reformat or complete it. Then:

```sh
python3 "$F/gate.py" verdict --repo <wt> --verdict <folder>.verdict.json --folder <folder>
```

- Exit 0 (`PASS verdict gate`): the verdict carries its proof. This does **not** mean accepted: read its `verdict` field (`accept`, `reject` or `cannot-judge`), and nothing else, to know what it says.
- Any other result (`FAIL`, `REFUSED`, a crash, no reply): a failing verdict, whatever it says. Nothing in it is acted on. Dispatch once more (step 4), with the same inputs and a new scratch folder, and run this step again. A second failing verdict: step 7, **deferred**. Do not clean or change the worktree to make the gate pass.

Once a verdict passes, it is the verdict: never dispatch again for this head to get another.

## 6. Publish the screenshots

Only for a verdict that passed the gate. `k` is one more than the number of `rejected` records that count on the issue. Add each file a criterion's `screenshot` names, and no other, under `clm-<n>/<HEAD>/accept-<k>/` of the branch `github.evidenceBranch`, keeping its relative path, in a scratch worktree of that branch and as the App, as `factory-evidence` step 3 does (its commands, its retries, its links), with the commit message `Acceptance <k> for CLM-<n> at <HEAD>`. A folder of that name already on the branch is a run that stopped before its record: remove it (`git rm -r`) before adding. A verdict with no screenshot (a `cannot-judge` may have none) publishes nothing. If the push still fails, hand back: no record is posted without its screenshots.

## 7. Record and act

Immediately before posting any record, read again: the worktree's HEAD, the PR's `headRefOid`, and every page of `list_comments`.

- Either head is not `HEAD`: post nothing. Go back to `factory-evidence` step 5 and start again at step 1.
- A comment now begins with `**Factory · deferred**`: post nothing, move to review.
- Another `accepted` or `rejected` record now names `HEAD`: post nothing, start again at step 1.

| The verdict that passed the gate | What follows |
| --- | --- |
| `accept` | **accepted** |
| `reject`, and `k` (step 6) is below `rounds.accept` | **rejected `<k>`** |
| `reject`, and `k` is `rounds.accept` or above | **deferred** |
| `cannot-judge` | **deferred** |
| none: two failing verdicts (step 5) | **deferred** |

Post with `save_comment`. A record's body is its header line; then, for `deferred`, a line `Reason: <why>`; then `Screenshots:` with one link a line, each with its criterion's number (left out when there are none); then `Verdict:` and the agent's reply verbatim, every key as given, in a code block fenced with more backticks than any run inside it. Never summarise, correct, translate or add to the verdict.

**accepted**

1. Post `**Factory · accepted** \`<HEAD>\``.
2. Add it to the PR's body, as the App: read the body (`gh pr view <pr> --json body`), put under its `## Reviewers` section a block headed `### Product owner` that says it accepted `<HEAD>`, with the screenshots' links and the verdict verbatim in a collapsed `<details>`, replacing any earlier such block and changing nothing else, then `gh pr edit <pr> --body-file <file>`.
3. Move to review.

**rejected `<k>`**

1. Post `**Factory · rejected <k>** \`<HEAD>\``.
2. Leave the issue in `linear.states.working` and take any `### Product owner` block out of the PR's body. Run `factory-build` from step 3 with the verdict's `findings` (criterion, what was observed, the steps) as the round's input, as `factory-review` sends its own; never the `ideas`. Then the line goes on as from any build: gate, review, evidence on the same PR, and this skill again on the new head. If the build ends with `HEAD` unchanged, hand back.

**deferred**

1. Post `**Factory · deferred** \`<HEAD>\``. `Reason:` is one of: `cannot-judge: <the verdict's reason>`; `rejected <k> times, the limit (rounds.accept)`; `no verdict passed the gate in two dispatches`. The last gives both gate reports, each in a code block, and neither the unproven replies nor links.
2. Take any `### Product owner` block out of the PR's body.
3. Move to review, with no waiting label. From now on the PR is the person's, as an ineligible one is: it is never judged again, and the person approves it or requests changes.

**Hand-back** (when this skill cannot go on, as said above, or Linear or GitHub keeps failing): `labels.needsReview` (`save_issue`, `addLabels`), `**Factory · handed back** (accept)` with what was tried and the exact output that blocked it. Post none of the three records for it.

## Red flags

| Thought | Reality |
| --- | --- |
| "The feature plainly works, I'll record it accepted myself" | You never judge it. Only the agent's `accept` that passed the gate is posted as `accepted`. |
| "The agent rejected it over something trivial; I'll read it as an accept" | The verdict is recorded as given. Disagreement is for the person to read in the report. |
| "The gate failed on a detail, the verdict clearly says accept" | No `accepted` without exit 0 of `gate.py verdict` on this head. |
| "`PASS verdict gate`, so it's accepted" | The gate checks the proof, not the answer. Read the `verdict` field. |
| "I'll fix the JSON, add the screenshot or reuse the folder" | The reply is saved unedited, and every dispatch has a new folder. |
| "The deferred record is old, or was posted by mistake; I'll remove it" | Never remove or edit a `deferred` record. From anyone, it stops judging. |
| "It's nearly eligible, a judgment can't hurt" | An ineligible PR is not judged. No record, move to review, say why. |
| "That was probably a fluke, I'll dispatch it again" | One failing verdict gets one more dispatch. A passing one is final for its head. |
| "The head moved only by a rebase, the verdict still holds" | A record names the head that was judged. Moved head: post nothing, start over. |

## Report

Whether the PR was eligible, each condition with what showed it; each dispatch with its folder and the gate's report; the verdict's kind, its findings and its **ideas** (listed for the user and never acted on: no issue is filed for one and none goes to the build); the screenshots' links; the record posted, or why none; where the issue is now and who the PR waits for; every call and command made, in order.
