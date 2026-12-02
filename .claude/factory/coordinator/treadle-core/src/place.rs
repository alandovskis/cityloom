//! Where an issue is: the README's "Where an issue is", steps 1 to 3.

use crate::facts::IssueFacts;
use crate::record::{Record, RecordKind, Verdict};
use crate::trust::Trust;

/// The names `place` compares an issue's state and labels with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceConfig {
    pub intake: String,
    pub fallback: Vec<String>,
    pub working: String,
    pub review: String,
    /// The closed states: Done, Canceled and Duplicate.
    pub closed: Vec<String>,
    /// The needs-review, needs-setup, deploy-failed and blocked labels.
    pub wait_labels: Vec<String>,
    pub deploy_failed: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Closed,
    WatchDeploy,
    WaitingForPerson,
    InReview,
    RejectedNotBuilt { k: u32 },
    FindingsAtHead,
    ReviewOwed,
    Prepare,
    EvidenceAndPr,
    Review,
    BuildImplement,
    BuildFromPlan { gate_first: bool },
    MakeWorktree,
    Plan,
    TriageQueue,
    Unplaced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loop {
    Intake,
    Implement,
    Merge,
    Deploy,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub place: Place,
    pub owner: Loop,
}

/// Where the issue is: the first of the README's steps that holds. Steps 4 to
/// 10 are not placed yet and fall through to `Place::Unplaced`.
pub fn place(f: &IssueFacts, cfg: &PlaceConfig, trust: &Trust) -> Placement {
    let counted: Vec<&Record> = f.records.iter().filter(|r| trust.counts(r)).collect();
    let waiting = f.labels.iter().any(|l| cfg.wait_labels.contains(l));

    // 1. A merged PR without a `deployed` record is watched; otherwise a
    // closed issue is done.
    let deployed = counted.iter().any(|r| matches!(r.kind, RecordKind::Deployed { .. }));
    if f.merged_pr && !deployed && !waiting {
        return placed(Place::WatchDeploy, Loop::Deploy);
    }
    if cfg.closed.contains(&f.state) {
        return placed(Place::Closed, Loop::None);
    }

    // 2. A label that waits for a person.
    if waiting {
        return placed(Place::WaitingForPerson, Loop::None);
    }

    // 3. An open factory PR.
    if let Some(pr) = f.pr.as_ref().filter(|pr| pr.open) {
        if f.state == cfg.review {
            return placed(Place::InReview, Loop::Merge);
        }
        if f.state == cfg.working {
            return placed(open_pr_in_working(f, &counted, &pr.head), Loop::Implement);
        }
    }

    placed(Place::Unplaced, Loop::None)
}

fn placed(place: Place, owner: Loop) -> Placement {
    Placement { place, owner }
}

/// Records are ordered by `created_at`, ties by comment id, whatever order
/// they were listed in.
fn latest<'a>(records: impl Iterator<Item = &'a Record>) -> Option<&'a Record> {
    records.max_by(|a, b| (a.created_at, &a.comment_id).cmp(&(b.created_at, &b.comment_id)))
}

