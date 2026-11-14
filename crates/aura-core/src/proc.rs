//! Child processes with hard timeouts. Every child gets its own process group, so a timeout
//! (or the end of a probe) kills the whole tree, and every child is waited on (reaped).
//! The environment is passed through unchanged; aura reads no secret itself.

use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// At most this many bytes of a stream are kept.
pub const MAX_CAPTURE: usize = 1 << 20;

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub elapsed: Duration,
}

impl Output {
    pub fn success(&self) -> bool {
        !self.timed_out && self.code == Some(0)
    }
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// Spawn `argv` in a new process group. stdin is null.
pub fn command(argv: &[String]) -> Command {
    let mut c = Command::new(&argv[0]);
    c.args(&argv[1..]).process_group(0);
    c
}

/// SIGKILL the whole process group led by `pid`. Safe to call on an already-gone group.
pub fn kill_group(pid: u32) {
    // SAFETY: killpg only sends a signal; a stale pid yields ESRCH, which is ignored.
    unsafe {
        libc::killpg(pid as libc::pid_t, libc::SIGKILL);
    }
}

/// Does a process with this pid still exist (zombies count)?
pub fn pid_exists(pid: u32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

fn drain<R: Read + Send + 'static>(mut r: R) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if kept.len() < MAX_CAPTURE {
                        let take = n.min(MAX_CAPTURE - kept.len());
                        kept.extend_from_slice(&buf[..take]);
                    }
                }
            }
        }
        kept
    })
}

/// Run to completion or kill the group at `timeout`. Always reaps.
pub fn run(argv: &[String], timeout: Duration) -> std::io::Result<Output> {
    let started = Instant::now();
    let mut child = command(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    let out_h = drain(child.stdout.take().expect("piped"));
    let err_h = drain(child.stderr.take().expect("piped"));
    let mut timed_out = false;
    let status = loop {
        match child.try_wait()? {
            Some(s) => break s,
            None if started.elapsed() >= timeout => {
                timed_out = true;
                kill_group(pid);
                break child.wait()?;
            }
            None => thread::sleep(Duration::from_millis(10)),
        }
    };
    // Stragglers that inherited the pipes would keep the drain threads alive.
    kill_group(pid);
    Ok(Output {
        code: status.code(),
        signal: status.signal(),
        stdout: out_h.join().unwrap_or_default(),
        stderr: err_h.join().unwrap_or_default(),
        timed_out,
        elapsed: started.elapsed(),
    })
}

/// Wait up to `grace` for a child to exit by itself. Returns the status if it did.
pub fn wait_grace(child: &mut Child, grace: Duration) -> Option<std::process::ExitStatus> {
    let t = Instant::now();
    loop {
        if let Ok(Some(s)) = child.try_wait() {
            return Some(s);
        }
        if t.elapsed() >= grace {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(s: &str) -> Vec<String> {
        vec!["/bin/sh".into(), "-c".into(), s.into()]
    }

    #[test]
    fn captures_output_and_code() {
        let o = run(&sh("echo hi; echo err >&2; exit 3"), Duration::from_secs(5)).unwrap();
        assert_eq!(o.stdout_text().trim(), "hi");
        assert_eq!(o.code, Some(3));
        assert!(!o.timed_out);
    }

    #[test]
    fn timeout_kills_the_group_including_grandchildren() {
        let o = run(&sh("sleep 30 & sleep 30"), Duration::from_millis(300)).unwrap();
        assert!(o.timed_out);
        assert!(o.elapsed < Duration::from_secs(5));
    }
}
