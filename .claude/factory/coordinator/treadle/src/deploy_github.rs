//! A merge's facts read from GitHub and git: the deploy runbook's steps 1 to 3
//! (`.claude/agents/deploy.md`) and `factory-deploy` section 1 step 3.

// The deploy loop that uses these arrives with a later task.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
use treadle_core::deploy::{JobFacts, MergeFacts, RunFacts, RunStatus};

use crate::github::GhRunner;
use crate::source::SourceError;

/// Reads a merge commit's parents and, for a two-parent merge, its files. A
/// trait so tests need no repository.
pub trait GitDiff {
    /// How many parents the commit has (`git rev-list --parents -n 1`).
    fn parents(&self, merge: &str) -> Result<usize, SourceError>;
    /// `git -c core.quotePath=false diff --no-renames --name-only <merge>^1 <merge>`.
    fn changed_files(&self, merge: &str) -> Result<Vec<String>, SourceError>;
}

/// The real git, run in the main checkout.
pub struct LocalGit {
    pub dir: PathBuf,
    /// The wait between tries when git is locked by another process.
    pub pause: Duration,
}

/// Tries a git command takes when the main checkout is locked.
const TRIES: usize = 5;

/// Runs the command again, `pause` apart, while it fails on a lock (`cannot
/// lock ref`, `index.lock`), up to five tries; any other error returns at once.
fn with_retries(pause: Duration, mut attempt: impl FnMut() -> Result<String, SourceError>) -> Result<String, SourceError> {
    let mut tries = 1;
    loop {
        match attempt() {
            Err(SourceError::Command(text)) if tries < TRIES && (text.contains("cannot lock ref") || text.contains("index.lock")) => {
                tries += 1;
                std::thread::sleep(pause);
            }
            other => return other,
        }
    }
}

impl LocalGit {
    /// Git in `dir`, waiting a second between tries on a lock.
    pub fn new(dir: PathBuf) -> LocalGit {
        LocalGit { dir, pause: Duration::from_secs(1) }
    }

    fn git(&self, args: &[&str]) -> Result<String, SourceError> {
        with_retries(self.pause, || self.git_once(args))
    }

    fn git_once(&self, args: &[&str]) -> Result<String, SourceError> {
        let output = Command::new("git").arg("-C").arg(&self.dir).args(args).output().map_err(|e| SourceError::Command(format!("git cannot be run: {e}")))?;
        if !output.status.success() {
            return Err(SourceError::Command(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim())));
        }
        String::from_utf8(output.stdout).map_err(|e| SourceError::Malformed(e.to_string()))
    }
}

impl GitDiff for LocalGit {
    fn parents(&self, merge: &str) -> Result<usize, SourceError> {
        self.git(&["fetch", "-q", "origin", "main"])?;
        let line = self.git(&["rev-list", "--parents", "-n", "1", merge])?;
        // The commit, then each parent.
        Ok(line.split_whitespace().count().saturating_sub(1))
    }

    fn changed_files(&self, merge: &str) -> Result<Vec<String>, SourceError> {
        let first_parent = format!("{merge}^1");
        let out = self.git(&["-c", "core.quotePath=false", "diff", "--no-renames", "--name-only", &first_parent, merge])?;
        Ok(out.lines().map(str::to_string).collect())
    }
}

pub struct DeployReads<R: GhRunner, G: GitDiff> {
    repo: String,
    runner: R,
    git: G,
}

const BUILD: &str = "Build for deploy";

impl<R: GhRunner, G: GitDiff> DeployReads<R, G> {
    pub fn new(repo: String, runner: R, git: G) -> DeployReads<R, G> {
        DeployReads { repo, runner, git }
    }

