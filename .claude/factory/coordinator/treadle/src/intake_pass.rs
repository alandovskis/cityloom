//! The intake pass, triage side: asks the triage station about a picked issue and writes the verdict to Linear
//! the way the `factory-triage` skill does. Everything it touches is passed in, so the tests use fakes.
//!
//! Writes, in this order: a feasible verdict adds the label, posts the record, then moves the issue to the working
//! state (so a pass cut short leaves the issue findable by its label, and a retry completes what is missing); a
//! hand-back adds the label and posts the question, and moves nothing. A station that FAILED writes nothing at all.

// Task 10/11 (the intake command) build the environment and call `triage_issue`; remove this then.
#![expect(dead_code)]

use std::path::Path;

use serde_json::Value;
use treadle_core::claude::redact;
use treadle_core::facts::IssueKey;
use treadle_core::intake_text::{handed_back, parse_feasible, triage_feasible};
use treadle_core::provider::Station;
use treadle_core::record::{Record, RecordKind, parse_record};
use treadle_core::triage::{Flow, TRIAGE_SCHEMA, TriageResult, Verdict, validate};
use treadle_core::trust::Trust;

use crate::config::{Config, RunnerConfig};
use crate::faults_gate::FaultsCheck;
use crate::intake_queue::Taken;
use crate::runner::{StationJob, run_station};
use crate::sandbox::Sandbox;
use crate::source::{IssueReader, IssueText};
use crate::store::Store;
use crate::triage_cmd::{issue_block_all, read_texts, run_result};
use crate::write::IssueWriter;

/// What a station run came to. `Failed` means nothing may be written: the run says nothing about the issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ran<T> {
    Done(T),
    Failed(String),
}

/// The triage's three texts, kept for the planner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriageTexts {
    pub how_to_build: String,
    pub how_to_test: String,
    pub how_to_exercise: String,
}

pub trait Stations {
    /// `Done(None)` is a model answer that is not a valid verdict.
    fn triage(&self, issue: &IssueText) -> Ran<Option<TriageResult>>;
    /// The plan as the model wrote it. `returned_with` is the failed-checks report of the first attempt, when this is the second.
    fn plan(&self, issue: &IssueText, triage_texts: &TriageTexts, flow: Flow, returned_with: Option<&str>) -> Ran<String>;
}

pub struct IntakeEnv<'a> {
    pub cfg: &'a Config,
    pub trust: &'a Trust,
    pub issues: &'a dyn IssueReader,
    pub writer: &'a dyn IssueWriter,
    pub stations: &'a dyn Stations,
    // `faults` and `now` are used by the plan side (Task 10).
    pub faults: &'a dyn FaultsCheck,
    pub now: &'a dyn Fn() -> i64,
    pub secrets: &'a [String],
    /// No station call and no write.
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriageEnd {
    Feasible {
        flow: Flow,
        texts: TriageTexts,
    },
    HandedBack(String),
    Failed(String),
    /// A dry run: nothing was read, asked or written.
    DryRun,
}

/// The hand-back text when the model gave no valid verdict twice.
const NO_VERDICT: &str = "triage gave no verdict";

/// The newest record of the issue (by `created_at`) that counts and that `pick` accepts, with its comment body.
fn newest_counting<'a>(env: &IntakeEnv, issue: &'a IssueText, pick: impl Fn(&RecordKind) -> bool) -> Option<(Record, &'a str)> {
    issue
        .comments
        .iter()
        .filter_map(|c| parse_record(c).map(|r| (r, c.body.as_str())))
        .filter(|(r, _)| pick(&r.kind) && env.trust.counts(r))
        .max_by_key(|(r, _)| r.created_at)
}