/// 3a to 3d, evaluated in that order; the first that holds says where it is.
fn open_pr_in_working(f: &IssueFacts, counted: &[&Record], head: &str) -> Place {
    // Any `deferred` comment, from anyone, stops 3a and 3c's rejection clause.
    let deferred = f.records.iter().any(|r| matches!(r.kind, RecordKind::Deferred { .. }));

    let latest_judgment = latest(counted.iter().copied().filter(|r| matches!(r.kind, RecordKind::Accepted { .. } | RecordKind::Rejected { .. })));
    let latest_review = latest(counted.iter().copied().filter(|r| matches!(r.kind, RecordKind::Review { .. })));

    // 3a. Rejected, not built.
    let unbuilt_rejection = match latest_judgment {
        Some(Record { kind: RecordKind::Rejected { k, .. }, .. }) if !deferred => {
            let built = counted.iter().any(|r| matches!(&r.kind, RecordKind::Green { fixes_rejection, .. } if fixes_rejection.contains(k)));
            (!built).then_some(*k)
        }
        _ => None,
    };
    if let Some(k) = unbuilt_rejection {
        return Place::RejectedNotBuilt { k };
    }

    // 3b. Findings at the head.
    let findings_for = latest_review.and_then(|r| match &r.kind {
        RecordKind::Review { verdict: Verdict::Findings, sha, .. } => Some(sha.as_str()),
        _ => None,
    });
    if findings_for == Some(head) {
        return Place::FindingsAtHead;
    }

    // 3c. A review owed: findings for an earlier head, or a rejection newer
    // than every review.
    let rejection_newer = !deferred
        && latest(counted.iter().copied().filter(|r| matches!(r.kind, RecordKind::Rejected { .. })))
            .is_some_and(|rej| latest_review.is_none_or(|rev| (rej.created_at, &rej.comment_id) > (rev.created_at, &rev.comment_id)));
    if findings_for.is_some() || rejection_newer {
        return Place::ReviewOwed;
    }

    // 3d. Otherwise.
    Place::Prepare
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{IssueKey, PrFacts};

    const HEAD: &str = "head1";
    const OLD: &str = "old1";

    fn cfg() -> PlaceConfig {
        PlaceConfig {
            intake: "Todo".into(),
            fallback: vec!["Backlog".into()],
            working: "In Progress".into(),
            review: "In Review".into(),
            closed: vec!["Done".into(), "Canceled".into(), "Duplicate".into()],
            wait_labels: vec!["needsReview".into(), "needsSetup".into(), "deployFailed".into(), "blocked".into()],
            deploy_failed: "deployFailed".into(),
        }
    }

    fn trust() -> Trust {
        Trust::new(["alex".to_string()])
    }

    fn facts(state: &str) -> IssueFacts {
        IssueFacts {
            key: IssueKey { repo: "cityloom".into(), identifier: "CLM-7".into() },
            state: state.into(),
            labels: vec![],
            records: vec![],
            worktree: None,
            pr: None,
            merged_pr: false,
        }
    }

    fn open_pr(state: &str) -> IssueFacts {
        let mut f = facts(state);
        f.pr = Some(PrFacts { number: 9, open: true, head: HEAD.into() });
        f
    }

    fn rec(id: &str, at: i64, author: &str, kind: RecordKind) -> Record {
        Record { comment_id: id.into(), author: author.into(), created_at: at, kind }
    }

    fn review(id: &str, at: i64, verdict: Verdict, sha: &str) -> Record {
        rec(id, at, "alex", RecordKind::Review { k: 1, verdict, sha: sha.into() })
    }

    fn rejected(id: &str, at: i64, k: u32) -> Record {
        rec(id, at, "alex", RecordKind::Rejected { k, sha: OLD.into() })
    }

    fn green(id: &str, at: i64, sha: &str, fixes: Vec<u32>) -> Record {
        rec(id, at, "alex", RecordKind::Green { sha: sha.into(), fixes_rejection: fixes })
    }

    fn deferred(id: &str, at: i64, author: &str) -> Record {
        rec(id, at, author, RecordKind::Deferred { sha: String::new() })
    }

    fn p(place: Place, owner: Loop) -> Placement {
        Placement { place, owner }
    }

    fn at(f: &IssueFacts) -> Placement {
        place(f, &cfg(), &trust())
    }

    #[test]
    fn placement_table() {
        let mut rows: Vec<(&str, IssueFacts, Placement)> = vec![];

        let mut merged = facts("Done");
        merged.merged_pr = true;
        rows.push(("merged without deployed", merged, p(Place::WatchDeploy, Loop::Deploy)));

        let mut merged_open_state = facts("In Review");
        merged_open_state.merged_pr = true;
        rows.push(("merged, whatever the state", merged_open_state, p(Place::WatchDeploy, Loop::Deploy)));

        let mut merged_wait = facts("In Progress");
        merged_wait.merged_pr = true;
        merged_wait.labels = vec!["blocked".into()];
        rows.push(("merged with a wait label", merged_wait, p(Place::WaitingForPerson, Loop::None)));

        let mut deployed = facts("Done");
        deployed.merged_pr = true;
        deployed.records = vec![rec("c1", 1, "alex", RecordKind::Deployed { url: "u".into() })];
        rows.push(("merged and deployed, closed", deployed, p(Place::Closed, Loop::None)));

        let mut deployed_by_stranger = facts("In Review");
        deployed_by_stranger.merged_pr = true;
        deployed_by_stranger.records = vec![rec("c1", 1, "mallory", RecordKind::Deployed { url: "u".into() })];
        rows.push(("a deployed record that does not count", deployed_by_stranger, p(Place::WatchDeploy, Loop::Deploy)));

        for name in ["Done", "Canceled", "Duplicate"] {
            rows.push((name, facts(name), p(Place::Closed, Loop::None)));
        }

        let mut closed_wait = facts("Done");
        closed_wait.labels = vec!["needsReview".into()];
        rows.push(("closed beats a wait label", closed_wait, p(Place::Closed, Loop::None)));

        for label in ["needsReview", "needsSetup", "deployFailed", "blocked"] {
            let mut f = open_pr("In Progress");
            f.labels = vec!["other".into(), label.into()];
            rows.push((label, f, p(Place::WaitingForPerson, Loop::None)));
        }

        rows.push(("open PR in review", open_pr("In Review"), p(Place::InReview, Loop::Merge)));

        let mut closed_pr = facts("In Review");
        closed_pr.pr = Some(PrFacts { number: 9, open: false, head: HEAD.into() });
        rows.push(("closed PR is not step 3", closed_pr, p(Place::Unplaced, Loop::None)));

        rows.push(("open PR in working, nothing else", open_pr("In Progress"), p(Place::Prepare, Loop::Implement)));

        for (name, f, want) in rows {
            assert_eq!(at(&f), want, "{name}");
        }
    }

    #[test]
    fn rejection_not_built_comes_first() {
        let mut f = open_pr("In Progress");
        f.records = vec![green("g", 1, OLD, vec![]), review("r", 2, Verdict::Findings, HEAD), rejected("x", 3, 2)];
        assert_eq!(at(&f), p(Place::RejectedNotBuilt { k: 2 }, Loop::Implement));
    }

    #[test]
    fn a_green_with_the_fixes_line_builds_the_rejection() {
        let mut f = open_pr("In Progress");
        f.records = vec![rejected("x", 1, 2), green("g", 2, HEAD, vec![1, 2])];
        // Built: 3a no longer holds. The rejection is newer than no review,
        // so it is a review owed.
        assert_eq!(at(&f), p(Place::ReviewOwed, Loop::Implement));
    }

    #[test]
    fn a_green_for_another_rejection_does_not_build_it() {
        let mut f = open_pr("In Progress");
        f.records = vec![rejected("x", 1, 2), green("g", 2, HEAD, vec![1])];
        assert_eq!(at(&f), p(Place::RejectedNotBuilt { k: 2 }, Loop::Implement));
    }

    #[test]
    fn a_green_from_a_stranger_builds_nothing() {
        let mut f = open_pr("In Progress");
        f.records = vec![rejected("x", 1, 2), rec("g", 2, "mallory", RecordKind::Green { sha: HEAD.into(), fixes_rejection: vec![2] })];
        assert_eq!(at(&f), p(Place::RejectedNotBuilt { k: 2 }, Loop::Implement));
    }

    #[test]
    fn a_rejection_from_a_stranger_does_not_count() {
        let mut f = open_pr("In Progress");
        f.records = vec![rec("x", 1, "mallory", RecordKind::Rejected { k: 2, sha: OLD.into() })];
        assert_eq!(at(&f), p(Place::Prepare, Loop::Implement));
    }

    #[test]
    fn a_later_accepted_ends_the_rejection() {
        let mut f = open_pr("In Progress");
        f.records = vec![rejected("x", 1, 2), rec("a", 2, "alex", RecordKind::Accepted { sha: HEAD.into() })];
        // 3c's rejection clause: a rejected record newer than every review
        // (there is none) still holds, accepted or not.
        assert_eq!(at(&f), p(Place::ReviewOwed, Loop::Implement));
    }

    #[test]
    fn a_deferred_comment_from_anyone_blocks_3a_and_3c() {
        let mut f = open_pr("In Progress");
        f.records = vec![rejected("x", 1, 2), deferred("d", 2, "mallory")];
        assert_eq!(at(&f), p(Place::Prepare, Loop::Implement));

        // Not 3b: a findings review at the head is still built.
        f.records.push(review("r", 3, Verdict::Findings, HEAD));
        assert_eq!(at(&f), p(Place::FindingsAtHead, Loop::Implement));

        // Not the findings clause of 3c either.
        f.records = vec![deferred("d", 2, "mallory"), review("r", 3, Verdict::Findings, OLD)];
        assert_eq!(at(&f), p(Place::ReviewOwed, Loop::Implement));
    }

    #[test]
    fn findings_at_the_head_is_3b() {
        let mut f = open_pr("In Progress");
        f.records = vec![review("r", 1, Verdict::Findings, HEAD)];
        assert_eq!(at(&f), p(Place::FindingsAtHead, Loop::Implement));
    }

    #[test]
    fn only_the_latest_review_is_read() {
        let mut f = open_pr("In Progress");
        f.records = vec![review("r1", 1, Verdict::Findings, HEAD), review("r2", 2, Verdict::Pass, HEAD)];
        assert_eq!(at(&f), p(Place::Prepare, Loop::Implement));
    }

    #[test]
    fn a_review_from_a_stranger_does_not_count() {
        let mut f = open_pr("In Progress");
        f.records = vec![rec("r", 1, "mallory", RecordKind::Review { k: 1, verdict: Verdict::Findings, sha: HEAD.into() })];
        assert_eq!(at(&f), p(Place::Prepare, Loop::Implement));
    }

    #[test]
    fn findings_for_an_earlier_head_is_3c() {
        let mut f = open_pr("In Progress");
        f.records = vec![review("r", 1, Verdict::Findings, OLD)];
        assert_eq!(at(&f), p(Place::ReviewOwed, Loop::Implement));
    }

    #[test]
    fn a_rejection_newer_than_every_review_is_3c() {
        let mut f = open_pr("In Progress");
        // Built (the green carries the fix), so 3a does not hold.
        f.records = vec![review("r", 1, Verdict::Pass, HEAD), rejected("x", 2, 3), green("g", 3, HEAD, vec![3])];
        assert_eq!(at(&f), p(Place::ReviewOwed, Loop::Implement));
    }

    #[test]
    fn a_review_newer_than_the_rejection_is_not_3c() {
        let mut f = open_pr("In Progress");
        f.records = vec![rejected("x", 1, 3), green("g", 2, HEAD, vec![3]), review("r", 3, Verdict::Pass, HEAD)];
        assert_eq!(at(&f), p(Place::Prepare, Loop::Implement));
    }

    #[test]
    fn place_is_deterministic_over_record_order() {
        let mut f = open_pr("In Progress");
        // Equal timestamps: the comment id breaks the tie.
        f.records = vec![
            rejected("a", 5, 1),
            rec("b", 5, "alex", RecordKind::Accepted { sha: HEAD.into() }),
            review("c", 5, Verdict::Pass, HEAD),
            green("d", 6, HEAD, vec![]),
        ];
        let want = at(&f);
        assert_eq!(want, p(Place::Prepare, Loop::Implement));
        let n = f.records.len();
        // Every rotation and the reverse of each.
        for shift in 0..n {
            let mut g = f.clone();
            g.records.rotate_left(shift);
            assert_eq!(at(&g), want, "rotation {shift}");
            g.records.reverse();
            assert_eq!(at(&g), want, "reversed rotation {shift}");
        }
    }

    #[test]
    fn the_comment_id_breaks_a_tie_between_accepted_and_rejected() {
        let mut f = open_pr("In Progress");
        f.records = vec![rec("a", 5, "alex", RecordKind::Accepted { sha: HEAD.into() }), rejected("b", 5, 1)];
        let want = at(&f);
        assert_eq!(want, p(Place::RejectedNotBuilt { k: 1 }, Loop::Implement));
        f.records.reverse();
        assert_eq!(at(&f), want);
    }
}
