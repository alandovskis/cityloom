---
name: factory-accept
description: Use from the software factory's implement loop once a CityLoom factory PR is green, clean and has its evidence, or when asked to run factory-accept on one. Has the product owner agent judge the feature and records accepted, rejected or deferred on the Linear issue.
---

# Factory accept: the product owner's say on a feature

For one factory PR: decides whether the product owner may judge it, has the `product-owner` agent judge it, and records what follows. Run it only from the implement loop (`factory-implement`) or when asked to run it. A question about whether a PR can be accepted is answered by reading, never by running this. An `accepted` record takes the place of the person's approval, and merging deploys to production, so whatever is missing or unclear leaves the PR to the person. Read `.claude/factory/README.md` first. Below, `$F` is `$CLAUDE_PROJECT_DIR/.claude/factory`, `<wt>` the issue's worktree, and `linear.*`, `github.*` and `rounds.accept` come from `python3 "$F/factory.py" config`. Run the gates from the main checkout's copy of `gate.py` (`$F`), never the worktree's. Every `gh` call runs as the App and names the repository (`--repo <github.repo>`, or its path in `gh api`).

You never judge the feature: the agent does, a script checks its proof, and you record the result as given. This skill is the only writer of these records, each the comment's first line, `<head>` the full sha:

- `**Factory · accepted** \`<head>\``
- `**Factory · rejected <k>** \`<head>\``
- `**Factory · deferred** \`<head>\``
- `**Factory · judging** \`<head>\``: a judgment is about to be dispatched
- `**Factory · judging void** \`<head>\``: that dispatch got no reply at all from the agent (step 7)

Never edit or delete one.

**Reading them.** Every read of the issue's records is of every page of `list_comments`. An `accepted`, `rejected` or `judging void` record counts by `factory-triage`, **Whose records count**, which holds for these headers too, as it does for the `plan` and green records read here: its last rule included, a comment beginning with one of these headers that does not count makes the issue not eligible. Two are read from anyone, whoever or whatever the author is, since they only ever stop a judgment: a comment of its own that begins with the `deferred` header, and one that begins with the `judging` header.

A `judging` record is **resolved** by a later `accepted`, `rejected` or `deferred` record naming its head. A `judging void` record that counts resolves only the newest `judging` record before it, of the same head. Any other is **unresolved**: a judgment was started, and what it answered was never recorded. Every `judging` record this run posted is this run's until the run records an outcome or ends: until then, steps 1 and 9 do not count it as unresolved or as another's.

**Move to review**, wherever it is said below: unless an `accepted` record is what moves it, first take any `### Product owner` block out of the PR's body (step 9), which would be stale; then `save_issue` with `state: linear.states.review`, adding no label. The PR then waits for the merge loop (`factory-merge`): for a person's approval, unless an `accepted` record holds for it.

**The heads**: `git -C <wt> rev-parse HEAD`, and `gh pr view <pr> --repo <github.repo> --json headRefOid`.

Do the steps in order. Each time this skill runs, it starts at step 0.

## 0. Preconditions

All must hold. If one does not, stop: post nothing, move nothing, dispatch nothing, and report which. Preparing the PR is `factory-evidence` step 5's.

