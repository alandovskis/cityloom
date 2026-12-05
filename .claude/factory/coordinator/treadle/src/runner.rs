//! Runs one station in a disposable sandbox: create it, set up a restricted user, run Claude as that user, read the
//! answer, and remove the sandbox on every path. One `station_attempts` row is written when the run ends.
//!
//! The restricted-user recipe is the one phase 0 proved (`probes/restricted-claude.sh`, task 1): the sandbox is a
//! clone of `runner.source_repo` at the same absolute path, and Claude runs as a numeric uid that has no sudo and no
//! docker access. No credential value is read here: the sign-in files are copied inside the sandbox by `cp` as root.
//!
//! `sbx exec [flags] SANDBOX COMMAND [ARG...]` stops reading flags at the sandbox name (checked with a sandbox that
//! does not exist: `claude -p ... --model x` after the name reached "sandbox not found", not "unknown flag"), so
//! Claude's own `-p` and `--` flags pass through untouched and no `--` is added.

// The binary reaches the runner only once Task 8 wires the CLI.
#![allow(dead_code)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use serde_json::Value;
use treadle_core::claude::{StreamResult, classify_redacting, parse_stream, sanitise};
use treadle_core::facts::IssueKey;
use treadle_core::provider::{Outcome, Station};
use treadle_core::triage;

use crate::claude_cmd::{StationCommand, build, new_nonce, station_prompt};
use crate::config::RunnerConfig;
use crate::sandbox::{ExecUser, Sandbox, SandboxError, SandboxSpec};
use crate::store::{StationAttempt, Store};

/// What a stale sweep removes: every sandbox this program made. Others (`p0-claude`) are left alone.
const SANDBOX_PREFIX: &str = "treadle-";
const PROVIDER: &str = "claude";
/// The restricted user's home inside the sandbox.
const HOME: &str = "/home/station";
/// Each setup command is quick; this stops one from hanging the run.
const STEP_TIMEOUT: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
/// How much of a reason, an error or a note is kept in the attempt row.
const DETAIL_MAX_CHARS: usize = 200;

/// What one station run came to. `result` is set only for a `Succeeded` run, and has passed the station's validator.
#[derive(Debug, Clone, PartialEq)]
pub struct StationRun {
    pub outcome: Outcome,
    pub result: Option<Value>,
    pub model: Option<String>,
    /// The tools Claude was denied (a denied tool makes the run `Failed`).
    pub denials: Vec<String>,
    /// The sandbox the run used (empty when it failed before one was made).
    pub sandbox: String,
}

/// What a station is asked, apart from how it is run.
pub struct StationJob<'a> {
    pub station: Station,
    pub issue: &'a IssueKey,
    /// The issue's text, as data for the prompt.
    pub issue_block: &'a str,
    /// The text of the station's agent file (`.claude/agents/<station>.md`).
    pub agent_file_text: &'a str,
    /// The station's JSON schema.
    pub schema: &'a str,
    /// Values the run knows it handed to Claude; each is redacted from a failure reason.
    pub secrets: &'a [String],
}

/// The ordered root commands that make the restricted user, as argument vectors (no shell). `uid` is numeric because
/// `sbx exec -u` does not find a user created at run time by name; `clone` is the sandbox's clone path.
pub fn setup_commands(uid: u32, clone: &str) -> Vec<Vec<String>> {
    let owner = format!("{uid}:{uid}");
    let claude_dir = format!("{HOME}/.claude");
    let credentials = format!("{claude_dir}/.credentials.json");
    let account = format!("{HOME}/.claude.json");
    let gitconfig = format!("{HOME}/.gitconfig");
    let uid_text = uid.to_string();
    let steps: Vec<Vec<&str>> = vec![
        vec!["useradd", "-u", &uid_text, "-m", "-d", HOME, "-s", "/bin/sh", "station"],
        vec!["mkdir", "-p", &claude_dir],
        vec!["cp", "/home/agent/.claude/.credentials.json", &credentials],
        vec!["cp", "/home/agent/.claude.json", &account],
        vec!["git", "config", "--file", &gitconfig, "safe.directory", clone],
        vec!["chown", "-R", &owner, HOME],
        vec!["chmod", "700", HOME, &claude_dir],
        vec!["chmod", "600", &credentials, &account],
    ];
    steps.into_iter().map(|step| step.into_iter().map(String::from).collect()).collect()
}

/// The command that stops this run's `claude` inside the sandbox: an argument vector, never `sh -c` (a shell
/// wrapper's own command line would match its own pattern). The marker holds only `[A-Za-z0-9:-]`.
pub fn stop_command(marker: &str) -> Vec<String> {
    ["pkill", "-TERM", "-f"].iter().map(|s| s.to_string()).chain([format!("claude -p .*{marker}")]).collect()
}

