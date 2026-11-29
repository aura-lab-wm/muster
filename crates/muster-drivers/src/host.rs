//! The child process: its own process group, one task per output stream, one writer task, one
//! waiter that always reaps. Nothing the child prints reaches muster's own stdout or stderr.

use muster_core::rpc::{self, Frame, LineBuf};
use muster_core::{proc, sanitize};
use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

/// One line of the child's stdout.
#[derive(Debug)]
pub enum In {
    Frame(Frame),
    /// A non-empty line that is not a JSON object (a banner, a log line).
    Stray(String),
    /// stdout closed.
    Eof,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Status {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    /// The leader's exit could not be observed before its reap (the unreaped wait failed), so its
    /// process group was NOT signalled: whatever it left running is not confirmed ended.
    pub group_unconfirmed: bool,
}

enum W {
    Data(Vec<u8>),
    CloseStdin,
}

pub struct Host {
    pub pid: u32,
    pub rx: mpsc::Receiver<In>,
    /// Resolves when the child has been reaped.
    pub exit: oneshot::Receiver<Status>,
    w: mpsc::UnboundedSender<W>,
    /// True from the moment the child is reaped, set under this lock BEFORE the reap: a signal
    /// is sent only under it while false, so no numeric pid or group is ever signalled once it may
    /// be reused.
    reaped: Arc<Mutex<bool>>,
    released: bool,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    /// Windows: the child's own Job Object and process handle (killed and closed through these,
    /// never through its pid; the pid cannot be reused while they are held).
    #[cfg(windows)]
    tree: Option<proc::OwnedTree>,
}

const MAX_LINE: usize = 8 << 20;
const STDERR_LINES: usize = 20;

impl Host {
    pub fn spawn(
        argv: &[String],
        cwd: &std::path::Path,
        env: &[(String, String)],
    ) -> std::io::Result<Host> {
        if argv.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "empty command",
            ));
        }
        let mut c = tokio::process::Command::new(&argv[0]);
        c.args(&argv[1..])
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        c.process_group(0);
        #[cfg(target_os = "macos")]
        {
            // Darwin's pipe() and setting FD_CLOEXEC are separate operations. Another
            // thread can spawn this long-lived agent between them, keeping an unrelated
            // command's output pipe open forever. Only the agent's stdio is inherited.
            // SAFETY: sysconf has no pointer arguments. In the post-fork child fcntl is
            // async-signal-safe. Mark (do not close) Rust's exec-error pipe as well.
            let limit = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
            let limit = i32::try_from(limit)
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| std::io::Error::other("cannot determine the descriptor limit"))?;
            unsafe {
                c.pre_exec(move || {
                    for fd in 3..limit {
                        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                    }
                    Ok(())
                });
            }
        }
        #[cfg(windows)]
        // CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | CREATE_SUSPENDED: the child only runs once
        // `proc::contain` has put it in its Job Object (and fails closed if it cannot).
        c.creation_flags(0x0000_0200 | 0x0800_0000 | 0x0000_0004);
        for (k, v) in env {
            c.env(k, v);
        }
        let mut child = c.spawn()?;
        let pid = child.id().unwrap_or(0);
        #[cfg(windows)]
        let tree = {
            let r = match child.raw_handle() {
                Some(h) if pid != 0 => proc::contain_owned(pid, h as isize),
                _ => Err(std::io::Error::other("no process handle to contain")),
            };
            match r {
                Ok(t) => Some(t),
                Err(e) => {
                    let _ = child.start_kill();
                    return Err(e);
                }
            }
        };
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let mut stdin = child.stdin.take().expect("piped");

        let (tx, rx) = mpsc::channel::<In>(256);
        tokio::spawn(async move {
            let mut lb = LineBuf::new(MAX_LINE);
            let mut buf = vec![0u8; 16 * 1024];
            let classify = |line: &[u8]| -> Option<In> {
                match rpc::parse_line(line) {
                    Ok(f) => Some(In::Frame(f)),
                    Err(_) => {
                        let t = String::from_utf8_lossy(line);
                        let t = t.trim();
                        (!t.is_empty()).then(|| In::Stray(sanitize::clean_trunc(t, 200)))
                    }
                }
            };
            loop {
                match stdout.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        for line in lb.push(&buf[..n]) {
                            if let Some(m) = classify(&line) {
                                if tx.send(m).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
            }
            if let Some(tail) = lb.finish() {
                if let Some(m) = classify(&tail) {
                    let _ = tx.send(m).await;
                }
            }
            let _ = tx.send(In::Eof).await;
        });

        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        let st = stderr_tail.clone();
        tokio::spawn(async move {
            let mut lb = LineBuf::new(4096);
            let mut buf = vec![0u8; 4096];
            let push = |line: Vec<u8>| {
                let t = sanitize::mask_secrets(&sanitize::clean_trunc(
                    String::from_utf8_lossy(&line).trim(),
                    300,
                ));
                if t.is_empty() {
                    return;
                }
                let mut q = st.lock().unwrap_or_else(|e| e.into_inner());
                if q.len() >= STDERR_LINES {
                    q.pop_front();
                }
                q.push_back(t);
            };
            loop {
                match stderr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => lb.push(&buf[..n]).into_iter().for_each(push),
                }
            }
            if let Some(t) = lb.finish() {
                push(t);
            }
        });

        let (w, mut wrx) = mpsc::unbounded_channel::<W>();
        tokio::spawn(async move {
            while let Some(m) = wrx.recv().await {
                match m {
                    W::Data(d) => {
                        if stdin.write_all(&d).await.is_err() || stdin.flush().await.is_err() {
                            break;
                        }
                    }
                    W::CloseStdin => break,
                }
            }
            drop(stdin);
        });

        let (etx, exit) = oneshot::channel();
        let reaped = Arc::new(Mutex::new(false));
        let gate = reaped.clone();
        tokio::spawn(async move {
            // the exit is seen first without reaping (the pid stays taken), then reaped under the
            // gate: nothing signals the pid or its group from then on
            let unconfirmed: bool;
            #[cfg(unix)]
            let r = {
                // seen exited and still unreaped: only then does the pid (and so the group) stay
                // the leader's; a failed wait leaves that unknown
                let seen = pid != 0
                    && matches!(
                        tokio::task::spawn_blocking(move || proc::wait_exited_unreaped(pid)).await,
                        Ok(Ok(()))
                    )
                    && !crate::hooks::on(crate::hooks::Hook::UnreapedWaitFails);
                let now = {
                    let mut g = gate.lock().unwrap_or_else(|e| e.into_inner());
                    // the exited leader still holds its pid (seen, not reaped), so its group is
                    // still its own: whatever it left running in it (MCP servers, tools) goes now.
                    // Not seen: no signal by number (fail closed: the group is unconfirmed)
                    if seen && !*g {
                        proc::kill_group(pid);
                    }
                    unconfirmed = pid != 0 && !seen;
                    *g = true;
                    child.try_wait()
                };
                match now {
                    Ok(Some(s)) => Ok(s),
                    _ => child.wait().await,
                }
            };
            // Windows: the Host's own process handle (its tree) keeps the pid from being reused
            // until the Host lets go of it; the kill goes to its own Job object
            #[cfg(not(unix))]
            let r = {
                unconfirmed = false;
                let r = child.wait().await;
                *gate.lock().unwrap_or_else(|e| e.into_inner()) = true;
                r
            };
            let st = match r {
                Ok(s) => Status {
                    code: s.code(),
                    signal: proc::exit_signal(&s),
                    group_unconfirmed: unconfirmed,
                },
                Err(_) => Status {
                    group_unconfirmed: unconfirmed,
                    ..Status::default()
                },
            };
            let _ = etx.send(st);
        });

        Ok(Host {
            pid,
            rx,
            exit,
            w,
            reaped,
            released: false,
            stderr_tail,
            #[cfg(windows)]
            tree,
        })
    }

    /// The child has been waited on; its pid may be reused, so the group is never signalled again.
    pub fn mark_reaped(&mut self) {
        *self.reaped.lock().unwrap_or_else(|e| e.into_inner()) = true;
        let first = !std::mem::replace(&mut self.released, true);
        // Windows: closes its own Job Object (ends any straggler) and process handle; Unix: the
        // group was killed when the leader's exit was seen
        #[cfg(windows)]
        if first {
            drop(self.tree.take());
        }
        #[cfg(unix)]
        let _ = first;
    }

    pub fn write(&self, line: String) {
        let _ = self.w.send(W::Data(line.into_bytes()));
    }

    pub fn close_stdin(&self) {
        let _ = self.w.send(W::CloseStdin);
    }

    /// SIGINT to the child itself (what Ctrl-C does to a foreground agent); on Windows,
    /// Ctrl-Break to its process group.
    pub fn sigint(&self) {
        let reaped = self.reaped.lock().unwrap_or_else(|e| e.into_inner());
        if self.pid != 0 && !*reaped {
            proc::interrupt(self.pid);
        }
    }

    /// SIGKILL the whole process group.
    pub fn kill_group(&self) {
        let reaped = self.reaped.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(unix)]
        if self.pid != 0 && !*reaped {
            proc::kill_group(self.pid);
        }
        // Windows: its own job and process handles, whatever the gate says (they are the
        // child's until the Host drops them; no pid is involved)
        #[cfg(windows)]
        {
            let _ = &reaped;
            if let Some(t) = &self.tree {
                t.kill();
            }
        }
    }

    /// The last lines the child wrote to stderr, joined (already sanitized).
    pub fn stderr_tail(&self) -> String {
        let q = self.stderr_tail.lock().unwrap_or_else(|e| e.into_inner());
        q.iter()
            .rev()
            .take(3)
            .rev()
            .cloned()
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

impl Drop for Host {
    /// Whoever drops a host that was never reaped (a cancelled start, a runtime shut down by a
    /// signal) takes the agent's whole process group with it.
    fn drop(&mut self) {
        self.kill_group();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn the_agent_inherits_only_its_stdio() {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let file = tempfile::tempfile().unwrap();
        // F_DUPFD creates a descriptor without FD_CLOEXEC, as in the window between
        // another thread's pipe() and its fcntl(). Holding it removes all scheduling luck.
        let fd = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 100) };
        assert!(fd >= 100);
        // SAFETY: the successful duplicate is owned by this test.
        let held = unsafe { OwnedFd::from_raw_fd(fd) };
        let argv = vec![
            "python3".to_string(), "-c".to_string(),
            "import os, sys\ntry: os.fstat(int(sys.argv[1]))\nexcept OSError: sys.exit(0)\nsys.exit(1)".to_string(),
            fd.to_string(),
        ];
        let mut host = Host::spawn(&argv, &std::env::temp_dir(), &[]).unwrap();
        drop(held);
        assert_eq!((&mut host.exit).await.unwrap().code, Some(0));
    }

    fn sh(script: &str) -> Host {
        let argv = ["/bin/sh", "-c", script].map(String::from);
        Host::spawn(&argv, &std::env::temp_dir(), &[]).unwrap()
    }

    fn gone(pid: i32) -> bool {
        // SAFETY: signal 0 only asks whether the pid exists
        (0..100).any(|_| {
            let dead = unsafe { libc::kill(pid, 0) } != 0;
            if !dead {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            dead
        })
    }

    fn spawned_child(marker: &std::path::Path) -> i32 {
        for _ in 0..100 {
            if let Ok(s) = std::fs::read_to_string(marker) {
                if let Ok(p) = s.trim().parse() {
                    return p;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the descendant never wrote its pid");
    }

    /// The unreaped wait says when it could not wait: a pid that is not our child is an error,
    /// never a quiet "it exited" (the group of a pid we do not hold must not be signalled).
    #[test]
    fn the_unreaped_wait_reports_what_it_could_not_observe() {
        assert!(proc::wait_exited_unreaped(1).is_err());
        let mut c = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        assert!(proc::wait_exited_unreaped(c.id()).is_ok());
        let _ = c.wait();
    }

    /// A leader that exits on its own leaves no descendant of its group running: the group is
    /// killed while the exited leader still holds its pid (seen, not yet reaped), then it is
    /// reaped. Also when a kill races the exit.
    #[tokio::test]
    async fn an_exited_leader_takes_its_descendants_along() {
        let d = tempfile::tempdir().unwrap();
        for (i, race) in [false, true].into_iter().enumerate() {
            let marker = d.path().join(format!("child{i}.pid"));
            let mut h = sh(&format!(
                "sleep 30 & echo $! > '{}'; sleep 0.2; exit 0",
                marker.display()
            ));
            let child = spawned_child(&marker);
            if race {
                for _ in 0..20 {
                    h.kill_group();
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
            }
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), &mut h.exit)
                .await
                .expect("the leader's exit is seen");
            h.mark_reaped();
            h.kill_group();
            assert!(
                gone(child),
                "race={race}: the descendant {child} outlived its leader"
            );
        }
    }

    /// The gate is shut before the child is reaped: once its exit is known, nothing may signal
    /// its pid or group again (they can be reused), and a kill after that is a no-op on the owned
    /// handle, never a signal by number.
    #[tokio::test]
    async fn no_signal_reaches_a_pid_once_it_is_reaped() {
        let mut h = sh("exit 0");
        let st = (&mut h.exit).await.unwrap();
        assert_eq!(st.code, Some(0));
        assert!(*h.reaped.lock().unwrap(), "reaped before its exit is known");
        h.kill_group();
        h.mark_reaped();
        h.mark_reaped();

        let mut h = sh("sleep 30");
        assert!(!*h.reaped.lock().unwrap());
        h.kill_group();
        let st = tokio::time::timeout(std::time::Duration::from_secs(5), &mut h.exit)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(st.signal, Some(libc::SIGKILL));
        assert!(*h.reaped.lock().unwrap());

        // a stopped child (SIGSTOP: it runs nothing) is killed and reaped all the same
        let mut h = sh("sleep 30");
        assert_eq!(unsafe { libc::kill(h.pid as i32, libc::SIGSTOP) }, 0);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        h.kill_group();
        let st = tokio::time::timeout(std::time::Duration::from_secs(5), &mut h.exit)
            .await
            .expect("a stopped child's exit is seen")
            .unwrap();
        assert_eq!(st.signal, Some(libc::SIGKILL));
    }
}

#[cfg(all(test, windows))]
mod win_tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;

    /// A host ends only its own tree, through its own handles: a job registered later under
    /// the same pid number (as if the pid were reused by a new child) survives the old host's
    /// cleanup.
    #[tokio::test]
    async fn cleanup_never_ends_a_job_registered_under_a_reused_pid() {
        let argv = ["cmd", "/c", "exit 0"].map(String::from);
        let mut a = Host::spawn(&argv, &std::env::temp_dir(), &[]).unwrap();
        let a_pid = a.pid;
        let _ = (&mut a.exit).await;
        // another child, put in the pid registry under A's number
        let mut c = proc::command(&[
            "cmd".into(),
            "/c".into(),
            "ping -n 30 127.0.0.1 >NUL".into(),
        ]);
        let mut b = c.spawn().unwrap();
        proc::contain(a_pid, b.as_raw_handle() as isize).unwrap();
        a.mark_reaped();
        a.kill_group();
        drop(a);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let alive = b.try_wait().unwrap().is_none();
        proc::release(a_pid);
        let _ = b.wait();
        assert!(
            alive,
            "the old host's cleanup ended a tree that was not its own"
        );
    }
}
