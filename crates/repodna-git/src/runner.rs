//! A hardened runner for Git commands.
//!
//! RepoDNA only *reads* repositories, and repositories can be hostile: a `.git/config`
//! shipped inside an archive or a shared directory could configure commands that Git
//! would execute. Every invocation therefore:
//!
//! * disables `core.fsmonitor` (which can run an arbitrary command during `status`),
//! * never runs text-conversion filters or external diff drivers (`--no-textconv`,
//!   `--no-ext-diff` on history commands),
//! * disables the `ext::` and `file://` transports,
//! * never prompts for credentials (`GIT_TERMINAL_PROMPT=0`) or takes optional locks
//!   (`GIT_OPTIONAL_LOCKS=0`, so read-only commands never write the index),
//! * ignores environment variables that redirect Git to another repository,
//! * enforces a timeout and honors cancellation, killing the process if needed.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use repodna_core::CancellationToken;

use crate::error::GitError;

/// Configuration overrides applied to every Git invocation.
const HARDENING: &[&str] = &[
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.untrackedCache=false",
    "-c",
    "core.quotePath=false",
    "-c",
    "i18n.logOutputEncoding=UTF-8",
    "-c",
    "log.showSignature=false",
    "-c",
    "color.ui=never",
    "-c",
    "core.pager=cat",
    "-c",
    "protocol.ext.allow=never",
    "-c",
    "protocol.file.allow=never",
];

/// Environment variables that could point Git at a different repository or object store.
const REDIRECTING_VARIABLES: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_EXTERNAL_DIFF",
    "GIT_SSH_COMMAND_ON_CLONE",
];

/// Default timeout for one Git command.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Maximum captured standard-error bytes.
const MAX_STDERR: usize = 16 * 1024;

/// How often a running command's deadline and cancellation are checked.
const WATCH_INTERVAL: Duration = Duration::from_millis(20);