/// Asks the triage station about the issue and records the verdict on it. A dry run reads nothing, calls no station
/// and writes nothing. An issue that already has a counting feasible record is not triaged again: that record is
/// reused (its missing label and move are completed).
pub fn triage_issue(env: &IntakeEnv, taken: &Taken) -> TriageEnd {
    if env.dry_run {
        return TriageEnd::DryRun;
    }
    let id = &taken.identifier;
    let issue = match env.issues.issue(id) {
        Ok(issue) => issue,
        Err(e) => return TriageEnd::Failed(format!("{id} could not be read from Linear: {e}")),
    };
    if let Some(end) = reuse_record(env, taken, &issue) {
        return end;
    }
    // A bad answer is asked again once; a station that failed is not a verdict, and nothing is written for it.
    let mut verdict = None;
    for _ in 0..2 {
        match env.stations.triage(&issue) {
            Ran::Failed(reason) => return TriageEnd::Failed(reason),
            Ran::Done(Some(r)) => {
                verdict = Some(r);
                break;
            }
            Ran::Done(None) => {}
        }
    }
    let (label, question) = match &verdict {
        None => (&env.cfg.needs_review_label, NO_VERDICT),
        Some(r) => match r.verdict {
            Verdict::Feasible => return record_feasible(env, taken, r),
            Verdict::NeedsReview => (&env.cfg.needs_review_label, r.question.as_deref().unwrap_or(NO_VERDICT)),
            Verdict::NeedsSetup => (&env.cfg.needs_setup_label, r.question.as_deref().unwrap_or(NO_VERDICT)),
        },
    };
    hand_back(env, taken, label, question)
}

fn read_again(env: &IntakeEnv, id: &str) -> Result<IssueText, String> {
    env.issues.issue(id).map_err(|e| format!("{id} could not be read from Linear: {e}"))
}

/// Adds the feasible label unless the issue has it.
fn add_feasible_label(env: &IntakeEnv, id: &str, issue: &IssueText) -> Result<(), String> {
    if !issue.labels.iter().any(|l| l == &env.cfg.feasible_label) {
        env.writer.add_label(id, &env.cfg.feasible_label).map_err(|e| format!("{id}: the label could not be added: {e}"))?;
    }
    Ok(())
}

fn move_to_working(env: &IntakeEnv, id: &str) -> Result<(), String> {
    env.writer.set_state(id, &env.cfg.place.working).map_err(|e| format!("{id}: the issue could not be moved: {e}"))
}

/// When the issue holds a counting feasible record, completes its label and move and answers with what that record
/// says; `None` when it holds none.
fn reuse_record(env: &IntakeEnv, taken: &Taken, issue: &IssueText) -> Option<TriageEnd> {
    let id = &taken.identifier;
    let (_, body) = newest_counting(env, issue, |k| matches!(k, RecordKind::TriageFeasible { .. }))?;
    let Some((flow, [how_to_build, how_to_test, how_to_exercise])) = parse_feasible(body) else {
        return Some(TriageEnd::Failed("the feasible record cannot be read".to_string()));
    };
    let done = add_feasible_label(env, id, issue).and_then(|()| move_to_working(env, id));
    Some(match done {
        Ok(()) => TriageEnd::Feasible { flow, texts: TriageTexts { how_to_build, how_to_test, how_to_exercise } },
        Err(reason) => TriageEnd::Failed(reason),
    })
}

/// Removes the feasible label, adds the hand-back label and posts the question; the issue stays where it is.
/// The issue is read again first: the same question already asked and not yet answered is not posted twice.
fn hand_back(env: &IntakeEnv, taken: &Taken, label: &str, question: &str) -> TriageEnd {
    let id = &taken.identifier;
    let question = redact(question, env.secrets);
    let body = handed_back("triage", &question);
    let now = match read_again(env, id) {
        Ok(issue) => issue,
        Err(reason) => return TriageEnd::Failed(reason),
    };
    let asked = newest_counting(env, &now, |k| matches!(k, RecordKind::HandedBack { station } if station == "triage"))
        .is_some_and(|(r, existing)| existing.trim_end() == body.trim_end() && !now.comments.iter().any(|c| c.created_at > r.created_at));
    let written = (|| {
        env.writer.remove_label(id, &env.cfg.feasible_label).map_err(|e| format!("{id}: the label could not be removed: {e}"))?;
        if !now.labels.iter().any(|l| l == label) {
            env.writer.add_label(id, label).map_err(|e| format!("{id}: the label could not be added: {e}"))?;
        }
        if !asked {
            env.writer.post_comment(id, &body).map_err(|e| format!("{id}: the hand-back could not be posted: {e}"))?;
        }
        Ok(())
    })();
    match written {
        Ok(()) => TriageEnd::HandedBack(question),
        Err(reason) => TriageEnd::Failed(reason),
    }
}