fn station_name(station: Station) -> String {
    format!("{station:?}").to_lowercase()
}

/// `treadle-<station>-<id>-<nonce fragment>`, all `[a-z0-9-]`; two runs never share one because the nonce is random.
fn sandbox_name(station: Station, identifier: &str, nonce: &str) -> Result<String, String> {
    let name = format!("{SANDBOX_PREFIX}{}-{}-{}", station_name(station), identifier.to_lowercase(), &nonce[..nonce.len().min(8)]);
    if name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
        Ok(name)
    } else {
        Err(format!("the issue identifier {identifier:?} cannot be part of a sandbox name"))
    }
}

type Validator = fn(&Value) -> Result<(), String>;

/// The check a station's result must pass. A station without one cannot run: its answer could not be trusted.
fn validator(station: Station) -> Option<Validator> {
    match station {
        Station::Triage => Some(|v| triage::validate(v).map(|_| ())),
        _ => None,
    }
}

fn describe(error: &SandboxError) -> String {
    match error {
        SandboxError::NotFound => "the sandbox was not found".to_string(),
        SandboxError::TimedOut => "the command timed out".to_string(),
        SandboxError::Failed(message) => message.clone(),
    }
}

fn clip(text: &str, secrets: &[String]) -> String {
    sanitise(text, secrets).chars().take(DETAIL_MAX_CHARS).collect()
}

/// Removes the sandbox when dropped, unless `remove` already did. This is the net under a panic that gets past
/// `run_with`'s own handling; `remove` is the normal path and reports its error.
struct Guard<'a> {
    sandbox: &'a dyn Sandbox,
    name: String,
    armed: bool,
}

impl Guard<'_> {
    fn remove(&mut self) -> Option<String> {
        self.armed = false;
        self.sandbox.remove(&self.name).err().map(|e| describe(&e))
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        if self.armed {
            // Reached only while unwinding: there is no caller to tell, and the next start-up sweep removes a leftover.
            let _ = self.sandbox.remove(&self.name);
        }
    }
}

/// What the sandbox part of a run found, before the row is written.
struct Body {
    outcome: Outcome,
    result: Option<Value>,
    model: Option<String>,
    denials: Vec<String>,
    /// Things that happened on the way and are worth a line in `detail` (a stop signal, a removal error).
    notes: Vec<String>,
}

impl Body {
    fn failed(reason: impl Into<String>) -> Body {
        Body { outcome: Outcome::Failed { reason: reason.into() }, result: None, model: None, denials: Vec::new(), notes: Vec::new() }
    }
}

/// Runs one station. The sandbox is removed on every path; the outcome is `Succeeded` only when Claude succeeded,
/// was denied no tool, and its structured result passes the station's validator.
pub fn run_station(sandbox: &dyn Sandbox, store: &Store, cfg: &RunnerConfig, job: &StationJob, now: &dyn Fn() -> i64) -> StationRun {
    run_with(sandbox, store, cfg, job, now, &parse_stream)
}

fn run_with(
    sandbox: &dyn Sandbox,
    store: &Store,
    cfg: &RunnerConfig,
    job: &StationJob,
    now: &dyn Fn() -> i64,
    parse: &dyn Fn(&str) -> Result<StreamResult, String>,
) -> StationRun {
    let started_at = now();
    // Everything that can fail before a sandbox exists is checked first, so a bad request costs no sandbox.
    let prepared = prepare(cfg, job);
    let (name, body) = match prepared {
        Err(reason) => (String::new(), Body::failed(reason)),
        Ok((name, command, check)) => {
            // Armed before `create`: a create that failed half-way may have left a sandbox behind.
            let mut guard = Guard { sandbox, name: name.clone(), armed: true };
            let mut body = catch_unwind(AssertUnwindSafe(|| execute(sandbox, cfg, job, &name, &command, check, parse)))
                // The panic's text may quote the model's output, so it is not kept.
                .unwrap_or_else(|_| Body::failed("internal error while running the station"));
            if let Some(error) = guard.remove() {
                body.notes.push(format!("sandbox removal failed: {}", clip(&error, job.secrets)));
            }
            (name, body)
        }
    };
    finish(store, cfg, job, name, body, started_at, now())
}

