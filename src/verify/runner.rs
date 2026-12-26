//! Runs the check command with a timeout and bounded output capture.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{CtxError, Result};

const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

pub struct RunResult {
    /// `None` when the process was killed.
    pub exit_code: Option<i32>,
    pub success: bool,
    pub timed_out: bool,
    /// Interleaved stdout and stderr with ANSI escapes removed.
    pub output: String,
}

pub fn run(root: &Path, cmd: &str, timeout: Duration) -> Result<RunResult> {
    let mut command = shell(cmd);
    command
        .current_dir(root)
        .env("NO_COLOR", "1")
        .env("CARGO_TERM_COLOR", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| CtxError::io(format!("cannot run '{cmd}'"), e))?;

    let buffer = Arc::new(Mutex::new(Vec::new()));
    let (done, drained) = mpsc::channel();
    if let Some(pipe) = child.stdout.take() {
        capture(pipe, buffer.clone(), done.clone());
    }
    if let Some(pipe) = child.stderr.take() {
        capture(pipe, buffer.clone(), done.clone());
    }
    drop(done);

    let status = wait(&mut child, timeout)?;
    let timed_out = status.is_none();
    if timed_out {
        kill_tree(&mut child);
        let _ = child.wait();
    }
    // The pipes close with the last writer. A background process left behind
    // by the command must not keep us waiting forever.
    let deadline = Instant::now() + Duration::from_secs(2);
    for _ in 0..2 {
        let left = deadline.saturating_duration_since(Instant::now());
        if drained.recv_timeout(left).is_err() {
            break;
        }
    }

    let bytes = std::mem::take(&mut *buffer.lock().unwrap());
    Ok(RunResult {
        exit_code: status.and_then(|s| s.code()),
        success: status.is_some_and(|s| s.success()),
        timed_out,
        output: strip_ansi(&String::from_utf8_lossy(&bytes)),
    })
}

#[cfg(unix)]
fn shell(cmd: &str) -> Command {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new("sh");
    // Own process group, so a timeout can kill everything the shell started.
    c.arg("-c").arg(cmd).process_group(0);
    c
}

#[cfg(not(unix))]
fn shell(cmd: &str) -> Command {
    let mut c = Command::new("cmd");
    c.arg("/C").arg(cmd);
    c
}

#[cfg(unix)]
fn kill_tree(child: &mut Child) {
    // SAFETY: plain syscall. The child has not been reaped yet, so its pid,
    // which is also its process group id, cannot have been reused.
    unsafe {
        libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill_tree(child: &mut Child) {
    let _ = child.kill();
}

fn wait(child: &mut Child, timeout: Duration) -> Result<Option<ExitStatus>> {
    let started = Instant::now();
    let mut pause = Duration::from_millis(1);
    loop {
        let status = child
            .try_wait()
            .map_err(|e| CtxError::io("cannot wait for command", e))?;
        if status.is_some() {
            return Ok(status);
        }
        if started.elapsed() >= timeout {
            return Ok(None);
        }
        thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}

fn capture(
    mut pipe: impl Read + Send + 'static,
    buffer: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Sender<()>,
) {
    thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        while let Ok(n @ 1..) = pipe.read(&mut chunk) {
            let mut buffer = buffer.lock().unwrap();
            // Past the cap keep draining, so the command never blocks on us.
            let room = MAX_OUTPUT_BYTES.saturating_sub(buffer.len());
            buffer.extend_from_slice(&chunk[..n.min(room)]);
        }
        let _ = done.send(());
    });
}

/// Remove CSI and OSC escape sequences and carriage returns.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {}
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_escapes() {
        let s = "\u{1b}[1;31merror\u{1b}[0m: \u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{7}\r\n";
        assert_eq!(strip_ansi(s), "error: link\n");
    }

    #[cfg(unix)]
    #[test]
    fn captures_output_and_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let r = run(
            dir.path(),
            "echo out; echo err >&2; exit 3",
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(r.exit_code, Some(3));
        assert!(r.output.contains("out") && r.output.contains("err"));
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_the_whole_group() {
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let r = run(
            dir.path(),
            "sleep 30 | sleep 30",
            Duration::from_millis(200),
        )
        .unwrap();
        assert!(r.timed_out && !r.success);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
