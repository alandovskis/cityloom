---
name: factory-merge
description: Use when asked to run the software factory's merge loop - to merge the CityLoom factory PRs a person has approved or the product owner has accepted, one at a time, each only once the deploy before it is done - or to see which factory PRs wait for approval. One pass per run; /loop /factory-merge keeps it going.
---

# Factory merge: approved PRs, merged

One pass of the factory's merge loop (README, **Four loops**): it reads every factory PR whose issue is in `linear.states.review`, and merges the approved ones (a person's approval, or the product owner's acceptance: section 3) with the `integrate` agent, one at a time and each only once the deploy of the merge before it is done. It watches no deploy: once a PR is merged, its deploy is the deploy loop's (`factory-deploy`). It changes no branch itself: a PR that needs preparing again goes back to the implement loop. Read `.claude/factory/README.md` first. It keeps no state: each pass reads Linear and GitHub again.

**Unattended**: `/loop /factory-merge`, about every ten minutes (it waits on approvals, on CI and on the deploy loop), in its own session beside the other loops.

## 0. Before anything

README, **Before a pass**, steps 1 to 4: the configuration, the App's token (to read the PRs), `git fetch` and the database (the `integrate` agent runs the tests again), Linear.

## 1. Read where everything is

List the team's issues in `linear.states.review` with an open factory PR (README, **Where an issue is**, step 3). Leave alone those waiting for a person (step 2). Write the list down before acting: key, PR, head, approved (and by which approval) or not, mergeable state.

## 2. The deploy is clear

A merge starts a deploy to production, and the deploys go out one at a time: the merge loop merges only when the one before is done. The deploy is clear when both hold:

