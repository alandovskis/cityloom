//! The one door commands go through: a `Cmd` is a program and its argument list (never a shell
//! line), run by a `Shell`. `RealShell` spawns; `Recorder` is the test double.

use std::fmt;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// One command to run. `env` values are never printed: `Debug` shows names only.
#[derive(Clone, PartialEq, Eq)]
pub struct Cmd {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env_remove: Vec<String>,
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
    /// Names of environment variables whose values are never logged.
    pub secret_env: Vec<String>,
}

impl Cmd {
    pub fn new(program: &str, args: &[&str], timeout: Duration) -> Cmd {
        Cmd {
            program: program.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: None,
            env_remove: Vec::new(),
            env: Vec::new(),
            timeout,
            secret_env: Vec::new(),
        }
    }
}

impl fmt::Debug for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.env.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("Cmd")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("env_remove", &self.env_remove)
            .field("env_names", &names)
            .field("timeout", &self.timeout)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdOut {
    pub stdout: String,
    pub stderr: String,
    /// `None`: timed out, killed, or could not be run.
    pub status: Option<i32>,
}

pub trait Shell {
    fn run(&self, cmd: &Cmd) -> CmdOut;
}

/// How long after the program exits its output pipes may stay open.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

pub struct RealShell;

struct Drain {
    bytes: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<()>,
}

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

fn text(bytes: &Mutex<Vec<u8>>) -> String {
    String::from_utf8_lossy(&bytes.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
}

fn kill_group(pid: libc::pid_t) {
    // SAFETY: kill(2) on the process group this call created; no memory is touched.
    unsafe { libc::kill(-pid, libc::SIGKILL) };
}

impl Shell for RealShell {
    fn run(&self, cmd: &Cmd) -> CmdOut {
        let mut command = Command::new(&cmd.program);
        command.args(&cmd.args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Its own process group, so a timeout stops the program's children too.
        command.process_group(0);
        if let Some(cwd) = &cmd.cwd {
            command.current_dir(cwd);
        }
        for name in &cmd.env_remove {
            command.env_remove(name);
        }
        for (name, value) in &cmd.env {
            command.env(name, value);
        }
        // A `git` that wants a password must fail, not wait on a terminal.
        command.env("GIT_TERMINAL_PROMPT", "0");
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => return CmdOut { stdout: String::new(), stderr: format!("{} cannot be run: {e}", cmd.program), status: None },
        };
        let pid = child.id() as libc::pid_t;
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let deadline = Instant::now() + cmd.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().or(Some(-1)),
                Ok(None) if Instant::now() >= deadline => break None,
                Ok(None) => thread::sleep(Duration::from_millis(10)),
                Err(_) => break None,
            }
        };
        if status.is_none() {
            kill_group(pid);
            let _ = child.kill();
            let _ = child.wait();
        }
        // A child of the program may still hold a pipe open: wait a little, then stop it.
        let grace = Instant::now() + DRAIN_GRACE;
        let finished = [&stdout.done, &stderr.done].iter().all(|done| done.recv_timeout(grace.saturating_duration_since(Instant::now())).is_ok());
        if !finished {
            kill_group(pid);
        }
        CmdOut { stdout: text(&stdout.bytes), stderr: text(&stderr.bytes), status }
    }
}

/// The test double: records every command, answers from a script in order, and panics on a
/// command nothing was scripted for.
#[cfg(test)]
pub struct Recorder {
    pub calls: std::cell::RefCell<Vec<Cmd>>,
    script: std::cell::RefCell<std::collections::VecDeque<CmdOut>>,
}

#[cfg(test)]
impl Recorder {
    pub fn new(script: Vec<CmdOut>) -> Recorder {
        Recorder { calls: Default::default(), script: std::cell::RefCell::new(script.into()) }
    }

    pub fn ok(stdout: &str) -> CmdOut {
        CmdOut { stdout: stdout.to_string(), stderr: String::new(), status: Some(0) }
    }
}

#[cfg(test)]
impl Shell for Recorder {
    fn run(&self, cmd: &Cmd) -> CmdOut {
        self.calls.borrow_mut().push(cmd.clone());
        self.script.borrow_mut().pop_front().unwrap_or_else(|| panic!("unscripted command: {cmd:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_shell_kills_a_command_that_times_out() {
        let started = Instant::now();
        let out = RealShell.run(&Cmd::new("sleep", &["30"], Duration::from_secs(1)));
        assert_eq!(out.status, None);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn real_shell_kills_the_children_of_a_command_that_times_out() {
        let started = Instant::now();
        // The shell's child holds the pipes; the group kill must free them.
        let out = RealShell.run(&Cmd::new("sh", &["-c", "sleep 30 & wait"], Duration::from_secs(1)));
        assert_eq!(out.status, None);
        assert!(started.elapsed() < Duration::from_millis(1900));
    }

    #[test]
    fn real_shell_removes_the_named_env_vars() {
        // SAFETY: set before the command is spawned; no other test reads this name.
        unsafe { std::env::set_var("TREADLE_SHELL_TEST_GONE", "present") };
        let mut cmd =
            Cmd::new("sh", &["-c", "printf '%s|%s' \"${TREADLE_SHELL_TEST_GONE-unset}\" \"${TREADLE_SHELL_TEST_ADDED-unset}\""], Duration::from_secs(10));
        cmd.env_remove = vec!["TREADLE_SHELL_TEST_GONE".to_string()];
        cmd.env = vec![("TREADLE_SHELL_TEST_ADDED".to_string(), "yes".to_string())];
        let out = RealShell.run(&cmd);
        assert_eq!((out.status, out.stdout.as_str()), (Some(0), "unset|yes"));
    }

    #[test]
    fn real_shell_gives_output_status_and_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Cmd::new("sh", &["-c", "pwd; echo err >&2; exit 3"], Duration::from_secs(10));
        cmd.cwd = Some(dir.path().to_path_buf());
        let out = RealShell.run(&cmd);
        assert_eq!(out.status, Some(3));
        assert_eq!(out.stderr.trim(), "err");
        assert_eq!(std::fs::canonicalize(out.stdout.trim()).unwrap(), std::fs::canonicalize(dir.path()).unwrap());
    }

    #[test]
    fn a_program_that_cannot_be_run_has_no_status() {
        let out = RealShell.run(&Cmd::new("/nonexistent/treadle-program", &[], Duration::from_secs(1)));
        assert_eq!(out.status, None);
        assert!(out.stderr.contains("cannot be run"));
    }

    #[test]
    fn debug_of_a_cmd_never_prints_env_values() {
        let mut cmd = Cmd::new("gh", &["pr", "merge"], Duration::from_secs(1));
        cmd.env = vec![("GH_TOKEN".to_string(), "ghs_SECRET".to_string())];
        cmd.secret_env = vec!["GH_TOKEN".to_string()];
        let shown = format!("{cmd:?}");
        assert!(shown.contains("GH_TOKEN") && !shown.contains("ghs_SECRET"));
    }

    #[test]
    #[should_panic(expected = "unscripted command")]
    fn the_recorder_panics_on_an_unscripted_command() {
        Recorder::new(vec![]).run(&Cmd::new("git", &[], Duration::from_secs(1)));
    }
}
