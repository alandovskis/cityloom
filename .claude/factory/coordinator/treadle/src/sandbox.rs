//! The sandbox interface and its `sbx` implementation. `Sbx` builds the
//! `sbx` argument vectors and reads the answers; a `CommandRunner` runs them,
//! so tests use a recording fake and never touch a real sandbox.

// The runner uses the interface; the binary reaches the runner only once Task 8 wires the CLI.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// What a sandbox is created from and with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxSpec {
    pub name: String,
    pub source_repo: PathBuf,
    pub cpus: u32,
    pub memory: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Who a command runs as. `Uid` is passed as the decimal number: `sbx exec -u`
/// does not find a user created at run time by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecUser {
    Root,
    Uid(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxError {
    NotFound,
    TimedOut,
    Failed(String),
}

pub trait Sandbox {
    fn create(&self, spec: &SandboxSpec) -> Result<(), SandboxError>;
    /// Runs `argv` in the sandbox. `env` values are visible in the host process
    /// list for the lifetime of the `sbx` process; that is acceptable only
    /// because `filtered_env` passes non-secret variables. A secret must never
    /// be put here. `workdir` is the directory inside the sandbox.
    fn exec(
        &self,
        name: &str,
        user: ExecUser,
        env: &[(String, String)],
        workdir: Option<&str>,
        argv: &[String],
        timeout: Duration,
    ) -> Result<ExecOutput, SandboxError>;
    /// Removes a sandbox; one that is already gone is not an error.
    fn remove(&self, name: &str) -> Result<(), SandboxError>;
    fn list_named(&self, prefix: &str) -> Result<Vec<String>, SandboxError>;
}

/// Runs a program with an argument vector (no shell) and a hard timeout.
pub trait CommandRunner {
    fn run(&self, program: &str, args: &[String], stdin: Option<&str>, timeout: Duration) -> Result<ExecOutput, SandboxError>;
}

/// The real runner: spawns the program and kills it (and its process group) at the timeout.
pub struct Process;

impl CommandRunner for Process {
    fn run(&self, program: &str, args: &[String], stdin: Option<&str>, timeout: Duration) -> Result<ExecOutput, SandboxError> {
        let mut command = Command::new(program);
        command.args(args).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Its own process group, so the timeout can stop the program's children too.
        command.process_group(0);
        let mut child = command.spawn().map_err(|e| SandboxError::Failed(format!("{program} cannot be run: {e}")))?;
        let pid = child.id() as libc::pid_t;

        // Every pipe is served from its own thread, so a full pipe never blocks the program.
        let writer = child.stdin.take().zip(stdin).map(|(mut pipe, text)| {
            let text = text.to_string();
            thread::spawn(move || {
                // The program may exit without reading; that is its answer, not ours.
                let _ = pipe.write_all(text.as_bytes());
            })
        });
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());

        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() >= deadline => break None,
                Ok(None) => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(SandboxError::Failed(format!("waiting for {program}: {e}"))),
            }
        };
        let Some(status) = status else {
            // SAFETY: kill(2) on the group this call created; no memory is touched.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
            let _ = child.kill();
            let _ = child.wait();
            return Err(SandboxError::TimedOut);
        };
        // The program is gone, but a child of it may still hold a pipe open. Wait a
        // little for the ends, then keep what was read and stop the leftovers.
        let drain_deadline = Instant::now() + DRAIN_GRACE;
        let (stdout, out_done) = (stdout.bytes, stdout.done);
        let (stderr, err_done) = (stderr.bytes, stderr.done);
        let finished = [out_done, err_done].iter().all(|done| done.recv_timeout(drain_deadline.saturating_duration_since(Instant::now())).is_ok());
        if !finished {
            // SAFETY: kill(2) on the group this call created; no memory is touched.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
        drop(writer);
        let text = |bytes: Arc<Mutex<Vec<u8>>>| String::from_utf8_lossy(&bytes.lock().unwrap_or_else(|e| e.into_inner())).into_owned();
        // A signal gives no code; -1 keeps it distinct from a command's own statuses.
        Ok(ExecOutput { status: status.code().unwrap_or(-1), stdout: text(stdout), stderr: text(stderr) })
    }
}