- every merged factory PR has its `**Factory · deployed**` record: none is the deploy loop's (README, **Where an issue is**, step 1), and none has a failed deploy waiting for a person (`labels.deployFailed`);
- the newest Postsubmit run on `github.base` (`gh run list --repo <github.repo> --branch <github.base> --workflow postsubmit.yml --limit 1 --json status,conclusion,url`) is `completed` with `success`. A run still going (a person's merge) waits; a failure means `main` is red or its deploy failed, and nothing is merged until a person has made it green again.

Not clear: merge nothing this pass. Read the approvals all the same (section 3, step 1), so that a PR that needs preparing again goes back to the implement loop.

## 3. Open PRs

Read every open factory PR whose issue is in `linear.states.review` and carries no waiting label first, then act on each:

1. **Approved?** Read the reviews over REST (`gh api --paginate repos/<github.repo>/pulls/<pr>/reviews`) and the head (`gh pr view <pr> --json headRefOid,mergeStateStatus,statusCheckRollup`). Take each reviewer's latest review by `submitted_at`, ignoring `COMMENTED`. A PR is approved by a person's approval or by the product owner's acceptance. Unless one of the two holds whole, it is not approved. This loop only reads for either: it never judges, never runs `factory-accept` or `factory-review`, and posts none of their records.

   **A person's approval**, for any factory PR, whatever its records say. It is approved this way only when at least one latest review is `APPROVED` with `commit_id` equal to the head (full sha), from an `author_association` `OWNER`, `MEMBER` or `COLLABORATOR`, a `user.type` other than `Bot` and a `user.login` other than the PR's author, and no reviewer's latest is `CHANGES_REQUESTED`.

   **The product owner's acceptance**, in the person's place. A merge deploys to production with nobody looking in between, so all of these hold, each read now; one that fails, is missing, cannot be read or is unclear means not approved this way:
   - The issue is in `linear.states.review` and carries none of `labels.needsReview`, `labels.needsSetup`, `labels.deployFailed`, `labels.blocked`.
   - No reviewer's latest review is `CHANGES_REQUESTED`, whoever the reviewer.
   - The records, read by `factory-accept`, **Reading them**, from every page of `list_comments`: no comment, from anyone, begins with the `deferred` header; no `judging` record is unresolved; every comment that begins with an `accepted`, `rejected`, `judging void`, `plan` or green record's header counts; and the latest, by `createdAt`, of the `accepted` and `rejected` records that count is an `accepted` that names the PR's head, the full sha. An accepted head that has moved is not approved.
   - The issue is still eligible by all of `factory-accept` step 2: its `From:` and `Flow: code` in the triage record, its labels, and `gate.py accept-scope`, run again now from `$CLAUDE_PROJECT_DIR/.claude/factory` as that step gives it, after `git fetch -q origin`, on the issue's worktree, whose HEAD must be the PR's head. Only exit 0 holds. Change nothing in the worktree to make it run: no worktree, another head, `REFUSED` or no report means not approved this way. Say which.
   - The head's review, read by `factory-review`, **Reading `Changes stored data:`**: the newest `review` record of that head is a `pass` and says `Changes stored data: false`, as that section reads it.

   A person stops the merge of an accepted PR by requesting changes on it, which counts until the merge itself (`integrate` reads the reviews again just before it merges, for either approval), or by labelling its issue `labels.blocked`, which counts only until `integrate` is dispatched: it has no Linear tools.

   Not approved:
   - it went `BEHIND` or `DIRTY`, or a check failed: it needs preparing again. Move the issue back to `linear.states.working` and leave it; the implement loop's next pass places it again (README, **Where an issue is**, step 3; ordinarily `factory-evidence` step 5: the `merge` agent, then the gate, the evidence and `factory-accept`) and moves it back here, where its new head needs its own approval or acceptance;
   - otherwise (clean, or a check still pending) it waits: leave it. That includes an acceptance gone stale on a `CLEAN` PR (the head moved, or a condition no longer holds): nothing judges it again while it stays in review, so it waits for the user.
2. **Merge**, when the deploy is clear (section 2). Just before the dispatch, read again, from fresh calls, everything the approval you merge by rests on: the head and the reviews; the issue's state and labels; and for the product owner's acceptance every point above, the comments, the eligibility and `accept-scope` included. It must still hold, for the same head; otherwise do not dispatch, and treat the PR by what you now read. Then dispatch the `integrate` agent with this one approved PR, its worktree, the approved head's full sha, always and for either kind of approval (the `commit_id` of the person's approval, or the sha the `accepted` record names; each is the PR's head), and which approval it has (the person's login, or the product owner's acceptance): either approval of the head is the word to merge it. It rebases on the version line only (a PR only behind `main` needs nothing more), re-runs the tests, waits for CI, checks that `main` is green and merges, and stops on anything else. It watches no deploy.
   - `Merged: #<pr> (<version>, merge <sha>)`: post `**Factory · merged** <pr url> \`<sha>\`` on the issue. Leave the issue in `linear.states.review` and its worktree as they are: the deploy loop owns it now, and closes it once its deploy is done.
   - A STOP (a conflict beyond the version line, a red check, a refused merge): hand back (`labels.needsReview`, `**Factory · handed back** (merge)`) with the agent's report.

**One at a time.** At most one PR is merged per pass, the first approved: the next waits until the deploy loop has recorded this one's deploy, which clears the deploy again (section 2). Each merge moves `main` and deploys it, so a second merge started meanwhile would be tested against a `main` that no longer exists, and a deploy that failed would have another merge on top of it. The next approved PR is then behind the new `main`; the `integrate` agent rebases it on the version line as it does any.

## 4. Report

Every factory PR: number, issue, head, approved (by which approval) or waiting (for whom, and which condition of the product owner's acceptance failed), and what this pass did; whether the deploy was clear, and if not, what it waits for; the merge with its version, merge commit and which approval it had (the person's login, or the product owner's acceptance); the PRs sent back to the implement loop and why; the hand-backs with their reasons. When nothing moved, say the merge loop is idle. Then print the status (README, **Status**) with `merge` as its loop, as the last thing of the run, also when the pass stopped before it began.

## Red flags

| Thought | Reality |
| --- | --- |
| "It was approved before the last push" | Only an approval of the current head counts. |
| "It was accepted, and the head only moved by a rebase" | An acceptance holds for the head it names, and no other. |
| "There's an `accepted` record, that's enough" | Every condition is read again, and once more just before the dispatch. |
| "That `deferred` or later `rejected` is old, the `accepted` stands" | Any `deferred` wins, and the latest counted `accepted` or `rejected` decides. |
| "I couldn't run `accept-scope`, but it passed when it was judged" | What cannot be read or run now is not approved: the PR waits for a person. |
| "Two PRs are approved, I'll merge both" | One merge per pass, and only while the deploy is clear. |
| "The last deploy is nearly done, I'll merge now" | The deploy is clear only once the deploy loop has recorded it and `main`'s Postsubmit run succeeded. |
| "It's behind and not approved, I'll dispatch the merge agent here" | Preparing a PR is the implement loop's: move the issue back to `linear.states.working`. Two loops on one branch would race. |
| "It's merged, I'll watch its deploy while I'm here" | The deploy is the deploy loop's (`factory-deploy`). |
