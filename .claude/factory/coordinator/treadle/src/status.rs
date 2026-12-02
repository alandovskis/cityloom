//! The shadow status, in the shape of the factory README's **Status**, and its
//! comparison with the factory's own table.

use treadle_core::place::{Loop, Place};

use crate::config::Config;
use crate::shadow::ShadowReport;

/// The loop's name as the factory prints it: `—` for no loop.
pub fn loop_name(l: Loop) -> &'static str {
    match l {
        Loop::Intake => "intake",
        Loop::Implement => "implement",
        Loop::Merge => "merge",
        Loop::Deploy => "deploy",
        Loop::None => "—",
    }
}

/// A short English phrase for where an issue is.
pub fn place_phrase(p: Place) -> String {
    match p {
        Place::Closed => "closed".to_string(),
        Place::WatchDeploy => "merged, deploy to watch".to_string(),
        Place::WaitingForPerson => "handed back".to_string(),
        Place::InReview => "PR in review".to_string(),
        Place::RejectedNotBuilt { k } => format!("rejected {k} times, to build again"),
        Place::FindingsAtHead => "review findings to fix".to_string(),
        Place::ReviewOwed => "review owed".to_string(),
        Place::Prepare => "PR to prepare again".to_string(),
        Place::EvidenceAndPr => "evidence and PR to make".to_string(),
        Place::Review => "ready for review".to_string(),
        Place::BuildImplement => "to build".to_string(),
        Place::BuildFromPlan { gate_first: true } => "built, gate to run".to_string(),
        Place::BuildFromPlan { gate_first: false } => "planned, to build".to_string(),
        Place::MakeWorktree => "planned, worktree to make".to_string(),
        Place::Plan => "triaged, to plan".to_string(),
        Place::TriageQueue => "to triage".to_string(),
        Place::Unplaced => "not placed".to_string(),
    }
}

/// `2026-12-02 10:00:00 UTC` for seconds since the Unix epoch.
pub fn utc_time(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// The report as the README's **Status**, headed so it cannot be mistaken for
/// the factory's own. It has no `This run` column: a shadow run does nothing.
pub fn render_status(r: &ShadowReport, cfg: &Config) -> String {
    let in_flight = r.decisions.iter().filter(|d| d.state == cfg.place.working).count();
    let prs_open = r.decisions.iter().filter(|d| d.state == cfg.place.review && d.owner != Loop::Deploy).count();
    let waiting = r.decisions.iter().filter(|d| d.place == Place::WaitingForPerson).count();
    let at = r.decisions.first().map_or(r.at, |d| d.at);
    let mut out = format!(
        "Treadle shadow · all · {} · idle\nIn flight: {in_flight}/{} · PRs open: {prs_open}/{} · Waiting for a person: {waiting}\n\n",
        utc_time(at),
        cfg.caps_in_flight,
        cfg.caps_awaiting_approval
    );
    out.push_str("| Issue | Title | Loop | Where | Waits for |\n| ----- | ----- | ---- | ----- | --------- |\n");
    for d in &r.decisions {
        let waits = if d.place == Place::WaitingForPerson { "a person" } else { "—" };
        let title = d.title.replace('|', "\\|");
        out.push_str(&format!("| {} | {title} | {} | {} | {waits} |\n", d.key.identifier, loop_name(d.owner), place_phrase(d.place)));
    }
    if !r.unplaced.is_empty() {
        let keys: Vec<&str> = r.unplaced.iter().map(|k| k.identifier.as_str()).collect();
        out.push_str(&format!("\nIn no configured project, not placed: {}\n", keys.join(", ")));
    }
    for e in &r.errors {
        out.push_str(&format!("\nProject {} could not be read: {}\n", e.project, e.message));
    }
    out
}

/// An issue whose loop differs between Treadle and the factory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disagreement {
    pub issue: String,
    pub treadle: Loop,
    /// The factory's `Loop` cell, as printed.
    pub factory: String,
}

/// The cells of a markdown table row, trimmed; `None` if it is not a row.
fn cells(line: &str) -> Option<Vec<&str>> {
    let line = line.trim();
    let inner = line.strip_prefix('|')?.strip_suffix('|')?;
    Some(inner.split('|').map(str::trim).collect())
}

