//! Runs the check command with a timeout and bounded output capture.

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use super::signals;
use crate::error::{CtxError, Result};

/// Kept from each end of the output. Compilers report the root cause first,
/// test runners summarize last; only the middle of a huge log is expendable.
const KEEP_BYTES: usize = 4 * 1024 * 1024;

pub struct RunResult {
    /// `None` when the process was killed.
    pub exit_code: Option<i32>,
    pub success: bool,
    pub timed_out: bool,
    /// Stopped because this process was asked to terminate.
    pub interrupted: bool,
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

    let buffer = Arc::new(Mutex::new(Log::default()));
    let (done, drained) = mpsc::channel();
    if let Some(pipe) = child.stdout.take() {
        capture(pipe, buffer.clone(), done.clone());
    }
    if let Some(pipe) = child.stderr.take() {
        capture(pipe, buffer.clone(), done.clone());
    }
    drop(done);

    let end = wait(&mut child, timeout)?;
    if !matches!(end, End::Exited(_)) {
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

    let bytes = std::mem::take(&mut *buffer.lock().unwrap()).into_bytes();
    let status = match &end {
        End::Exited(status) => Some(status),
        _ => None,
    };
    Ok(RunResult {
        exit_code: status.and_then(|s| s.code()),
        success: status.is_some_and(|s| s.success()),
        timed_out: matches!(end, End::TimedOut),
        interrupted: matches!(end, End::Interrupted),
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

enum End {
    Exited(ExitStatus),
    TimedOut,
    Interrupted,
}

fn wait(child: &mut Child, timeout: Duration) -> Result<End> {
    let started = Instant::now();
    let mut pause = Duration::from_millis(1);
    loop {
        let status = child
            .try_wait()
            .map_err(|e| CtxError::io("cannot wait for command", e))?;
        if let Some(status) = status {
            return Ok(End::Exited(status));
        }
        if signals::received() {
            return Ok(End::Interrupted);
        }
        if started.elapsed() >= timeout {
            return Ok(End::TimedOut);
        }
        thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}

/// The first and last [`KEEP_BYTES`] of a stream.
#[derive(Default)]
struct Log {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    dropped: bool,
}

impl Log {
    fn push(&mut self, bytes: &[u8]) {
        let room = (KEEP_BYTES - self.head.len()).min(bytes.len());
        self.head.extend_from_slice(&bytes[..room]);
        self.tail.extend(&bytes[room..]);
        let excess = self.tail.len().saturating_sub(KEEP_BYTES);
        self.dropped |= excess > 0;
        self.tail.drain(..excess);
    }

    fn into_bytes(self) -> Vec<u8> {
        let mut out = self.head;
        if self.dropped {
            out.extend_from_slice(b"\n[... output omitted ...]\n");
            // The tail starts mid-line; half a path would name a wrong file.
            out.extend(self.tail.into_iter().skip_while(|b| *b != b'\n'));
        } else {
            out.extend(self.tail);
        }
        out
    }
}

fn capture(mut pipe: impl Read + Send + 'static, buffer: Arc<Mutex<Log>>, done: mpsc::Sender<()>) {
    thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        while let Ok(n @ 1..) = pipe.read(&mut chunk) {
            buffer.lock().unwrap().push(&chunk[..n]);
        }
        let _ = done.send(());
    });
}

/// Remove escape sequences. A carriage return that rewinds the line, as
/// progress bars do, becomes a line break so it cannot fuse unrelated text.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\n' {
                            out.push(c); // unterminated: do not eat the log
                            break;
                        }
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                // Two- and three-byte forms such as `ESC ( B` from `tput sgr0`.
                Some(' '..='/') => while chars.next().is_some_and(|c| (' '..='/').contains(&c)) {},
                _ => {}
            },
            '\r' if matches!(chars.peek(), Some('\r' | '\n')) => {}
            '\r' => out.push('\n'),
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
        assert_eq!(strip_ansi("\u{1b}[31m\u{1b}(Bsrc/b.ts"), "src/b.ts");
        assert_eq!(strip_ansi("1/2\r2/2\rdone\r\r\nx"), "1/2\n2/2\ndone\nx");
        assert_eq!(strip_ansi("\u{1b}]0;title\nkept"), "\nkept");
    }

    #[test]
    fn long_output_keeps_both_ends() {
        let mut log = Log::default();
        log.push(b"first\n");
        let filler = b"0123456789abcde\n".repeat(4096);
        for _ in 0..(3 * KEEP_BYTES / filler.len()) {
            log.push(&filler);
        }
        log.push(b"last\n");
        let out = log.into_bytes();
        assert!(out.starts_with(b"first\n") && out.ends_with(b"\nlast\n"));
        assert!(out.len() < 2 * KEEP_BYTES + 64);
        let text = String::from_utf8(out).unwrap();
        let whole = |l: &str| l.is_empty() || l.len() == 15 || l.starts_with('[');
        let odd = text.lines().filter(|l| !whole(l)).count();
        assert_eq!(odd, 3, "first, last, and the cut end of the head");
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