/// Keep at most MAX_STDERR diagnostic bytes while reading to EOF.
///
/// Stopping reads after the capture budget would leave Git's stderr pipe full,
/// potentially blocking an otherwise completed command until the timeout.
fn capture_stderr(mut input: impl Read) -> Vec<u8> {
    let mut captured = Vec::new();
    let mut buffer = [0_u8; 8 * 1024];
    loop {
        match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                let available = MAX_STDERR.saturating_sub(captured.len()).min(read);
                captured.extend_from_slice(&buffer[..available]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    captured
}

/// Runs Git commands safely.
#[derive(Debug, Clone)]
pub struct GitRunner {
    program: PathBuf,
    version: String,
    timeout: Duration,
    local_objects_only: bool,
}

impl GitRunner {
    /// Finds Git on `PATH` (or at `$REPODNA_GIT`) and records its version.
    pub fn detect() -> Result<Self, GitError> {
        let program =
            std::env::var_os("REPODNA_GIT").map_or_else(|| PathBuf::from("git"), PathBuf::from);
        let output = Command::new(&program)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .map_err(|_| GitError::NotInstalled)?;
        if !output.status.success() {
            return Err(GitError::NotInstalled);
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let version = text
            .trim()
            .strip_prefix("git version ")
            .unwrap_or(text.trim())
            .to_owned();
        Ok(Self {
            program,
            version,
            timeout: DEFAULT_TIMEOUT,
            local_objects_only: false,
        })
    }

    /// The Git version string, e.g. `2.43.0`.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Returns a runner with a different per-command timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Restricts Git commands to objects already available to the local object
    /// store. Missing promisor objects cannot trigger an implicit fetch.
    #[must_use]
    pub fn with_local_objects_only(mut self) -> Self {
        self.local_objects_only = true;
        self
    }

    fn command(&self, repo: Option<&Path>, args: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        if let Some(repo) = repo {
            command.arg("-C").arg(repo);
        }
        command.args(HARDENING).args(args);
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_PAGER", "cat")
            .env("PAGER", "cat")
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if self.local_objects_only {
            // Modern Git avoids even attempting a fetch. The empty transport
            // allowlist also blocks every Git transport on older versions.
            command
                .env("GIT_NO_LAZY_FETCH", "1")
                .env("GIT_ALLOW_PROTOCOL", "");
        }
        for variable in REDIRECTING_VARIABLES {
            command.env_remove(variable);
        }
        command
    }

    /// Runs a command and returns its standard output.
    pub fn output(
        &self,
        repo: &Path,
        args: &[&str],
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, GitError> {
        let mut output = Vec::new();
        self.stream(Some(repo), args, cancel, |reader| {
            reader.read_to_end(&mut output).map_err(GitError::Io)?;
            Ok(())
        })?;
        Ok(output)
    }

    /// Runs a command and returns its trimmed standard output as text.
    pub fn text(
        &self,
        repo: &Path,
        args: &[&str],
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let bytes = self.output(repo, args, cancel)?;
        Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
    }

    /// Runs a command outside any repository (e.g. `clone`).
    pub fn run_global(&self, args: &[&str], cancel: &CancellationToken) -> Result<(), GitError> {
        self.stream(None, args, cancel, |reader| {
            std::io::copy(reader, &mut std::io::sink()).map_err(GitError::Io)?;
            Ok(())
        })
    }

    /// Runs a command and passes its standard output to `consume` as it is produced.
    ///
    /// A watchdog thread kills the process when the timeout elapses or `cancel` is
    /// triggered, which ends the stream; the error then reports why.
    pub fn stream<F>(
        &self,
        repo: Option<&Path>,
        args: &[&str],
        cancel: &CancellationToken,
        consume: F,
    ) -> Result<(), GitError>
    where
        F: FnOnce(&mut dyn BufRead) -> Result<(), GitError>,
    {
        self.stream_with_input(repo, args, None, cancel, consume)
    }

    /// Like [`GitRunner::stream`], but writes `input` to the command's standard input from
    /// a separate thread (so large inputs and outputs cannot deadlock on full pipes).
    pub fn stream_with_input<F>(
        &self,
        repo: Option<&Path>,
        args: &[&str],
        input: Option<Vec<u8>>,
        cancel: &CancellationToken,
        consume: F,
    ) -> Result<(), GitError>
    where
        F: FnOnce(&mut dyn BufRead) -> Result<(), GitError>,
    {
        cancel.check().map_err(|_| GitError::Cancelled)?;
        let description = describe(args);
        let mut command = self.command(repo, args);
        if input.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                GitError::NotInstalled
            } else {
                GitError::Io(error)
            }
        })?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let writer = match (input, child.stdin.take()) {
            (Some(input), Some(mut stdin)) => Some(thread::spawn(move || {
                // A closed pipe only means the process exited early; its status reports why.
                let _ = std::io::Write::write_all(&mut stdin, &input);
            })),
            _ => None,
        };
        let stderr_reader = thread::spawn(move || {
            let captured = stderr.map(capture_stderr).unwrap_or_default();
            String::from_utf8_lossy(&captured).into_owned()
        });

        let child = Arc::new(Mutex::new(child));
        let timed_out = Arc::new(AtomicBool::new(false));
        // Dropping `done` wakes the watchdog at once, so finishing never waits on its timer.
        let (done, finished) = mpsc::channel::<()>();
        let watchdog = {
            let child = Arc::clone(&child);
            let timed_out = Arc::clone(&timed_out);
            let cancel = cancel.clone();
            let deadline = Instant::now() + self.timeout;
            thread::spawn(move || {
                loop {
                    let expired = Instant::now() >= deadline;
                    if expired || cancel.is_cancelled() {
                        timed_out.store(expired, Ordering::SeqCst);
                        if let Ok(mut child) = child.lock() {
                            let _ = child.kill();
                        }
                        return;
                    }
                    if !matches!(
                        finished.recv_timeout(WATCH_INTERVAL),
                        Err(RecvTimeoutError::Timeout)
                    ) {
                        return;
                    }
                }
            })
        };

        let consumed = match stdout {
            Some(stdout) => {
                let mut reader = BufReader::new(stdout);
                let result = consume(&mut reader);
                if result.is_ok() {
                    // A consumer may intentionally read only a prefix. Drain what remains
                    // so the child cannot block writing to an unread stdout pipe.
                    std::io::copy(&mut reader, &mut std::io::sink())
                        .map(|_| ())
                        .map_err(GitError::Io)
                } else {
                    result
                }
            }
            None => Ok(()),
        };
        if consumed.is_err() {
            // A parser failure means the remaining output should not be consumed.
            // Stop Git before waiting, otherwise a full stdout pipe can deadlock.
            if let Ok(mut process) = child.lock() {
                let _ = process.kill();
            }
        }
        let status = wait(&child);
        drop(done);
        let _ = watchdog.join();
        if let Some(writer) = writer {
            let _ = writer.join();
        }
        let stderr = stderr_reader.join().unwrap_or_default();

        if cancel.is_cancelled() {
            return Err(GitError::Cancelled);
        }
        if timed_out.load(Ordering::SeqCst) {
            return Err(GitError::Timeout {
                command: description,
            });
        }
        let status = status?;
        // Preserve the parser's error when Git was stopped because its consumer failed.
        consumed?;
        if !status.success() {
            return Err(GitError::from_failure(
                &description,
                status.code(),
                &stderr,
                repo,
            ));
        }
        Ok(())
    }
}

/// Waits for the command to exit. Its output has ended by now, so it is usually exiting
/// already: check again quickly at first, then less often.
fn wait(child: &Arc<Mutex<Child>>) -> Result<std::process::ExitStatus, GitError> {
    let mut pause = Duration::from_millis(1);
    loop {
        {
            let mut guard = child
                .lock()
                .map_err(|_| GitError::Parse("process lock poisoned".to_owned()))?;
            if let Some(status) = guard.try_wait().map_err(GitError::Io)? {
                return Ok(status);
            }
        }
        thread::sleep(pause);
        pause = (pause * 2).min(WATCH_INTERVAL);
    }
}

/// A privacy-safe command name for diagnostics.
///
/// Git arguments can contain remote URLs, local paths, configuration secrets,
/// or user-selected revisions. Never copy any of them into error messages.
/// Recognize only a fixed set of literal Git subcommand names.
fn describe(args: &[&str]) -> String {
    const COMMANDS: &[&str] = &[
        "archive",
        "blame",
        "branch",
        "cat-file",
        "check-attr",
        "check-ignore",
        "check-ref-format",
        "clone",
        "config",
        "describe",
        "diff",
        "diff-tree",
        "fetch",
        "for-each-ref",
        "init",
        "log",
        "ls-files",
        "ls-remote",
        "ls-tree",
        "merge-base",
        "name-rev",
        "remote",
        "rev-list",
        "rev-parse",
        "shortlog",
        "show",
        "show-ref",
        "status",
        "symbolic-ref",
        "tag",
        "update-ref",
        "version",
    ];
    let mut index = 0;
    while let Some(&argument) = args.get(index) {
        match argument {
            "-c" | "-C" | "--git-dir" | "--work-tree" => index += 2,
            "--no-pager" | "--bare" | "--literal-pathspecs" => index += 1,
            arg if arg.starts_with("--git-dir=")
                || arg.starts_with("--work-tree=")
                || arg.starts_with("--config-env=") =>
            {
                index += 1;
            }
            arg if COMMANDS.contains(&arg) => return format!("git {arg}"),
            arg if arg.starts_with('-') => index += 1,
            _ => break,
        }
    }
    "git command".to_owned()
}

/// Rejects values that Git could interpret as options when passed as revisions.
pub fn validate_revision(revision: &str) -> Result<(), GitError> {
    if revision.is_empty()
        || revision.starts_with('-')
        || revision.chars().any(|c| c.is_control() || c == ' ')
    {
        return Err(GitError::InvalidRevision(revision.to_owned()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_testkit::{GitRepo, git_available};

    #[test]
    fn local_object_policy_is_scoped_to_opted_in_git_commands() {
        let runner = GitRunner {
            program: PathBuf::from("git"),
            version: String::new(),
            timeout: DEFAULT_TIMEOUT,
            local_objects_only: false,
        };
        let offline = runner.clone().with_local_objects_only();
        let diff = offline.command(None, &["diff"]);
        let transport = diff
            .get_envs()
            .find(|(name, _)| *name == "GIT_ALLOW_PROTOCOL");
        let lazy_fetch = diff
            .get_envs()
            .find(|(name, _)| *name == "GIT_NO_LAZY_FETCH");
        assert_eq!(transport.and_then(|(_, value)| value), Some("".as_ref()));
        assert_eq!(lazy_fetch.and_then(|(_, value)| value), Some("1".as_ref()));
        assert!(
            runner
                .command(None, &["clone"])
                .get_envs()
                .all(|(name, _)| name != "GIT_ALLOW_PROTOCOL" && name != "GIT_NO_LAZY_FETCH")
        );
    }

    #[test]
    fn detects_git_and_runs_commands() {
        if !git_available() {
            return;
        }
        let runner = GitRunner::detect().unwrap();
        assert!(runner.version().chars().next().unwrap().is_ascii_digit());
        let repo = GitRepo::new();
        repo.write("a.txt", "hi");
        repo.commit("init", "A", "a@example.invalid", "2024-01-01T00:00:00Z");
        let head = runner
            .text(
                repo.path(),
                &["rev-parse", "HEAD"],
                &CancellationToken::new(),
            )
            .unwrap();
        assert_eq!(head.len(), 40);
    }

    #[test]
    fn reports_failures_with_context() {
        if !git_available() {
            return;
        }
        let runner = GitRunner::detect().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let error = runner
            .text(
                dir.path(),
                &["rev-parse", "HEAD"],
                &CancellationToken::new(),
            )
            .unwrap_err();
        assert!(matches!(error, GitError::NotARepository(_)), "{error:?}");
    }

    #[test]
    fn honors_cancellation() {
        if !git_available() {
            return;
        }
        let runner = GitRunner::detect().unwrap();
        let token = CancellationToken::new();
        token.cancel();
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            runner.text(dir.path(), &["--version"], &token),
            Err(GitError::Cancelled)
        ));
    }

    /// A Git alias that sleeps without holding the output pipes (the shell replaces itself
    /// with `sleep` after redirecting them), so killing Git ends the command's output at once.
    #[cfg(unix)]
    const PAUSE: [&str; 3] = ["-c", "alias.pause=!exec sleep 3 >/dev/null 2>&1", "pause"];

    #[cfg(unix)]
    #[test]
    fn stops_commands_that_run_too_long() {
        if !git_available() {
            return;
        }
        let runner = GitRunner::detect()
            .unwrap()
            .with_timeout(Duration::from_millis(200));
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let result = runner.text(dir.path(), &PAUSE, &CancellationToken::new());
        assert!(
            matches!(result, Err(GitError::Timeout { .. })),
            "{result:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn stops_running_commands_when_cancelled() {
        if !git_available() {
            return;
        }
        let runner = GitRunner::detect().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let token = CancellationToken::new();
        let canceller = {
            let token = token.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(200));
                token.cancel();
            })
        };
        let started = Instant::now();
        let result = runner.text(dir.path(), &PAUSE, &token);
        canceller.join().unwrap();
        assert!(matches!(result, Err(GitError::Cancelled)), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn validates_revisions() {
        assert!(validate_revision("v1.0.0").is_ok());
        assert!(validate_revision("HEAD~3").is_ok());
        assert!(validate_revision("--output=/tmp/x").is_err());
        assert!(validate_revision("a b").is_err());
        assert!(validate_revision("").is_err());
    }

    #[test]
    fn early_stdout_consumers_do_not_block_git_or_hide_parser_errors() {
        if !git_available() {
            return;
        }
        let repo = GitRepo::new();
        repo.write("large.txt", "x".repeat(512 * 1024));
        repo.commit(
            "large file",
            "Ada",
            "ada@example.invalid",
            "2024-01-01T00:00:00Z",
        );
        let runner = GitRunner::detect()
            .unwrap()
            .with_timeout(Duration::from_secs(5));
        let cancel = CancellationToken::new();
        let args = ["show", "HEAD:large.txt"];

        // A callback that reads nothing must also allow Git to exit normally.
        runner
            .stream(Some(repo.path()), &args, &cancel, |_reader| Ok(()))
            .unwrap();

        runner
            .stream(Some(repo.path()), &args, &cancel, |reader| {
                let mut prefix = [0_u8; 8];
                reader.read_exact(&mut prefix).map_err(GitError::Io)?;
                assert_eq!(&prefix, b"xxxxxxxx");
                Ok(())
            })
            .unwrap();

        let failure = runner.stream(Some(repo.path()), &args, &cancel, |_reader| {
            Err(GitError::Parse("parser stopped early".to_owned()))
        });
        assert!(
            matches!(failure, Err(GitError::Parse(message)) if message == "parser stopped early"),
            "original parser error should be preserved"
        );
    }

    #[test]
    fn captures_only_bounded_stderr_but_drains_the_entire_stream() {
        let size = MAX_STDERR * 32;
        let mut reader = std::io::Cursor::new(vec![b'X'; size]);
        let result = capture_stderr(&mut reader);
        assert_eq!(result.len(), MAX_STDERR);
        assert!(result.iter().all(|byte| *byte == b'X'));
        assert_eq!(reader.position(), size as u64);
    }

    #[test]
    fn descriptions_never_include_user_supplied_git_arguments() {
        assert_eq!(
            describe(&[
                "clone",
                "--depth",
                "1",
                "https://token@example.com/r.git",
                "dest"
            ]),
            "git clone"
        );
        assert_eq!(
            describe(&[
                "-c",
                "http.extraHeader=Authorization:Bearer confidential-token",
                "clone",
                "--",
                "alice:password@github.example:private/repo",
                "/private/checkout"
            ]),
            "git clone"
        );
        assert_eq!(
            describe(&["show", "HEAD:private/path", "--format=secret-value"]),
            "git show"
        );
        assert_eq!(
            describe(&[
                "-c",
                "alias.secret=!do-something",
                "unknown-command",
                "secret"
            ]),
            "git command"
        );
        assert_eq!(describe(&["-c", "secret"]), "git command");
        assert_eq!(describe(&[]), "git command");
    }
}