/// The sandbox name, the command and the validator for a run, or why it cannot run.
fn prepare(cfg: &RunnerConfig, job: &StationJob) -> Result<(String, StationCommand, Validator), String> {
    let check = validator(job.station).ok_or_else(|| format!("no validator for the {} station", station_name(job.station)))?;
    let nonce = new_nonce()?;
    let name = sandbox_name(job.station, &job.issue.identifier, &nonce)?;
    let prompt = station_prompt(job.agent_file_text, job.issue_block);
    let command = build(job.station, &prompt, job.schema, cfg, &job.issue.identifier, &nonce)?;
    Ok((name, command, check))
}

/// Everything between creating the sandbox and removing it.
fn execute(
    sandbox: &dyn Sandbox,
    cfg: &RunnerConfig,
    job: &StationJob,
    name: &str,
    command: &StationCommand,
    check: Validator,
    parse: &dyn Fn(&str) -> Result<StreamResult, String>,
) -> Body {
    let spec = SandboxSpec { name: name.to_string(), source_repo: cfg.source_repo.clone(), cpus: cfg.cpus, memory: cfg.memory.clone() };
    if let Err(e) = sandbox.create(&spec) {
        return Body::failed(format!("the sandbox could not be created: {}", clip(&describe(&e), job.secrets)));
    }
    let clone = cfg.source_repo.to_string_lossy();
    for (index, step) in setup_commands(cfg.restricted_uid, &clone).iter().enumerate() {
        // Only the command's name and status: its stderr is the sandbox's, not ours to repeat.
        let problem = match sandbox.exec(name, ExecUser::Root, &[], None, step, STEP_TIMEOUT) {
            Ok(output) if output.status == 0 => continue,
            Ok(output) => format!("exited {}", output.status),
            Err(e) => describe(&e),
        };
        return Body::failed(format!("sandbox setup failed at step {index} ({}): {}", step[0], clip(&problem, job.secrets)));
    }

    let mut env = command.env.clone();
    env.push(("HOME".to_string(), HOME.to_string()));
    let timeout = Duration::from_secs(cfg.timeout_seconds);
    match sandbox.exec(name, ExecUser::Uid(cfg.restricted_uid), &env, Some(&clone), &command.argv, timeout) {
        Ok(output) => interpret(job, check, output.status, &output.stdout, parse),
        Err(SandboxError::TimedOut) => {
            // The host-side `sbx exec` is already killed; this stops Claude itself, which would otherwise outlive it
            // until the sandbox is removed.
            let note = match sandbox.exec(name, ExecUser::Root, &[], None, &stop_command(&command.marker), STOP_TIMEOUT) {
                Ok(_) => "stop signal sent to claude".to_string(),
                Err(e) => format!("stop signal failed: {}", clip(&describe(&e), job.secrets)),
            };
            Body { notes: vec![note], ..Body::failed(format!("the station timed out after {} seconds", cfg.timeout_seconds)) }
        }
        Err(SandboxError::NotFound) => {
            // `sbx exec` exits 125 for "could not run the command", which is not always a missing sandbox.
            let reason = match sandbox.list_named(name) {
                Ok(names) if names.iter().any(|n| n == name) => "sbx could not run the command (exit 125) though the sandbox exists".to_string(),
                Ok(_) => "the sandbox is gone".to_string(),
                Err(e) => format!("sbx exited 125 and the sandbox list failed: {}", clip(&describe(&e), job.secrets)),
            };
            Body::failed(reason)
        }
        Err(SandboxError::Failed(message)) => Body::failed(clip(&message, job.secrets)),
    }
}

/// Reads Claude's answer. `Succeeded` needs Claude's own success, no denied tool and a result the station accepts.
fn interpret(job: &StationJob, check: Validator, status: i32, stdout: &str, parse: &dyn Fn(&str) -> Result<StreamResult, String>) -> Body {
    let parsed = parse(stdout).ok();
    let (model, denials) = parsed.as_ref().map(|p| (p.model.clone(), p.permission_denials.clone())).unwrap_or_default();
    let mut body = Body { outcome: classify_redacting(status, stdout, job.secrets), result: None, model, denials, notes: Vec::new() };
    if body.outcome != Outcome::Succeeded {
        return body;
    }
    if !body.denials.is_empty() {
        body.outcome = Outcome::Failed { reason: clip(&format!("Claude was denied: {}", body.denials.join(", ")), job.secrets) };
        return body;
    }
    // A `null` structured output is no result at all.
    match parsed.and_then(|p| p.result).filter(|v| !v.is_null()) {
        None => body.outcome = Outcome::Failed { reason: "no structured result".to_string() },
        Some(value) => match check(&value) {
            Ok(()) => body.result = Some(value),
            Err(problem) => body.outcome = Outcome::Failed { reason: clip(&format!("invalid result: {problem}"), job.secrets) },
        },
    }
    body
}

