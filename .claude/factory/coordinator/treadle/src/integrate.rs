//! The integration run's first half (`.claude/agents/integrate.md` steps 1 to 4): the batch built on
//! an `integration/<stamp>` branch in its own worktree. The runbook's argv, messages and words are
//! the contract; every command goes through the `Shell`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use treadle_core::claude::redact;
use treadle_core::gates::{Level, LevelOutcome};
use treadle_core::merge_plan::ApprovedPr;

use crate::batch_cmd::{BatchPy, BumpOutcome, MergeOutcome, STDERR_MARK, refusal_is_whole_checkout};
use crate::merge_github::PrState;
use crate::shell::{Cmd, CmdOut, Shell};

const GIT_TIMEOUT: Duration = Duration::from_secs(120);
const FETCH_TIMEOUT: Duration = Duration::from_secs(300);
const CARGO_TIMEOUT: Duration = Duration::from_secs(900);
const CHECK_TIMEOUT: Duration = Duration::from_secs(600);
/// The runbook's "wait a minute".
const MINUTE: Duration = Duration::from_secs(60);
/// The runbook's "at most five times".
const RETRIES: usize = 5;
const SHOWN: usize = 1500;
/// Git verbs this run never uses: the runbook's **Never** list. Merges go through `batch.py merge` alone.
const FORBIDDEN_VERBS: [&str; 5] = ["merge", "rebase", "cherry-pick", "revert", "--amend"];
const VERSION_FILES: [&str; 2] = ["Cargo.lock", "crates/cityloom_editor/Cargo.toml"];

/// The reads of `gh` the steps use. Failures are texts: the run stops on any.
pub trait IGh {
    fn pr_view(&self, pr: u64) -> Result<PrState, String>;
    fn pr_body(&self, pr: u64) -> Result<String, String>;
}

pub struct Env<'a> {
    pub shell: &'a dyn Shell,
    pub gh: &'a dyn IGh,
    pub batch: &'a BatchPy<'a>,
    /// `<M>`
    pub main_dir: PathBuf,
    /// `<W>`
    pub worktree: PathBuf,
    /// A directory for the PR bodies `batch.py level` reads.
    pub scratch: PathBuf,
    /// Seconds since the epoch; the batch's stamp is made from it.
    pub now: i64,
    pub sleep: &'a dyn Fn(Duration),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Included {
    pub pr: u64,
    pub head: String,
    pub issue: Option<String>,
    pub level: Level,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftReason {
    ConflictsWithBatch,
    HeadMoved,
    NoLongerApproved,
    Major,
    LevelNoneForProductCode,
    ClosingFailed,
    Refused,
}

impl LeftReason {
    /// The runbook's words, one for each reason.
    pub fn word(&self) -> &'static str {
        match self {
            LeftReason::ConflictsWithBatch => "conflicts with the batch",
            LeftReason::HeadMoved => "head moved",
            LeftReason::NoLongerApproved => "no longer approved",
            LeftReason::Major => "major",
            LeftReason::LevelNoneForProductCode => "level none for product code",
            LeftReason::ClosingFailed => "closing failed",
            LeftReason::Refused => "refused",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub pr: u64,
    pub reason: LeftReason,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    pub stamp: String,
    pub start: String,
    pub included: Vec<Included>,
    pub left_out: Vec<LeftOut>,
    /// `None` is the runbook's `no version`.
    pub version: Option<String>,
}

/// A STOP: the report's `Stopped at:`, `Why:` and `State left:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    pub step: String,
    pub why: String,
    pub state_left: String,
}

/// Whether the working tree holds only a version change (step 4.3): `--numstat` lines that each
/// say one line added and one removed in one of the two version files (each file once), and a
/// zero-context diff whose changed lines are all `version = "` lines.
pub fn version_diff_ok(numstat: &str, diff: &str) -> bool {
    let mut seen: Vec<&str> = Vec::new();
    for line in numstat.lines() {
        let Some(file) = line.strip_prefix("1\t1\t") else { return false };
        if !VERSION_FILES.contains(&file) || seen.contains(&file) {
            return false;
        }
        seen.push(file);
    }
    diff.lines()
        .filter(|l| (l.starts_with('-') || l.starts_with('+')) && !l.starts_with("--- ") && !l.starts_with("+++ "))
        .all(|l| l.starts_with("-version = \"") || l.starts_with("+version = \""))
}

/// `yyyymmdd-hhmm`, UTC.
fn stamp_of(secs: i64) -> String {
    let t = crate::status::utc_time(secs);
    format!("{}{}{}-{}{}", &t[0..4], &t[5..7], &t[8..10], &t[11..13], &t[14..16])
}

fn shown(text: &str) -> String {
    redact(text.trim(), &[]).chars().take(SHOWN).collect()
}

impl Env<'_> {
    fn git(&self, dir: &Path, args: &[&str], timeout: Duration) -> CmdOut {
        if let Some(bad) = args.iter().find(|a| FORBIDDEN_VERBS.contains(a)) {
            return CmdOut { stdout: String::new(), stderr: format!("treadle never runs git {bad}"), status: None };
        }
        let dir = dir.to_string_lossy();
        let mut argv = vec!["-C", dir.as_ref()];
        argv.extend_from_slice(args);
        self.shell.run(&Cmd::new("git", &argv, timeout))
    }

    /// Standard output of a git command that must exit 0.
    fn git_ok(&self, dir: &Path, args: &[&str]) -> Result<String, String> {
        let out = self.git(dir, args, GIT_TIMEOUT);
        match out.status {
            Some(0) => Ok(out.stdout),
            status => Err(format!("git {} failed (status {status:?}): {}", args.join(" "), shown(&out.stderr))),
        }
    }

    /// Step 1.3 and 2.2: fetch `origin` in the main checkout, retrying a lock error after a minute, at most five times.
    fn fetch_origin(&self) -> Result<(), String> {
        for attempt in 0..=RETRIES {
            let out = self.git(&self.main_dir, &["fetch", "-q", "origin"], FETCH_TIMEOUT);
            if out.status == Some(0) {
                return Ok(());
            }
            let lock = out.stderr.contains("cannot lock ref") || out.stderr.contains("index.lock");
            if !lock || attempt == RETRIES {
                return Err(format!("git fetch -q origin failed (status {:?}): {}", out.status, shown(&out.stderr)));
            }
            (self.sleep)(MINUTE);
        }
        unreachable!("the loop returns")
    }
}

struct Run<'e, 'a> {
    env: &'e Env<'a>,
    stamp: String,
}

impl Run<'_, '_> {
    fn w(&self) -> &Path {
        &self.env.worktree
    }