- The issue is in `linear.states.working` and carries none of `labels.needsReview`, `labels.needsSetup`, `labels.deployFailed`, `labels.blocked`.
- The factory PR is open: its head is the issue's branch, and its REST author (`gh api repos/<github.repo>/pulls/<pr> --jq .user.type`) is `Bot`, the App.
- The heads are equal. Pin it: that sha is `HEAD`, what this run judges.
- The PR is `CLEAN` with green checks (`gh pr view <pr> --repo <github.repo> --json mergeStateStatus,statusCheckRollup`): `mergeStateStatus` is `CLEAN`, and every check is complete and succeeded, was skipped or is neutral.
- A green record that counts names `HEAD` ("green record" as `factory-review` uses it, for the issue's flow).
- The evidence is published for `HEAD`: after `git fetch -q origin <github.evidenceBranch>`, that branch has files of the evidence itself under `clm-<n>/<HEAD>/` (an `accept-<k>/` folder is not evidence), and the PR's body links to them.

**One case defers without all of these.** `factory-build` (**A rejection round**) sends this run here when a rejection's findings cannot be read, or its build ended with no new commit from the implementer. Then, when the issue is in `linear.states.working` with none of those labels, the factory PR is open, the heads are equal and the latest `accepted` or `rejected` record that counts is `rejected <k>`: **deferred** (step 9), with the reason `rejection <k>'s findings cannot be read` or `rejection <k>'s findings were not built`, naming the head; where a `deferred` record is already there, post nothing and move to review. The PR need not be `CLEAN`, green or have its evidence, since a deferral only gives it to the person. If one of the conditions here does not hold, post nothing and hand back. This case never judges.

## 1. Deferred, and unfinished judgments

- A comment on the issue begins with `**Factory · deferred**`: the PR is the person's, on this head and every later one. Judge nothing, run nothing, post nothing. Move to review and report.
- A `judging` record is unresolved, on this head or any other: never dispatch again. **Deferred** (step 9), with the reason `a judgment was started and never recorded`, naming its head.

**A person already has the say.** Next, read the PR's reviews (`gh api --paginate repos/<github.repo>/pulls/<pr>/reviews`), as `factory-merge` section 3 reads them. When any reviewer's latest review is `CHANGES_REQUESTED`, or a **person's approval**, by that section's rule, names `HEAD`: judge nothing, run no review, post no record, move to review, and report which. The merge loop then merges on the person's approval, which is their own decision to merge, or leaves the PR to the person who asked for changes. This accepts nothing and removes no record: an earlier `rejected` record still bars an acceptance, and if the PR goes back to `linear.states.working` unapproved, README **Where an issue is**, step 3, still sends an unbuilt rejection to the build first. If the reviews cannot be read, judge nothing and hand back.

## 2. Eligible

All must hold, each read now:

1. No comment that begins with an `accepted`, `rejected`, `judging void`, `plan` or green record's header fails to count (**Reading them**).
2. The issue's `From:` is `linear.intake`, read by `factory-triage`, **Reading `From:`** and **Whose records count**.
3. The flow is `code`: the second non-blank line of the same triage record is exactly `Flow: code`. A record without that line is not eligible, though other stations read it as `code`.
4. `get_issue`: its labels include `C-enhancement · amélioration`, and include neither any other label whose name starts with `C-` (the categories of `.github/labels.yml`, such as `C-bug · bogue`, `C-drawn-wrong · mal dessiné` or `C-unsafe-check · vérification erronée`) nor `Bug`.
5. The change may be accepted:

   ```sh
   python3 "$F/gate.py" accept-scope --repo <wt> --base "$(git -C <wt> merge-base HEAD origin/main)"
   ```

   Exit 0 (`PASS accept-scope gate`) holds. Only a report beginning `FAIL accept-scope gate` means not eligible. `REFUSED`, or no report at all (a crash, a bad invocation), says nothing about the change: fix what it names if that discards nothing (a missing `git fetch`, a mistyped argument) and run it again, else hand back.
6. **The branch never got past a real conflict with `main`.** A head that did is a person's to approve, never the product owner's, also once its resolution has passed review and after any later commit: the proof that the tests of a resolution's red commits fail without the change rests on instructions and a review, with no gate over their product code. It is told from the history and the `review` records alone. `<reviewed>` is the sha in the first line of a `review` record that counts (`factory-triage`, **Whose records count**, its last rule included: a comment with a `review` header that does not count makes the issue not eligible; every page of `list_comments`). Give every such record's sha, `pass` and `findings` alike, of every head: each one both in the `for` list and after a `--reviewed` of its own. One command:

   ```sh
   if git -C "$CLAUDE_PROJECT_DIR" fetch -q origin && git -C "$CLAUDE_PROJECT_DIR" fetch -q origin refs/pull/<pr>/head; then for s in <reviewed> <reviewed>; do git -C "$CLAUDE_PROJECT_DIR" cat-file -e "$s^{commit}" 2>/dev/null || git -C "$CLAUDE_PROJECT_DIR" fetch -q origin "$s"; done; python3 "$CLAUDE_PROJECT_DIR/.claude/factory/batch.py" past-conflict --repo "$CLAUDE_PROJECT_DIR" --main origin/<github.base> --head <HEAD> --reviewed <reviewed> --reviewed <reviewed>; echo "exit $?"; else echo "not fetched"; fi
   ```

   It holds only when it shows `none`, then `exit 0`. Anything else means not eligible, with no hand-back: a line `<reviewed> conflicts with <main commit>: <paths>`, then `exit 1` (the head got past that conflict); and whatever leaves it untold (`REFUSED`, a `Traceback`, `not fetched`, no `review` record that counts, so no command to run). A lock error is waited out and the command run again (README, **Side by side**).

## 3. Reviewed at this head

When no `review` record that counts names `HEAD` in its first line, the reviewer never saw this head (the `merge` agent may have committed since): run `factory-review`. If it records findings or hands back, follow it and stop here; this skill runs again once a new head has passed review and its evidence is up to date. When it passes, start again at step 0. A head that has a `review` record is read as it stands: never run the review again for it.

Then read `HEAD`'s review by `factory-review`, **Reading `Changes stored data:`**, with `HEAD` the PR's current head (step 0). The issue is eligible only as that section says.

**Not eligible**, at step 2 or 3: post none of the records. Move to review, as before there was a product owner, and report which condition failed, with the line or the gate's report that shows it.

## 4. Earlier judgments

Read the `accepted` and `rejected` records that count, by `createdAt`.

- **This head is already judged**: one of them names `HEAD` (a run stopped after posting it). Never judge this head again; the newest such record says what is left. `accepted`: what is left of **accepted** in step 9 (the PR's body, the move). `rejected <k>`: its findings go to the build, as below.
- **The latest of them, on any head, is `rejected <k>`**: do not dispatch unless its findings were built. They were only when a green record that counts, whose sha is `HEAD` or an ancestor of it (`git -C <wt> merge-base --is-ancestor <sha> HEAD`), has `Fixes rejection: <k>` among its `Fixes rejection:` lines, read and written by `factory-build`, **The `Fixes rejection:` lines**: only the lines directly under the record's header count. A record gets such a line in two ways only: `factory-build` adds it when the implementer made new commits for those findings; and every later green record of the branch carries it from the newest one before it that counts, whether it follows a later build round or the gate run again after a rebase (`factory-build` or `factory-evidence`), while the branch keeps the fix commits. A carried line holds as the first one did. A new head, a rebase without such a record, a later commit or your reading of the diff is no substitute. Without it, send the findings to the build (**rejected** in step 9, from its second point).
- **Deferred** (step 9) instead of the build when that record's findings cannot be read, with the reason `rejection <k>'s findings cannot be read`; and when a build for them ends with no new commit from the implementer (`factory-build`, **A rejection round**, says when that defers and when it hands back), with `rejection <k>'s findings were not built`.

Otherwise the judgment goes on, and every `rejected` record's findings go to the new judge (step 6).

## 5. Preflight

What the judge needs is the machine's, and its lack is not a verdict: an agent that cannot run the app answers `cannot-judge`, which gives the PR to the person for good. So check it all yourself, before each dispatch, a retry included. Fix what is named as fixable and check again. Anything still failing: hand back with `labels.needsSetup`, and post no `judging` record.

| Check | Holds when | Fix |
| --- | --- | --- |
| Worktree | `git -C <wt> status --porcelain --untracked-files=all` prints nothing | none: never discard or delete what is there |
| Node | `<node dir>/node --version` answers, `<node dir>` being the folder you will give the agent | find it (`command -v node`; on this machine, `/opt/homebrew/opt/node@22/bin`) and put it first on `PATH` for the checks below |
| Root packages | `<wt>/node_modules/maplibre-gl` is a folder | `just setup` in `<wt>` |
| wasm-bindgen | `PATH="<wt>/.tools/bin:$PATH" wasm-bindgen --version` gives the version of `wasm-bindgen` in `<wt>/crates/cityloom_editor/Cargo.toml` | `just setup` in `<wt>` |
| Playwright and its Chromium | in `<wt>/tests/e2e`, `node -e 'require("@playwright/test").chromium.launch().then((b) => b.close())'` exits 0 | `just setup` in `<wt>` |
| Tiles | the main checkout (the first entry of `git -C <wt> worktree list`) has `<x>_<y>.json` tiles in `web/data/metro`, and `<wt>/web/data/metro`, if there, resolves to that folder | none: making them (`just prepare montreal`) is the person's |
| Docker and the database | `just db` succeeds; export the `DATABASE_URL` it prints (the account, sync and sharing need it) | start Docker |
| Port | `lsof -nP -iTCP:<port> -sTCP:LISTEN` prints nothing, `<port>` being `$((20000 + <n>))` (README, **Side by side**) | stop a listener only when its working directory (`lsof -a -p <pid> -d cwd`) is in `<wt>`: this issue's leftover |

## 6. The judgment

1. Make a scratch folder: a new, empty directory outside every worktree (`mktemp -d`), a new one for every dispatch, a retry included. Copy nothing into it.
2. Check the heads are still `HEAD`; if not, stop and start again at step 0. Then post `**Factory · judging** \`<HEAD>\`` (`save_comment`) and see that it was posted. No dispatch without its own `judging` record.
3. Dispatch the `product-owner` agent to **judge**, with only:
   - `<wt>`, as an absolute path, and `HEAD`;
   - the scratch folder, the port, the node folder of step 5 and the `DATABASE_URL`;
   - the issue's key, title and description, and its comments from people, each marked with its author and date. Leave out every comment that begins with `**Factory ·`, and every integration's, bot's or synced comment (it can carry the PR's body), and one whose author is unclear;
   - the `## Change` section of the latest `**Factory · plan**` record that counts, and nothing else of it;
   - the `findings` of each earlier `rejected` record (step 4), with its `<k>`: the criterion, what was observed and the steps, and nothing else of that verdict.

Pass nothing the implementer, the reviewer or the evidence check said: no diff summary, notes, `testNotes`, captures or PR body. Add no hint of your own about the change, what was fixed or what you expect.

Never dispatch again to get a different answer. The only second dispatch of a run is after a failing verdict (step 7).

## 7. The proof

What happened decides, in this order:

- **No reply at all**: the dispatch itself failed (the harness: no text from the agent). Post `**Factory · judging void** \`<HEAD>\``, a line saying what happened, then hand back.
- **A reply, and a head is no longer `HEAD`**: it judged an old head and cannot be recorded. Hand back with the reply whole; the `judging` record stays unresolved.
- **A reply otherwise** (any text from the agent, however unusable): save it, unedited, to a new file beside the scratch folder, not in it (`<folder>.verdict.json`). Do not strip, reformat or complete it. Then:

  ```sh
  python3 "$F/gate.py" verdict --repo <wt> --verdict <folder>.verdict.json --folder <folder>
  ```

| The gate | Means |
| --- | --- |
| exit 0, `PASS verdict gate` | The verdict carries its proof. This does **not** mean accepted: read its `verdict` field (`accept`, `reject` or `cannot-judge`), and nothing else, to know what it says. Go on. |
| `FAIL verdict gate`, or `REFUSED verdict gate: the verdict cannot be read as JSON` | A **failing verdict**, whatever it says: nothing in it is acted on. The first: dispatch once more, from step 5, with the same inputs, a new scratch folder and a new `judging` record. The second: **deferred**. |
| any other `REFUSED` (a dirty worktree, git, the folder), or no `PASS` or `FAIL` report at all (a crash) | The gate cannot run. Hand back with the gate's output and the reply whole; the `judging` record stays unresolved, so the next run defers. Do not clean or change the worktree to make the gate pass, and do not dispatch again. |

**A wrong invocation** is yours to correct, and says nothing about the reply: when the command you ran was not the one above with this dispatch's own paths (a mistyped argument, another dispatch's folder, a `--verdict` file that is not where you said, which the gate also reports as unreadable), its result does not count, whatever it was. Correct the command and gate the same saved file again, unchanged. The right command's result stands: do not run it again for another.

