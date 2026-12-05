//! The merge loop's facts read from GitHub and git: `factory-merge` sections 1 to 3 and the
//! `integrate` agent's reads (`.claude/skills/factory-merge/SKILL.md`, `.claude/agents/integrate.md`).
//!
//! Every read fails closed: a command that fails, an answer cut off or a listing that fills its
//! limit is an `Err` (or `Unreadable`, `None`), never "nothing there". Nothing here writes to
//! GitHub or to git. Fields come from serde, not from `jq` filters.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
use treadle_core::approval::{Review, parse_reviews};
use treadle_core::gates::CheckLine;
use treadle_core::merge_plan::{ClosedBatch, MergedBatch, OpenIntegration, parse_batch_body};

use crate::deploy_github::GitDiff;
use crate::github::GhRunner;
use crate::source::{SourceError, with_retries};

/// A `--limit` listing that returns this many may have been cut off.
const LIST_LIMIT: usize = 200;

/// A PR as `gh pr view` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrState {
    /// `OPEN`, `MERGED` or `CLOSED`.
    pub state: String,
    pub is_draft: bool,
    pub base: String,
    /// The full head sha.
    pub head: String,
}

/// A workflow run, as `gh run list` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSummary {
    pub id: u64,
    pub status: String,
    /// `None` while the run has none.
    pub conclusion: Option<String>,
    pub url: String,
}

pub struct MergeReads<R: GhRunner, G: GitDiff> {
    repo: String,
    base: String,
    runner: R,
    git: G,
    main_dir: PathBuf,
}

impl<R: GhRunner, G: GitDiff> MergeReads<R, G> {
    pub fn new(repo: String, base: String, runner: R, git: G, main_dir: PathBuf) -> MergeReads<R, G> {
        MergeReads { repo, base, runner, git, main_dir }
    }

    fn gh(&self, parts: &[&str]) -> Result<String, SourceError> {
        self.runner.run(&strings(parts))
    }

    /// An integration PR's author is the App: `user.type` is `Bot`. A PR whose author cannot be
    /// read is an error, not "not a bot".
    fn is_bot(&self, pr: u64) -> Result<bool, SourceError> {
        let text = self.gh(&["api", &format!("repos/{}/pulls/{pr}", self.repo)])?;
        let v = json_of(&text)?;
        let kind = v.pointer("/user/type").and_then(Value::as_str).ok_or_else(|| SourceError::Malformed(format!("PR #{pr} has no author type")))?;
        Ok(kind == "Bot")
    }

    /// `factory-merge` section 1, **Missing records**: the integration PRs that were merged, from
    /// the same repository. A listing that fills the limit may have lost one, so it is an error.
    pub fn merged_batches(&self) -> Result<Vec<MergedBatch>, SourceError> {
        let limit = LIST_LIMIT.to_string();
        let text = self.gh(&[
            "pr",
            "list",
            "--repo",
            &self.repo,
            "--base",
            &self.base,
            "--state",
            "merged",
            "--limit",
            &limit,
            "--json",
            "number,headRefName,isCrossRepository,mergeCommit,title,body,url",
        ])?;
        let list = list_of(&text, "merged PRs")?;
        let mut batches = Vec::new();
        for pr in &list {
            if !is_same_repo_integration(pr)? {
                continue;
            }
            let number = number_of(pr)?;
            let bot = self.is_bot(number)?;
            let merge_commit = pr
                .pointer("/mergeCommit/oid")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .ok_or_else(|| SourceError::Malformed(format!("merged PR #{number} has no merge commit")))?;
            check_sha(merge_commit)?;
            let lines = if bot {
                parse_batch_body(text_of(pr, "body")?).map_err(|e| SourceError::Malformed(format!("the body of PR #{number}: {e}")))?
            } else {
                Vec::new()
            };
            batches.push(MergedBatch {
                number,
                url: text_of(pr, "url")?.to_string(),
                title: text_of(pr, "title")?.to_string(),
                merge_commit: merge_commit.to_string(),
                bot,
                lines,
            });
        }
        Ok(batches)
    }

    /// Section 1, **Missing red hand-backs**: the `integration/*` branches `origin` still has.
    /// A command that fails is an error, never "no branches".
    pub fn kept_integration_branches(&self) -> Result<Vec<String>, SourceError> {
        let out = self.git(&ls_remote_args())?;
        let mut branches = Vec::new();
        for line in out.lines().filter(|l| !l.trim().is_empty()) {
            let malformed = || SourceError::Malformed(format!("unexpected ls-remote line: {line}"));
            let (sha, name) = line.split_once('\t').ok_or_else(malformed)?;
            check_sha(sha)?;
            let branch = name.strip_prefix("refs/heads/").filter(|b| b.starts_with("integration/")).ok_or_else(malformed)?;
            check_branch(branch)?;
            branches.push(branch.to_string());
        }
        Ok(branches)
    }