/// How long after the program exits its output pipes may stay open.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// A pipe being read on a thread: what has arrived so far, and a signal at its end.
struct Drain {
    bytes: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<()>,
}

/// Reads a pipe to its end on a thread.
fn drain<T: Read + Send + 'static>(pipe: Option<T>) -> Drain {
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let (sender, done) = mpsc::channel();
    let shared = Arc::clone(&bytes);
    thread::spawn(move || {
        if let Some(mut pipe) = pipe {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                shared.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&chunk[..n]);
            }
        }
        let _ = sender.send(());
    });
    Drain { bytes, done }
}

/// The longest `sbx create` may take (it may pull an image); `ls` and `rm` are quick.
const CREATE_TIMEOUT: Duration = Duration::from_secs(600);
const QUICK_TIMEOUT: Duration = Duration::from_secs(60);

/// `sbx` exits 125 when it could not run the command, for example no such sandbox.
const SBX_COULD_NOT_RUN: i32 = 125;

/// What a failed `sbx` verb says: the verb, its status and (trimmed) stderr.
fn failure(verb: &str, output: &ExecOutput) -> String {
    let stderr = output.stderr.trim();
    if stderr.is_empty() { format!("sbx {verb} exited {}", output.status) } else { format!("sbx {verb} exited {}: {stderr}", output.status) }
}

pub struct Sbx<R: CommandRunner> {
    runner: R,
}

impl<R: CommandRunner> Sbx<R> {
    pub fn new(runner: R) -> Sbx<R> {
        Sbx { runner }
    }

    fn sbx(&self, args: &[&str], timeout: Duration) -> Result<ExecOutput, SandboxError> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        self.runner.run("sbx", &args, None, timeout)
    }

    /// Runs an `sbx` verb that has no answer but success.
    fn succeeds(&self, args: &[&str], timeout: Duration) -> Result<(), SandboxError> {
        let output = self.sbx(args, timeout)?;
        if output.status == 0 { Ok(()) } else { Err(SandboxError::Failed(failure(args[0], &output))) }
    }
}

impl<R: CommandRunner> Sandbox for Sbx<R> {
    fn create(&self, spec: &SandboxSpec) -> Result<(), SandboxError> {
        let (cpus, source) = (spec.cpus.to_string(), spec.source_repo.to_string_lossy());
        // No `--publish`: a sandbox never opens a port on the host.
        let args = [
            "create",
            "claude",
            &source,
            "--clone",
            "--name",
            &spec.name,
            "--skills",
            "off",
            "--static-mcp",
            "none",
            "--cpus",
            &cpus,
            "--memory",
            &spec.memory,
            "--no-progress",
        ];
        self.succeeds(&args, CREATE_TIMEOUT)
    }

    fn exec(
        &self,
        name: &str,
        user: ExecUser,
        env: &[(String, String)],
        workdir: Option<&str>,
        argv: &[String],
        timeout: Duration,
    ) -> Result<ExecOutput, SandboxError> {
        let mut args = vec![
            "exec".to_string(),
            "--user".to_string(),
            match user {
                ExecUser::Root => "root".to_string(),
                ExecUser::Uid(uid) => uid.to_string(),
            },
        ];
        for (key, value) in env {
            args.push("--env".into());
            args.push(format!("{key}={value}"));
        }
        if let Some(dir) = workdir {
            args.push("--workdir".into());
            args.push(dir.into());
        }
        args.push(name.into());
        args.extend(argv.iter().cloned());
        let output = self.runner.run("sbx", &args, None, timeout)?;
        if output.status == SBX_COULD_NOT_RUN { Err(SandboxError::NotFound) } else { Ok(output) }
    }