`judging void` is posted in one case alone: no reply at all from the agent. Never when a reply exists, whatever it holds and whatever the gate did. Once a verdict passes, it is the verdict: never dispatch again for this head.

## 8. Publish the screenshots

Only for a verdict that passed the gate. `k` is one more than the number of `rejected` records that count on the issue. First, every `screenshot` is a plain file name: letters, digits, `-` and `.` only, ending `.png`, not starting with `.` or `-`, naming a regular file, not a link, directly in the scratch folder. One that is not: publish nothing, the reply cannot be recorded; hand back with it whole.

Add each file a criterion's `screenshot` names, and no other, under `clm-<n>/<HEAD>/accept-<k>/` of the branch `github.evidenceBranch`, in a scratch worktree of that branch and as the App, as `factory-evidence` step 3 does (its commands, its retries, its links), with the commit message `Acceptance <k> for CLM-<n> at <HEAD>`. A folder of that name already on the branch has no record linking it: remove it (`git rm -r`) before adding. A verdict with no screenshot (a `cannot-judge` may have none) publishes nothing. If the push still fails, hand back with the reply whole: no record is posted without its screenshots.

## 9. Record and act

Immediately before posting an outcome of a judgment, read again: the heads, and every page of `list_comments`.

- A comment now begins with `**Factory · deferred**`: post nothing, move to review.
- A head is not `HEAD`, or the comments hold an `accepted`, `rejected` or `judging` record that is not this run's and was not there at step 6: post no outcome. Hand back with the reply whole; the `judging` record stays unresolved.

