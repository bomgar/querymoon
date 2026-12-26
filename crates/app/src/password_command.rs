//! Runs the command of a `password = { command = [...] }` source (decision
//! record 0050) and returns what it prints. What it printed never appears in
//! errors or logs.

use querymoon_nvim::discovery::{SearchContext, is_executable_file, tool_path};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;

/// Long enough for a login in the browser.
pub const TIMEOUT: Duration = Duration::from_mins(5);

/// How long an ended command's output is still read. A browser it started may
/// keep the pipes open for as long as it runs.
const DRAIN: Duration = Duration::from_millis(500);

/// How long a stopped command may take to clean up before it is killed.
const GRACE: Duration = Duration::from_secs(2);

/// More output than any token has.
const MAX_OUTPUT: usize = 64 * 1024;

/// How much of the end of stderr an error shows.
const MAX_SHOWN: usize = 1000;

/// Where and how a command runs.
#[derive(Debug, Clone)]
pub struct Launch {
    path: OsString,
    home: PathBuf,
    /// The connection's directory: where the command runs (the home directory
    /// while it does not exist), and what a relative program path starts from.
    pub(crate) dir: PathBuf,
    timeout: Duration,
}

impl Launch {
    /// Runs in `dir` with the app's `PATH`, extended with well-known
    /// directories (a desktop launcher's is short).
    #[must_use]
    pub fn new(path_var: Option<OsString>, home: &Path, dir: PathBuf) -> Self {
        Self {
            path: tool_path(&SearchContext {
                configured: None,
                path_var,
                home: Some(home.to_path_buf()),
            }),
            home: home.to_path_buf(),
            dir: if dir.is_dir() {
                dir
            } else {
                home.to_path_buf()
            },
            timeout: TIMEOUT,
        }
    }

    /// The executable a program name or path stands for.
    fn resolve(&self, program: &str) -> Result<PathBuf, String> {
        if program.contains('/') {
            let path = self
                .dir
                .join(crate::paths::expand_home(program, &self.home));
            return if is_executable_file(&path) {
                Ok(path)
            } else {
                Err(format!(
                    "the password command {} is not an executable file",
                    path.display()
                ))
            };
        }
        std::env::split_paths(&self.path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(program))
            .find(|path| is_executable_file(path))
            .ok_or_else(|| {
                format!(
                    "the password command {program} was not found in {}",
                    self.path.display()
                )
            })
    }
}

/// Reads `pipe` to its end, keeping the last `keep` bytes.
async fn collect(pipe: Option<impl AsyncRead + Unpin>, buffer: &Mutex<Vec<u8>>, keep: usize) {
    let Some(mut pipe) = pipe else { return };
    let mut chunk = [0; 4096];
    while let Ok(n @ 1..) = pipe.read(&mut chunk).await {
        let mut buffer = buffer.lock().unwrap_or_else(PoisonError::into_inner);
        buffer.extend_from_slice(&chunk[..n]);
        let excess = buffer.len().saturating_sub(keep);
        buffer.drain(..excess);
    }
}

/// The end of what a command wrote to stderr, as a suffix for an error.
fn shown(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(MAX_SHOWN);
    let tail: String = text.chars().skip(skip).collect();
    match (tail.is_empty(), skip) {
        (true, _) => String::new(),
        (false, 0) => format!(": {tail}"),
        (false, _) => format!(": …{tail}"),
    }
}