    fn remove(&self, name: &str) -> Result<(), SandboxError> {
        let error = match self.succeeds(&["rm", "--force", name], QUICK_TIMEOUT) {
            Ok(()) => return Ok(()),
            Err(error @ (SandboxError::Failed(_) | SandboxError::TimedOut)) => error,
            Err(other) => return Err(other),
        };
        // sbx has no stable "not found" text; ask the listing instead of guessing at it.
        // A removal that failed or hung is a removal only if the sandbox is gone.
        if self.list_named(name)?.iter().any(|n| n == name) { Err(error) } else { Ok(()) }
    }

    fn list_named(&self, prefix: &str) -> Result<Vec<String>, SandboxError> {
        let output = self.sbx(&["ls", "--format", "json"], QUICK_TIMEOUT)?;
        if output.status != 0 {
            return Err(SandboxError::Failed(failure("ls", &output)));
        }
        // No sandboxes may print nothing or `null` rather than `[]`.
        let listing: Vec<serde_json::Value> = if output.stdout.trim().is_empty() {
            Vec::new()
        } else {
            serde_json::from_str::<Option<Vec<_>>>(&output.stdout)
                .map_err(|e| SandboxError::Failed(format!("sbx ls gave no listing: {e}")))?
                .unwrap_or_default()
        };
        Ok(listing.iter().filter_map(|s| s["name"].as_str()).filter(|n| n.starts_with(prefix)).map(str::to_string).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    /// Program, arguments and stdin of one call.
    type Call = (String, Vec<String>, Option<String>);

    /// Records every call and answers from a queue.
    struct Fake {
        calls: RefCell<Vec<Call>>,
        answers: RefCell<VecDeque<Result<ExecOutput, SandboxError>>>,
    }

    impl Fake {
        fn new(answers: Vec<Result<ExecOutput, SandboxError>>) -> Fake {
            Fake { calls: RefCell::default(), answers: RefCell::new(answers.into()) }
        }
    }

    impl CommandRunner for &Fake {
        fn run(&self, program: &str, args: &[String], stdin: Option<&str>, _timeout: Duration) -> Result<ExecOutput, SandboxError> {
            self.calls.borrow_mut().push((program.to_string(), args.to_vec(), stdin.map(str::to_string)));
            self.answers.borrow_mut().pop_front().expect("an unexpected extra call")
        }
    }

    fn out(status: i32, stdout: &str, stderr: &str) -> Result<ExecOutput, SandboxError> {
        Ok(ExecOutput { status, stdout: stdout.into(), stderr: stderr.into() })
    }

    fn strings(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    /// A real `sbx ls --format json` listing (0.55.0), plus a sandbox of ours.
    const LISTING: &str = r#"[
  {"name": "p0-claude", "id": "c08d23b5-bd17-4b75-9280-23d7cb5a060f", "agent": "claude", "status": "running",
   "last_used_at": "2026-12-04T01:56:58.660926Z", "cpus": 2, "memory": "4g", "memory_mib": 4096, "created_at": "2026-12-03T12:42:41Z"},
  {"name": "p0-codex", "id": "1db7d790-8bb0-4b2d-a24a-0183478f26af", "agent": "codex", "status": "stopped",
   "last_used_at": "2026-12-03T13:08:54.793777Z", "cpus": 2, "memory": "4g", "memory_mib": 4096, "created_at": "2026-12-03T12:43:08Z"},
  {"name": "treadle-clm-12", "id": "x", "agent": "claude", "status": "running"}
]"#;

    #[test]
    fn create_uses_the_fixed_flags_and_never_publishes_a_port() {
        let fake = Fake::new(vec![out(0, "", "")]);
        let spec = SandboxSpec { name: "treadle-clm-12".into(), source_repo: "/src/repo".into(), cpus: 4, memory: "8g".into() };
        Sbx::new(&fake).create(&spec).unwrap();
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].0, "sbx");
        assert_eq!(
            calls[0].1,
            strings(&[
                "create",
                "claude",
                "/src/repo",
                "--clone",
                "--name",
                "treadle-clm-12",
                "--skills",
                "off",
                "--static-mcp",
                "none",
                "--cpus",
                "4",
                "--memory",
                "8g",
                "--no-progress"
            ])
        );
        assert!(!calls[0].1.iter().any(|a| a == "-p" || a == "--publish"));
    }