    fn gh(&self, args: &[&str]) -> Result<String, SourceError> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        self.runner.run(&args)
    }

    /// The merge commit of the PR, `None` unless it is `MERGED`.
    pub fn merged_pr_commit(&self, pr: u64) -> Result<Option<String>, SourceError> {
        let text = self.gh(&[
            "pr",
            "view",
            &pr.to_string(),
            "--repo",
            &self.repo,
            "--json",
            "state,mergeCommit,mergedAt",
            "--jq",
            "{state, sha: .mergeCommit.oid, mergedAt}",
        ])?;
        let v: Value = serde_json::from_str(&text).map_err(|e| SourceError::Malformed(format!("gh answered with invalid JSON: {e}")))?;
        if v.get("state").and_then(Value::as_str) != Some("MERGED") {
            return Ok(None);
        }
        match v.get("sha").and_then(Value::as_str) {
            Some(sha) if !sha.is_empty() => Ok(Some(sha.to_string())),
            _ => Err(SourceError::Malformed(format!("merged PR #{pr} has no merge commit"))),
        }
    }

    /// For each PR an integration PR lists: that integration PR. Only a PR
    /// whose author is a `Bot` counts. Any failing read is an error.
    pub fn batches(&self) -> Result<BTreeMap<u64, u64>, SourceError> {
        const JQ: &str = r#".[] | select((.headRefName | startswith("integration/")) and (.isCrossRepository | not)) | .number as $batch | .body | split("\n")[] | select(test("^- #[0-9]+ ")) | "\($batch) \(split(" ")[1])""#;
        let text = self.gh(&[
            "pr",
            "list",
            "--repo",
            &self.repo,
            "--base",
            "main",
            "--state",
            "merged",
            "--limit",
            "200",
            "--json",
            "number,headRefName,isCrossRepository,body",
            "--jq",
            JQ,
        ])?;
        let mut lines = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let malformed = || SourceError::Malformed(format!("unexpected batch line: {line}"));
            let (batch, pr) = line.split_once(' ').ok_or_else(malformed)?;
            let batch: u64 = batch.parse().map_err(|_| malformed())?;
            let pr: u64 = pr.strip_prefix('#').and_then(|p| p.parse().ok()).ok_or_else(malformed)?;
            lines.push((batch, pr));
        }
        let mut bots: BTreeMap<u64, bool> = BTreeMap::new();
        for (batch, _) in &lines {
            if !bots.contains_key(batch) {
                let endpoint = format!("repos/{}/pulls/{batch}", self.repo);
                let kind = self.gh(&["api", &endpoint, "--jq", ".user.type"])?;
                bots.insert(*batch, kind.trim() == "Bot");
            }
        }
        Ok(lines.into_iter().filter(|(batch, _)| bots[batch]).map(|(batch, pr)| (pr, batch)).collect())
    }

    /// The facts of the merge of PR `pr`, whose merge commit is `merge_sha`.
    pub fn merge_facts(&self, pr: u64, merge_sha: &str, merged_at: i64) -> Result<MergeFacts, SourceError> {
        let files = self.files(pr, merge_sha)?;
        if files.is_empty() {
            return Err(SourceError::Malformed(format!("the file list of {merge_sha} is empty")));
        }
        let changes_website = files.iter().any(|f| f.starts_with("website/"));
        let docs_only = files.iter().all(|f| is_documentation(f));

        let (mut postsubmit, mut docs, mut later_deploying) = (None, None, None);
        if !(docs_only && !changes_website) {
            if !docs_only {
                let runs = self.runs("postsubmit.yml")?;
                if let Some(own) = runs.iter().find(|r| r.head_sha == merge_sha) {
                    postsubmit = Some(self.run_facts(own)?);
                    let mut later: Vec<&RawRun> = runs.iter().filter(|r| r.created_at > own.created_at).collect();
                    later.sort_by_key(|r| r.created_at);
                    for candidate in later {
                        let run = self.run_facts(candidate)?;
                        if run.jobs.iter().any(|j| j.name == BUILD && j.conclusion.as_deref() == Some("skipped")) {
                            continue;
                        }
                        later_deploying = Some(run);
                        break;
                    }
                }
            }
            if changes_website && let Some(own) = self.runs("docs.yml")?.iter().find(|r| r.head_sha == merge_sha) {
                docs = Some(self.run_facts(own)?);
            }
        }
        Ok(MergeFacts {
            merge_sha: merge_sha.to_string(),
            merged_at,
            changes_website,
            docs_only,
            postsubmit,
            docs,
            later_deploying,
            after_cleared_failure: false,
            commit_url: format!("https://github.com/{}/commit/{merge_sha}", self.repo),
        })
    }

    fn files(&self, pr: u64, merge_sha: &str) -> Result<Vec<String>, SourceError> {
        if self.git.parents(merge_sha)? == 2 {
            return self.git.changed_files(merge_sha);
        }
        let endpoint = format!("repos/{}/pulls/{pr}/files", self.repo);
        let text = self.gh(&["api", "--paginate", &endpoint, "--jq", ".[] | .filename, (.previous_filename // empty)"])?;
        Ok(text.lines().filter(|l| !l.is_empty()).map(str::to_string).collect())
    }

    fn runs(&self, workflow: &str) -> Result<Vec<RawRun>, SourceError> {
        let text = self.gh(&[
            "run",
            "list",
            "--repo",
            &self.repo,
            "--branch",
            "main",
            "--workflow",
            workflow,
            "--limit",
            "20",
            "--json",
            "databaseId,headSha,status,conclusion,createdAt,url",
        ])?;
        let v: Value = serde_json::from_str(&text).map_err(|e| SourceError::Malformed(format!("gh answered with invalid JSON: {e}")))?;
        let list = v.as_array().ok_or_else(|| SourceError::Malformed("gh did not answer with a list".into()))?;
        list.iter().map(RawRun::parse).collect()
    }

    fn run_facts(&self, run: &RawRun) -> Result<RunFacts, SourceError> {
        let text = self.gh(&["run", "view", &run.id.to_string(), "--repo", &self.repo, "--json", "jobs", "--jq", r#".jobs[] | "\(.name): \(.conclusion)""#])?;
        let jobs = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|line| {
                let (name, conclusion) = line.rsplit_once(": ").ok_or_else(|| SourceError::Malformed(format!("unexpected job line: {line}")))?;
                let conclusion = (!conclusion.is_empty() && conclusion != "null").then(|| conclusion.to_string());
                Ok(JobFacts { name: name.to_string(), conclusion })
            })
            .collect::<Result<Vec<_>, SourceError>>()?;
        Ok(RunFacts { id: run.id, url: run.url.clone(), status: run.status, conclusion: run.conclusion.clone(), created_at: run.created_at, jobs })
    }
}