    /// The PRs of the same repository that were closed unmerged with `branch` as head. A PR that
    /// is not the App's has `bot` false and no lines; a bot's body that does not parse is an
    /// error, so that nothing is dispatched on a batch nobody can read.
    pub fn closed_unmerged_for(&self, branch: &str) -> Result<Vec<ClosedBatch>, SourceError> {
        check_branch(branch)?;
        let limit = LIST_LIMIT.to_string();
        let text = self.gh(&[
            "pr",
            "list",
            "--repo",
            &self.repo,
            "--base",
            &self.base,
            "--state",
            "all",
            "--head",
            branch,
            "--limit",
            &limit,
            "--json",
            "number,url,state,isCrossRepository,body",
        ])?;
        let list = list_of(&text, "PRs of a branch")?;
        let mut closed = Vec::new();
        for pr in &list {
            let cross = pr.get("isCrossRepository").and_then(Value::as_bool).ok_or_else(|| SourceError::Malformed("a PR has no isCrossRepository".into()))?;
            if text_of(pr, "state")? != "CLOSED" || cross {
                continue;
            }
            let number = number_of(pr)?;
            let bot = self.is_bot(number)?;
            let lines = if bot {
                parse_batch_body(text_of(pr, "body")?).map_err(|e| SourceError::Malformed(format!("the body of closed PR #{number}: {e}")))?
            } else {
                Vec::new()
            };
            closed.push(ClosedBatch { number, url: text_of(pr, "url")?.to_string(), bot, lines });
        }
        Ok(closed)
    }

    /// Section 1, **The open integration PR**. Only a same-repository PR opened by the App
    /// counts; a read that fails or may be cut off is `Unreadable`.
    pub fn open_integration(&self) -> OpenIntegration {
        match self.open_integration_numbers() {
            Ok(numbers) => match numbers[..] {
                [] => OpenIntegration::None,
                [one] => OpenIntegration::One(one),
                _ => OpenIntegration::Many,
            },
            Err(e) => OpenIntegration::Unreadable(e.to_string()),
        }
    }

    fn open_integration_numbers(&self) -> Result<Vec<u64>, SourceError> {
        let limit = LIST_LIMIT.to_string();
        let text = self.gh(&[
            "pr",
            "list",
            "--repo",
            &self.repo,
            "--base",
            &self.base,
            "--state",
            "open",
            "--limit",
            &limit,
            "--json",
            "number,headRefName,isCrossRepository",
        ])?;
        let mut numbers = Vec::new();
        for pr in &list_of(&text, "open PRs")? {
            if is_same_repo_integration(pr)? {
                let number = number_of(pr)?;
                if self.is_bot(number)? {
                    numbers.push(number);
                }
            }
        }
        Ok(numbers)
    }

    /// `gh pr view`: the state, draft flag, base and full head of a PR.
    pub fn pr_view(&self, pr: u64) -> Result<PrState, SourceError> {
        let text = self.gh(&["pr", "view", &pr.to_string(), "--repo", &self.repo, "--json", "state,isDraft,baseRefName,headRefOid"])?;
        let v = json_of(&text)?;
        let head = text_of(&v, "headRefOid")?;
        check_sha(head)?;
        Ok(PrState {
            state: text_of(&v, "state")?.to_string(),
            is_draft: v.get("isDraft").and_then(Value::as_bool).ok_or_else(|| SourceError::Malformed("a PR has no isDraft".into()))?,
            base: text_of(&v, "baseRefName")?.to_string(),
            head: head.to_string(),
        })
    }

    /// Every review of the PR, every page: `gh api --paginate` prints one array per page, and a
    /// page cut off in the middle does not parse.
    pub fn reviews(&self, pr: u64) -> Result<Vec<Review>, SourceError> {
        let text = self.gh(&["api", "--paginate", &format!("repos/{}/pulls/{pr}/reviews", self.repo)])?;
        let mut all = Vec::new();
        let mut pages = 0;
        for page in serde_json::Deserializer::from_str(&text).into_iter::<Value>() {
            let page = page.map_err(|e| SourceError::Malformed(format!("the reviews of PR #{pr} are cut off or not JSON: {e}")))?;
            all.extend(page.as_array().ok_or_else(|| SourceError::Malformed(format!("a page of the reviews of PR #{pr} is not a list")))?.iter().cloned());
            pages += 1;
        }
        if pages == 0 {
            return Err(SourceError::Malformed(format!("no page of reviews for PR #{pr}")));
        }
        parse_reviews(&Value::Array(all).to_string()).map_err(SourceError::Malformed)
    }

    /// `gh pr checks`, as JSON, with its standard error (it says `no checks reported`). The
    /// skill ignores this command's exit status, as `gh` exits non-zero for a failing or pending
    /// check and for none, so it runs on `run_lenient`, which keeps both streams whatever the
    /// status; what is not a list of checks is an error. A `link` is read as the text it is.
    pub fn check_lines(&self, pr: u64) -> Result<(Vec<CheckLine>, String), SourceError> {
        let args = strings(&["pr", "checks", &pr.to_string(), "--repo", &self.repo, "--json", "name,bucket,link"]);
        let (stdout, stderr) = self.runner.run_lenient(&args)?;
        if stdout.trim().is_empty() {
            return Ok((Vec::new(), stderr));
        }
        let list = json_of(&stdout)?;
        let items = list.as_array().ok_or_else(|| SourceError::Malformed("gh pr checks did not answer with a list".into()))?;
        let lines = items
            .iter()
            .map(|c| Ok(CheckLine { bucket: text_of(c, "bucket")?.to_string(), name: text_of(c, "name")?.to_string(), link: text_of(c, "link")?.to_string() }))
            .collect::<Result<Vec<_>, SourceError>>()?;
        Ok((lines, stderr))
    }