    fn stop(&self, step: &str, why: impl Into<String>) -> Stop {
        Stop {
            step: step.to_string(),
            why: why.into(),
            state_left: format!("the worktree {} and the branch integration/{} are as they are; nothing was pushed", self.w().display(), self.stamp),
        }
    }

    /// `git -C <W> rev-parse --abbrev-ref HEAD` must print this run's branch.
    fn own_branch(&self, step: &str) -> Result<(), Stop> {
        let branch = self.env.git_ok(self.w(), &["rev-parse", "--abbrev-ref", "HEAD"]).map_err(|e| self.stop(step, e))?;
        let want = format!("integration/{}", self.stamp);
        if branch.trim() == want {
            Ok(())
        } else {
            Err(self.stop(step, format!("the worktree is on `{}`, not `{want}`: another run has taken it", branch.trim())))
        }
    }

    /// A refusal of `batch.py` (`REFUSED <why>`): about the whole checkout (a STOP) or about this one PR (`Ok`).
    fn refusal(&self, step: &str, why: &str, detail: &str) -> Result<(), Stop> {
        if refusal_is_whole_checkout(why) {
            return Err(self.stop(step, format!("batch.py refused the whole checkout: {detail}")));
        }
        let status = self.env.git_ok(self.w(), &["status", "--porcelain", "--untracked-files=normal"]).map_err(|e| self.stop(step, e))?;
        if !status.trim().is_empty() {
            return Err(self.stop(step, format!("after a refusal, git status of the worktree prints: {}", shown(&status))));
        }
        self.own_branch(step)
    }

    /// Whether an unreadable level answer is `exit 2: REFUSED <why>`: the `why`.
    fn refused_why(message: &str) -> Option<&str> {
        message.split(STDERR_MARK).next().and_then(|m| m.strip_prefix("exit 2: REFUSED "))
    }

    fn none_left(&self, left_out: &[LeftOut]) -> Stop {
        let mut state = Vec::new();
        for args in [vec!["worktree", "remove", "--force", &*self.w().to_string_lossy()], vec!["branch", "-D", &format!("integration/{}", self.stamp)]] {
            if let Err(e) = self.env.git_ok(&self.env.main_dir, &args) {
                state.push(e);
            }
        }
        let left: Vec<String> = left_out.iter().map(|l| format!("#{} {}", l.pr, l.reason.word())).collect();
        Stop {
            step: "step 3, no PR left".to_string(),
            why: format!("every PR of the batch was left out ({})", left.join(", ")),
            state_left: if state.is_empty() {
                "the integration worktree and its branch were removed; there is no integration PR and nothing was pushed".to_string()
            } else {
                format!("removal of the worktree and branch failed: {}", state.join("; "))
            },
        }
    }
}