struct RawRun {
    id: u64,
    head_sha: String,
    status: RunStatus,
    conclusion: Option<String>,
    created_at: i64,
    url: String,
}

impl RawRun {
    fn parse(v: &Value) -> Result<RawRun, SourceError> {
        let text = |k: &str| v.get(k).and_then(Value::as_str).ok_or_else(|| SourceError::Malformed(format!("a run has no {k}")));
        let status = match text("status")? {
            "completed" => RunStatus::Completed,
            "in_progress" => RunStatus::InProgress,
            _ => RunStatus::Queued,
        };
        Ok(RawRun {
            id: v.get("databaseId").and_then(Value::as_u64).ok_or_else(|| SourceError::Malformed("a run has no databaseId".into()))?,
            head_sha: text("headSha")?.to_string(),
            status,
            conclusion: v.get("conclusion").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_string),
            created_at: parse_time(text("createdAt")?)?,
            url: text("url")?.to_string(),
        })
    }
}

/// Documentation alone: `website/**`, `docs/**`, `*.md`, `LICENSE*`.
fn is_documentation(path: &str) -> bool {
    path.starts_with("website/") || path.starts_with("docs/") || path.ends_with(".md") || (!path.contains('/') && path.starts_with("LICENSE"))
}

/// `2026-12-01T10:00:00Z` as epoch seconds.
fn parse_time(text: &str) -> Result<i64, SourceError> {
    let bad = || SourceError::Malformed(format!("not a UTC time: {text}"));
    let (date, time) = text.strip_suffix('Z').and_then(|t| t.split_once('T')).ok_or_else(bad)?;
    let num = |s: Option<&str>| s.and_then(|s| s.parse::<i64>().ok()).ok_or_else(bad);
    let mut d = date.split('-');
    let (y, m, day) = (num(d.next())?, num(d.next())?, num(d.next())?);
    let mut t = time.split(':');
    let (h, mi, s) = (num(t.next())?, num(t.next())?, num(t.next())?);
    // Days since 1970-01-01 (civil-from-days, Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Ok(days * 86_400 + h * 3600 + mi * 60 + s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    const REPO: &str = "o/r";
    const MERGE: &str = "m3rge";

    struct FakeGit {
        parents: usize,
        files: Vec<String>,
    }

    impl GitDiff for FakeGit {
        fn parents(&self, _: &str) -> Result<usize, SourceError> {
            Ok(self.parents)
        }
        fn changed_files(&self, _: &str) -> Result<Vec<String>, SourceError> {
            Ok(self.files.clone())
        }
    }

    type Asked = Rc<RefCell<Vec<String>>>;

    /// Answers by the argument list joined with spaces; an unlisted call fails.
    fn reads(parents: usize, files: &[&str], canned: &[(&str, &str)]) -> (DeployReads<impl GhRunner + use<>, FakeGit>, Asked) {
        let canned: HashMap<String, String> = canned.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let asked: Asked = Default::default();
        let log = Rc::clone(&asked);
        let runner = move |args: &[String]| {
            let key = args.join(" ");
            log.borrow_mut().push(key.clone());
            canned.get(&key).cloned().ok_or(SourceError::Command(format!("unexpected: {key}")))
        };
        let git = FakeGit { parents, files: files.iter().map(|f| f.to_string()).collect() };
        (DeployReads::new(REPO.into(), runner, git), asked)
    }

    const RUN_LIST: &str = "run list --repo o/r --branch main --workflow postsubmit.yml --limit 20 --json databaseId,headSha,status,conclusion,createdAt,url";
    const DOCS_LIST: &str = "run list --repo o/r --branch main --workflow docs.yml --limit 20 --json databaseId,headSha,status,conclusion,createdAt,url";
    const FILES_API: &str = "api --paginate repos/o/r/pulls/7/files --jq .[] | .filename, (.previous_filename // empty)";

    fn jobs_key(id: u64) -> String {
        format!(r#"run view {id} --repo o/r --json jobs --jq .jobs[] | "\(.name): \(.conclusion)""#)
    }

    fn run_json(id: u64, sha: &str, created: &str) -> String {
        format!(
            r#"{{"databaseId":{id},"headSha":"{sha}","status":"completed","conclusion":"success","createdAt":"{created}","url":"https://github.com/o/r/actions/runs/{id}"}}"#
        )
    }

    #[test]
    fn a_two_parent_merge_lists_files_with_git_diff() {
        let list = format!("[{}]", run_json(1, MERGE, "2026-12-01T10:00:00Z"));
        let jobs = jobs_key(1);
        let (r, asked) = reads(2, &["src/a.rs", "docs/b.md"], &[(RUN_LIST, &list), (&jobs, "Build for deploy: success\nDeploy to Railway: success\n")]);
        let facts = r.merge_facts(7, MERGE, 100).unwrap();
        assert!(!facts.docs_only && !facts.changes_website);
        assert!(!asked.borrow().iter().any(|a| a.contains("/files")));
        assert_eq!(facts.commit_url, "https://github.com/o/r/commit/m3rge");
    }

    #[test]
    fn a_one_parent_merge_lists_files_from_the_pr_files_api_with_previous_filename() {
        let (r, asked) = reads(1, &[], &[(FILES_API, "docs/new.md\ndocs/old.md\n")]);
        let facts = r.merge_facts(7, MERGE, 100).unwrap();
        assert!(facts.docs_only && !facts.changes_website);
        assert!(asked.borrow().contains(&FILES_API.to_string()));
        assert!(asked.borrow().iter().all(|a| !a.starts_with("run ")));
    }

    const BATCH_LIST: &str = r#"pr list --repo o/r --base main --state merged --limit 200 --json number,headRefName,isCrossRepository,body --jq .[] | select((.headRefName | startswith("integration/")) and (.isCrossRepository | not)) | .number as $batch | .body | split("\n")[] | select(test("^- #[0-9]+ ")) | "\($batch) \(split(" ")[1])""#;

    #[test]
    fn a_non_bot_integration_pr_is_ignored() {
        let (r, _) = reads(
            2,
            &[],
            &[(BATCH_LIST, "40 #1\n40 #2\n41 #3\n"), ("api repos/o/r/pulls/40 --jq .user.type", "Bot\n"), ("api repos/o/r/pulls/41 --jq .user.type", "User\n")],
        );
        assert_eq!(r.batches().unwrap(), BTreeMap::from([(1, 40), (2, 40)]));
    }

    #[test]
    fn a_failing_batch_read_is_an_error_not_an_empty_map() {
        let (r, _) = reads(2, &[], &[(BATCH_LIST, "40 #1\n")]);
        assert!(r.batches().is_err());
        let (r, _) = reads(2, &[], &[]);
        assert!(r.batches().is_err());
    }

    #[test]
    fn the_run_is_the_one_whose_head_sha_is_the_merge_commit() {
        let list = format!("[{},{}]", run_json(2, "other", "2026-12-01T11:00:00Z"), run_json(1, MERGE, "2026-12-01T10:00:00Z"));
        let (j1, j2) = (jobs_key(1), jobs_key(2));
        let (r, _) = reads(
            2,
            &["src/a.rs"],
            &[(RUN_LIST, &list), (&j1, "Build for deploy: success\nDeploy to Railway: in_progress\nTests: \n"), (&j2, "Build for deploy: skipped\n")],
        );
        let run = r.merge_facts(7, MERGE, 100).unwrap().postsubmit.unwrap();
        assert_eq!(run.id, 1);
        assert_eq!(run.created_at, 1_796_119_200);
        assert_eq!(run.status, RunStatus::Completed);
        assert_eq!(run.jobs[1], JobFacts { name: "Deploy to Railway".into(), conclusion: Some("in_progress".into()) });
        assert_eq!(run.jobs[2].conclusion, None);
    }

    #[test]
    fn docs_alone_outside_website_has_no_run_requested() {
        let (r, asked) = reads(2, &["docs/a.md", "README.md", "LICENSE"], &[]);
        let facts = r.merge_facts(7, MERGE, 100).unwrap();
        assert!(facts.docs_only && !facts.changes_website && facts.postsubmit.is_none() && facts.docs.is_none());
        assert!(asked.borrow().is_empty());
    }

    #[test]
    fn a_later_run_is_the_next_with_build_for_deploy_not_skipped() {
        let list = format!(
            "[{},{},{},{}]",
            run_json(4, "d", "2026-12-01T13:00:00Z"),
            run_json(3, "c", "2026-12-01T12:00:00Z"),
            run_json(2, "b", "2026-12-01T11:00:00Z"),
            run_json(1, MERGE, "2026-12-01T10:00:00Z")
        );
        let (j1, j2, j3) = (jobs_key(1), jobs_key(2), jobs_key(3));
        let (r, asked) = reads(
            2,
            &["src/a.rs"],
            &[
                (RUN_LIST, &list),
                (&j1, "Build for deploy: cancelled\n"),
                (&j2, "Build for deploy: skipped\nDeploy to Railway: skipped\n"),
                (&j3, "Build for deploy: success\n"),
            ],
        );
        let later = r.merge_facts(7, MERGE, 100).unwrap().later_deploying.unwrap();
        assert_eq!(later.id, 3);
        assert!(!asked.borrow().contains(&jobs_key(4)));
    }

    #[test]
    fn a_merge_that_changes_the_website_reads_the_docs_run() {
        let docs = format!("[{}]", run_json(9, MERGE, "2026-12-01T10:00:00Z"));
        let j9 = jobs_key(9);
        let (r, _) = reads(2, &["website/x.md"], &[(DOCS_LIST, &docs), (&j9, "Deploy the documentation: success\n")]);
        let facts = r.merge_facts(7, MERGE, 100).unwrap();
        assert!(facts.changes_website && facts.docs_only && facts.postsubmit.is_none());
        assert_eq!(facts.docs.unwrap().id, 9);
    }

    #[test]
    fn a_merged_pr_gives_its_commit_and_an_open_one_none() {
        let key = "pr view 7 --repo o/r --json state,mergeCommit,mergedAt --jq {state, sha: .mergeCommit.oid, mergedAt}";
        let (r, _) = reads(2, &[], &[(key, r#"{"state":"MERGED","sha":"abc","mergedAt":"2026-12-01T10:00:00Z"}"#)]);
        assert_eq!(r.merged_pr_commit(7).unwrap(), Some("abc".into()));
        let (r, _) = reads(2, &[], &[(key, r#"{"state":"OPEN","sha":null,"mergedAt":null}"#)]);
        assert_eq!(r.merged_pr_commit(7).unwrap(), None);
    }

    fn lock() -> SourceError {
        SourceError::Command("git fetch failed: fatal: cannot lock ref 'refs/remotes/origin/main'".into())
    }

    #[test]
    fn a_lock_error_is_retried_until_it_succeeds() {
        let mut calls = 0;
        let out = with_retries(Duration::ZERO, || {
            calls += 1;
            if calls <= 2 { Err(lock()) } else { Ok("done".to_string()) }
        });
        assert_eq!(out.unwrap(), "done");
        assert_eq!(calls, 3);
    }

    #[test]
    fn an_index_lock_error_is_retried_too() {
        let mut calls = 0;
        let out = with_retries(Duration::ZERO, || {
            calls += 1;
            if calls == 1 { Err(SourceError::Command("Unable to create '.git/index.lock': File exists".into())) } else { Ok(String::new()) }
        });
        assert!(out.is_ok());
        assert_eq!(calls, 2);
    }

    #[test]
    fn a_lock_error_that_never_clears_is_returned_after_five_tries() {
        let mut calls = 0;
        let out = with_retries(Duration::ZERO, || {
            calls += 1;
            Err(lock())
        });
        assert_eq!(out, Err(lock()));
        assert_eq!(calls, 5);
    }

    #[test]
    fn another_error_is_returned_at_once() {
        let mut calls = 0;
        let out = with_retries(Duration::ZERO, || {
            calls += 1;
            Err(SourceError::Command("fatal: bad revision".into()))
        });
        assert!(out.is_err());
        assert_eq!(calls, 1);
    }
}