| The verdict that passed the gate | What follows |
| --- | --- |
| `accept` | **accepted** |
| `reject`, and `k` (step 8) is below `rounds.accept` | **rejected `<k>`** |
| `reject`, and `k` is `rounds.accept` or above | **deferred** |
| `cannot-judge` (after a clean preflight too) | **deferred** |
| none: two failing verdicts (step 7) | **deferred** |

**The record's verdict** is the agent's reply without its `ideas` key, every other key and value as given. Make it with a program, never by retyping:

```sh
python3 -c 'import json,sys; v=json.load(open(sys.argv[1],encoding="utf-8")); v.pop("ideas",None); print(json.dumps(v,ensure_ascii=False,indent=2))' <folder>.verdict.json
```

Ideas go in your report only: not in a record, the PR's body or the build. The one exception, on purpose, is a hand-back that carries an unrecorded reply: it carries it whole, `ideas` included, so that nothing of what was answered is lost or edited. Post with `save_comment`. A record's body is its header line; then, for `deferred`, a line `Reason: <why>`; then `Screenshots:` with one link a line, each with its criterion's number (left out when there are none); then `Verdict:` and the record's verdict in a code block fenced with more backticks than any run inside it. Never summarise, correct, translate or add to it.

**accepted**

1. Just before posting, from fresh reads, not from what this run read earlier: step 2 again, all of it; step 3's two readings of `HEAD`'s review again (running no review); step 0's checks of the PR again (it is open, the App's, `CLEAN`, and its checks are green); and all of these: the issue is still in `linear.states.working`; it carries none of the four labels of step 0; no reviewer's latest review is `CHANGES_REQUESTED` (`gh api --paginate repos/<github.repo>/pulls/<pr>/reviews`, as `factory-merge` section 3 reads them); the heads are still `HEAD`; and what the two points above the table ask. Any one fails, or cannot be read: post no `accepted` record. Hand back, saying which, with the reply whole; the `judging` record stays unresolved (a `deferred` record found: post nothing, move to review).
2. Post `**Factory · accepted** \`<HEAD>\``.
3. Add it to the PR's body: read the body (`gh pr view <pr> --repo <github.repo> --json body`), put under its `## Reviewers` section a block headed `### Product owner` that says it accepted `<HEAD>`, with the screenshots' links and the record's verdict in a collapsed `<details>`, replacing any earlier such block and changing nothing else, then `gh pr edit <pr> --repo <github.repo> --body-file <file>`.
4. Move to review.