/// Ends a command and what it started (it has a process group of its own):
/// asks first, so it can clean up.
async fn stop(child: &mut Child) {
    let group = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(rustix::process::Pid::from_raw);
    let signal = |signal| {
        if let Some(group) = group {
            // Fails only when nothing is left of it.
            let _ = rustix::process::kill_process_group(group, signal);
        }
    };
    signal(rustix::process::Signal::TERM);
    let ended = async {
        let _ = child.wait().await;
        // What it started may take longer, or ignore the signal.
        while group.is_some_and(|g| rustix::process::test_kill_process_group(g).is_ok()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    if tokio::time::timeout(GRACE, ended).await.is_err() {
        signal(rustix::process::Signal::KILL);
        let _ = child.wait().await;
    }
}

/// Runs `command` (program and arguments, no shell) until it ends, `cancel`
/// resolves or it takes too long; returns its trimmed output.
///
/// # Errors
///
/// It cannot be started, failed (with its exit status and stderr), printed
/// nothing usable, was cancelled or took too long.
pub async fn run(
    command: &[String],
    launch: &Launch,
    mut cancel: oneshot::Receiver<()>,
) -> Result<String, String> {
    let (program, args) = command
        .split_first()
        .ok_or("the password command is empty")?;
    if cancel.try_recv().is_ok() {
        return Err(crate::tokens::CANCELLED.into());
    }
    let mut child = Command::new(launch.resolve(program)?)
        .args(args)
        .env("PATH", &launch.path)
        .current_dir(&launch.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot run the password command {program}: {e}"))?;

    let (stdout, stderr) = (Mutex::default(), Mutex::default());
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let reading = async {
        tokio::join!(
            // One more than allowed tells that it was too much.
            collect(out, &stdout, MAX_OUTPUT + 1),
            collect(err, &stderr, MAX_OUTPUT),
        );
    };
    tokio::pin!(reading);
    let deadline = tokio::time::sleep(launch.timeout);
    tokio::pin!(deadline);
    let mut read = false;
    let status = loop {
        tokio::select! {
            status = child.wait() => {
                break status.map_err(|e| format!("the password command {program} failed: {e}"))?;
            }
            () = &mut reading, if !read => read = true,
            _ = &mut cancel => {
                stop(&mut child).await;
                return Err(crate::tokens::CANCELLED.into());
            }
            () = &mut deadline => {
                stop(&mut child).await;
                let stderr = stderr.lock().unwrap_or_else(PoisonError::into_inner);
                return Err(format!(
                    "the password command {program} did not finish within {} seconds{}",
                    launch.timeout.as_secs(),
                    shown(&stderr)
                ));
            }
        }
    };
    if !read {
        let _ = tokio::time::timeout(DRAIN, &mut reading).await;
    }
    let stderr = stderr.lock().unwrap_or_else(PoisonError::into_inner);
    if !status.success() {
        return Err(format!(
            "the password command {program} failed ({status}){}",
            shown(&stderr)
        ));
    }
    let stdout = stdout.lock().unwrap_or_else(PoisonError::into_inner);
    if stdout.len() > MAX_OUTPUT {
        return Err(format!(
            "the password command {program} printed too much for a password"
        ));
    }
    // The decoding error is dropped: it could quote the output.
    let password = std::str::from_utf8(&stdout)
        .map_err(|_| format!("the password command {program} printed something that is not text"))?
        .trim();
    if password.is_empty() {
        return Err(format!(
            "the password command {program} printed no password{}",
            shown(&stderr)
        ));
    }
    Ok(password.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn launch(dir: &Path) -> Launch {
        Launch::new(None, dir, dir.to_path_buf())
    }

    fn sh(script: &str) -> Vec<String> {
        ["sh", "-c", script].map(str::to_owned).to_vec()
    }

    async fn run_in(dir: &Path, command: &[String]) -> Result<String, String> {
        let (_cancel, cancelled) = oneshot::channel();
        run(command, &launch(dir), cancelled).await
    }

    async fn run_sh(script: &str) -> Result<String, String> {
        run_in(&std::env::temp_dir(), &sh(script)).await
    }

    #[tokio::test]
    async fn trimmed_output_is_the_password() {
        assert_eq!(
            run_sh("echo; echo '  to ken '; echo note >&2").await,
            Ok("to ken".into())
        );
        // Arguments are passed as they are: no shell.
        let literal = ["echo", "$HOME", "a  b"].map(str::to_owned);
        assert_eq!(
            run_in(&std::env::temp_dir(), &literal).await,
            Ok("$HOME a  b".into())
        );
    }

    #[tokio::test]
    async fn failures_show_status_and_stderr_but_never_the_output() {
        let err = run_sh("echo s3cret; echo 'session expired' >&2; exit 3")
            .await
            .unwrap_err();
        assert!(err.contains("exit status: 3"), "{err}");
        assert!(err.ends_with(": session expired"), "{err}");
        assert!(!err.contains("s3cret"), "{err}");
        let err = run_sh("echo why >&2").await.unwrap_err();
        assert!(err.contains("printed no password: why"), "{err}");
        let err = run_sh(r"printf 's3cret\377'").await.unwrap_err();
        assert!(err.contains("not text") && !err.contains("s3cret"), "{err}");
        let err = run_sh("head -c 70000 /dev/zero | tr '\\0' x")
            .await
            .unwrap_err();
        assert!(err.contains("too much") && err.len() < 200, "{err}");
        let err = run_in(&std::env::temp_dir(), &[]).await.unwrap_err();
        assert!(err.contains("empty"), "{err}");
    }

    #[test]
    fn only_the_end_of_a_long_stderr_is_shown() {
        assert_eq!(shown(b" \n"), "");
        let text = format!("{}end", "ä".repeat(2000));
        let shown = shown(text.as_bytes());
        assert!(shown.starts_with(": …ä") && shown.ends_with("end"));
        assert_eq!(shown.chars().count(), MAX_SHOWN + 3);
    }

    #[tokio::test]
    async fn programs_are_found_beyond_path_and_next_to_the_connection() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let connection = dir.path().join("connection");
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::create_dir_all(&connection).unwrap();
        for link in [home.join(".local/bin/my-cli"), connection.join("token")] {
            std::os::unix::fs::symlink("/bin/sh", link).unwrap();
        }
        let launch = Launch::new(Some("/nowhere:relative".into()), &home, connection.clone());
        for program in ["my-cli", "~/.local/bin/my-cli", "./token"] {
            let command = [program, "-c", "pwd; command -v my-cli"].map(str::to_owned);
            let (_cancel, cancelled) = oneshot::channel();
            let output = run(&command, &launch, cancelled).await.unwrap();
            let (cwd, found) = output.split_once('\n').unwrap();
            // It runs in the connection's directory, with the extended PATH.
            assert!(cwd.ends_with("/connection"), "{cwd}");
            assert!(found.ends_with("/.local/bin/my-cli"), "{found}");
        }
        for (program, expected) in [
            ("no-such-cli", "no-such-cli was not found in /nowhere"),
            ("./missing", "missing is not an executable file"),
            ("~/", "is not an executable file"),
        ] {
            let err = launch.resolve(program).unwrap_err();
            assert!(err.contains(expected), "{err}");
        }
        // An unsaved connection has no directory yet.
        std::fs::remove_dir_all(&connection).unwrap();
        let launch = Launch::new(None, &home, connection);
        let (_cancel, cancelled) = oneshot::channel();
        let output = run(&sh("pwd"), &launch, cancelled).await.unwrap();
        assert!(output.ends_with("/home"), "{output}");
    }

    #[tokio::test]
    async fn a_program_left_running_does_not_delay_the_password() {
        // Like a browser: started by the command, it keeps its output open.
        let started = Instant::now();
        assert_eq!(run_sh("sleep 20 & echo token").await, Ok("token".into()));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// Waits for `path` and returns the process id written there.
    async fn pid_in(path: &Path) -> rustix::process::Pid {
        loop {
            if let Some(pid) = std::fs::read_to_string(path)
                .ok()
                .filter(|text| text.ends_with('\n'))
                .and_then(|text| text.trim().parse().ok())
            {
                return rustix::process::Pid::from_raw(pid).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn ends(pid: rustix::process::Pid) {
        for _ in 0..1000 {
            if rustix::process::test_kill_process(pid).is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the process still runs");
    }

    #[tokio::test]
    async fn cancelling_ends_the_command_and_what_it_started() {
        // The second child ignores the request to end; its parent does not.
        for child in [
            "sleep 60 & echo $! > child",
            "(trap '' TERM; echo > ready; while :; do sleep 0.1; done) & \
             until [ -e ready ]; do sleep 0.01; done; echo $! > child",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (cancel, cancelled) = oneshot::channel();
            let launch = launch(dir.path());
            let script = sh(&format!("{child}; echo $$ > parent; wait"));
            let task = tokio::spawn(async move { run(&script, &launch, cancelled).await });
            let child = pid_in(&dir.path().join("child")).await;
            let parent = pid_in(&dir.path().join("parent")).await;
            cancel.send(()).unwrap();
            assert_eq!(task.await.unwrap(), Err(crate::tokens::CANCELLED.into()));
            ends(parent).await;
            ends(child).await;
        }
    }

    #[tokio::test]
    async fn a_command_that_hangs_is_ended() {
        let dir = std::env::temp_dir();
        let launch = Launch {
            timeout: Duration::from_millis(300),
            ..launch(&dir)
        };
        let (_cancel, cancelled) = oneshot::channel();
        // It ignores the request to end, so it is killed.
        let script = sh("trap '' TERM; echo waiting >&2; while :; do sleep 0.1; done");
        let err = run(&script, &launch, cancelled).await.unwrap_err();
        assert!(err.contains("did not finish within 0 seconds"), "{err}");
        assert!(err.ends_with(": waiting"), "{err}");
    }
}