/// Writes the attempt row and returns the run. A row that cannot be written is reported on stderr: the run's answer
/// is still the caller's.
fn finish(store: &Store, cfg: &RunnerConfig, job: &StationJob, sandbox: String, body: Body, started_at: i64, ended_at: i64) -> StationRun {
    let (outcome_name, reason) = match &body.outcome {
        Outcome::Succeeded => ("succeeded", None),
        Outcome::LimitReached { reset_at } => ("limit_reached", reset_at.map(|t| format!("limit reached; resets at {t}"))),
        Outcome::LoginError => ("login_error", None),
        Outcome::Failed { reason } => ("failed", Some(reason.clone())),
    };
    let detail = reason.into_iter().chain(body.notes.iter().cloned()).collect::<Vec<_>>().join("; ");
    let attempt = StationAttempt {
        repo: job.issue.repo.clone(),
        issue: job.issue.identifier.clone(),
        station: station_name(job.station),
        provider: PROVIDER.to_string(),
        // The model the run reported; the configured one when it reported none but a sandbox ran.
        model: body.model.clone().or_else(|| (!sandbox.is_empty()).then(|| cfg.model.clone())),
        sandbox: sandbox.clone(),
        outcome: outcome_name.to_string(),
        detail,
        started_at,
        ended_at,
    };
    if let Err(e) = store.record_attempt(&attempt) {
        eprintln!("treadle: the attempt of {} was not recorded: {e}", job.issue.identifier);
    }
    StationRun { outcome: body.outcome, result: body.result, model: body.model, denials: body.denials, sandbox }
}