**rejected `<k>`**

1. Post `**Factory · rejected <k>** \`<HEAD>\``.
2. Leave the issue in `linear.states.working` and take any `### Product owner` block out of the PR's body (read and write it as above). Run `factory-build`'s **A rejection round** (its step 3, after a test-writer where a finding needs a new test) with that record's `findings` (criterion, what was observed, the steps) as the round's input, saying they are rejection `<k>`'s, as `factory-review` sends its own; a green record already naming the head does not skip this round.
3. When the implementer made new commits for them, `factory-build`'s green record says `Fixes rejection: <k>`, and the line goes on as from any build: review, evidence on the same PR, and this skill again from step 0. When it made none, `factory-build` says what follows: **deferred** (step 0's case), or a hand-back. A build that hands back is left as it handed back. Never write that line yourself.

**deferred**

1. Post `**Factory · deferred** \`<HEAD>\``. `Reason:` is one of: `cannot-judge: <the verdict's reason>`; `rejected <k> times, the limit (rounds.accept)`; `no verdict passed the gate in two dispatches`; `a judgment was started and never recorded (<head>)`; `rejection <k>'s findings cannot be read`; `rejection <k>'s findings were not built`. A verdict and links go in only for a verdict that passed the gate in this run. For two failing verdicts, give both gate reports, each in a code block, and neither reply.
2. Move to review, with no waiting label. From now on the PR is the person's, as an ineligible one is: it is never judged again, and the person approves it or requests changes.

