//! One shadow pass: place every issue the factory has in hand, record the
//! decisions in Treadle's own store, and change nothing anywhere else.

use std::fmt;

use treadle_core::facts::{IssueFacts, IssueKey, RawIssue};
use treadle_core::place::place;
use treadle_core::trust::Trust;

use crate::config::Config;
use crate::projects::Projects;
use crate::source::{GitSource, IssueSource, PrSource, SourceError, to_facts};
use crate::store::{Decision, Store, StoreError};

/// A project whose issues could not be read; the other projects went on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectError {
    pub project: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowReport {
    pub decisions: Vec<Decision>,
    /// Issues the sources returned that no configured project holds.
    pub unplaced: Vec<IssueKey>,
    pub errors: Vec<ProjectError>,
    /// When the pass ran, seconds since the Unix epoch.
    pub at: i64,
}

#[derive(Debug)]
pub enum ShadowError {
    Store(StoreError),
}

impl fmt::Display for ShadowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShadowError::Store(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ShadowError {}

impl From<StoreError> for ShadowError {
    fn from(e: StoreError) -> ShadowError {
        ShadowError::Store(e)
    }
}

pub fn shadow_once(
    cfg: &Config,
    issues: &dyn IssueSource,
    prs: &dyn PrSource,
    git: &dyn GitSource,
    store: &Store,
    now: i64,
) -> Result<ShadowReport, ShadowError> {
    let routes = Projects::new(cfg);
    let trust = Trust::new(cfg.allowed_authors.clone());
    let mut states = vec![cfg.place.intake.clone()];
    states.extend(cfg.place.fallback.iter().cloned());
    states.push(cfg.place.working.clone());
    states.push(cfg.place.review.clone());

    let mut returned = Vec::new();
    let mut errors = Vec::new();
    let mut decisions = Vec::new();
    for project in &cfg.projects {
        match read_project(&project.linear_project_id, &states, issues, prs, git) {
            Ok(read) => returned.extend(read),
            Err(e) => errors.push(ProjectError { project: project.name.clone(), message: e }),
        }
    }
    for (raw, facts) in &returned {
        let Some(project) = routes.route(raw.project_id.as_deref()) else { continue };
        let placement = place(facts, &cfg.place, &trust);
        decisions.push(Decision {
            project: project.linear_project_id.clone(),
            key: raw.key.clone(),
            title: raw.title.clone(),
            state: raw.state.clone(),
            place: placement.place,
            owner: placement.owner,
            at: now,
        });
    }
    let raws: Vec<RawIssue> = returned.into_iter().map(|(raw, _)| raw).collect();
    let unplaced = routes.unplaced(&raws).into_iter().map(|i| i.key.clone()).collect();
    for d in &decisions {
        store.record(d)?;
    }
    Ok(ShadowReport { decisions, unplaced, errors, at: now })
}

/// One project's issues with their facts; the first source error fails the project.
fn read_project(
    linear_project_id: &str,
    states: &[String],
    issues: &dyn IssueSource,
    prs: &dyn PrSource,
    git: &dyn GitSource,
) -> Result<Vec<(RawIssue, IssueFacts)>, String> {
    let mut out = Vec::new();
    for raw in issues.issues(linear_project_id, states).map_err(|e| e.to_string())? {
        let id = &raw.key.identifier;
        let named = |e: SourceError| format!("{id}: {e}");
        let pr = prs.pr_for_branch(&raw.branch).map_err(named)?;
        let merged = prs.merged_pr_for_branch(&raw.branch).map_err(named)?;
        let wt = git.worktree(id).map_err(named)?;
        let facts = to_facts(&raw, pr, merged, wt);
        out.push((raw, facts));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FakeIssues, FakeOthers, config, issue, project};
    use treadle_core::place::{Loop, Place};

    const NOW: i64 = 1_796_205_600;

    fn run(cfg: &Config, issues: &FakeIssues, others: &FakeOthers, store: &Store) -> ShadowReport {
        shadow_once(cfg, issues, others, others, store, NOW).unwrap()
    }

    fn store_in(dir: &tempfile::TempDir) -> Store {
        Store::open(&dir.path().join("t.db")).unwrap()
    }

    #[test]
    fn shadow_once_writes_only_to_its_own_store() {
        let cfg = config(vec![project("p1", false)]);
        let mut issues = FakeIssues::default();
        issues.by_project.insert("p1".into(), Ok(vec![issue(1, "Todo", Some("p1")), issue(2, "In Progress", Some("p1"))]));
        let others = FakeOthers::default();
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);

        let report = run(&cfg, &issues, &others, &store);

        assert_eq!(report.decisions.len(), 2);
        let rows = store.rows();
        assert_eq!(rows.len(), 2, "one row per placed issue");
        assert_eq!(rows[0].0, "p1");
        assert_eq!(rows[0].1, "CLM-1");
        // Every call to a source was a read method; the traits have no others.
        let calls = issues.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0], "issues p1 Todo,Triage,Backlog,In Progress,In Review");
        let other_calls = others.calls.borrow();
        assert_eq!(other_calls.len(), 6);
        assert!(other_calls.iter().all(|c| c.starts_with("pr_for_branch ") || c.starts_with("merged_pr_for_branch ") || c.starts_with("worktree ")));
    }

    #[test]
    fn an_empty_or_missing_database_changes_no_placement() {
        let cfg = config(vec![project("p1", false)]);
        let mut issues = FakeIssues::default();
        issues.by_project.insert("p1".into(), Ok(vec![issue(1, "Todo", Some("p1")), issue(2, "In Review", Some("p1"))]));
        let others = FakeOthers::default();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");

        let first = run(&cfg, &issues, &others, &Store::open(&path).unwrap());
        // A second pass with the store full of the first pass's rows.
        let with_history = run(&cfg, &issues, &others, &Store::open(&path).unwrap());
        std::fs::remove_file(&path).unwrap();
        let after_delete = run(&cfg, &issues, &others, &Store::open(&path).unwrap());

        assert_eq!(first, with_history);
        assert_eq!(first, after_delete);
        assert!(!first.decisions.is_empty());
    }

    #[test]
    fn a_paused_project_is_still_placed() {
        let cfg = config(vec![project("p1", true)]);
        let mut issues = FakeIssues::default();
        issues.by_project.insert("p1".into(), Ok(vec![issue(1, "Todo", Some("p1"))]));
        let dir = tempfile::tempdir().unwrap();
        let report = run(&cfg, &issues, &FakeOthers::default(), &store_in(&dir));
        assert_eq!(report.decisions.len(), 1);
        assert_eq!(report.decisions[0].key.identifier, "CLM-1");
        assert!(report.errors.is_empty());
    }

    #[test]
    fn an_unconfigured_project_issue_is_listed_not_placed() {
        let cfg = config(vec![project("p1", false)]);
        let mut issues = FakeIssues::default();
        issues.by_project.insert("p1".into(), Ok(vec![issue(1, "Todo", Some("p1")), issue(2, "Todo", Some("elsewhere")), issue(3, "Todo", None)]));
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        let report = run(&cfg, &issues, &FakeOthers::default(), &store);
        assert_eq!(report.decisions.len(), 1);
        let unplaced: Vec<&str> = report.unplaced.iter().map(|k| k.identifier.as_str()).collect();
        assert_eq!(unplaced, ["CLM-2", "CLM-3"]);
        assert_eq!(store.rows().len(), 1);
    }

    #[test]
    fn a_failing_project_does_not_stop_the_others() {
        let cfg = config(vec![project("p1", false), project("p2", false)]);
        let mut issues = FakeIssues::default();
        issues.by_project.insert("p1".into(), Err(SourceError::Status(500)));
        issues.by_project.insert("p2".into(), Ok(vec![issue(5, "Todo", Some("p2"))]));
        let dir = tempfile::tempdir().unwrap();
        let report = run(&cfg, &issues, &FakeOthers::default(), &store_in(&dir));
        assert_eq!(report.decisions.len(), 1);
        assert_eq!(report.decisions[0].key.identifier, "CLM-5");
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.errors[0].project, "name-p1");
        assert!(report.errors[0].message.contains("500"));
    }

    #[test]
    fn a_per_issue_error_names_the_issue() {
        struct BadPrs;
        impl PrSource for BadPrs {
            fn pr_for_branch(&self, _: &str) -> Result<Option<treadle_core::facts::PrFacts>, SourceError> {
                Err(SourceError::Command("gh broke".into()))
            }
            fn merged_pr_for_branch(&self, _: &str) -> Result<bool, SourceError> {
                Ok(false)
            }
        }
        let cfg = config(vec![project("p1", false)]);
        let mut issues = FakeIssues::default();
        issues.by_project.insert("p1".into(), Ok(vec![issue(12, "Todo", Some("p1"))]));
        let dir = tempfile::tempdir().unwrap();
        let report = shadow_once(&cfg, &issues, &BadPrs, &FakeOthers::default(), &store_in(&dir), NOW).unwrap();
        assert_eq!(report.errors[0].project, "name-p1");
        assert_eq!(report.errors[0].message, "CLM-12: command failed: gh broke");
    }

    #[test]
    fn a_new_issue_is_placed_for_the_intake_loop() {
        let cfg = config(vec![project("p1", false)]);
        let mut issues = FakeIssues::default();
        issues.by_project.insert("p1".into(), Ok(vec![issue(1, "Todo", Some("p1"))]));
        let dir = tempfile::tempdir().unwrap();
        let report = run(&cfg, &issues, &FakeOthers::default(), &store_in(&dir));
        assert_eq!(report.decisions[0].owner, Loop::Intake);
        assert_eq!(report.decisions[0].place, Place::TriageQueue);
        assert_eq!(report.decisions[0].at, NOW);
    }
}
