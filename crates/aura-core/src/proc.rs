//! Child processes with hard timeouts. Every child gets its own process tree handle, so a
//! timeout (or the end of a probe) kills the whole tree, and every child is waited on (reaped).
//! The environment is passed through unchanged; aura reads no secret itself.
//!
//! * Unix: the child leads its own process group (`setsid`-equivalent via `process_group(0)`);
//!   killing the tree is `killpg(SIGKILL)`.
//! * Windows: the child is assigned to its own Job Object created with
//!   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, right after it is spawned. Killing the tree is
//!   `TerminateJobObject`; if aura itself dies the handle closes and Windows kills the tree.
//!   Residual race: the job is assigned after `CreateProcess` returns, so a grandchild started
//!   in the first microseconds of the child's life is not in the job. Agents do not do that
//!   before reading their first stdin line.

use std::io::Read;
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

/// Build `argv` as a command that leads its own process tree. stdin is the caller's choice.
/// Spawn it with [`spawn`] (not `Command::spawn`) so Windows can attach the Job Object.
pub fn command(argv: &[String]) -> Command {
    let mut c = Command::new(&argv[0]);
    c.args(&argv[1..]);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NEW_PROCESS_GROUP (so CTRL_BREAK can be aimed at it) | CREATE_NO_WINDOW (never a
        // console window, also when aura runs inside the desktop app).
        c.creation_flags(0x0000_0200 | 0x0800_0000);
    }
    c
}

/// Spawn a command made by [`command`] and put the child in its tree handle.
pub fn spawn(c: &mut Command) -> std::io::Result<Child> {
    let child = c.spawn()?;
    attach(child.id());
    Ok(child)
}

/// How a process ended, as a signal number (always `None` on Windows).
pub fn exit_signal(s: &std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        s.signal()
    }
    #[cfg(not(unix))]
    {
        let _ = s;
        None
    }
}

#[cfg(unix)]
mod imp {
    pub fn attach(_pid: u32) {}
    pub fn release(_pid: u32) {}
    pub fn kill_group(pid: u32) {
        // SAFETY: killpg only sends a signal; a stale pid yields ESRCH, which is ignored.
        unsafe {
            libc::killpg(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    pub fn pid_exists(pid: u32) -> bool {
        // SAFETY: signal 0 only checks for existence.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    pub fn interrupt(pid: u32) {
        // SAFETY: kill only sends a signal; a stale pid yields ESRCH.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGINT);
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    const STILL_ACTIVE: u32 = 259;

    /// A job handle. Raw handles are plain integers; the registry owns closing them.
    struct Job(HANDLE);
    // SAFETY: a Job Object handle may be used from any thread.
    unsafe impl Send for Job {}

    fn jobs() -> &'static Mutex<HashMap<u32, Job>> {
        static J: OnceLock<Mutex<HashMap<u32, Job>>> = OnceLock::new();
        J.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub fn attach(pid: u32) {
        // SAFETY: plain Win32 calls on handles we create and either store or close.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if ok == 0 || proc.is_null() || AssignProcessToJobObject(job, proc) == 0 {
                if !proc.is_null() {
                    CloseHandle(proc);
                }
                CloseHandle(job);
                return;
            }
            CloseHandle(proc);
            let mut m = jobs().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(old) = m.insert(pid, Job(job)) {
                // a stale entry for a reused pid: closing it kills only that dead tree
                CloseHandle(old.0);
            }
        }
    }

    /// Close the job: KILL_ON_JOB_CLOSE ends every process still in it.
    pub fn release(pid: u32) {
        let j = jobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pid);
        if let Some(j) = j {
            // SAFETY: we own this handle.
            unsafe {
                TerminateJobObject(j.0, 1);
                CloseHandle(j.0);
            }
        }
    }

    pub fn kill_group(pid: u32) {
        let had_job = jobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&pid);
        if had_job {
            release(pid);
            return;
        }
        // No job (assignment failed): at least end the process itself.
        // SAFETY: open, terminate, close.
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 1);
                CloseHandle(h);
            }
        }
    }

    pub fn pid_exists(pid: u32) -> bool {
        // SAFETY: open, query, close.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code);
            CloseHandle(h);
            ok != 0 && code == STILL_ACTIVE
        }
    }

    /// Ctrl-Break to the child's process group (children are created with
    /// CREATE_NEW_PROCESS_GROUP). Best effort: it needs a shared console.
    pub fn interrupt(pid: u32) {
        // SAFETY: only sends a console control event.
        unsafe {
            GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid);
        }
    }
}