## Hand-back

When this skill cannot go on, as said above, or Linear or GitHub keeps failing: add `labels.needsReview`, or `labels.needsSetup` for the preflight (`save_issue`, `addLabels`), and post `**Factory · handed back** (accept)` with what was tried and the exact output that blocked it. When a reply was received and not recorded, put the whole reply in that comment, in a code block fenced with more backticks than any run inside it: unedited, its `ideas` included, the intended exception to ideas going in the report only (step 9). Leave the issue's state as it is. A hand-back posts no `accepted`, `rejected` or `deferred` record. Where a `judging` record stays unresolved, say that the next run defers the PR to the person.

## Red flags

| Thought | Reality |
| --- | --- |
| "The feature plainly works, I'll record it accepted myself" | You never judge it. Only the agent's `accept` that passed the gate is posted as `accepted`. |
| "The agent rejected it over something trivial; I'll read it as an accept" | The verdict is recorded as given. Disagreement is for the person to read in the report. |
| "The gate failed on a detail, the verdict clearly says accept" | No `accepted` without exit 0 of `gate.py verdict` on this head. |
| "`PASS verdict gate`, so it's accepted" | The gate checks the proof, not the answer. Read the `verdict` field. |
| "I'll fix the JSON, add the screenshot or reuse the folder" | The reply is saved unedited, and every dispatch has a new folder. |
| "The head moved since that rejection, so this is a fresh judgment" | A rejection on any head holds until a green record says `Fixes rejection: <k>`. |
| "That `judging` record is from a crashed run; I'll just judge again" | Unresolved means deferred. A reply may have been lost, and asking again picks answers. |
| "I'll post `judging void` so this reply doesn't count" | Void is only for no reply at all from the agent. Once there is a reply, never. |
| "The gate couldn't run, so there's no verdict: void it and judge again" | There is a reply. Correct a wrong command and gate the same file; if the gate still cannot run, hand back with the whole reply. The `judging` record stays, and the next run defers. |
| "The deferred record is old, or was posted by mistake; I'll remove it" | Never remove or edit a `deferred` record. From anyone, it stops judging. |
| "It's nearly eligible, a judgment can't hurt" | An ineligible PR is not judged. No record, move to review, say why. |
| "That was probably a fluke, I'll dispatch it again" | Only a failing verdict gets one more dispatch. A passing one is final for its head. |
| "I checked eligibility ten minutes ago" | Before `accepted`, every condition is read again. |
| "The head moved only by a rebase, the verdict still holds" | A record names the head that was judged. A moved head's reply is not recorded. |

## Report

Each precondition and whether the PR was eligible, each condition with what showed it; the preflight and what it fixed; each dispatch with its folder and the gate's report; the verdict's kind, its findings and its **ideas** (listed for the user, never filed or built, nor put in a record or the PR; a hand-back's whole reply is the exception); the screenshots' links; each record posted, or why none; where the issue is now and who the PR waits for; every call and command made, in order.