/// Removes every sandbox this program made (name starts with `treadle-`), for the start-up sweep after a crash.
/// Returns the names removed; a failure is reported on stderr and the sandbox is left for the next sweep.
pub fn remove_stale(sandbox: &dyn Sandbox) -> Vec<String> {
    let names = match sandbox.list_named(SANDBOX_PREFIX) {
        Ok(names) => names,
        Err(e) => {
            eprintln!("treadle: the sandboxes could not be listed: {}", describe(&e));
            return Vec::new();
        }
    };
    names
        .into_iter()
        .filter(|name| name.starts_with(SANDBOX_PREFIX))
        .filter(|name| match sandbox.remove(name) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("treadle: stale sandbox {name} was not removed: {}", describe(&e));
                false
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::ExecOutput;
    use std::cell::RefCell;
    use std::path::PathBuf;

    #[derive(Debug, Clone, PartialEq)]
    enum Call {
        Create(SandboxSpec),
        Exec { name: String, user: ExecUser, env: Vec<(String, String)>, workdir: Option<String>, argv: Vec<String> },
        Remove(String),
        List(String),
    }

    /// A scripted sandbox: setup commands succeed, `claude` and `pkill` answer what the test set, and every call is
    /// recorded in order.
    struct Fake {
        calls: RefCell<Vec<Call>>,
        claude: Result<ExecOutput, SandboxError>,
        remove: Result<(), SandboxError>,
        listing: Vec<String>,
        /// `list_named` answers with the name it was asked about, as a sandbox that exists would.
        lists_what_is_asked: bool,
        /// Index of a setup command that fails with this status.
        setup_fails_at: Option<(usize, i32)>,
    }

    impl Fake {
        fn answering(output: Result<ExecOutput, SandboxError>) -> Fake {
            Fake { calls: RefCell::default(), claude: output, remove: Ok(()), listing: Vec::new(), lists_what_is_asked: false, setup_fails_at: None }
        }
        fn calls(&self) -> Vec<Call> {
            self.calls.borrow().clone()
        }
        fn removed(&self) -> Vec<String> {
            self.calls().into_iter().filter_map(|c| if let Call::Remove(n) = c { Some(n) } else { None }).collect()
        }
    }

    impl Sandbox for Fake {
        fn create(&self, spec: &SandboxSpec) -> Result<(), SandboxError> {
            self.calls.borrow_mut().push(Call::Create(spec.clone()));
            Ok(())
        }
        fn exec(
            &self,
            name: &str,
            user: ExecUser,
            env: &[(String, String)],
            workdir: Option<&str>,
            argv: &[String],
            _timeout: Duration,
        ) -> Result<ExecOutput, SandboxError> {
            let setup_index = self.calls.borrow().iter().filter(|c| matches!(c, Call::Exec { user: ExecUser::Root, argv, .. } if argv[0] != "pkill")).count();
            self.calls.borrow_mut().push(Call::Exec { name: name.into(), user, env: env.to_vec(), workdir: workdir.map(str::to_string), argv: argv.to_vec() });
            let ok = Ok(ExecOutput { status: 0, stdout: String::new(), stderr: String::new() });
            match (user, argv[0].as_str()) {
                (ExecUser::Uid(_), "claude") => self.claude.clone(),
                (ExecUser::Root, "pkill") => ok,
                (ExecUser::Root, _) => match self.setup_fails_at {
                    Some((i, status)) if i == setup_index => Ok(ExecOutput { status, stdout: String::new(), stderr: "boom".into() }),
                    _ => ok,
                },
                _ => panic!("an unexpected command {argv:?}"),
            }
        }
        fn remove(&self, name: &str) -> Result<(), SandboxError> {
            self.calls.borrow_mut().push(Call::Remove(name.into()));
            self.remove.clone()
        }
        fn list_named(&self, prefix: &str) -> Result<Vec<String>, SandboxError> {
            self.calls.borrow_mut().push(Call::List(prefix.into()));
            if self.lists_what_is_asked {
                return Ok(vec![prefix.to_string()]);
            }
            Ok(self.listing.iter().filter(|n| n.starts_with(prefix)).cloned().collect())
        }
    }

    fn cfg() -> RunnerConfig {
        RunnerConfig {
            model: "claude-sonnet-5-5".to_string(),
            cpus: 2,
            memory: "4g".to_string(),
            timeout_seconds: 900,
            source_repo: PathBuf::from("/srv/repo"),
            restricted_uid: 2001,
            claude_allowed_tools: crate::config::DEFAULT_ALLOWED_TOOLS.iter().map(|t| t.to_string()).collect(),
        }
    }

    const VALID: &str = r#"{"verdict":"feasible","flow":"code","howToBuild":"b","howToTest":"t","howToExercise":"e"}"#;
    const PROMPT_TEXT: &str = "PROMPT-SENTINEL-do-the-thing";
    const NONE: &[String] = &[];
    const SECRET: &str = "sk-ant-oat01-ABCDEFGHIJKLMNOP";

    fn stream(structured: &str, denials: &str, is_error: bool, text: &str) -> String {
        format!(
            "{{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"claude-sonnet-5-5\"}}\n\
             {{\"type\":\"result\",\"is_error\":{is_error},\"result\":{},\"structured_output\":{structured},\"permission_denials\":{denials},\
             \"modelUsage\":{{\"claude-sonnet-5-5\":{{}}}},\"usage\":{{\"input_tokens\":1,\"output_tokens\":2}}}}\n",
            serde_json::to_string(text).unwrap()
        )
    }

    fn done(stdout: String) -> Result<ExecOutput, SandboxError> {
        Ok(ExecOutput { status: 0, stdout, stderr: String::new() })
    }

    fn key() -> IssueKey {
        IssueKey { repo: "o/r".into(), identifier: "CLM-12".into() }
    }

    fn job<'a>(issue: &'a IssueKey, secrets: &'a [String]) -> StationJob<'a> {
        StationJob {
            station: Station::Triage,
            issue,
            issue_block: PROMPT_TEXT,
            agent_file_text: "---\nname: triage\n---\nJudge the issue.\n",
            schema: triage::TRIAGE_SCHEMA,
            secrets,
        }
    }

    fn new_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        (dir, store)
    }

    fn run(fake: &Fake, store: &Store, secrets: &[String]) -> StationRun {
        let issue = key();
        let ticks = RefCell::new(100);
        let clock = || {
            *ticks.borrow_mut() += 5;
            *ticks.borrow()
        };
        run_station(fake, store, &cfg(), &job(&issue, secrets), &clock)
    }

    fn reason(run: &StationRun) -> String {
        match &run.outcome {
            Outcome::Failed { reason } => reason.clone(),
            other => panic!("not failed: {other:?}"),
        }
    }

    fn execs_of(fake: &Fake, user: ExecUser) -> Vec<Vec<String>> {
        fake.calls().into_iter().filter_map(|c| if let Call::Exec { user: u, argv, .. } = c { (u == user).then_some(argv) } else { None }).collect()
    }

    #[test]
    fn the_setup_is_this_exact_ordered_list_of_root_commands() {
        let steps = setup_commands(2001, "/srv/repo");
        let line = |i: usize| steps[i].join(" ");
        assert_eq!(steps.len(), 8);
        assert_eq!(line(0), "useradd -u 2001 -m -d /home/station -s /bin/sh station");
        assert_eq!(line(1), "mkdir -p /home/station/.claude");
        assert_eq!(line(2), "cp /home/agent/.claude/.credentials.json /home/station/.claude/.credentials.json");
        assert_eq!(line(3), "cp /home/agent/.claude.json /home/station/.claude.json");
        assert_eq!(line(4), "git config --file /home/station/.gitconfig safe.directory /srv/repo");
        assert_eq!(line(5), "chown -R 2001:2001 /home/station");
        assert_eq!(line(6), "chmod 700 /home/station /home/station/.claude");
        assert_eq!(line(7), "chmod 600 /home/station/.claude/.credentials.json /home/station/.claude.json");
        // No shell anywhere.
        assert!(steps.iter().all(|s| s[0] != "sh" && s[0] != "bash"));
    }

    #[test]
    fn the_stop_command_is_a_direct_pkill_with_a_regex_for_claude_and_the_marker() {
        assert_eq!(stop_command("treadle-run:CLM-12:0123456789abcdef:end"), ["pkill", "-TERM", "-f", "claude -p .*treadle-run:CLM-12:0123456789abcdef:end"]);
    }

    #[test]
    fn a_successful_run_removes_the_sandbox_once() {
        let (_dir, store) = new_store();
        let fake = Fake::answering(done(stream(VALID, "[]", false, "ok")));
        let run = run(&fake, &store, &[]);
        assert_eq!(run.outcome, Outcome::Succeeded);
        assert_eq!(run.result.unwrap()["verdict"], "feasible");
        assert_eq!(run.model.as_deref(), Some("claude-sonnet-5-5"));
        assert!(run.denials.is_empty());
        assert_eq!(fake.removed(), vec![run.sandbox.clone()]);
        // create first, remove last.
        let calls = fake.calls();
        assert!(matches!(calls.first(), Some(Call::Create(spec)) if spec.name == run.sandbox && spec.source_repo.to_str() == Some("/srv/repo")));
        assert_eq!(calls.last(), Some(&Call::Remove(run.sandbox.clone())));
        // The setup ran as root, in order, then Claude as the restricted uid in the clone, with HOME set.
        assert_eq!(execs_of(&fake, ExecUser::Root), setup_commands(2001, "/srv/repo"));
        let claude = calls.iter().find_map(|c| match c {
            Call::Exec { user: ExecUser::Uid(2001), env, workdir, argv, name } => Some((env.clone(), workdir.clone(), argv.clone(), name.clone())),
            _ => None,
        });
        let (env, workdir, argv, name) = claude.unwrap();
        assert_eq!(env, vec![("HOME".to_string(), "/home/station".to_string())]);
        assert_eq!(workdir.as_deref(), Some("/srv/repo"));
        assert_eq!(name, run.sandbox);
        assert_eq!(&argv[..2], ["claude", "-p"]);
        assert!(argv[2].contains(PROMPT_TEXT) && argv[2].contains("Judge the issue.") && !argv[2].contains("name: triage"));
    }

    #[test]
    fn a_timeout_signals_claude_inside_then_removes_the_sandbox() {
        let (_dir, store) = new_store();
        let fake = Fake::answering(Err(SandboxError::TimedOut));
        let run = run(&fake, &store, &[]);
        assert!(reason(&run).contains("timed out"));
        let calls = fake.calls();
        let n = calls.len();
        let Call::Exec { user, argv, name, .. } = &calls[n - 2] else { panic!("{calls:?}") };
        assert_eq!((*user, name), (ExecUser::Root, &run.sandbox));
        assert_eq!(&argv[..3], ["pkill", "-TERM", "-f"]);
        assert!(argv[3].starts_with("claude -p .*treadle-run:CLM-12:") && argv[3].ends_with(":end"));
        // The marker in the pattern is the one in Claude's prompt.
        let prompt = execs_of(&fake, ExecUser::Uid(2001)).remove(0)[2].clone();
        assert!(prompt.contains(argv[3].strip_prefix("claude -p .*").unwrap()));
        assert_eq!(calls[n - 1], Call::Remove(run.sandbox.clone()));
        // Nothing else waited on the sandbox after the timeout.
        assert_eq!(execs_of(&fake, ExecUser::Uid(2001)).len(), 1);
    }

    #[test]
    fn an_exec_failure_still_removes_the_sandbox() {
        let (_dir, store) = new_store();
        let fake = Fake::answering(Err(SandboxError::Failed("sbx cannot be run: gone".into())));
        let run = run(&fake, &store, &[]);
        assert!(reason(&run).contains("sbx cannot be run"));
        assert_eq!(fake.removed(), vec![run.sandbox.clone()]);
    }

    #[test]
    fn exit_125_is_the_sandbox_gone_only_when_the_listing_agrees() {
        let (_dir, store) = new_store();
        // Not listed: it is gone.
        let gone = Fake::answering(Err(SandboxError::NotFound));
        let run1 = run(&gone, &store, &[]);
        assert!(reason(&run1).contains("gone"), "{}", reason(&run1));
        assert!(gone.calls().contains(&Call::List(run1.sandbox.clone())));
        assert_eq!(gone.removed(), vec![run1.sandbox.clone()]);

        // Listed: the sandbox exists, so 125 was the command's own answer; no stop signal is sent.
        let (_dir2, store2) = new_store();
        let mut here = Fake::answering(Err(SandboxError::NotFound));
        here.lists_what_is_asked = true;
        let run2 = run(&here, &store2, &[]);
        let text = reason(&run2);
        assert!(text.contains("125") && !text.contains("gone"), "{text}");
        assert!(execs_of(&here, ExecUser::Root).iter().all(|a| a[0] != "pkill"));
        assert_eq!(here.removed(), vec![run2.sandbox.clone()]);
    }

    #[test]
    fn a_panic_in_parsing_still_removes_the_sandbox() {
        let (_dir, store) = new_store();
        let fake = Fake::answering(done(stream(VALID, "[]", false, "ok")));
        let issue = key();
        let panics = |_: &str| -> Result<StreamResult, String> { panic!("the parser blew up on: MODEL-TEXT") };
        let run = run_with(&fake, &store, &cfg(), &job(&issue, NONE), &|| 7, &panics);
        let text = reason(&run);
        assert!(text.contains("internal error") && !text.contains("MODEL-TEXT"), "{text}");
        assert_eq!(fake.removed(), vec![run.sandbox.clone()]);
        assert_eq!(store.attempts().len(), 1);
    }

    #[test]
    fn a_setup_failure_removes_the_sandbox_and_never_runs_claude() {
        let (_dir, store) = new_store();
        let mut fake = Fake::answering(done(stream(VALID, "[]", false, "ok")));
        fake.setup_fails_at = Some((2, 1));
        let run = run(&fake, &store, &[]);
        let text = reason(&run);
        assert!(text.contains("setup") && text.contains("step 2") && text.contains("cp"), "{text}");
        assert!(!text.contains("boom"));
        assert!(execs_of(&fake, ExecUser::Uid(2001)).is_empty());
        assert_eq!(fake.removed(), vec![run.sandbox.clone()]);
    }

    #[test]
    fn a_removal_error_is_recorded_and_never_turns_a_failure_into_success() {
        let (_dir, store) = new_store();
        let mut fake = Fake::answering(Err(SandboxError::Failed("sbx cannot be run: gone".into())));
        fake.remove = Err(SandboxError::Failed("rm hung".into()));
        let failed = run(&fake, &store, &[]);
        assert!(matches!(failed.outcome, Outcome::Failed { .. }));

        let mut fine = Fake::answering(done(stream(VALID, "[]", false, "ok")));
        fine.remove = Err(SandboxError::Failed("rm hung".into()));
        let succeeded = run(&fine, &store, &[]);
        assert_eq!(succeeded.outcome, Outcome::Succeeded);

        let attempts = store.attempts();
        assert!(attempts[0].detail.contains("removal failed") && attempts[0].detail.contains("rm hung"), "{}", attempts[0].detail);
        assert_eq!(attempts[0].outcome, "failed");
        assert!(attempts[1].detail.contains("rm hung"));
    }

    #[test]
    fn a_denied_tool_makes_the_run_failed_even_with_a_valid_result() {
        let (_dir, store) = new_store();
        let fake = Fake::answering(done(stream(VALID, r#"[{"tool_name":"Write"}]"#, false, "ok")));
        let run = run(&fake, &store, &[]);
        assert!(reason(&run).contains("Write"));
        assert_eq!(run.denials, vec!["Write".to_string()]);
        assert!(run.result.is_none());
        assert_eq!(store.attempts()[0].outcome, "failed");
    }

    #[test]
    fn a_missing_or_invalid_result_is_failed() {
        let (_dir, store) = new_store();
        let missing = run(&Fake::answering(done(stream("null", "[]", false, "just words"))), &store, &[]);
        assert!(reason(&missing).contains("no structured result"), "{}", reason(&missing));
        let invalid = run(&Fake::answering(done(stream(r#"{"verdict":"maybe"}"#, "[]", false, "ok"))), &store, &[]);
        assert!(reason(&invalid).contains("invalid result"), "{}", reason(&invalid));
        assert!(invalid.result.is_none());
    }

    #[test]
    fn a_login_error_and_a_nonzero_exit_keep_their_outcomes() {
        let (_dir, store) = new_store();
        let signed_out = "{\"type\":\"result\",\"is_error\":true,\"api_error\":\"no_credential\",\"result\":\"x\"}\n".to_string();
        assert_eq!(run(&Fake::answering(done(signed_out)), &store, &[]).outcome, Outcome::LoginError);
        let nonzero = Ok(ExecOutput { status: 3, stdout: stream(VALID, "[]", false, "ok"), stderr: String::new() });
        assert!(reason(&run(&Fake::answering(nonzero), &store, &[])).contains("code 3"));
    }

    #[test]
    fn a_station_without_a_validator_fails_before_any_sandbox_is_made() {
        let (_dir, store) = new_store();
        let fake = Fake::answering(done(stream(VALID, "[]", false, "ok")));
        let issue = key();
        let planner = StationJob { station: Station::Planner, ..job(&issue, NONE) };
        let run = run_station(&fake, &store, &cfg(), &planner, &|| 1);
        assert!(reason(&run).contains("no validator"));
        assert!(fake.calls().is_empty());
        assert_eq!(run.sandbox, "");
        assert_eq!(store.attempts().len(), 1);
    }

    #[test]
    fn an_identifier_that_cannot_be_a_sandbox_name_fails_before_any_sandbox_is_made() {
        let (_dir, store) = new_store();
        let fake = Fake::answering(done(stream(VALID, "[]", false, "ok")));
        let issue = IssueKey { repo: "o/r".into(), identifier: "CLM-1;rm -rf".into() };
        let run = run_station(&fake, &store, &cfg(), &job(&issue, NONE), &|| 1);
        assert!(matches!(run.outcome, Outcome::Failed { .. }));
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn two_runs_get_distinct_sandbox_names() {
        let (_dir, store) = new_store();
        let a = run(&Fake::answering(done(stream(VALID, "[]", false, "ok"))), &store, &[]);
        let b = run(&Fake::answering(done(stream(VALID, "[]", false, "ok"))), &store, &[]);
        assert_ne!(a.sandbox, b.sandbox);
        for name in [&a.sandbox, &b.sandbox] {
            assert!(name.starts_with("treadle-triage-clm-12-"), "{name}");
            assert!(name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'), "{name}");
        }
    }

    #[test]
    fn stale_treadle_sandboxes_are_removed_at_startup_and_others_are_left() {
        let mut fake = Fake::answering(done(String::new()));
        fake.listing = vec!["p0-claude".into(), "treadle-triage-clm-1-aaaa".into(), "p0-codex".into(), "treadle-triage-clm-2-bbbb".into()];
        let removed = remove_stale(&fake);
        assert_eq!(removed, vec!["treadle-triage-clm-1-aaaa".to_string(), "treadle-triage-clm-2-bbbb".to_string()]);
        assert_eq!(fake.removed(), removed);
        assert_eq!(fake.calls()[0], Call::List("treadle-".into()));
    }

    #[test]
    fn the_attempt_row_has_provider_model_station_and_no_prompt_text() {
        let (_dir, store) = new_store();
        let secrets = [SECRET.to_string()];
        // A success, a failure whose text quotes the secret and the prompt, and a denial.
        run(&Fake::answering(done(stream(VALID, "[]", false, &format!("{PROMPT_TEXT} {SECRET}")))), &store, &secrets);
        run(&Fake::answering(done(stream("null", "[]", true, &format!("failed: {SECRET} {SECRET}")))), &store, &secrets);
        run(&Fake::answering(done(stream(VALID, r#"[{"tool_name":"Bash"}]"#, false, "ok"))), &store, &secrets);
        run(&Fake::answering(Err(SandboxError::Failed(format!("odd {SECRET}")))), &store, &secrets);

        let attempts = store.attempts();
        assert_eq!(attempts.len(), 4);
        let first = &attempts[0];
        assert_eq!(
            (first.repo.as_str(), first.issue.as_str(), first.station.as_str(), first.provider.as_str(), first.outcome.as_str()),
            ("o/r", "CLM-12", "triage", "claude", "succeeded")
        );
        assert_eq!(first.model.as_deref(), Some("claude-sonnet-5-5"));
        assert!(first.sandbox.starts_with("treadle-triage-clm-12-"));
        assert_eq!((first.started_at, first.ended_at), (105, 110));
        for a in &attempts {
            for column in [&a.repo, &a.issue, &a.station, &a.provider, &a.sandbox, &a.outcome, &a.detail] {
                assert!(!column.contains(PROMPT_TEXT) && !column.contains(SECRET) && !column.contains("Judge the issue"), "{column}");
            }
            assert!(a.model.as_deref().is_none_or(|m| !m.contains(SECRET)));
            assert!(a.detail.chars().count() <= 400);
        }
        assert_eq!(attempts[1].outcome, "failed");
    }
}