    /// The files the head changes against `origin/<base>` (`git diff --name-only --no-renames
    /// origin/<base>...<head>`). The head must be in the main checkout already (the trial merge's
    /// `git fetch origin refs/pull/<n>/head` brings it); one git does not have is an error.
    pub fn changed_files(&self, head: &str) -> Result<Vec<String>, SourceError> {
        check_sha(head)?;
        check_branch(&self.base)?;
        let out =
            self.git(&strings(&["-c", "core.quotePath=false", "diff", "--name-only", "--no-renames", &format!("origin/{}...{head}", self.base), "--"]))?;
        Ok(out.lines().map(str::to_string).collect())
    }

    /// Whether `origin/<base>` holds the head, after fetching. `None` when that cannot be told
    /// (the fetch or git failed, the head is unknown): never read as "not in main".
    pub fn head_in_main(&self, head: &str) -> Option<bool> {
        check_branch(&self.base).ok()?;
        self.ancestor(head, &format!("origin/{}", self.base))
    }

    /// Whether the integration PR's merge commit holds the head (`git merge-base --is-ancestor`),
    /// after fetching; `None` as `head_in_main`.
    pub fn head_in_merge(&self, head: &str, merge_commit: &str) -> Option<bool> {
        check_sha(merge_commit).ok()?;
        self.ancestor(head, merge_commit)
    }

    fn ancestor(&self, head: &str, of: &str) -> Option<bool> {
        check_sha(head).ok()?;
        self.git.fetch().ok()?;
        let output = Command::new("git").arg("-C").arg(&self.main_dir).args(["merge-base", "--is-ancestor", head, of]).output().ok()?;
        match output.status.code()? {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        }
    }

    /// The newest Postsubmit run on the base branch. No run at all is an error.
    pub fn postsubmit_latest(&self) -> Result<RunSummary, SourceError> {
        let text = self.gh(&[
            "run",
            "list",
            "--repo",
            &self.repo,
            "--branch",
            &self.base,
            "--workflow",
            "postsubmit.yml",
            "--limit",
            "1",
            "--json",
            "databaseId,status,conclusion,url",
        ])?;
        let list = json_of(&text)?;
        let run = list
            .as_array()
            .ok_or_else(|| SourceError::Malformed("gh did not answer with a list".into()))?
            .first()
            .ok_or_else(|| SourceError::Malformed("no Postsubmit run on the base branch".into()))?;
        Ok(RunSummary {
            id: run.get("databaseId").and_then(Value::as_u64).ok_or_else(|| SourceError::Malformed("a run has no databaseId".into()))?,
            status: text_of(run, "status")?.to_string(),
            conclusion: run.get("conclusion").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_string),
            url: text_of(run, "url")?.to_string(),
        })
    }

    fn git(&self, args: &[String]) -> Result<String, SourceError> {
        with_retries(Duration::from_secs(1), || {
            let output =
                Command::new("git").arg("-C").arg(&self.main_dir).args(args).output().map_err(|e| SourceError::Command(format!("git cannot be run: {e}")))?;
            if !output.status.success() {
                return Err(SourceError::Command(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim())));
            }
            String::from_utf8(output.stdout).map_err(|e| SourceError::Malformed(e.to_string()))
        })
    }
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

/// `git ls-remote --heads origin -- 'refs/heads/integration/*'`; the pattern is after `--`.
fn ls_remote_args() -> Vec<String> {
    strings(&["ls-remote", "--heads", "origin", "--", "refs/heads/integration/*"])
}

fn json_of(text: &str) -> Result<Value, SourceError> {
    serde_json::from_str(text).map_err(|e| SourceError::Malformed(format!("gh answered with invalid JSON: {e}")))
}

/// A `--limit` listing: a list, and not one that fills the limit.
fn list_of(text: &str, what: &str) -> Result<Vec<Value>, SourceError> {
    let list = match json_of(text)? {
        Value::Array(list) => list,
        _ => return Err(SourceError::Malformed("gh did not answer with a list".into())),
    };
    if list.len() >= LIST_LIMIT {
        return Err(SourceError::Malformed(format!("more than {LIST_LIMIT} {what}; some may be unread")));
    }
    Ok(list)
}

fn text_of<'a>(v: &'a Value, field: &str) -> Result<&'a str, SourceError> {
    v.get(field).and_then(Value::as_str).ok_or_else(|| SourceError::Malformed(format!("an answer has no {field}")))
}

fn number_of(pr: &Value) -> Result<u64, SourceError> {
    pr.get("number").and_then(Value::as_u64).ok_or_else(|| SourceError::Malformed("a PR has no number".into()))
}

/// An `integration/*` head in the same repository.
fn is_same_repo_integration(pr: &Value) -> Result<bool, SourceError> {
    let head = text_of(pr, "headRefName")?;
    let cross = pr.get("isCrossRepository").and_then(Value::as_bool).ok_or_else(|| SourceError::Malformed("a PR has no isCrossRepository".into()))?;
    Ok(head.starts_with("integration/") && !cross)
}

/// A branch name made of the characters git branches here use, never leading with `-`: nothing
/// else reaches `git` or `gh`.
fn check_branch(name: &str) -> Result<(), SourceError> {
    let safe = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['-', '/'])
        && !name.ends_with('/')
        && !name.contains("..")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'));
    if safe { Ok(()) } else { Err(SourceError::Malformed(format!("not a branch name: {name:?}"))) }
}