/// Label, then record, then the move to the working state. The issue is read again first: a record or label a
/// pass cut short left behind is not written twice, while a missing one is still completed.
fn record_feasible(env: &IntakeEnv, taken: &Taken, r: &TriageResult) -> TriageEnd {
    let id = &taken.identifier;
    let now = match read_again(env, id) {
        Ok(issue) => issue,
        Err(reason) => return TriageEnd::Failed(reason),
    };
    // A record that appeared while the station ran wins: it is the one the rest of the line reads.
    if let Some(end) = reuse_record(env, taken, &now) {
        return end;
    }
    let clean = TriageResult {
        how_to_build: redact(&r.how_to_build, env.secrets),
        how_to_test: redact(&r.how_to_test, env.secrets),
        how_to_exercise: redact(&r.how_to_exercise, env.secrets),
        ..r.clone()
    };
    let written = (|| {
        add_feasible_label(env, id, &now)?;
        env.writer
            .post_comment(id, &triage_feasible(clean.flow, &taken.from_state, &clean))
            .map_err(|e| format!("{id}: the record could not be posted: {e}"))?;
        move_to_working(env, id)
    })();
    match written {
        Ok(()) => TriageEnd::Feasible {
            flow: clean.flow,
            texts: TriageTexts { how_to_build: clean.how_to_build, how_to_test: clean.how_to_test, how_to_exercise: clean.how_to_exercise },
        },
        Err(reason) => TriageEnd::Failed(reason),
    }
}

/// The production stations: each runs in a disposable sandbox through `run_station`.
pub struct ClaudeStations<'a> {
    pub cfg: &'a Config,
    pub runner: &'a RunnerConfig,
    /// The repository root: it holds `.claude/agents/*.md` and `.github/issue-flow.json`.
    pub root: &'a Path,
    pub sandbox: &'a dyn Sandbox,
    pub store: &'a Store,
    pub now: &'a dyn Fn() -> i64,
    pub secrets: &'a [String],
}

/// `run_station` words a model answer that is no result or fails the validator this way; anything else is a failure
/// of the run (sandbox, login, limit, denied tool, timeout), which says nothing about the issue.
pub(crate) fn is_bad_answer(reason: &str) -> bool {
    reason == "no structured result" || reason.starts_with("invalid result:")
}

fn triage_reply(run: Result<Value, String>) -> Ran<Option<TriageResult>> {
    match run {
        Ok(value) => match validate(&value) {
            Ok(r) => Ran::Done(Some(r)),
            Err(_) => Ran::Done(None),
        },
        Err(reason) if is_bad_answer(&reason) => Ran::Done(None),
        Err(reason) => Ran::Failed(reason),
    }
}

/// What the planner reads: the issue, the flow and the triage's three texts, and, on the second attempt, the
/// failed-checks report of the first under a heading of its own.
fn planner_block(issue: &IssueText, texts: &TriageTexts, flow: Flow, returned_with: Option<&str>) -> String {
    let flow = match flow {
        Flow::Code => "code",
        Flow::Docs => "docs",
        Flow::Tests => "tests",
    };
    let mut block = format!(
        "{}\nFlow: {flow}\n\nhowToBuild:\n{}\n\nhowToTest:\n{}\n\nhowToExercise:\n{}\n",
        issue_block_all(issue),
        texts.how_to_build,
        texts.how_to_test,
        texts.how_to_exercise
    );
    if let Some(report) = returned_with {
        block.push_str(&format!(
            "\n## Returned with the failed checks of your first plan\nReplace the plan's `## Faults` section accordingly. The report:\n{report}\n"
        ));
    }
    block
}

impl ClaudeStations<'_> {
    fn run(&self, station: Station, issue: &IssueText, block: &str, agent_file: &str, schema: Option<&str>) -> Result<Value, String> {
        let key = IssueKey { repo: self.cfg.repo.clone(), identifier: issue.identifier.clone() };
        let job = StationJob { station, issue: &key, issue_block: block, agent_file_text: agent_file, schema, secrets: self.secrets };
        run_result(run_station(self.sandbox, self.store, self.runner, &job, self.now))
    }
}