/// Put a freshly spawned child (and so its future children) under one kill switch.
/// Unix: nothing to do, `command` already made it a group leader.
pub fn attach(pid: u32) {
    imp::attach(pid)
}

/// The child was reaped: drop its kill switch. Windows closes the job (ending any straggler).
pub fn release(pid: u32) {
    imp::release(pid)
}

/// Kill the whole tree led by `pid`. Safe to call on an already-gone tree.
pub fn kill_group(pid: u32) {
    imp::kill_group(pid)
}

/// Does a process with this pid still exist? (Unix: zombies count; Windows: a process that
/// has exited and is only held open by a handle does not.)
pub fn pid_exists(pid: u32) -> bool {
    imp::pid_exists(pid)
}

/// What Ctrl-C does to a foreground agent: SIGINT (Unix) or Ctrl-Break (Windows).
pub fn interrupt(pid: u32) {
    imp::interrupt(pid)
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
    let mut child = spawn(
        command(argv)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;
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
        signal: exit_signal(&status),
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

    #[cfg(unix)]
    fn sh(s: &str) -> Vec<String> {
        vec!["/bin/sh".into(), "-c".into(), s.into()]
    }

    #[cfg(windows)]
    fn sh(s: &str) -> Vec<String> {
        vec!["cmd".into(), "/C".into(), s.into()]
    }

    #[test]
    fn captures_output_and_code() {
        let script = if cfg!(windows) {
            "echo hi& echo err 1>&2& exit /b 3"
        } else {
            "echo hi; echo err >&2; exit 3"
        };
        let o = run(&sh(script), Duration::from_secs(5)).unwrap();
        assert_eq!(o.stdout_text().trim(), "hi");
        assert_eq!(o.code, Some(3));
        assert!(!o.timed_out);
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_the_group_including_grandchildren() {
        let o = run(&sh("sleep 30 & sleep 30"), Duration::from_millis(300)).unwrap();
        assert!(o.timed_out);
        assert!(o.elapsed < Duration::from_secs(5));
    }

    /// Windows counterpart: the job object ends the grandchild too. `cmd /C ping` starts a
    /// child of cmd; after the timeout nothing of the tree may remain, and `run` returns fast.
    #[cfg(windows)]
    #[test]
    fn timeout_kills_the_job_including_grandchildren() {
        let o = run(
            &sh("ping -n 30 127.0.0.1 >NUL & ping -n 30 127.0.0.1 >NUL"),
            Duration::from_millis(500),
        )
        .unwrap();
        assert!(o.timed_out);
        assert!(o.elapsed < Duration::from_secs(10));
    }

    /// Closing a job kills a grandchild that outlives its parent (the Windows analogue of
    /// killpg reaching a background `sleep`).
    #[cfg(windows)]
    #[test]
    fn kill_group_ends_a_detached_grandchild() {
        use std::process::Stdio;
        let mut c = command(&sh(
            "start /B ping -n 60 127.0.0.1 >NUL & ping -n 60 127.0.0.1 >NUL",
        ));
        let mut child = spawn(
            c.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .unwrap();
        let pid = child.id();
        std::thread::sleep(Duration::from_millis(800));
        assert!(pid_exists(pid));
        kill_group(pid);
        let st = wait_grace(&mut child, Duration::from_secs(5));
        assert!(st.is_some(), "the job must end the whole tree");
        assert!(!pid_exists(pid));
    }
}