/// A full commit sha: 40 lowercase hex characters; anything else (a leading `-` included) never
/// reaches git.
fn check_sha(sha: &str) -> Result<(), SourceError> {
    if sha.len() == 40 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(())
    } else {
        Err(SourceError::Malformed(format!("not a full commit sha: {sha}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use treadle_core::approval::ReviewState;

    const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    type Answer = Box<dyn Fn(&[String]) -> Result<String, SourceError>>;

    /// A runner that records every call and answers by the closure. Its lenient path is the plain one.
    struct Rec {
        calls: RefCell<Vec<Vec<String>>>,
        answer: Answer,
    }

    impl Rec {
        fn new(answer: impl Fn(&[String]) -> Result<String, SourceError> + 'static) -> Rec {
            Rec { calls: RefCell::new(Vec::new()), answer: Box::new(answer) }
        }
    }

    impl GhRunner for Rec {
        fn run(&self, args: &[String]) -> Result<String, SourceError> {
            self.calls.borrow_mut().push(args.to_vec());
            (self.answer)(args)
        }
    }

    /// A runner whose `run_lenient` answers stdout and stderr, as `gh pr checks` does.
    struct Lenient(String, String);

    impl GhRunner for Lenient {
        fn run(&self, _: &[String]) -> Result<String, SourceError> {
            Err(SourceError::Command("the strict path must not be used for checks".into()))
        }

        fn run_lenient(&self, _: &[String]) -> Result<(String, String), SourceError> {
            Ok((self.0.clone(), self.1.clone()))
        }
    }

    struct Fetch(bool);

    impl GitDiff for Fetch {
        fn fetch(&self) -> Result<(), SourceError> {
            if self.0 { Ok(()) } else { Err(SourceError::Command("no network".into())) }
        }
        fn parents(&self, _: &str) -> Result<usize, SourceError> {
            unreachable!()
        }
        fn changed_files(&self, _: &str) -> Result<Vec<String>, SourceError> {
            unreachable!()
        }
    }

    fn reads_in<R: GhRunner>(runner: R, dir: &std::path::Path) -> MergeReads<R, Fetch> {
        MergeReads::new("o/r".into(), "main".into(), runner, Fetch(true), dir.to_path_buf())
    }

    fn reads<R: GhRunner>(runner: R) -> MergeReads<R, Fetch> {
        reads_in(runner, std::path::Path::new("/nonexistent"))
    }

    fn is_pulls(args: &[String]) -> Option<u64> {
        if args.first().map(String::as_str) == Some("api") {
            let path = args.iter().find(|a| a.starts_with("repos/o/r/pulls/"))?;
            return path.rsplit('/').next()?.parse().ok();
        }
        None
    }

    /// `api repos/o/r/pulls/<n>`: the author's type by number.
    fn authors(kinds: &'static [(u64, &'static str)]) -> impl Fn(&[String]) -> Option<Result<String, SourceError>> {
        move |args| {
            let n = is_pulls(args)?;
            let kind = kinds.iter().find(|(m, _)| *m == n)?.1;
            Some(Ok(format!(r#"{{"number":{n},"user":{{"login":"x","type":"{kind}"}}}}"#)))
        }
    }

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// A bare origin and a clone of it with `main` pushed; returns the clone.
    fn clone_with_main(root: &std::path::Path) -> PathBuf {
        let (bare, clone) = (root.join("bare.git"), root.join("clone"));
        std::fs::create_dir(&bare).unwrap();
        git(&bare, &["init", "--bare", "-q"]);
        std::fs::create_dir(&clone).unwrap();
        git(&clone, &["init", "-q", "-b", "main"]);
        git(&clone, &["remote", "add", "origin", bare.to_str().unwrap()]);
        std::fs::write(clone.join("a.txt"), "a").unwrap();
        git(&clone, &["add", "."]);
        git(&clone, &["commit", "-q", "-m", "first"]);
        git(&clone, &["push", "-q", "origin", "main"]);
        git(&clone, &["fetch", "-q", "origin"]);
        clone
    }

    #[test]
    fn merged_batches_marks_only_bot_authors() {
        let fixture = include_str!("../tests/fixtures/merge/merged-integration.json");
        let who = authors(&[(301, "Bot"), (302, "User")]);
        let runner = Rec::new(move |args| {
            if args.first().map(String::as_str) == Some("pr") {
                return Ok(fixture.to_string());
            }
            who(args).unwrap_or_else(|| panic!("unexpected call {args:?}"))
        });
        let r = reads(runner);
        let batches = r.merged_batches().unwrap();
        // The fork's integration PR (#303) and the feature PR (#304) are not listed, and not even asked for.
        let seen: Vec<(u64, bool)> = batches.iter().map(|b| (b.number, b.bot)).collect();
        assert_eq!(seen, [(301, true), (302, false)]);
        assert_eq!(batches[0].merge_commit, "a".repeat(40));
        assert_eq!(batches[0].title, "Release 0.40.0: CLM-5, CLM-6");
        assert_eq!(batches[0].url, "https://github.com/alandovskis/cityloom/pull/301");
        assert_eq!(batches[0].lines.len(), 2);
        assert_eq!(batches[0].lines[1].issue.as_deref(), Some("CLM-6"));
        // A body that is not the factory's counts for nothing and is not parsed.
        assert!(batches[1].lines.is_empty());
        let calls = r.runner.calls.borrow();
        assert_eq!(calls.len(), 3, "one listing, one author read each: {calls:?}");
        assert!(!calls.iter().any(|c| is_pulls(c) == Some(303) || is_pulls(c) == Some(304)));
    }

    #[test]
    fn the_merged_listing_has_the_skills_argv_without_a_jq_filter() {
        let r = reads(Rec::new(|_| Ok("[]".into())));
        assert_eq!(r.merged_batches().unwrap(), []);
        assert_eq!(
            r.runner.calls.borrow()[0],
            [
                "pr",
                "list",
                "--repo",
                "o/r",
                "--base",
                "main",
                "--state",
                "merged",
                "--limit",
                "200",
                "--json",
                "number,headRefName,isCrossRepository,mergeCommit,title,body,url"
            ]
        );
    }

    #[test]
    fn the_real_merged_listing_of_this_repository_is_read() {
        let fixture = include_str!("../tests/fixtures/merge/merged-real.json");
        let r = reads(Rec::new(move |args| if args[0] == "pr" { Ok(fixture.to_string()) } else { panic!("unexpected call {args:?}") }));
        // None of the five is an integration PR, so no author is read.
        assert_eq!(r.merged_batches().unwrap(), []);
    }

    #[test]
    fn exactly_200_merged_prs_is_an_error() {
        let list: Vec<Value> = (1..=200)
            .map(
                |n| serde_json::json!({"number": n, "url": "u", "title": "t", "body": "", "headRefName": "x", "isCrossRepository": false, "mergeCommit": null}),
            )
            .collect();
        let text = Value::Array(list).to_string();
        let r = reads(Rec::new(move |_| Ok(text.clone())));
        let err = r.merged_batches().unwrap_err().to_string();
        assert!(err.contains("more than 200 merged PRs"), "{err}");
    }

    #[test]
    fn a_counted_batch_with_a_bad_body_or_no_merge_commit_is_an_error() {
        let list = |body: &str, merge: Value| {
            let list = serde_json::json!([{"number": 5, "url": "u", "title": "t", "body": body, "headRefName": "integration/x", "isCrossRepository": false, "mergeCommit": merge}]);
            list.to_string()
        };
        let bot = |args: &[String]| if args[0] == "api" { Ok(r#"{"user":{"type":"Bot"}}"#.to_string()) } else { Err(SourceError::Command("no".into())) };
        for (body, merge) in [("no lines", serde_json::json!({"oid": SHA_A})), ("- #1 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa none", Value::Null)] {
            let text = list(body, merge);
            let r = reads(Rec::new(move |args| if args[0] == "pr" { Ok(text.clone()) } else { bot(args) }));
            assert!(r.merged_batches().is_err(), "{body}");
        }
        // An author read that fails, or has no type, is an error too.
        let text = list("- #1 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa none", serde_json::json!({"oid": SHA_A}));
        for answer in [Err(SourceError::Command("down".into())), Ok(r#"{"user":null}"#.to_string())] {
            let (text, answer) = (text.clone(), answer);
            let r = reads(Rec::new(move |args| if args[0] == "pr" { Ok(text.clone()) } else { answer.clone() }));
            assert!(r.merged_batches().is_err());
        }
    }

    #[test]
    fn kept_integration_branches_lists_the_remote_and_a_failing_ls_remote_is_an_error_not_no_branches() {
        let root = tempfile::tempdir().unwrap();
        let clone = clone_with_main(root.path());
        let r = reads_in(Rec::new(|_| unreachable!()), &clone);
        assert_eq!(r.kept_integration_branches().unwrap(), Vec::<String>::new(), "a read remote with none is none");
        for b in ["integration/20261201-1000", "integration/20261202-0900", "alex/clm-1"] {
            git(&clone, &["push", "-q", "origin", &format!("HEAD:refs/heads/{b}")]);
        }
        assert_eq!(r.kept_integration_branches().unwrap(), ["integration/20261201-1000", "integration/20261202-0900"]);
        // The same call against a remote that cannot be read.
        git(&clone, &["remote", "set-url", "origin", root.path().join("gone.git").to_str().unwrap()]);
        assert!(r.kept_integration_branches().is_err());
        // And against a directory that is no repository.
        let r = reads_in(Rec::new(|_| unreachable!()), &root.path().join("nowhere"));
        assert!(r.kept_integration_branches().is_err());
    }

    #[test]
    fn ls_remote_puts_double_dash_before_the_pattern() {
        assert_eq!(ls_remote_args(), ["ls-remote", "--heads", "origin", "--", "refs/heads/integration/*"]);
    }

    #[test]
    fn closed_unmerged_for_keeps_closed_same_repo_prs_and_counts_bots() {
        let list = serde_json::json!([
            {"number": 11, "url": "u11", "state": "CLOSED", "isCrossRepository": false, "body": format!("- #1 {SHA_A} CLM-3 patch")},
            {"number": 12, "url": "u12", "state": "OPEN", "isCrossRepository": false, "body": "- #2 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa none"},
            {"number": 13, "url": "u13", "state": "CLOSED", "isCrossRepository": true, "body": "- #3 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa none"},
            {"number": 14, "url": "u14", "state": "CLOSED", "isCrossRepository": false, "body": "mine"},
            {"number": 15, "url": "u15", "state": "MERGED", "isCrossRepository": false, "body": ""},
        ])
        .to_string();
        let who = authors(&[(11, "Bot"), (14, "User")]);
        let r = reads(Rec::new(move |args| if args[0] == "pr" { Ok(list.clone()) } else { who(args).unwrap_or_else(|| panic!("unexpected call {args:?}")) }));
        let closed = r.closed_unmerged_for("integration/20261201-1000").unwrap();
        let seen: Vec<(u64, bool, usize)> = closed.iter().map(|c| (c.number, c.bot, c.lines.len())).collect();
        assert_eq!(seen, [(11, true, 1), (14, false, 0)]);
        assert_eq!(closed[0].url, "u11");
        assert_eq!(
            r.runner.calls.borrow()[0],
            [
                "pr",
                "list",
                "--repo",
                "o/r",
                "--base",
                "main",
                "--state",
                "all",
                "--head",
                "integration/20261201-1000",
                "--limit",
                "200",
                "--json",
                "number,url,state,isCrossRepository,body"
            ]
        );
    }

    #[test]
    fn closed_unmerged_for_fails_closed() {
        let r = reads(Rec::new(|_| unreachable!()));
        for branch in ["--delete", "", "a b", "x/../y", "x;y"] {
            assert!(r.closed_unmerged_for(branch).is_err(), "{branch:?}");
        }
        assert!(r.runner.calls.borrow().is_empty(), "no command for a bad branch name");
        // A counted PR whose body has no batch line is an error, so that nothing is dispatched.
        let list = r#"[{"number":11,"url":"u","state":"CLOSED","isCrossRepository":false,"body":"nothing"}]"#;
        let r = reads(Rec::new(move |args| if args[0] == "pr" { Ok(list.into()) } else { Ok(r#"{"user":{"type":"Bot"}}"#.into()) }));
        assert!(r.closed_unmerged_for("integration/x").is_err());
        // A listing that fills the limit may be cut off.
        let full =
            Value::Array((1..=200).map(|n| serde_json::json!({"number": n, "url": "u", "state": "OPEN", "isCrossRepository": false, "body": ""})).collect())
                .to_string();
        let r = reads(Rec::new(move |_| Ok(full.clone())));
        assert!(r.closed_unmerged_for("integration/x").is_err());
    }

    fn open_list(prs: &[(u64, &str, bool)]) -> String {
        Value::Array(prs.iter().map(|(n, h, cross)| serde_json::json!({"number": n, "headRefName": h, "isCrossRepository": cross})).collect()).to_string()
    }

    #[test]
    fn open_integration_distinguishes_none_one_many_and_error() {
        let kinds: &'static [(u64, &str)] = &[(21, "Bot"), (22, "Bot"), (23, "Bot")];
        let answer = |list: String| {
            let who = authors(kinds);
            reads(Rec::new(move |args| if args[0] == "pr" { Ok(list.clone()) } else { who(args).unwrap() }))
        };
        assert_eq!(answer(open_list(&[(1, "alex/clm-1-a", false)])).open_integration(), OpenIntegration::None);
        assert_eq!(answer(open_list(&[])).open_integration(), OpenIntegration::None);
        assert_eq!(answer(open_list(&[(21, "integration/20261201-1000", false), (1, "alex/clm-1-a", false)])).open_integration(), OpenIntegration::One(21));
        assert_eq!(answer(open_list(&[(21, "integration/a", false), (22, "integration/b", false)])).open_integration(), OpenIntegration::Many);
        assert!(matches!(reads(Rec::new(|_| Err(SourceError::Command("down".into())))).open_integration(), OpenIntegration::Unreadable(_)));
        assert!(matches!(answer("{}".into()).open_integration(), OpenIntegration::Unreadable(_)));
        // The listing that fills its limit may hide a second integration PR.
        let full: Vec<(u64, &str, bool)> = (100..300).map(|n| (n, "alex/clm-1-a", false)).collect();
        assert!(matches!(answer(open_list(&full)).open_integration(), OpenIntegration::Unreadable(_)));
        // An author that cannot be read is not "not a bot".
        let r = reads(Rec::new(|args| if args[0] == "pr" { Ok(open_list(&[(21, "integration/a", false)])) } else { Err(SourceError::Command("down".into())) }));
        assert!(matches!(r.open_integration(), OpenIntegration::Unreadable(_)));
    }

    #[test]
    fn a_fork_integration_pr_is_not_counted() {
        let r = reads(Rec::new(|args| {
            assert_eq!(args[0], "pr", "a fork's author is never read: {args:?}");
            Ok(open_list(&[(31, "integration/20261201-1000", true)]))
        }));
        assert_eq!(r.open_integration(), OpenIntegration::None);
        let argv = r.runner.calls.borrow()[0].clone();
        assert_eq!(
            argv,
            ["pr", "list", "--repo", "o/r", "--base", "main", "--state", "open", "--limit", "200", "--json", "number,headRefName,isCrossRepository"]
        );
    }

    #[test]
    fn an_integration_pr_a_person_opened_is_not_counted() {
        let who = authors(&[(41, "User")]);
        let r = reads(Rec::new(move |args| if args[0] == "pr" { Ok(open_list(&[(41, "integration/mine", false)])) } else { who(args).unwrap() }));
        assert_eq!(r.open_integration(), OpenIntegration::None);
    }

    #[test]
    fn pr_view_reads_state_draft_base_and_head() {
        let text = format!(r#"{{"state":"OPEN","isDraft":true,"baseRefName":"main","headRefOid":"{SHA_A}"}}"#);
        let r = reads(Rec::new(move |_| Ok(text.clone())));
        let v = r.pr_view(7).unwrap();
        assert_eq!(v, PrState { state: "OPEN".into(), is_draft: true, base: "main".into(), head: SHA_A.into() });
        assert_eq!(r.runner.calls.borrow()[0], ["pr", "view", "7", "--repo", "o/r", "--json", "state,isDraft,baseRefName,headRefOid"]);
        for bad in [
            r#"{"state":"OPEN","isDraft":true,"baseRefName":"main"}"#,
            r#"{"state":"OPEN","isDraft":true,"baseRefName":"main","headRefOid":"abc"}"#,
            "nonsense",
        ] {
            let r = reads(Rec::new(move |_| Ok(bad.to_string())));
            assert!(r.pr_view(7).is_err(), "{bad}");
        }
    }

    #[test]
    fn reviews_follows_pagination_arguments() {
        let page = include_str!("../../treadle-core/tests/fixtures/reviews-approved-twice.json");
        let two = include_str!("../../treadle-core/tests/fixtures/reviews-changes-requested-then-approved.json");
        let both = format!("{page}\n{two}");
        let r = reads(Rec::new({
            let both = both.clone();
            move |_| Ok(both.clone())
        }));
        let reviews = r.reviews(9).unwrap();
        let one = parse_reviews(page).unwrap().len() + parse_reviews(two).unwrap().len();
        assert_eq!(reviews.len(), one, "every page is read");
        assert!(reviews.iter().any(|v| v.state == ReviewState::Approved));
        let argv = r.runner.calls.borrow()[0].clone();
        assert!(argv.contains(&"--paginate".to_string()), "{argv:?}");
        assert_eq!(argv, ["api", "--paginate", "repos/o/r/pulls/9/reviews"]);
        // A page cut off in the middle, no page at all, and a page that is no list are errors.
        for bad in [both[..both.len() - 40].to_string(), String::new(), "{}".to_string()] {
            let shown = bad.chars().take(30).collect::<String>();
            let r = reads(Rec::new(move |_| Ok(bad.clone())));
            assert!(r.reviews(9).is_err(), "{shown}");
        }
        // A PR with no review is one empty page.
        assert_eq!(reads(Rec::new(|_| Ok("[]".into()))).reviews(9).unwrap(), []);
    }

    #[test]
    fn check_lines_reads_buckets_and_keeps_the_stderr() {
        let fixture = include_str!("../tests/fixtures/merge/checks-mixed.json");
        let (lines, err) = reads(Lenient(fixture.into(), "a warning".into())).check_lines(5).unwrap();
        assert_eq!(err, "a warning");
        let seen: Vec<(&str, &str, &str)> = lines.iter().map(|l| (l.bucket.as_str(), l.name.as_str(), l.link.as_str())).collect();
        assert_eq!(seen, [("pass", "CI", "https://x/1"), ("fail", "Sonar\tCloud", "https://x/2")]);
        for bad in ["not json", r#"[{"bucket":"pass","name":"CI"}]"#, "{}"] {
            assert!(reads(Lenient(bad.into(), String::new())).check_lines(5).is_err(), "{bad}");
        }
    }

    #[test]
    fn check_lines_keeps_stderr_when_no_checks_reported() {
        let said = "no checks reported on the 'x' branch";
        let (lines, err) = reads(Lenient(String::new(), said.into())).check_lines(5).unwrap();
        assert!(lines.is_empty());
        assert_eq!(err, said);
        // The plain runner, which has no standard error, still answers.
        let (lines, err) = reads(Rec::new(|_| Ok("[]".into()))).check_lines(5).unwrap();
        assert_eq!((lines.len(), err.as_str()), (0, ""));
    }

    #[test]
    fn check_lines_runs_pr_checks_with_json_and_no_exit_judgement() {
        struct Seen(RefCell<Vec<String>>);
        impl GhRunner for Seen {
            fn run(&self, _: &[String]) -> Result<String, SourceError> {
                unreachable!()
            }
            fn run_lenient(&self, args: &[String]) -> Result<(String, String), SourceError> {
                *self.0.borrow_mut() = args.to_vec();
                Ok(("[]".into(), String::new()))
            }
        }
        let r = reads(Seen(RefCell::new(Vec::new())));
        r.check_lines(5).unwrap();
        assert_eq!(*r.runner.0.borrow(), ["pr", "checks", "5", "--repo", "o/r", "--json", "name,bucket,link"]);
    }

    #[test]
    fn a_failing_gh_pr_checks_is_still_read_but_a_silent_failure_is_not() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::{ExitStatus, Output};
        let out = |code: i32, stdout: &str, stderr: &str| Output { status: ExitStatus::from_raw(code << 8), stdout: stdout.into(), stderr: stderr.into() };
        // Exit 1 with failing checks, exit 8 with pending ones: stdout is the answer.
        assert_eq!(crate::github::read_lenient(out(1, "[{}]", "")).unwrap(), ("[{}]".to_string(), String::new()));
        assert_eq!(crate::github::read_lenient(out(1, "", "no checks reported on the 'x' branch")).unwrap().1, "no checks reported on the 'x' branch");
        // Nothing at all from a failed run says nothing about the checks.
        assert!(crate::github::read_lenient(out(1, "", "")).is_err());
        assert!(crate::github::read_lenient(out(0, "[]", "")).is_ok());
    }

    #[test]
    fn changed_files_diffs_the_base_against_the_head_in_the_main_checkout() {
        let root = tempfile::tempdir().unwrap();
        let clone = clone_with_main(root.path());
        git(&clone, &["checkout", "-q", "-b", "topic"]);
        std::fs::write(clone.join("docs.md"), "d").unwrap();
        std::fs::write(clone.join("é.txt"), "e").unwrap();
        git(&clone, &["add", "."]);
        git(&clone, &["commit", "-q", "-m", "topic"]);
        let head = git(&clone, &["rev-parse", "HEAD"]);
        let r = reads_in(Rec::new(|_| unreachable!()), &clone);
        assert_eq!(r.changed_files(&head).unwrap(), ["docs.md", "é.txt"]);
        // A head git does not have, and a head that is not a sha, are errors.
        assert!(r.changed_files(SHA_B).is_err());
        for bad in ["--output=x", "main", ""] {
            assert!(r.changed_files(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn head_in_main_says_yes_no_and_nothing_when_it_cannot_tell() {
        let root = tempfile::tempdir().unwrap();
        let clone = clone_with_main(root.path());
        let merged = git(&clone, &["rev-parse", "HEAD"]);
        git(&clone, &["checkout", "-q", "-b", "topic"]);
        git(&clone, &["commit", "-q", "--allow-empty", "-m", "topic"]);
        let topic = git(&clone, &["rev-parse", "HEAD"]);
        let r = reads_in(Rec::new(|_| unreachable!()), &clone);
        assert_eq!(r.head_in_main(&merged), Some(true));
        assert_eq!(r.head_in_main(&topic), Some(false));
        assert_eq!(r.head_in_main(SHA_B), None, "an unknown commit is not 'not in main'");
        assert_eq!(r.head_in_main("--help"), None);
        assert_eq!(r.head_in_merge(&merged, &merged), Some(true));
        assert_eq!(r.head_in_merge(&topic, &merged), Some(false));
        assert_eq!(r.head_in_merge(&merged, "-x"), None);
        // A fetch that fails is "not fetched", whatever the old refs say.
        let r = MergeReads::new("o/r".into(), "main".into(), Rec::new(|_| unreachable!()), Fetch(false), clone.clone());
        assert_eq!(r.head_in_main(&merged), None);
        assert_eq!(r.head_in_merge(&merged, &merged), None);
        let r = reads_in(Rec::new(|_| unreachable!()), &root.path().join("nowhere"));
        assert_eq!(r.head_in_main(&merged), None);
    }

    #[test]
    fn postsubmit_latest_reads_status_and_conclusion() {
        let argv = |r: &MergeReads<Rec, Fetch>| r.runner.calls.borrow()[0].clone();
        let r = reads(Rec::new(|_| Ok(r#"[{"databaseId":99,"status":"completed","conclusion":"success","url":"https://x/runs/99"}]"#.into())));
        assert_eq!(
            r.postsubmit_latest().unwrap(),
            RunSummary { id: 99, status: "completed".into(), conclusion: Some("success".into()), url: "https://x/runs/99".into() }
        );
        assert_eq!(
            argv(&r),
            ["run", "list", "--repo", "o/r", "--branch", "main", "--workflow", "postsubmit.yml", "--limit", "1", "--json", "databaseId,status,conclusion,url"]
        );
        let r = reads(Rec::new(|_| Ok(r#"[{"databaseId":100,"status":"in_progress","conclusion":"","url":"u"}]"#.into())));
        assert_eq!(r.postsubmit_latest().unwrap().conclusion, None);
        // No run is not a green main.
        for bad in ["[]", "{}", r#"[{"status":"completed"}]"#] {
            assert!(reads(Rec::new(move |_| Ok(bad.into()))).postsubmit_latest().is_err(), "{bad}");
        }
    }

    #[test]
    fn no_gh_call_uses_a_forbidden_flag() {
        let sha = SHA_A.to_string();
        let answer = move |args: &[String]| -> Result<String, SourceError> {
            Ok(match args.first().map(String::as_str) {
                Some("pr") if args.get(1).map(String::as_str) == Some("view") => {
                    format!(r#"{{"state":"OPEN","isDraft":false,"baseRefName":"main","headRefOid":"{sha}"}}"#)
                }
                Some("pr") => "[]".into(),
                Some("run") => r#"[{"databaseId":1,"status":"completed","conclusion":"success","url":"u"}]"#.into(),
                _ => "[]".into(),
            })
        };
        let r = reads(Rec::new(answer));
        let _ = r.merged_batches();
        let _ = r.closed_unmerged_for("integration/x");
        let _ = r.open_integration();
        let _ = r.pr_view(1);
        let _ = r.reviews(1);
        let _ = r.check_lines(1);
        let _ = r.postsubmit_latest();
        let calls = r.runner.calls.borrow();
        assert!(calls.len() >= 7, "every method ran a gh call: {calls:?}");
        for call in calls.iter() {
            for forbidden in ["--admin", "--auto", "--squash", "--rebase"] {
                assert!(!call.iter().any(|a| a == forbidden), "{call:?}");
            }
            assert!(!(call.first().map(String::as_str) == Some("pr") && call.get(1).map(String::as_str) == Some("merge")), "{call:?}");
            assert!(!call.iter().any(|a| matches!(a.as_str(), "-X" | "--method" | "--input")), "a read only: {call:?}");
        }
    }

    #[test]
    fn a_bad_sha_or_branch_never_reaches_git_or_gh() {
        for bad in ["", "abc", "-x", &"A".repeat(40), &format!("{SHA_A}0")] {
            assert!(check_sha(bad).is_err(), "{bad:?}");
        }
        assert!(check_sha(SHA_A).is_ok());
        for bad in ["", "-x", "a b", "a..b", "/a", "a/", "a\nb", "a;b", "a$b"] {
            assert!(check_branch(bad).is_err(), "{bad:?}");
        }
        assert!(check_branch("integration/20261201-1000").is_ok());
        assert!(check_branch("alex/clm-109-quebec.x_y").is_ok());
    }
}