/// Compares the loop of every issue present in both the report and the
/// factory's saved status table. An issue in only one of them is ignored.
pub fn compare(r: &ShadowReport, factory_status_md: &str) -> Vec<Disagreement> {
    let mut columns: Option<(usize, usize)> = None;
    let mut out = Vec::new();
    for line in factory_status_md.lines() {
        let Some(row) = cells(line) else {
            // A table ends at its first line that is not a row.
            if columns.is_some() {
                columns = None;
            }
            continue;
        };
        let Some((issue_at, loop_at)) = columns else {
            if let (Some(i), Some(l)) = (row.iter().position(|c| *c == "Issue"), row.iter().position(|c| *c == "Loop")) {
                columns = Some((i, l));
            }
            continue;
        };
        let (Some(issue), Some(factory)) = (row.get(issue_at), row.get(loop_at)) else { continue };
        let Some(d) = r.decisions.iter().find(|d| d.key.identifier == *issue) else { continue };
        if loop_name(d.owner) != *factory {
            out.push(Disagreement { issue: (*issue).to_string(), treadle: d.owner, factory: (*factory).to_string() });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shadow::ProjectError;
    use crate::store::Decision;
    use crate::testutil::{config, project};
    use treadle_core::facts::IssueKey;

    /// The README's Status example (its "This run" column and Running line included).
    const FACTORY_STATUS: &str = "Factory status · all · 2026-12-02 09:00:00 UTC · moved
In flight: 2/5 · PRs open: 2/3 · Waiting for a person: 1

| Issue  | Title | Loop      | Where                    | Waits for              | This run          |
| ------ | ----- | --------- | ------------------------ | ---------------------- | ----------------- |
| CLM-12 | …     | implement | green, in review round 2 | the reviewer           | review 1 findings |
| CLM-14 | …     | merge     | PR #308, accepted        | merge of `9f8e7d6`     | accepted          |
| CLM-15 | …     | merge     | PR #310, not eligible    | approval of `abc1234`  | —                 |
| CLM-17 | …     | —         | handed back (build)      | a person: S-needs-review | handed back     |

Running: none
";

    fn decision(n: u32, owner: Loop, place: Place, state: &str) -> Decision {
        Decision {
            project: "p1".into(),
            key: IssueKey { repo: "o/r".into(), identifier: format!("CLM-{n}") },
            title: format!("Title {n}"),
            state: state.into(),
            place,
            owner,
            at: 1_796_205_600,
        }
    }

    fn report(decisions: Vec<Decision>) -> ShadowReport {
        ShadowReport { decisions, unplaced: vec![], errors: vec![], at: 1_796_205_600 }
    }

    fn agreeing() -> ShadowReport {
        report(vec![
            decision(12, Loop::Implement, Place::Review, "In Progress"),
            decision(14, Loop::Merge, Place::InReview, "In Review"),
            decision(15, Loop::Merge, Place::InReview, "In Review"),
            decision(17, Loop::None, Place::WaitingForPerson, "In Progress"),
        ])
    }

    #[test]
    fn the_status_header_says_shadow() {
        let cfg = config(vec![project("p1", false)]);
        let text = render_status(&agreeing(), &cfg);
        let mut lines = text.lines();
        assert_eq!(lines.next().unwrap(), "Treadle shadow · all · 2026-12-02 10:00:00 UTC · idle");
        assert_eq!(lines.next().unwrap(), "In flight: 2/5 · PRs open: 2/3 · Waiting for a person: 1");
        assert!(text.contains("| Issue | Title | Loop | Where | Waits for |"));
        assert!(text.contains("| CLM-14 | Title 14 | merge | PR in review | — |"));
        assert!(text.contains("| CLM-17 | Title 17 | — | handed back | a person |"));
    }

    #[test]
    fn the_status_lists_unplaced_issues_and_project_errors() {
        let cfg = config(vec![project("p1", false)]);
        let mut r = report(vec![]);
        r.unplaced = vec![IssueKey { repo: "o/r".into(), identifier: "CLM-9".into() }];
        r.errors = vec![ProjectError { project: "name-p1".into(), message: "boom".into() }];
        let text = render_status(&r, &cfg);
        assert!(text.contains("not placed: CLM-9"));
        assert!(text.contains("Project name-p1 could not be read: boom"));
    }

    #[test]
    fn compare_is_empty_when_all_loops_agree() {
        assert_eq!(compare(&agreeing(), FACTORY_STATUS), vec![]);
    }

    #[test]
    fn compare_reports_a_loop_that_differs() {
        let mut r = agreeing();
        r.decisions[1].owner = Loop::Deploy; // CLM-14: the factory says merge
        r.decisions.push(decision(99, Loop::Intake, Place::TriageQueue, "Todo")); // only in Treadle: ignored
        assert_eq!(compare(&r, FACTORY_STATUS), vec![Disagreement { issue: "CLM-14".into(), treadle: Loop::Deploy, factory: "merge".into() }]);
    }

    #[test]
    fn compare_reads_the_dash_loop_as_no_loop() {
        let mut r = agreeing();
        r.decisions[3].owner = Loop::Merge; // CLM-17: the factory says —
        let found = compare(&r, FACTORY_STATUS);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].factory, "—");
    }

    #[test]
    fn utc_time_is_civil_time() {
        assert_eq!(utc_time(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc_time(951_782_400), "2000-02-29 00:00:00 UTC");
        assert_eq!(utc_time(1_796_205_600), "2026-12-02 10:00:00 UTC");
    }
}