    #[test]
    fn a_failing_create_is_failed_with_the_error_text() {
        let fake = Fake::new(vec![out(1, "", "no space\n")]);
        let spec = SandboxSpec { name: "n".into(), source_repo: "/r".into(), cpus: 1, memory: "1g".into() };
        assert_eq!(Sbx::new(&fake).create(&spec), Err(SandboxError::Failed("sbx create exited 1: no space".into())));
    }

    #[test]
    fn exec_passes_user_by_number_and_env_by_flag_never_in_argv_text() {
        let fake = Fake::new(vec![out(0, "hi", ""), out(0, "", "")]);
        let sbx = Sbx::new(&fake);
        let env = vec![("GIT_AUTHOR_NAME".to_string(), "treadle".to_string())];
        let result = sbx.exec("n", ExecUser::Uid(1001), &env, Some("/work"), &strings(&["git", "status"]), Duration::from_secs(5)).unwrap();
        assert_eq!(result, ExecOutput { status: 0, stdout: "hi".into(), stderr: String::new() });
        sbx.exec("n", ExecUser::Root, &[], None, &strings(&["id"]), Duration::from_secs(5)).unwrap();
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].1, strings(&["exec", "--user", "1001", "--env", "GIT_AUTHOR_NAME=treadle", "--workdir", "/work", "n", "git", "status"]));
        assert_eq!(calls[1].1, strings(&["exec", "--user", "root", "n", "id"]));
        // The variable's value is only ever the right-hand side of an --env pair.
        for (_, args, stdin) in calls.iter() {
            assert_eq!(stdin, &None);
            for (i, a) in args.iter().enumerate() {
                if a.contains("treadle") && a != "GIT_AUTHOR_NAME=treadle" {
                    panic!("the value leaks into argv text at {i}: {a}");
                }
            }
        }
    }

    #[test]
    fn exec_exit_125_is_not_found_and_a_timeout_is_timed_out() {
        let fake = Fake::new(vec![out(125, "", "no such sandbox"), Err(SandboxError::TimedOut), out(7, "", "boom")]);
        let sbx = Sbx::new(&fake);
        let run = || sbx.exec("n", ExecUser::Root, &[], None, &strings(&["x"]), Duration::from_secs(1));
        assert_eq!(run(), Err(SandboxError::NotFound));
        assert_eq!(run(), Err(SandboxError::TimedOut));
        // The command's own status is data, not an error.
        assert_eq!(run().unwrap().status, 7);
    }

    #[test]
    fn remove_forces_and_names_the_sandbox() {
        let fake = Fake::new(vec![out(0, "", "")]);
        Sbx::new(&fake).remove("n").unwrap();
        assert_eq!(fake.calls.borrow()[0].1, strings(&["rm", "--force", "n"]));
    }

    #[test]
    fn remove_of_a_missing_sandbox_is_ok() {
        // rm fails, and the listing no longer holds the name.
        let fake = Fake::new(vec![out(1, "", "sandbox not found"), out(0, LISTING, "")]);
        assert_eq!(Sbx::new(&fake).remove("gone"), Ok(()));
    }

    #[test]
    fn remove_that_fails_while_the_sandbox_exists_is_failed() {
        let fake = Fake::new(vec![out(1, "", "in use"), out(0, LISTING, "")]);
        assert_eq!(Sbx::new(&fake).remove("p0-claude"), Err(SandboxError::Failed("sbx rm exited 1: in use".into())));
    }

    #[test]
    fn remove_that_times_out_is_ok_only_if_the_sandbox_is_gone() {
        let fake = Fake::new(vec![Err(SandboxError::TimedOut), out(0, LISTING, "")]);
        assert_eq!(Sbx::new(&fake).remove("p0-claude"), Err(SandboxError::TimedOut));
        let fake = Fake::new(vec![Err(SandboxError::TimedOut), out(0, "[]", "")]);
        assert_eq!(Sbx::new(&fake).remove("p0-claude"), Ok(()));
    }

    #[test]
    fn list_named_takes_null_or_nothing_as_an_empty_list() {
        for text in ["null", "", "  \n"] {
            let fake = Fake::new(vec![out(0, text, "")]);
            assert_eq!(Sbx::new(&fake).list_named("t").unwrap(), Vec::<String>::new(), "{text:?}");
        }
    }

    #[test]
    fn a_failure_names_the_verb_and_status_even_without_stderr() {
        let spec = SandboxSpec { name: "n".into(), source_repo: "/r".into(), cpus: 1, memory: "1g".into() };
        assert_eq!(Sbx::new(&Fake::new(vec![out(2, "", "")])).create(&spec), Err(SandboxError::Failed("sbx create exited 2".into())));
        assert_eq!(Sbx::new(&Fake::new(vec![out(2, "", " bad\n")])).create(&spec), Err(SandboxError::Failed("sbx create exited 2: bad".into())));
    }

    #[test]
    fn list_named_returns_only_the_prefix() {
        let fake = Fake::new(vec![out(0, LISTING, ""), out(0, "[]", "")]);
        let sbx = Sbx::new(&fake);
        assert_eq!(sbx.list_named("treadle-").unwrap(), vec!["treadle-clm-12".to_string()]);
        assert_eq!(sbx.list_named("treadle-").unwrap(), Vec::<String>::new());
        assert_eq!(fake.calls.borrow()[0].1, strings(&["ls", "--format", "json"]));
    }

    #[test]
    fn list_named_rejects_output_that_is_not_a_listing() {
        let fake = Fake::new(vec![out(0, "not json", "")]);
        assert!(matches!(Sbx::new(&fake).list_named("t"), Err(SandboxError::Failed(_))));
    }

    #[test]
    fn process_captures_output_status_and_stdin() {
        let result = Process.run("sh", &strings(&["-c", "cat; echo err >&2; exit 3"]), Some("in"), Duration::from_secs(10)).unwrap();
        assert_eq!(result, ExecOutput { status: 3, stdout: "in".into(), stderr: "err\n".into() });
    }

    #[test]
    fn process_does_not_deadlock_on_large_output() {
        let result = Process.run("sh", &strings(&["-c", "head -c 1000000 /dev/zero; head -c 1000000 /dev/zero >&2"]), None, Duration::from_secs(20)).unwrap();
        assert_eq!((result.stdout.len(), result.stderr.len()), (1_000_000, 1_000_000));
    }

    #[test]
    fn process_kills_at_the_timeout_including_its_children() {
        let started = Instant::now();
        // The shell's child holds the pipes open; the group kill must reach it.
        let result = Process.run("sh", &strings(&["-c", "sleep 30 & sleep 30"]), None, Duration::from_millis(300));
        assert_eq!(result, Err(SandboxError::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
    }

    #[test]
    fn process_returns_when_a_child_keeps_the_pipes_open_after_the_program_exits() {
        let started = Instant::now();
        let result = Process.run("sh", &strings(&["-c", "sleep 30 & echo hi"]), None, Duration::from_secs(20)).unwrap();
        assert_eq!((result.status, result.stdout.as_str()), (0, "hi\n"));
        assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_missing_program_is_failed() {
        assert!(matches!(Process.run("treadle-no-such-program", &[], None, Duration::from_secs(1)), Err(SandboxError::Failed(_))));
    }
}