/// Steps 1 to 4 of the runbook: the batch merged onto `integration/<stamp>` in the worktree, with
/// its one version commit. Any STOP of the runbook is an `Err`.
pub fn build_batch(env: &Env, approved: &[ApprovedPr]) -> Result<Batch, Stop> {
    // Step 1 changes nothing; step 2 may have removed a stale worktree and made no branch.
    let early = |step: &str, why: String| Stop {
        step: step.to_string(),
        why,
        state_left: if step == "step 1" {
            "nothing was changed".to_string()
        } else {
            format!(
                "the worktree {} is as it is (a stale one may have been removed); no integration branch was made and nothing was pushed",
                env.worktree.display()
            )
        },
    };
    let m = &env.main_dir;

    // 1. Before anything.
    let branch = env.git_ok(m, &["rev-parse", "--abbrev-ref", "HEAD"]).map_err(|e| early("step 1", e))?;
    if branch.trim() != "main" {
        return Err(early("step 1", format!("the main checkout is on `{}`, not `main`", branch.trim())));
    }
    let script = m.join(".claude/factory/batch.py");
    let found = env.shell.run(&Cmd::new("test", &["-f", &script.to_string_lossy()], GIT_TIMEOUT));
    if found.status != Some(0) {
        return Err(early("step 1", format!("{} is not found", script.display())));
    }
    env.fetch_origin().map_err(|e| early("step 1", e))?;
    if approved.is_empty() {
        return Err(early("step 1", "no PR is on the approved list".to_string()));
    }
    let mut prs = approved.to_vec();
    prs.sort_by_key(|p| p.number);
    if let Some(bad) = prs.iter().find(|p| p.head.len() != 40 || !p.head.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))) {
        return Err(early("step 1", format!("PR #{} has no full head (40 lowercase hex characters): {:?}", bad.number, bad.head)));
    }
    if prs.windows(2).any(|w| w[0].number == w[1].number) {
        return Err(early("step 1", "a PR is on the approved list twice".to_string()));
    }

    // 2. The integration branch.
    let w = &env.worktree;
    let listed = env.git_ok(m, &["worktree", "list", "--porcelain"]).map_err(|e| early("step 2.1", e))?;
    if listed.lines().any(|l| l == format!("worktree {}", w.display())) {
        let at = env.git_ok(w, &["rev-parse", "--abbrev-ref", "HEAD"]).map_err(|e| early("step 2.1", e))?;
        let at = at.trim();
        if at != "HEAD" && !at.starts_with("integration/") {
            return Err(early("step 2.1", format!("the worktree {} holds `{at}`, which is not an integration branch", w.display())));
        }
        env.git_ok(m, &["worktree", "remove", "--force", &w.to_string_lossy()]).map_err(|e| early("step 2.1", e))?;
    }
    let mut stamp = String::new();
    let mut added = false;
    for attempt in 0..=RETRIES {
        if attempt > 0 {
            (env.sleep)(MINUTE);
        }
        env.fetch_origin().map_err(|e| early("step 2.2", e))?;
        stamp = stamp_of(env.now + (attempt as i64) * MINUTE.as_secs() as i64);
        let out = env.git(m, &["worktree", "add", &w.to_string_lossy(), "-b", &format!("integration/{stamp}"), "origin/main"], GIT_TIMEOUT);
        match out.status {
            Some(0) => {
                added = true;
                break;
            }
            _ if out.stderr.contains("a branch named") && out.stderr.contains("already exists") && attempt < RETRIES => {}
            status => return Err(early("step 2.3", format!("git worktree add failed (status {status:?}): {}", shown(&out.stderr)))),
        }
    }
    if !added {
        return Err(early("step 2.3", "the branch already exists after five waits".to_string()));
    }
    // From here the worktree and the branch exist: every stop names them.
    let run = Run { env, stamp: stamp.clone() };
    let start = env.git_ok(w, &["rev-parse", "HEAD"]).map_err(|e| run.stop("step 2.4", e))?.trim().to_string();

    // 3. Merge each PR.
    let mut included: Vec<Included> = Vec::new();
    let mut left_out: Vec<LeftOut> = Vec::new();
    // Every sha a left-out PR may have brought into the branch: its approved head, and what Look printed.
    let mut left_shas: Vec<(u64, Vec<String>)> = Vec::new();
    for pr in &prs {
        let n = pr.number;
        let leave = |left_out: &mut Vec<LeftOut>, left_shas: &mut Vec<(u64, Vec<String>)>, reason, output: String, shas: Vec<String>| {
            left_out.push(LeftOut { pr: n, reason, output });
            left_shas.push((n, shas));
        };
        // 3.1 Look.
        let view = env.gh.pr_view(n).map_err(|e| run.stop("step 3.1", format!("gh pr view #{n}: {}", shown(&e))))?;
        let looked = format!("{} {} {} {}", view.state, view.is_draft, view.base, view.head);
        if view.state != "OPEN" || view.is_draft || view.base != "main" {
            leave(&mut left_out, &mut left_shas, LeftReason::NoLongerApproved, looked, vec![pr.head.clone()]);
            continue;
        }
        if view.head != pr.head {
            leave(&mut left_out, &mut left_shas, LeftReason::HeadMoved, looked, vec![pr.head.clone(), view.head.clone()]);
            continue;
        }
        // 3.2 Fetch.
        let pulled = env.git(w, &["fetch", "-q", "origin", &format!("refs/pull/{n}/head")], FETCH_TIMEOUT);
        if pulled.status != Some(0) {
            return Err(run.stop("step 3.2", format!("git fetch of PR #{n} failed (status {:?}): {}", pulled.status, shown(&pulled.stderr))));
        }
        // 3.3 Level.
        let body = env.gh.pr_body(n).map_err(|e| run.stop("step 3.3", format!("body not read: gh pr view #{n}: {}", shown(&e))))?;
        let body_file = env.scratch.join(format!("treadle-body-{n}.md"));
        std::fs::write(&body_file, body).map_err(|e| run.stop("step 3.3", format!("body not read: {} cannot be written: {e}", body_file.display())))?;
        let level = env.batch.level(w, &start, &pr.head, &body_file);
        let _ = std::fs::remove_file(&body_file);
        let level = match level {
            LevelOutcome::Level(level) => level,
            LevelOutcome::Major => {
                leave(&mut left_out, &mut left_shas, LeftReason::Major, "major".to_string(), vec![pr.head.clone()]);
                continue;
            }
            LevelOutcome::NoneForProductCode => {
                leave(
                    &mut left_out,
                    &mut left_shas,
                    LeftReason::LevelNoneForProductCode,
                    "the release level is none for product code".to_string(),
                    vec![pr.head.clone()],
                );
                continue;
            }
            LevelOutcome::Refused(text) => {
                leave(&mut left_out, &mut left_shas, LeftReason::Refused, text, vec![pr.head.clone()]);
                continue;
            }
            LevelOutcome::Unreadable(message) => match Run::refused_why(&message) {
                Some(why) => {
                    run.refusal("step 3.3", why, &message)?;
                    leave(&mut left_out, &mut left_shas, LeftReason::Refused, format!("REFUSED {why}"), vec![pr.head.clone()]);
                    continue;
                }
                None => return Err(run.stop("step 3.3", format!("batch.py level was not readable: {message}"))),
            },
        };
        // 3.4 Merge.
        run.own_branch("step 3.4")?;
        let message = match &pr.issue {
            Some(issue) => format!("Merge #{n} ({issue})"),
            None => format!("Merge #{n}"),
        };
        match env.batch.merge(w, &pr.head, &message) {
            MergeOutcome::Merged(_) => included.push(Included { pr: n, head: pr.head.clone(), issue: pr.issue.clone(), level }),
            MergeOutcome::Conflicts(paths) => {
                leave(&mut left_out, &mut left_shas, LeftReason::ConflictsWithBatch, paths.join("\n"), vec![pr.head.clone()]);
            }
            MergeOutcome::Refused(why) => {
                run.refusal("step 3.4", &why, &format!("REFUSED {why}"))?;
                leave(&mut left_out, &mut left_shas, LeftReason::Refused, format!("REFUSED {why}"), vec![pr.head.clone()]);
            }
            MergeOutcome::Unreadable(message) => return Err(run.stop("step 3.4", format!("batch.py merge was not readable: {message}"))),
        }
    }
    if included.is_empty() {
        return Err(run.none_left(&left_out));
    }
    // No left-out PR may be in the branch.
    for (n, shas) in &left_shas {
        for sha in shas {
            // 1 (not an ancestor) and 128 (the sha is unknown) mean "not in the branch"; anything else is unread.
            match env.git(w, &["merge-base", "--is-ancestor", sha, "HEAD"], GIT_TIMEOUT).status {
                Some(0) => {}
                Some(1) | Some(128) => continue,
                other => return Err(run.stop("step 3", format!("whether left-out PR #{n} ({sha}) is in the branch could not be read (status {other:?})"))),
            }
            let in_main = env.git(w, &["merge-base", "--is-ancestor", sha, &start], GIT_TIMEOUT).status;
            if in_main != Some(0) {
                return Err(run.stop("step 3", format!("the commits of left-out PR #{n} ({sha}) are in the batch through another PR")));
            }
        }
    }

    // 4. One version commit.
    run.own_branch("step 4.1")?;
    let levels: Vec<Level> = included.iter().map(|i| i.level).collect();
    let printed = match env.batch.bump(w, &start, &levels) {
        BumpOutcome::Version(v) => v,
        BumpOutcome::Unreadable(message) => return Err(run.stop("step 4.1", format!("batch.py bump was not readable: {message}"))),
    };
    let version = levels.iter().any(|l| *l != Level::None).then_some(printed);
    let mut update = Cmd::new("cargo", &["update", "-q", "-p", "cityloom_editor"], CARGO_TIMEOUT);
    update.cwd = Some(w.clone());
    let done = env.shell.run(&update);
    if done.status != Some(0) {
        return Err(run.stop("step 4.2", format!("cargo update failed (status {:?}): {}", done.status, shown(&done.stderr))));
    }
    let numstat = env.git_ok(w, &["diff", "--numstat"]).map_err(|e| run.stop("step 4.3", e))?;
    let diff = env.git_ok(w, &["diff", "-U0"]).map_err(|e| run.stop("step 4.3", e))?;
    if !version_diff_ok(&numstat, &diff) {
        return Err(run.stop("step 4.3", format!("the working tree holds more than a version change: {}", shown(&numstat))));
    }
    if !numstat.trim().is_empty() {
        let Some(version) = &version else {
            return Err(run.stop("step 4.4", format!("the version files changed ({}) but every level is none: no version", shown(&numstat))));
        };
        let message = format!("Raise the version to {version}");
        env.git_ok(w, &["commit", "-q", "-m", &message, "--", VERSION_FILES[0], VERSION_FILES[1]]).map_err(|e| run.stop("step 4.4", e))?;
    }
    let status = env.git_ok(w, &["status", "--porcelain", "--untracked-files=normal"]).map_err(|e| run.stop("step 4.5", e))?;
    if !status.trim().is_empty() {
        return Err(run.stop("step 4.5", format!("git status of the worktree prints: {}", shown(&status))));
    }
    let script = w.join("scripts/check-version.sh");
    let script = script.to_string_lossy();
    let mut args = Vec::new();
    if version.is_none() {
        args.push("--unchanged");
    }
    args.push(start.as_str());
    let mut check = Cmd::new(&script, &args, CHECK_TIMEOUT);
    check.cwd = Some(w.clone());
    let checked = env.shell.run(&check);
    if checked.status != Some(0) {
        return Err(run.stop(
            "step 4.5",
            format!("scripts/check-version.sh failed (status {:?}): {} {}", checked.status, shown(&checked.stdout), shown(&checked.stderr)),
        ));
    }
    Ok(Batch { stamp, start, included, left_out, version })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::{Cmd, CmdOut, Recorder};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::path::Path;

    const START: &str = "5555555555555555555555555555555555555555";
    const MERGED: &str = "6666666666666666666666666666666666666666";
    /// 2026-12-05 10:00:00 UTC
    const NOW: i64 = 1_796_464_800;
    const STAMP: &str = "20261205-1000";
    const W: &str = "/w/integration";

    fn head(c: char) -> String {
        c.to_string().repeat(40)
    }

    fn approved(n: u64, c: char, issue: Option<&str>) -> ApprovedPr {
        ApprovedPr { number: n, head: head(c), issue: issue.map(str::to_string), login: "alex".into() }
    }

    /// A shell that answers by the command's text and records every command. `over` is asked first.
    type Over = Box<dyn Fn(&str) -> Option<CmdOut>>;

    struct Sim {
        calls: RefCell<Vec<Cmd>>,
        over: Over,
    }

    fn line_of(cmd: &Cmd) -> String {
        format!("{} {}", cmd.program, cmd.args.join(" "))
    }

    fn status(code: i32, stdout: &str, stderr: &str) -> CmdOut {
        CmdOut { stdout: stdout.into(), stderr: stderr.into(), status: Some(code) }
    }

    impl Shell for Sim {
        fn run(&self, cmd: &Cmd) -> CmdOut {
            self.calls.borrow_mut().push(cmd.clone());
            let line = line_of(cmd);
            if let Some(out) = (self.over)(&line) {
                return out;
            }
            let ok = Recorder::ok;
            let in_w = format!("git -C {W} ");
            match line.as_str() {
                "test -f /m/.claude/factory/batch.py" => ok(""),
                "git -C /m rev-parse --abbrev-ref HEAD" => ok("main\n"),
                "git -C /m fetch -q origin" => ok(""),
                "git -C /m worktree list --porcelain" => ok("worktree /m\nHEAD aaaa\nbranch refs/heads/main\n\n"),
                l if l.starts_with(&format!("git -C /m worktree add {W} -b integration/")) => ok(""),
                l if l == format!("git -C {W} rev-parse HEAD") => ok(&format!("{START}\n")),
                l if l == format!("git -C {W} rev-parse --abbrev-ref HEAD") => ok(&format!("integration/{STAMP}\n")),
                l if l.contains("fetch -q origin refs/pull/") => ok(""),
                l if l.contains("batch.py level") => ok("patch\n"),
                l if l.contains("batch.py merge") => ok(&format!("merged {MERGED}\n")),
                l if l.contains("batch.py bump") => ok("0.38.0\n"),
                l if l.starts_with(&in_w) && l.contains("merge-base --is-ancestor") => status(1, "", ""),
                "cargo update -q -p cityloom_editor" => ok(""),
                l if l == format!("git -C {W} diff --numstat") => ok("1\t1\tCargo.lock\n1\t1\tcrates/cityloom_editor/Cargo.toml\n"),
                l if l == format!("git -C {W} diff -U0") => ok("--- a/Cargo.lock\n+++ b/Cargo.lock\n-version = \"0.37.0\"\n+version = \"0.38.0\"\n"),
                l if l.starts_with(&format!("git -C {W} commit -q -m ")) => ok(""),
                l if l == format!("git -C {W} status --porcelain --untracked-files=normal") => ok(""),
                l if l.starts_with(&format!("{W}/scripts/check-version.sh")) => ok(""),
                l if l.starts_with("git -C /m worktree remove --force ") || l.starts_with("git -C /m branch -D ") => ok(""),
                other => panic!("unscripted: {other}"),
            }
        }
    }

    struct FakeGh {
        views: HashMap<u64, Result<PrState, String>>,
        bodies: HashMap<u64, Result<String, String>>,
    }

    impl IGh for FakeGh {
        fn pr_view(&self, pr: u64) -> Result<PrState, String> {
            self.views.get(&pr).cloned().unwrap_or_else(|| Err(format!("no view of #{pr}")))
        }
        fn pr_body(&self, pr: u64) -> Result<String, String> {
            self.bodies.get(&pr).cloned().unwrap_or_else(|| Ok(format!("body of #{pr}\nRelease: patch\n")))
        }
    }

    fn open(head: &str) -> PrState {
        PrState { state: "OPEN".into(), is_draft: false, base: "main".into(), head: head.into(), merge_state: "CLEAN".into() }
    }

    fn gh_for(prs: &[ApprovedPr]) -> FakeGh {
        FakeGh { views: prs.iter().map(|p| (p.number, Ok(open(&p.head)))).collect(), bodies: HashMap::new() }
    }

    fn sim(over: impl Fn(&str) -> Option<CmdOut> + 'static) -> Sim {
        Sim { calls: RefCell::new(Vec::new()), over: Box::new(over) }
    }

    struct Run {
        result: Result<Batch, Stop>,
        calls: Vec<String>,
        cmds: Vec<Cmd>,
        slept: Vec<Duration>,
    }

    fn run_with(prs: &[ApprovedPr], gh: FakeGh, shell: Sim) -> Run {
        let dir = tempfile::tempdir().unwrap();
        let batch = BatchPy { shell: &shell, factory_dir: PathBuf::from("/m/.claude/factory") };
        let slept = RefCell::new(Vec::new());
        let sleep = |d: Duration| slept.borrow_mut().push(d);
        let env = Env {
            shell: &shell,
            gh: &gh,
            batch: &batch,
            main_dir: PathBuf::from("/m"),
            worktree: PathBuf::from(W),
            scratch: dir.path().to_path_buf(),
            now: NOW,
            sleep: &sleep,
        };
        let result = build_batch(&env, prs);
        let cmds = shell.calls.borrow().clone();
        Run { result, calls: cmds.iter().map(line_of).collect(), cmds, slept: slept.into_inner() }
    }

    fn run(prs: &[ApprovedPr], over: impl Fn(&str) -> Option<CmdOut> + 'static) -> Run {
        run_with(prs, gh_for(prs), sim(over))
    }

    fn stop_of(run: &Run) -> &Stop {
        run.result.as_ref().expect_err("the run must stop")
    }

    #[test]
    fn a_pr_whose_head_moved_is_left_out_head_moved() {
        let prs = [approved(7, 'a', None), approved(8, 'b', None)];
        let mut gh = gh_for(&prs);
        gh.views.insert(7, Ok(open(&head('c'))));
        let r = run_with(&prs, gh, sim(|_| None));
        let batch = r.result.unwrap();
        assert_eq!(batch.left_out.len(), 1);
        assert_eq!((batch.left_out[0].pr, batch.left_out[0].reason), (7, LeftReason::HeadMoved));
        assert_eq!(batch.left_out[0].reason.word(), "head moved");
        assert_eq!(batch.included.iter().map(|i| i.pr).collect::<Vec<_>>(), [8]);
        assert!(!r.calls.iter().any(|c| c.contains("refs/pull/7/head")), "a PR left out at Look is not fetched");
    }

    #[test]
    fn a_draft_or_retargeted_pr_is_no_longer_approved() {
        let prs = [approved(5, 'a', None), approved(6, 'b', None), approved(7, 'c', None), approved(8, 'd', None)];
        let mut gh = gh_for(&prs);
        gh.views.insert(5, Ok(PrState { is_draft: true, ..open(&head('a')) }));
        gh.views.insert(6, Ok(PrState { base: "develop".into(), ..open(&head('b')) }));
        gh.views.insert(7, Ok(PrState { state: "CLOSED".into(), ..open(&head('c')) }));
        let batch = run_with(&prs, gh, sim(|_| None)).result.unwrap();
        let left: Vec<_> = batch.left_out.iter().map(|l| (l.pr, l.reason.word())).collect();
        assert_eq!(left, [(5, "no longer approved"), (6, "no longer approved"), (7, "no longer approved")]);
        assert_eq!(batch.included.len(), 1);
        // A PR that cannot be read at all is a stop, not a left-out PR.
        let mut gh = gh_for(&prs);
        gh.views.insert(5, Err("gh failed".into()));
        let r = run_with(&prs, gh, sim(|_| None));
        assert!(stop_of(&r).why.contains("gh failed"));
    }

    #[test]
    fn prs_merge_in_number_order_with_the_runbook_message() {
        let prs = [approved(9, 'c', Some("CLM-12")), approved(4, 'a', None), approved(7, 'b', Some("CLM-3"))];
        let r = run(&prs, |_| None);
        let batch = r.result.unwrap();
        assert_eq!(batch.included.iter().map(|i| i.pr).collect::<Vec<_>>(), [4, 7, 9]);
        let merges: Vec<&Cmd> = r.cmds.iter().filter(|c| c.args.get(1).map(String::as_str) == Some("merge")).collect();
        let messages: Vec<(&str, &str)> = merges
            .iter()
            .map(|c| {
                let at = c.args.iter().position(|a| a == "--message").unwrap();
                let h = c.args.iter().position(|a| a == "--head").unwrap();
                (c.args[h + 1].as_str(), c.args[at + 1].as_str())
            })
            .collect();
        let (a, b, c) = (head('a'), head('b'), head('c'));
        assert_eq!(messages, [(a.as_str(), "Merge #4"), (b.as_str(), "Merge #7 (CLM-3)"), (c.as_str(), "Merge #9 (CLM-12)")]);
        for m in merges {
            let repo = m.args.iter().position(|a| a == "--repo").unwrap();
            assert_eq!(m.args[repo + 1], W);
            assert_eq!(m.args[0], "/m/.claude/factory/batch.py");
        }
        assert_eq!(batch.stamp, STAMP);
        assert_eq!(batch.start, START);
        assert_eq!(batch.version.as_deref(), Some("0.38.0"));
    }

    #[test]
    fn a_conflict_leaves_the_pr_out_and_merges_the_rest() {
        let prs = [approved(5, 'a', None), approved(6, 'b', None), approved(7, 'c', None)];
        let bad = head('b');
        let r = run(&prs, move |l| (l.contains("batch.py merge") && l.contains(&bad)).then(|| status(1, "a.rs\nweb/b.js\n", "")));
        let batch = r.result.unwrap();
        assert_eq!(batch.included.iter().map(|i| i.pr).collect::<Vec<_>>(), [5, 7]);
        assert_eq!(batch.left_out.len(), 1);
        assert_eq!((batch.left_out[0].pr, batch.left_out[0].reason.word()), (6, "conflicts with the batch"));
        assert!(batch.left_out[0].output.contains("a.rs") && batch.left_out[0].output.contains("web/b.js"));
    }

    #[test]
    fn a_whole_checkout_refusal_is_a_stop() {
        let prs = [approved(5, 'a', None), approved(6, 'b', None)];
        // At merge.
        let r = run(&prs, |l| l.contains("batch.py merge").then(|| status(2, "REFUSED uncommitted changes in /w/integration\n", "boom")));
        let stop = stop_of(&r);
        assert!(stop.why.contains("uncommitted changes"), "{stop:?}");
        assert!(r.calls.iter().filter(|c| c.contains("batch.py merge")).count() == 1, "nothing more is merged");
        // At level, with the stderr of the command in the text, redacted.
        let r =
            run(&prs, |l| l.contains("batch.py level").then(|| status(2, "REFUSED Permission denied: x\n", "denied ghs_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789")));
        let why = &stop_of(&r).why;
        assert!(why.contains("Permission denied") && why.contains(STDERR_MARK), "{why}");
        assert!(!why.contains("ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"), "{why}");
        // A dirty worktree after a single-PR refusal is a stop as well.
        let r = run(&prs, |l| {
            if l.contains("batch.py level") {
                Some(status(2, "REFUSED unknown revision abc\n", ""))
            } else if l.ends_with("status --porcelain --untracked-files=normal") {
                Some(Recorder::ok(" M x\n"))
            } else {
                None
            }
        });
        assert!(stop_of(&r).why.contains("status"), "{:?}", stop_of(&r));
    }

    #[test]
    fn a_single_pr_refusal_leaves_that_pr_out() {
        let prs = [approved(5, 'a', None), approved(6, 'b', None), approved(7, 'c', None)];
        let (lv, mg) = (head('a'), head('c'));
        let r = run(&prs, move |l| {
            if l.contains("batch.py level") && l.contains(&lv) {
                Some(status(2, "REFUSED unknown revision abc\n", ""))
            } else if l.contains("batch.py merge") && l.contains(&mg) {
                Some(status(2, "REFUSED git cannot list what changed\n", ""))
            } else {
                None
            }
        });
        let batch = r.result.unwrap();
        assert_eq!(batch.included.iter().map(|i| i.pr).collect::<Vec<_>>(), [6]);
        let left: Vec<_> = batch.left_out.iter().map(|l| (l.pr, l.reason.word())).collect();
        assert_eq!(left, [(5, "refused"), (7, "refused")]);
        assert!(batch.left_out[0].output.contains("REFUSED unknown revision abc"));
        // The checkout is checked after each refusal.
        assert!(r.calls.iter().filter(|c| c.ends_with("status --porcelain --untracked-files=normal")).count() >= 2);
    }

    #[test]
    fn no_pr_left_removes_the_worktree_and_stops() {
        let prs = [approved(5, 'a', None), approved(6, 'b', None)];
        let r = run(&prs, |l| l.contains("batch.py level").then(|| Recorder::ok("major\n")));
        let stop = stop_of(&r);
        assert_eq!(stop.step, "step 3, no PR left");
        let tail: Vec<&str> = r.calls.iter().rev().take(2).map(String::as_str).collect();
        assert_eq!(tail, [format!("git -C /m branch -D integration/{STAMP}"), format!("git -C /m worktree remove --force {W}")]);
        assert!(!r.calls.iter().any(|c| c.contains("push")));
    }

    #[test]
    fn a_left_out_pr_found_in_the_branch_is_a_stop() {
        let prs = [approved(5, 'a', None), approved(6, 'b', None)];
        let mut gh = gh_for(&prs);
        let looked = head('c');
        gh.views.insert(6, Ok(open(&looked)));
        let l2 = looked.clone();
        let r = run_with(
            &prs,
            gh,
            sim(move |l| {
                // The sha Look printed is in the branch and not in main: another PR carried it.
                (l.contains("merge-base --is-ancestor") && l.contains(&l2)).then(|| if l.ends_with(" HEAD") { status(0, "", "") } else { status(1, "", "") })
            }),
        );
        let stop = stop_of(&r);
        assert!(stop.why.contains("#6") && stop.why.contains("another PR"), "{stop:?}");
        // The approved head is checked as well, and a sha git does not know is not in the branch.
        let r = run(&prs, |l| (l.contains("merge-base --is-ancestor")).then(|| status(128, "", "fatal: Not a valid commit name")));
        assert!(r.result.is_ok());
    }

    #[test]
    fn the_branch_must_be_the_runs_own_before_each_merge() {
        let prs = [approved(5, 'a', None), approved(6, 'b', None)];
        let n = RefCell::new(0);
        let r = run(&prs, move |l| {
            if l == format!("git -C {W} rev-parse --abbrev-ref HEAD") {
                *n.borrow_mut() += 1;
                // The first PR merges on our branch; then another run takes the worktree.
                if *n.borrow() >= 2 {
                    return Some(Recorder::ok("integration/20261205-0959\n"));
                }
            }
            None
        });
        let stop = stop_of(&r);
        assert!(stop.why.contains("integration/20261205-0959"), "{stop:?}");
        assert_eq!(r.calls.iter().filter(|c| c.contains("batch.py merge")).count(), 1);
        assert!(!r.calls.iter().any(|c| c.contains("batch.py bump")));
    }

    #[test]
    fn version_diff_ok_accepts_only_two_one_line_changes() {
        let lock = "1\t1\tCargo.lock";
        let toml = "1\t1\tcrates/cityloom_editor/Cargo.toml";
        let diff = "--- a/Cargo.lock\n+++ b/Cargo.lock\n@@ -1 +1 @@\n-version = \"0.37.0\"\n+version = \"0.38.0\"\n";
        assert!(version_diff_ok("", ""));
        assert!(version_diff_ok(&format!("{lock}\n{toml}\n"), diff));
        assert!(version_diff_ok(&format!("{toml}\n"), diff));
        for numstat in [
            "2\t2\tCargo.lock\n",
            "1\t1\tCargo.toml\n",
            "1\t1\tsrc/lib.rs\n",
            "1\t0\tCargo.lock\n",
            "-\t-\tCargo.lock\n",
            &format!("{lock}\n{lock}\n"),
            &format!("{lock}\n{toml}\n1\t1\tCargo.toml\n"),
            &format!("{lock}\n\n"),
        ] {
            assert!(!version_diff_ok(numstat, diff), "{numstat:?}");
        }
        for bad in ["-name = \"x\"\n+name = \"y\"\n", "-version = \"1\"\n+edition = \"2\"\n", "+version = \"1\"\n+ version = \"2\"\n", "-dep = 1\n"] {
            assert!(!version_diff_ok(lock, bad), "{bad:?}");
        }
    }

    #[test]
    fn every_level_none_makes_no_version_commit() {
        let prs = [approved(5, 'a', None), approved(6, 'b', None)];
        let r = run(&prs, |l| match l {
            l if l.contains("batch.py level") => Some(Recorder::ok("none\n")),
            l if l.ends_with("diff --numstat") => Some(Recorder::ok("")),
            l if l.ends_with("diff -U0") => Some(Recorder::ok("")),
            _ => None,
        });
        let batch = r.result.unwrap();
        assert_eq!(batch.version, None);
        assert!(!r.calls.iter().any(|c| c.contains(" commit ")), "{:?}", r.calls);
        let check = r.calls.iter().find(|c| c.contains("check-version.sh")).unwrap();
        assert_eq!(check, &format!("{W}/scripts/check-version.sh --unchanged {START}"));
        let bump = r.calls.iter().find(|c| c.contains("batch.py bump")).unwrap();
        assert!(bump.ends_with("--level none --level none"), "{bump}");
        // A numeric version asks for the plain check.
        let r = run(&prs, |_| None);
        assert!(r.calls.iter().any(|c| c == &format!("{W}/scripts/check-version.sh {START}")));
    }

    #[test]
    fn a_version_commit_with_no_version_is_a_stop() {
        let prs = [approved(5, 'a', None)];
        let r = run(&prs, |l| l.contains("batch.py level").then(|| Recorder::ok("none\n")));
        assert!(stop_of(&r).why.contains("no version"), "{:?}", stop_of(&r));
        assert!(!r.calls.iter().any(|c| c.contains(" commit ")));
        // Lines beyond the two version files are a stop as well.
        let r = run(&prs, |l| l.ends_with("diff --numstat").then(|| Recorder::ok("3\t1\tsrc/lib.rs\n")));
        assert!(stop_of(&r).why.contains("version"), "{:?}", stop_of(&r));
        assert!(!r.calls.iter().any(|c| c.contains(" commit ")));
        // And a status that is not clean after the commit.
        let n = RefCell::new(0);
        let r = run(&prs, move |l| {
            if l.ends_with("status --porcelain --untracked-files=normal") {
                *n.borrow_mut() += 1;
                return Some(Recorder::ok("?? stray\n"));
            }
            None
        });
        assert!(stop_of(&r).why.contains("stray") || stop_of(&r).why.contains("status"), "{:?}", stop_of(&r));
        assert!(!r.calls.iter().any(|c| c.contains("check-version.sh")));
    }

    #[test]
    fn the_only_commit_is_the_version_commit_message() {
        let prs = [approved(5, 'a', Some("CLM-1")), approved(6, 'b', None)];
        let r = run(&prs, |_| None);
        r.result.unwrap();
        let commits: Vec<&Cmd> = r.cmds.iter().filter(|c| c.program == "git" && c.args.iter().any(|a| a == "commit")).collect();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].args, ["-C", W, "commit", "-q", "-m", "Raise the version to 0.38.0", "--", "Cargo.lock", "crates/cityloom_editor/Cargo.toml"]);
        let update = r.cmds.iter().find(|c| c.program == "cargo").unwrap();
        assert_eq!(update.args, ["update", "-q", "-p", "cityloom_editor"]);
        assert_eq!(update.cwd.as_deref(), Some(Path::new(W)));
        // The bump asks for one level per included PR, from the start.
        let bump = r.calls.iter().find(|c| c.contains("batch.py bump")).unwrap();
        assert!(bump.ends_with(&format!("--repo {W} --base {START} --level patch --level patch")), "{bump}");
    }

    #[test]
    fn a_stale_worktree_is_removed_only_if_it_is_head_or_integration() {
        let prs = [approved(5, 'a', None)];
        let listing = format!("worktree /m\n\nworktree {W}\nHEAD abc\n");
        for stale_head in ["HEAD", "integration/20261204-0900"] {
            let (listing, first) = (listing.clone(), RefCell::new(true));
            let r = run(&prs, move |l| {
                if l == "git -C /m worktree list --porcelain" {
                    return Some(Recorder::ok(&listing));
                }
                // The stale worktree's branch is asked once, before the new one exists.
                (l == format!("git -C {W} rev-parse --abbrev-ref HEAD") && first.replace(false)).then(|| Recorder::ok(&format!("{stale_head}\n")))
            });
            assert!(r.result.is_ok(), "{stale_head}: {:?}", r.result);
            let remove = r.calls.iter().position(|c| c == &format!("git -C /m worktree remove --force {W}")).expect("removed");
            let add = r.calls.iter().position(|c| c.contains("worktree add")).unwrap();
            assert!(remove < add);
        }
        let r = run(&prs, |l| {
            if l == "git -C /m worktree list --porcelain" {
                return Some(Recorder::ok(&format!("worktree /m\n\nworktree {W}\n")));
            }
            (l == format!("git -C {W} rev-parse --abbrev-ref HEAD")).then(|| Recorder::ok("feature/mine\n"))
        });
        assert!(stop_of(&r).why.contains("feature/mine"));
        assert!(!r.calls.iter().any(|c| c.contains("worktree remove")));
        // A worktree whose name only starts the same is not ours.
        let r = run(&prs, |l| (l == "git -C /m worktree list --porcelain").then(|| Recorder::ok(&format!("worktree /m\n\nworktree {W}-old\n"))));
        assert!(r.result.is_ok());
        assert!(!r.calls.iter().any(|c| c.contains("worktree remove")));
    }

    #[test]
    fn no_command_uses_a_forbidden_git_verb() {
        let prs = [approved(5, 'a', Some("CLM-1")), approved(6, 'b', None), approved(7, 'c', None), approved(8, 'd', None)];
        let (conflict, refused) = (head('b'), head('c'));
        let r = run(&prs, move |l| {
            if l.contains("batch.py merge") && l.contains(&conflict) {
                Some(status(1, "x.rs\n", ""))
            } else if l.contains("batch.py level") && l.contains(&refused) {
                Some(status(1, "something else\n", ""))
            } else {
                None
            }
        });
        r.result.unwrap();
        assert!(r.cmds.len() > 20);
        for cmd in &r.cmds {
            if cmd.program == "git" {
                for arg in &cmd.args {
                    assert!(
                        !matches!(arg.as_str(), "rebase" | "cherry-pick" | "revert" | "--amend" | "merge" | "push" | "reset" | "checkout" | "pull" | "gc"),
                        "{cmd:?}"
                    );
                }
            } else {
                assert!(matches!(cmd.program.as_str(), "python3" | "test" | "cargo") || cmd.program.ends_with("check-version.sh"), "{cmd:?}");
            }
            // batch.py is run from the main checkout's factory directory, never from the worktree.
            if cmd.program == "python3" {
                assert!(cmd.args[0].starts_with("/m/") && cmd.cwd.as_deref() == Some(Path::new("/m/.claude/factory")), "{cmd:?}");
            }
        }
    }

    #[test]
    fn a_fetch_lock_error_is_retried_a_minute_later_at_most_five_times() {
        let prs = [approved(5, 'a', None)];
        let fails = |n: usize| {
            let count = RefCell::new(0);
            move |l: &str| {
                (l == "git -C /m fetch -q origin" && {
                    *count.borrow_mut() += 1;
                    *count.borrow() <= n
                })
                .then(|| status(1, "", "fatal: cannot lock ref 'refs/remotes/origin/main'"))
            }
        };
        let r = run(&prs, fails(2));
        assert!(r.result.is_ok());
        assert_eq!(r.slept, [Duration::from_secs(60); 2]);
        let r = run(&prs, fails(99));
        assert!(stop_of(&r).why.contains("cannot lock ref"));
        assert_eq!(r.slept.len(), 5);
        // Another failure is a stop at once.
        let r = run(&prs, |l| (l == "git -C /m fetch -q origin").then(|| status(128, "", "fatal: no network")));
        assert!(r.slept.is_empty() && stop_of(&r).step == "step 1");
    }

    #[test]
    fn left_out_reasons_use_the_runbooks_words() {
        let words: Vec<&str> = [
            LeftReason::ConflictsWithBatch,
            LeftReason::HeadMoved,
            LeftReason::NoLongerApproved,
            LeftReason::Major,
            LeftReason::LevelNoneForProductCode,
            LeftReason::ClosingFailed,
            LeftReason::Refused,
        ]
        .iter()
        .map(LeftReason::word)
        .collect();
        assert_eq!(
            words,
            ["conflicts with the batch", "head moved", "no longer approved", "major", "level none for product code", "closing failed", "refused"]
        );
    }

    fn ancestry(in_branch: Option<i32>, in_main: Option<i32>) -> impl Fn(&str) -> Option<CmdOut> {
        let moved = head('c');
        move |l| {
            if !(l.contains("merge-base --is-ancestor") && l.contains(&moved)) {
                return None;
            }
            let code = if l.ends_with(" HEAD") { in_branch } else { in_main };
            Some(CmdOut { stdout: String::new(), stderr: "x".into(), status: code })
        }
    }

    fn moved_pair() -> (Vec<ApprovedPr>, FakeGh) {
        let prs = vec![approved(5, 'a', None), approved(6, 'b', None)];
        let mut gh = gh_for(&prs);
        gh.views.insert(6, Ok(open(&head('c'))));
        (prs, gh)
    }

    #[test]
    fn the_in_branch_read_fails_closed() {
        for in_branch in [None, Some(2), Some(129), Some(-1)] {
            let (prs, gh) = moved_pair();
            let r = run_with(&prs, gh, sim(ancestry(in_branch, Some(1))));
            assert!(stop_of(&r).why.contains("#6"), "{in_branch:?}: {:?}", r.result);
        }
        for in_branch in [Some(1), Some(128)] {
            let (prs, gh) = moved_pair();
            assert!(run_with(&prs, gh, sim(ancestry(in_branch, Some(1)))).result.is_ok(), "{in_branch:?}");
        }
    }

    #[test]
    fn a_left_out_head_in_the_branch_and_in_main_is_fine_and_an_in_main_error_is_a_stop() {
        let (prs, gh) = moved_pair();
        assert!(run_with(&prs, gh, sim(ancestry(Some(0), Some(0)))).result.is_ok());
        for in_main in [Some(1), Some(128), None] {
            let (prs, gh) = moved_pair();
            let r = run_with(&prs, gh, sim(ancestry(Some(0), in_main)));
            assert!(stop_of(&r).why.contains("another PR"), "{in_main:?}: {:?}", r.result);
        }
    }

    #[test]
    fn a_version_with_nothing_changed_makes_no_commit_and_takes_the_numeric_check() {
        let prs = [approved(5, 'a', None)];
        let r = run(&prs, |l| (l.ends_with("diff --numstat") || l.ends_with("diff -U0")).then(|| Recorder::ok("")));
        assert_eq!(r.result.unwrap().version.as_deref(), Some("0.38.0"));
        assert!(!r.calls.iter().any(|c| c.contains(" commit ")));
        assert!(r.calls.iter().any(|c| c == &format!("{W}/scripts/check-version.sh {START}")));
    }

    #[test]
    fn only_an_existing_branch_is_waited_for() {
        let prs = [approved(5, 'a', None)];
        let fails = |stderr: &'static str| {
            let first = RefCell::new(true);
            move |l: &str| {
                if l == format!("git -C {W} rev-parse --abbrev-ref HEAD") {
                    // The retry is a minute later: its stamp is one minute on.
                    return Some(Recorder::ok("integration/20261205-1001\n"));
                }
                (l.contains("worktree add") && first.replace(false)).then(|| status(128, "", stderr))
            }
        };
        let r = run(&prs, fails("fatal: a branch named 'integration/20261205-1000' already exists"));
        assert_eq!(r.result.unwrap().stamp, "20261205-1001");
        assert_eq!(r.slept.len(), 1);
        let r = run(&prs, fails("fatal: '/w/integration' already exists"));
        assert!(stop_of(&r).step == "step 2.3" && r.slept.is_empty());
    }

    #[test]
    fn a_pr_without_a_full_head_is_a_stop_before_anything_runs() {
        for bad in ["abc123", "", &"g".repeat(40), &"a".repeat(41)] {
            let prs = [ApprovedPr { head: bad.to_string(), ..approved(5, 'a', None) }];
            let r = run(&prs, |_| None);
            assert!(stop_of(&r).why.contains("full head") && stop_of(&r).step == "step 1", "{bad}");
        }
    }

    #[test]
    fn the_pr_fetch_has_the_fetch_timeout_and_stops_say_where_things_are() {
        let prs = [approved(5, 'a', None)];
        let r = run(&prs, |_| None);
        let fetch = r.cmds.iter().find(|c| c.args.iter().any(|a| a == "refs/pull/5/head")).unwrap();
        assert_eq!(fetch.timeout, FETCH_TIMEOUT);
        let r = run(&prs, |l| l.contains("batch.py bump").then(|| status(1, "no", "")));
        let left = &stop_of(&r).state_left;
        assert!(left.contains(W) && left.contains("integration/20261205-1000") && left.contains("as they are"), "{left}");
        let r = run(&prs, |l| l.contains("worktree add").then(|| status(128, "", "fatal: no")));
        let left = &stop_of(&r).state_left;
        assert!(left.contains(W) && !left.contains("nothing was changed"), "{left}");
    }

    #[test]
    fn a_failed_start_read_names_the_worktree_and_branch_left_in_place() {
        let prs = [approved(5, 'a', None)];
        let r = run(&prs, |l| (l == format!("git -C {W} rev-parse HEAD")).then(|| status(128, "", "fatal: bad")));
        let stop = stop_of(&r);
        assert_eq!(stop.step, "step 2.4");
        assert!(stop.state_left.contains(W) && stop.state_left.contains("integration/20261205-1000"), "{stop:?}");
        assert!(!stop.state_left.contains("no integration branch was made"), "{stop:?}");
    }

    #[test]
    fn a_head_must_be_lowercase_hex_of_exactly_40_characters() {
        // gh prints lowercase heads, so an uppercase one is refused as not the head the loop read.
        for bad in [&"a".repeat(39), &"A".repeat(40)] {
            let prs = [ApprovedPr { head: bad.to_string(), ..approved(5, 'a', None) }];
            let r = run(&prs, |_| None);
            assert!(stop_of(&r).why.contains("full head"), "{bad}");
        }
    }
}
