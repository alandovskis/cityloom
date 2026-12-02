//! Fixtures and fake sources for tests. The fakes record every call, so a test
//! can show that only reads happened.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use treadle_core::facts::{IssueKey, PrFacts, RawIssue, WorktreeFacts};
use treadle_core::place::PlaceConfig;

use crate::config::{Config, ProjectConfig};
use crate::source::{GitSource, IssueSource, PrSource, SourceError};

pub fn project(id: &str, paused: bool) -> ProjectConfig {
    ProjectConfig { name: format!("name-{id}"), linear_project_id: id.to_string(), team: "Cityloom".to_string(), paused }
}

pub fn config(projects: Vec<ProjectConfig>) -> Config {
    Config {
        repo: "o/r".to_string(),
        allowed_authors: vec![],
        place: PlaceConfig {
            intake: "Todo".to_string(),
            fallback: vec!["Triage".to_string(), "Backlog".to_string()],
            working: "In Progress".to_string(),
            review: "In Review".to_string(),
            closed: vec!["Done".to_string(), "Canceled".to_string(), "Duplicate".to_string()],
            wait_labels: vec!["S-needs-review".to_string()],
        },
        caps_in_flight: 5,
        caps_awaiting_approval: 3,
        rounds_accept: 3,
        worktrees: PathBuf::from("w"),
        projects,
        db_path: PathBuf::from("db"),
        linear_token_file: PathBuf::from("t"),
    }
}

pub fn issue(n: u32, state: &str, project_id: Option<&str>) -> RawIssue {
    RawIssue {
        key: IssueKey { repo: "o/r".to_string(), identifier: format!("CLM-{n}") },
        title: format!("Title {n}"),
        state: state.to_string(),
        labels: vec![],
        project_id: project_id.map(str::to_string),
        branch: format!("factory/clm-{n}"),
        comments: vec![],
    }
}

#[derive(Default)]
pub struct FakeIssues {
    pub by_project: HashMap<String, Result<Vec<RawIssue>, SourceError>>,
    pub calls: RefCell<Vec<String>>,
}

impl IssueSource for FakeIssues {
    fn issues(&self, linear_project_id: &str, states: &[String]) -> Result<Vec<RawIssue>, SourceError> {
        self.calls.borrow_mut().push(format!("issues {linear_project_id} {}", states.join(",")));
        self.by_project.get(linear_project_id).cloned().unwrap_or(Ok(vec![]))
    }
}

#[derive(Default)]
pub struct FakeOthers {
    pub calls: RefCell<Vec<String>>,
}

impl PrSource for FakeOthers {
    fn pr_for_branch(&self, branch: &str) -> Result<Option<PrFacts>, SourceError> {
        self.calls.borrow_mut().push(format!("pr_for_branch {branch}"));
        Ok(None)
    }
    fn merged_pr_for_branch(&self, branch: &str) -> Result<bool, SourceError> {
        self.calls.borrow_mut().push(format!("merged_pr_for_branch {branch}"));
        Ok(false)
    }
}

impl GitSource for FakeOthers {
    fn worktree(&self, identifier: &str) -> Result<Option<WorktreeFacts>, SourceError> {
        self.calls.borrow_mut().push(format!("worktree {identifier}"));
        Ok(None)
    }
}