impl Stations for ClaudeStations<'_> {
    fn triage(&self, issue: &IssueText) -> Ran<Option<TriageResult>> {
        let texts = match read_texts(self.root) {
            Ok(texts) => texts,
            Err(e) => return Ran::Failed(e),
        };
        let block = format!("{}\nrun: {}\n\nevidence: {}\n", issue_block_all(issue), texts.run, texts.evidence);
        triage_reply(self.run(Station::Triage, issue, &block, &texts.agent_file, Some(TRIAGE_SCHEMA)))
    }

    fn plan(&self, issue: &IssueText, triage_texts: &TriageTexts, flow: Flow, returned_with: Option<&str>) -> Ran<String> {
        let path = self.root.join(PLANNER_FILE);
        let agent_file = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) => return Ran::Failed(format!("{} cannot be read: {e}", path.display())),
        };
        let block = planner_block(issue, triage_texts, flow, returned_with);
        match self.run(Station::Planner, issue, &block, &agent_file, None) {
            Ok(Value::String(plan)) => Ran::Done(plan),
            Ok(_) => Ran::Failed("the planner gave no text".to_string()),
            Err(reason) => Ran::Failed(reason),
        }
    }
}

/// The planner's prompt file, under the repository root.
const PLANNER_FILE: &str = ".claude/agents/planner.md";

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use treadle_core::intake_text;
    use treadle_core::record::Comment;

    use super::*;
    use crate::faults_gate::FaultsOutcome;
    use crate::source::SourceError;
    use crate::testutil::config;

    const TRUSTED: &str = "u-1";

    fn result(verdict: Verdict, flow: Flow, question: Option<&str>) -> TriageResult {
        TriageResult {
            verdict,
            flow,
            how_to_build: "build it".into(),
            how_to_test: "test it".into(),
            how_to_exercise: "exercise it".into(),
            question: question.map(String::from),
        }
    }

    fn feasible(flow: Flow) -> TriageResult {
        result(Verdict::Feasible, flow, None)
    }

    struct FakeStations {
        triage: RefCell<VecDeque<Ran<Option<TriageResult>>>>,
        calls: RefCell<Vec<String>>,
        seen: RefCell<Vec<IssueText>>,
    }

    impl FakeStations {
        fn new(replies: Vec<Ran<Option<TriageResult>>>) -> FakeStations {
            FakeStations { triage: RefCell::new(replies.into()), calls: RefCell::new(Vec::new()), seen: RefCell::new(Vec::new()) }
        }
    }

    impl Stations for FakeStations {
        fn triage(&self, issue: &IssueText) -> Ran<Option<TriageResult>> {
            self.calls.borrow_mut().push("triage".into());
            self.seen.borrow_mut().push(issue.clone());
            self.triage.borrow_mut().pop_front().expect("an unscripted triage call")
        }
        fn plan(&self, _: &IssueText, _: &TriageTexts, _: Flow, _: Option<&str>) -> Ran<String> {
            panic!("triage must not plan");
        }
    }

    /// Records the writes that succeeded; the call numbered `fail_at` (from 0) and every later one fail and are
    /// not recorded, but are counted in `attempts`.
    #[derive(Default)]
    struct FakeWriter {
        calls: RefCell<Vec<String>>,
        attempts: RefCell<usize>,
        fail_at: Option<usize>,
    }

    impl FakeWriter {
        fn record(&self, call: String) -> Result<(), SourceError> {
            let n = *self.attempts.borrow();
            *self.attempts.borrow_mut() += 1;
            if self.fail_at.is_some_and(|f| n >= f) {
                return Err(SourceError::Status(500));
            }
            self.calls.borrow_mut().push(call);
            Ok(())
        }
    }

    impl IssueWriter for FakeWriter {
        fn post_comment(&self, id: &str, body: &str) -> Result<(), SourceError> {
            self.record(format!("comment {id} {body}"))
        }
        fn set_state(&self, id: &str, state: &str) -> Result<(), SourceError> {
            self.record(format!("state {id} {state}"))
        }
        fn add_label(&self, id: &str, label: &str) -> Result<(), SourceError> {
            self.record(format!("label {id} {label}"))
        }
        fn remove_label(&self, id: &str, label: &str) -> Result<(), SourceError> {
            self.record(format!("unlabel {id} {label}"))
        }
    }

    struct FakeReader {
        issue: IssueText,
    }

    impl IssueReader for FakeReader {
        fn issue(&self, _: &str) -> Result<IssueText, SourceError> {
            Ok(self.issue.clone())
        }
        fn recent_with_labels(&self, _: &str, _: &[String], _: usize) -> Result<Vec<IssueText>, SourceError> {
            unreachable!()
        }
    }

    struct NoFaults;

    impl FaultsCheck for NoFaults {
        fn check(&self, _: &str, _: bool) -> FaultsOutcome {
            FaultsOutcome::Passed
        }
    }

    fn issue(comments: Vec<Comment>) -> IssueText {
        IssueText { identifier: "CLM-7".into(), title: "T".into(), description: "D".into(), labels: vec![], comments }
    }

    fn issue_with_labels(labels: &[&str], comments: Vec<Comment>) -> IssueText {
        IssueText { labels: labels.iter().map(|l| l.to_string()).collect(), ..issue(comments) }
    }

    fn taken(from: &str) -> Taken {
        Taken { identifier: "CLM-7".into(), title: "T".into(), branch: "clm-7".into(), from_state: from.into() }
    }

    struct Run {
        end: TriageEnd,
        writes: Vec<String>,
        station_calls: usize,
        seen: Vec<IssueText>,
        attempts: usize,
    }

    fn run_with(issue: IssueText, replies: Vec<Ran<Option<TriageResult>>>, from: &str, secrets: &[String], dry_run: bool) -> Run {
        run_full(issue, replies, from, secrets, dry_run, None)
    }

    fn run_full(issue: IssueText, replies: Vec<Ran<Option<TriageResult>>>, from: &str, secrets: &[String], dry_run: bool, fail_at: Option<usize>) -> Run {
        let cfg = config(vec![]);
        let trust = Trust::new([TRUSTED.to_string()]);
        let reader = FakeReader { issue };
        let writer = FakeWriter { fail_at, ..FakeWriter::default() };
        let stations = FakeStations::new(replies);
        let now = || 0;
        let env = IntakeEnv { cfg: &cfg, trust: &trust, issues: &reader, writer: &writer, stations: &stations, faults: &NoFaults, now: &now, secrets, dry_run };
        let end = triage_issue(&env, &taken(from));
        let writes = writer.calls.borrow().clone();
        let station_calls = stations.calls.borrow().len();
        let seen = stations.seen.borrow().clone();
        let attempts = *writer.attempts.borrow();
        Run { end, writes, station_calls, seen, attempts }
    }

    fn run(replies: Vec<Ran<Option<TriageResult>>>) -> Run {
        run_with(issue(vec![]), replies, "Todo", &[], false)
    }

    fn comment(author: &str, body: &str) -> Comment {
        Comment { id: "c1".into(), author: author.into(), created_at: 1_000, body: body.into() }
    }

    #[test]
    fn a_feasible_verdict_adds_the_label_then_the_record_then_moves_the_issue() {
        let r = feasible(Flow::Docs);
        let got = run(vec![Ran::Done(Some(r.clone()))]);
        assert_eq!(
            got.writes,
            [
                "label CLM-7 S-feasible".to_string(),
                format!("comment CLM-7 {}", intake_text::triage_feasible(Flow::Docs, "Todo", &r)),
                "state CLM-7 In Progress".to_string(),
            ]
        );
        assert_eq!(
            got.end,
            TriageEnd::Feasible {
                flow: Flow::Docs,
                texts: TriageTexts { how_to_build: "build it".into(), how_to_test: "test it".into(), how_to_exercise: "exercise it".into() }
            }
        );
    }

    #[test]
    fn from_is_the_state_the_queue_took_the_issue_from() {
        // An earlier record's `From:` must not leak in: the issue holds one that says Triage.
        let old = intake_text::triage_feasible(Flow::Code, "Triage", &feasible(Flow::Code));
        let got = run_with(issue(vec![comment("someone", &old)]), vec![Ran::Done(Some(feasible(Flow::Code)))], "Backlog", &[], false);
        let posted = got.writes.iter().find(|w| w.starts_with("comment")).expect("a record is posted");
        assert!(posted.contains("\nFrom: Backlog\n"), "{posted}");
        assert!(!posted.contains("From: Triage"), "{posted}");
    }

    #[test]
    fn needs_review_labels_and_posts_a_handed_back_comment_and_does_not_move() {
        let got = run(vec![Ran::Done(Some(result(Verdict::NeedsReview, Flow::Code, Some("Which page?"))))]);
        assert_eq!(
            got.writes,
            [
                "unlabel CLM-7 S-feasible".to_string(),
                "label CLM-7 S-needs-review".to_string(),
                format!("comment CLM-7 {}", handed_back("triage", "Which page?"))
            ]
        );
        assert_eq!(got.end, TriageEnd::HandedBack("Which page?".into()));
    }

    #[test]
    fn needs_setup_labels_and_posts_a_handed_back_comment_and_does_not_move() {
        let got = run(vec![Ran::Done(Some(result(Verdict::NeedsSetup, Flow::Code, Some("Install the tool"))))]);
        assert_eq!(
            got.writes,
            [
                "unlabel CLM-7 S-feasible".to_string(),
                "label CLM-7 S-needs-setup".to_string(),
                format!("comment CLM-7 {}", handed_back("triage", "Install the tool"))
            ]
        );
        assert_eq!(got.end, TriageEnd::HandedBack("Install the tool".into()));
    }

    #[test]
    fn a_bad_reply_is_asked_again_once_then_handed_back_as_no_verdict() {
        let got = run(vec![Ran::Done(None), Ran::Done(None)]);
        assert_eq!(got.station_calls, 2);
        assert_eq!(
            got.writes,
            [
                "unlabel CLM-7 S-feasible".to_string(),
                "label CLM-7 S-needs-review".to_string(),
                format!("comment CLM-7 {}", handed_back("triage", "triage gave no verdict"))
            ]
        );
        assert_eq!(got.end, TriageEnd::HandedBack("triage gave no verdict".into()));
    }

    #[test]
    fn a_bad_reply_followed_by_a_good_one_is_used() {
        let got = run(vec![Ran::Done(None), Ran::Done(Some(feasible(Flow::Code)))]);
        assert_eq!(got.station_calls, 2);
        assert!(matches!(got.end, TriageEnd::Feasible { .. }));
    }

    #[test]
    fn a_failed_station_writes_nothing() {
        let got = run(vec![Ran::Failed("the Claude usage limit was reached".into())]);
        assert!(got.writes.is_empty(), "{:?}", got.writes);
        assert_eq!(got.end, TriageEnd::Failed("the Claude usage limit was reached".into()));
        // A failure on the second ask writes nothing either.
        let got = run(vec![Ran::Done(None), Ran::Failed("boom".into())]);
        assert!(got.writes.is_empty());
        assert_eq!(got.end, TriageEnd::Failed("boom".into()));
    }

    #[test]
    fn an_existing_counting_feasible_record_is_reused_without_asking_the_station() {
        let mut r = feasible(Flow::Docs);
        r.how_to_build = "the recorded build".into();
        let existing = comment(TRUSTED, &intake_text::triage_feasible(Flow::Docs, "Todo", &r));
        // The station would say something else; it must not be asked.
        let got = run_with(issue(vec![existing]), vec![Ran::Done(Some(feasible(Flow::Code)))], "Todo", &[], false);
        assert_eq!(got.station_calls, 0);
        assert_eq!(got.writes, ["label CLM-7 S-feasible".to_string(), "state CLM-7 In Progress".to_string()]);
        assert_eq!(
            got.end,
            TriageEnd::Feasible {
                flow: Flow::Docs,
                texts: TriageTexts { how_to_build: "the recorded build".into(), how_to_test: "test it".into(), how_to_exercise: "exercise it".into() }
            }
        );
    }

    #[test]
    fn the_newest_counting_feasible_record_is_the_one_reused() {
        let older = Comment { created_at: 1, ..comment(TRUSTED, &intake_text::triage_feasible(Flow::Code, "Todo", &feasible(Flow::Code))) };
        let newer = Comment { created_at: 2, ..comment(TRUSTED, &intake_text::triage_feasible(Flow::Tests, "Todo", &feasible(Flow::Tests))) };
        let stranger = Comment { created_at: 3, ..comment("stranger", &intake_text::triage_feasible(Flow::Docs, "Todo", &feasible(Flow::Docs))) };
        let got = run_with(issue_with_labels(&["S-feasible"], vec![newer, stranger, older]), vec![], "Todo", &[], false);
        assert!(matches!(got.end, TriageEnd::Feasible { flow: Flow::Tests, .. }), "{:?}", got.end);
        // The label is there: only the move is left.
        assert_eq!(got.writes, ["state CLM-7 In Progress".to_string()]);
    }

    #[test]
    fn a_counting_record_that_cannot_be_read_fails_and_writes_nothing() {
        let broken = comment(TRUSTED, "**Factory \u{b7} triage: feasible**\nFlow: code\nFrom: Todo\n\nno sections\n");
        let got = run_with(issue(vec![broken]), vec![], "Todo", &[], false);
        assert_eq!(got.end, TriageEnd::Failed("the feasible record cannot be read".into()));
        assert!(got.writes.is_empty());
        assert_eq!(got.station_calls, 0);
    }

    #[test]
    fn a_feasible_record_from_an_author_that_does_not_count_is_posted_again() {
        let r = feasible(Flow::Code);
        let existing = comment("stranger", &intake_text::triage_feasible(Flow::Code, "Todo", &r));
        let got = run_with(issue(vec![existing]), vec![Ran::Done(Some(r))], "Todo", &[], false);
        assert_eq!(got.writes.iter().filter(|w| w.starts_with("comment")).count(), 1);
        assert_eq!(got.writes.len(), 3);
    }

    #[test]
    fn a_dry_run_makes_no_station_call_and_no_write() {
        let got = run_with(issue(vec![]), vec![], "Todo", &[], true);
        assert_eq!(got.station_calls, 0);
        assert!(got.writes.is_empty());
        assert_eq!(got.end, TriageEnd::DryRun);
    }

    #[test]
    fn a_secret_in_a_question_is_redacted_before_posting() {
        let secret = "hunter2-the-secret".to_string();
        let q = format!("Please use {secret} to log in");
        let got =
            run_with(issue(vec![]), vec![Ran::Done(Some(result(Verdict::NeedsReview, Flow::Code, Some(&q))))], "Todo", std::slice::from_ref(&secret), false);
        assert!(got.writes.iter().all(|w| !w.contains(&secret)), "{:?}", got.writes);
        let TriageEnd::HandedBack(reason) = &got.end else { panic!("{:?}", got.end) };
        assert!(!reason.contains(&secret));
    }

    #[test]
    fn a_secret_in_each_of_the_three_texts_is_redacted_in_the_record_and_the_result() {
        let secret = "hunter2-the-secret".to_string();
        let mut r = feasible(Flow::Code);
        r.how_to_build = format!("build with {secret}");
        r.how_to_test = format!("test with {secret}");
        r.how_to_exercise = format!("exercise with {secret}");
        let got = run_with(issue(vec![]), vec![Ran::Done(Some(r))], "Todo", std::slice::from_ref(&secret), false);
        assert!(got.writes.iter().all(|w| !w.contains(&secret)), "{:?}", got.writes);
        let TriageEnd::Feasible { texts, .. } = &got.end else { panic!("{:?}", got.end) };
        for t in [&texts.how_to_build, &texts.how_to_test, &texts.how_to_exercise] {
            assert!(!t.contains(&secret) && t.contains("[redacted]"), "{t}");
        }
    }

    #[test]
    fn long_texts_and_a_long_question_survive_whole() {
        let long = "word ".repeat(100);
        let mut r = feasible(Flow::Code);
        r.how_to_build = long.clone();
        let got = run(vec![Ran::Done(Some(r))]);
        let TriageEnd::Feasible { texts, .. } = &got.end else { panic!("{:?}", got.end) };
        assert_eq!(texts.how_to_build, long);
        assert!(got.writes[1].contains(long.trim()));
        let got = run(vec![Ran::Done(Some(result(Verdict::NeedsReview, Flow::Code, Some(&long))))]);
        assert_eq!(got.end, TriageEnd::HandedBack(long.clone()));
        assert!(got.writes.last().unwrap().contains(long.trim()));
    }

    fn asked(created_at: i64, question: &str) -> Comment {
        Comment { created_at, ..comment(TRUSTED, &handed_back("triage", question)) }
    }

    #[test]
    fn an_identical_newest_hand_back_with_no_later_comment_is_not_posted_again() {
        let got = run_with(
            issue_with_labels(&["S-needs-review"], vec![asked(5, "Which page?")]),
            vec![Ran::Done(Some(result(Verdict::NeedsReview, Flow::Code, Some("Which page?"))))],
            "Todo",
            &[],
            false,
        );
        assert_eq!(got.writes, ["unlabel CLM-7 S-feasible".to_string()]);
        assert_eq!(got.end, TriageEnd::HandedBack("Which page?".into()));
    }

    #[test]
    fn a_person_comment_after_the_hand_back_means_the_question_is_asked_again() {
        let reply = Comment { created_at: 9, ..comment("u-2", "the second page") };
        let got = run_with(
            issue(vec![asked(5, "Which page?"), reply]),
            vec![Ran::Done(Some(result(Verdict::NeedsReview, Flow::Code, Some("Which page?"))))],
            "Todo",
            &[],
            false,
        );
        assert_eq!(got.writes.iter().filter(|w| w.starts_with("comment")).count(), 1);
    }

    #[test]
    fn a_different_question_or_an_uncounted_hand_back_is_posted() {
        let q = result(Verdict::NeedsReview, Flow::Code, Some("Which page?"));
        let other = run_with(issue(vec![asked(5, "Another question")]), vec![Ran::Done(Some(q.clone()))], "Todo", &[], false);
        assert_eq!(other.writes.iter().filter(|w| w.starts_with("comment")).count(), 1);
        let stranger = Comment { created_at: 5, ..comment("stranger", &handed_back("triage", "Which page?")) };
        let got = run_with(issue(vec![stranger]), vec![Ran::Done(Some(q))], "Todo", &[], false);
        assert_eq!(got.writes.iter().filter(|w| w.starts_with("comment")).count(), 1);
    }

    #[test]
    fn the_feasible_label_is_removed_first_when_the_issue_is_handed_back() {
        let got = run_with(
            issue_with_labels(&["S-feasible"], vec![]),
            vec![Ran::Done(Some(result(Verdict::NeedsSetup, Flow::Code, Some("Install it"))))],
            "Todo",
            &[],
            false,
        );
        assert_eq!(got.writes[0], "unlabel CLM-7 S-feasible");
        assert_eq!(got.writes.len(), 3);
    }

    #[test]
    fn a_write_that_fails_ends_failed_and_nothing_later_is_written() {
        let feasible_reply = || vec![Ran::Done(Some(feasible(Flow::Code)))];
        let hand_back_reply = || vec![Ran::Done(Some(result(Verdict::NeedsReview, Flow::Code, Some("Q?"))))];
        for (name, replies, steps) in [("feasible", feasible_reply as fn() -> _, 3), ("hand-back", hand_back_reply as fn() -> _, 3)] {
            for n in 0..steps {
                let got = run_full(issue(vec![]), replies(), "Todo", &[], false, Some(n));
                assert!(matches!(got.end, TriageEnd::Failed(_)), "{name} failing at {n}: {:?}", got.end);
                assert_eq!(got.writes.len(), n, "{name} failing at {n}: {:?}", got.writes);
                // The failing call is the last one tried.
                assert_eq!(got.attempts, n + 1, "{name} failing at {n}");
            }
            let ok = run_full(issue(vec![]), replies(), "Todo", &[], false, None);
            assert_eq!(ok.writes.len(), steps, "{name}");
        }
    }

    #[test]
    fn the_station_is_shown_the_issue_as_read() {
        let got = run_with(issue(vec![comment("u-2", "my reply")]), vec![Ran::Done(Some(feasible(Flow::Code)))], "Todo", &[], false);
        assert_eq!(got.seen[0].comments[0].body, "my reply");
    }

    #[test]
    fn the_planner_block_has_the_issue_the_flow_the_texts_and_the_returned_report() {
        let texts = TriageTexts { how_to_build: "BUILD".into(), how_to_test: "TEST".into(), how_to_exercise: "EXERCISE".into() };
        let i = issue(vec![comment("u-2", "my reply")]);
        let first = planner_block(&i, &texts, Flow::Tests, None);
        for part in ["Title: T", "my reply", "Flow: tests", "BUILD", "TEST", "EXERCISE"] {
            assert!(first.contains(part), "{part}: {first}");
        }
        assert!(!first.contains("failed checks"));
        let second = planner_block(&i, &texts, Flow::Tests, Some("FAULT-REPORT"));
        assert!(second.contains("## Returned with the failed checks"));
        assert!(second.contains("FAULT-REPORT"));
    }

    #[test]
    fn a_bad_model_answer_is_not_a_failure_but_a_failed_run_is() {
        assert_eq!(triage_reply(Err("invalid result: `verdict` is missing".into())), Ran::Done(None));
        assert_eq!(triage_reply(Err("no structured result".into())), Ran::Done(None));
        assert_eq!(triage_reply(Ok(serde_json::json!({"verdict": "maybe"}))), Ran::Done(None));
        assert_eq!(triage_reply(Err("the Claude usage limit was reached".into())), Ran::Failed("the Claude usage limit was reached".into()));
        let ok = serde_json::json!({"verdict":"feasible","flow":"code","howToBuild":"b","howToTest":"t","howToExercise":"e"});
        assert!(matches!(triage_reply(Ok(ok)), Ran::Done(Some(_))));
    }
}
