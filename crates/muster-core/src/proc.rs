//! Child processes with hard timeouts. Every child gets its own process tree handle, so a
//! timeout (or the end of a probe) kills the whole tree, and every child is waited on (reaped).
//! The environment is passed through unchanged; muster reads no secret itself.
//!
//! * Unix: the child leads its own process group (`setsid`-equivalent via `process_group(0)`);
//!   killing the tree is `killpg(SIGKILL)`.
//! * Windows: the child is created `CREATE_SUSPENDED`, assigned to its own Job Object (created
//!   with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) and only then resumed (`NtResumeProcess`), so
//!   nothing it starts (an npm `.cmd` launcher's node, for instance) can run outside the job.
//!   If the assignment or the resume fails the child is killed and the spawn returns an error:
//!   it fails closed, never leaving an unmanaged process. Killing the tree is
//!   `TerminateJobObject`; if muster itself dies the handle closes and Windows kills the tree.
//!   No race is left in the assignment. (A process that deliberately leaves a job needs
//!   `JOB_OBJECT_LIMIT_BREAKAWAY_OK`, which this job does not set.)

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// At most this many bytes of a stream are kept.
pub const MAX_CAPTURE: usize = 1 << 20;

/// Raise this process's soft limit on open files toward its hard limit, at most 10240, as cargo
/// and the Go runtime do (Unix; nothing elsewhere). Called first thing by `muster`'s `main` and by
/// `muster_server::start` (which the desktop app runs in-process); a second call changes nothing.
///
/// A cold snapshot hashes files in git processes sized from this limit (`snapshot.rs`,
/// `HashPlan`), and macOS starts processes at 256, where that is 32 files at a time. 10240 is
/// macOS's `OPEN_MAX`: `setrlimit` there refuses more than it (or `kern.maxfilesperproc`), and an
/// unlimited hard limit counts as it. The limit is never lowered; a refusal leaves it as it was.
/// Children (agents, git) inherit the raised soft limit. Nothing in this process calls
/// `select(2)`, whose fixed-size `fd_set` descriptor numbers past 1024 would overflow.
pub fn raise_open_file_limit() {
    #[cfg(unix)]
    {
        let mut lim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit fills the struct it is given.
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) } != 0 {
            return;
        }
        if let Some(soft) = open_file_target(lim.rlim_cur, lim.rlim_max) {
            let raised = libc::rlimit {
                rlim_cur: soft,
                rlim_max: lim.rlim_max,
            };
            // SAFETY: setrlimit reads the struct it is given; a refusal changes nothing.
            let _ = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) };
        }
    }
}

/// The soft limit [`raise_open_file_limit`] asks for: the hard limit, at most 10240 (the largest
/// value, `RLIM_INFINITY`, gives 10240), or `None` when that is not above the soft limit now.
#[cfg(unix)]
fn open_file_target(soft: libc::rlim_t, hard: libc::rlim_t) -> Option<libc::rlim_t> {
    const MOST: libc::rlim_t = 10240;
    let target = hard.min(MOST);
    (target > soft).then_some(target)
}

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
        // console window, also when muster runs inside the desktop app) | CREATE_SUSPENDED (the
        // child does not run until `contain` has put it in its Job Object and resumed it).
        c.creation_flags(0x0000_0200 | 0x0800_0000 | 0x0000_0004);
    }
    c
}

/// Spawn a command made by [`command`] and put the child in its tree handle. On Windows the
/// child only starts running once it is inside its Job Object; if that fails the child is
/// killed and the error is returned.
pub fn spawn(c: &mut Command) -> std::io::Result<Child> {
    #[allow(unused_mut)] // only the Windows path kills it
    let mut child = c.spawn()?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        if let Err(e) = contain(child.id(), child.as_raw_handle() as isize) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    }
    Ok(child)
}

/// Windows: put a child that was created `CREATE_SUSPENDED` (handle `handle`) into its own Job
/// Object and resume it. Any failure kills the child and returns the error (fail closed).
/// Unix: nothing to do (`command` already made the child a group leader).
#[cfg(windows)]
pub fn contain(pid: u32, handle: isize) -> std::io::Result<()> {
    imp::contain(pid, handle)
}

#[cfg(not(windows))]
pub fn contain(_pid: u32, _handle: isize) -> std::io::Result<()> {
    Ok(())
}

/// Windows: a child's tree as its owner holds it: its own Job Object and its own process handle,
/// both closed only when this value is dropped. Killing goes to these handles, never to a pid,
/// and while the process handle is open the pid cannot be reused. Dropping it ends whatever is
/// still in the job (`KILL_ON_JOB_CLOSE`).
#[cfg(windows)]
pub use imp::OwnedTree;

/// Windows: put a child created `CREATE_SUSPENDED` (its process handle `handle`) into a Job
/// Object of its own that the caller owns, with a process handle of its own, and resume it. No
/// registry by pid is involved. Any failure kills the child and returns the error.
#[cfg(windows)]
pub fn contain_owned(pid: u32, handle: isize) -> std::io::Result<OwnedTree> {
    imp::contain_owned(pid, handle)
}

/// Test hook (Windows): make the next job assignment on this thread fail.
#[cfg(windows)]
#[doc(hidden)]
pub fn force_assign_failure(on: bool) {
    imp::FORCE_FAIL.with(|f| f.set(on));
}

/// Test hook (Windows): the pid of the last child whose containment failed on this thread.
#[cfg(windows)]
#[doc(hidden)]
pub fn last_failed_pid() -> u32 {
    imp::LAST_FAILED.with(|f| f.get())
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
        PROCESS_TERMINATE,
    };

    const STILL_ACTIVE: u32 = 259;

    /// See [`super::OwnedTree`].
    pub struct OwnedTree {
        job: HANDLE,
        process: HANDLE,
    }
    // SAFETY: job and process handles may be used from any thread; this value owns both.
    unsafe impl Send for OwnedTree {}
    unsafe impl Sync for OwnedTree {}

    impl OwnedTree {
        /// End the whole tree (the job), through the owned handles only.
        pub fn kill(&self) {
            // SAFETY: handles this value owns and has not closed.
            unsafe {
                TerminateJobObject(self.job, 1);
                TerminateProcess(self.process, 1);
            }
        }
    }

    impl Drop for OwnedTree {
        fn drop(&mut self) {
            // SAFETY: closing the handles this value owns, once.
            unsafe {
                TerminateJobObject(self.job, 1);
                CloseHandle(self.job);
                CloseHandle(self.process);
            }
        }
    }

    pub fn contain_owned(pid: u32, handle: isize) -> std::io::Result<OwnedTree> {
        use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let h = handle as HANDLE;
        let fail = |e: std::io::Error| -> std::io::Result<OwnedTree> {
            LAST_FAILED.with(|f| f.set(pid));
            // SAFETY: terminating the (still suspended or contained) child we were handed.
            unsafe {
                TerminateProcess(h, 1);
            }
            Err(e)
        };
        if FORCE_FAIL.with(|f| f.get()) {
            return fail(std::io::Error::other("forced job assignment failure"));
        }
        // SAFETY: plain Win32 calls on handles we create and either keep in the result or close;
        // `h` is the process handle of a child that is alive and suspended.
        unsafe {
            let me = GetCurrentProcess();
            let mut process: HANDLE = std::ptr::null_mut();
            if DuplicateHandle(me, h, me, &mut process, 0, 0, DUPLICATE_SAME_ACCESS) == 0 {
                return fail(std::io::Error::last_os_error());
            }
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                let e = std::io::Error::last_os_error();
                CloseHandle(process);
                return fail(e);
            }
            let tree = OwnedTree { job, process };
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 || AssignProcessToJobObject(job, h) == 0 {
                let e = std::io::Error::last_os_error();
                drop(tree);
                return fail(e);
            }
            if NtResumeProcess(h) < 0 {
                drop(tree);
                return fail(std::io::Error::other("cannot resume the contained child"));
            }
            Ok(tree)
        }
    }

    /// A job handle. Raw handles are plain integers; the registry owns closing them.
    struct Job(HANDLE);
    // SAFETY: a Job Object handle may be used from any thread.
    unsafe impl Send for Job {}

    fn jobs() -> &'static Mutex<HashMap<u32, Job>> {
        static J: OnceLock<Mutex<HashMap<u32, Job>>> = OnceLock::new();
        J.get_or_init(|| Mutex::new(HashMap::new()))
    }

    thread_local! {
        pub static FORCE_FAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub static LAST_FAILED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtResumeProcess(process: HANDLE) -> i32;
    }

    /// Job first, run second: the child is suspended until it is in its job.
    pub fn contain(pid: u32, handle: isize) -> std::io::Result<()> {
        let h = handle as HANDLE;
        let fail = |e: std::io::Error| -> std::io::Result<()> {
            LAST_FAILED.with(|f| f.set(pid));
            // SAFETY: terminating the (still suspended or contained) child we were handed.
            unsafe {
                TerminateProcess(h, 1);
            }
            Err(e)
        };
        if FORCE_FAIL.with(|f| f.get()) {
            return fail(std::io::Error::other("forced job assignment failure"));
        }
        // SAFETY: plain Win32 calls on handles we create and either store or close; `h` is the
        // process handle of a child that is alive and suspended.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return fail(std::io::Error::last_os_error());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                let e = std::io::Error::last_os_error();
                CloseHandle(job);
                return fail(e);
            }
            if AssignProcessToJobObject(job, h) == 0 {
                let e = std::io::Error::last_os_error();
                CloseHandle(job);
                return fail(e);
            }
            {
                let mut m = jobs().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(old) = m.insert(pid, Job(job)) {
                    // a stale entry for a reused pid: closing it kills only that dead tree
                    CloseHandle(old.0);
                }
            }
            if NtResumeProcess(h) < 0 {
                let e = std::io::Error::other("cannot resume the contained child");
                release(pid);
                return fail(e);
            }
        }
        Ok(())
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

/// Unix: block until the child `pid` has exited WITHOUT reaping it (`waitid` with `WNOWAIT`): its
/// pid, and so its process group, stay taken until the caller reaps it. An error (anything but
/// an interrupted wait) means that is NOT known: the caller must not act as if the exited child
/// still held its pid. Elsewhere: Ok at once.
pub fn wait_exited_unreaped(pid: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    loop {
        // SAFETY: waitid only fills `info`; WNOWAIT leaves the child waitable.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let r = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if r != 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(e);
        }
        // macOS also reports a STOPPED child here (SIGSTOP), though only WEXITED was asked: that
        // is not an exit. The report is not consumed (WNOWAIT), so it is asked again shortly.
        if matches!(
            info.si_code,
            libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED
        ) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        Ok(())
    }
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
    #[test]
    fn the_open_file_limit_is_raised_toward_the_hard_limit_and_never_lowered() {
        let unlimited = libc::RLIM_INFINITY;
        assert_eq!(
            open_file_target(256, unlimited),
            Some(10240),
            "macOS's default"
        );
        assert_eq!(open_file_target(256, 10240), Some(10240));
        assert_eq!(
            open_file_target(1024, 524_288),
            Some(10240),
            "systemd's default"
        );
        assert_eq!(open_file_target(1024, 4096), Some(4096), "a low hard limit");
        assert_eq!(
            open_file_target(256, 256),
            None,
            "nothing above the soft limit"
        );
        assert_eq!(open_file_target(10240, unlimited), None, "already there");
        assert_eq!(
            open_file_target(20_000, 20_000),
            None,
            "above the cap: never lowered"
        );
        assert_eq!(open_file_target(unlimited, unlimited), None);
        // the call itself: never lower, never above the hard limit
        let read = || {
            let mut l = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: getrlimit fills the struct it is given.
            assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) }, 0);
            (l.rlim_cur, l.rlim_max)
        };
        let (before, hard) = read();
        raise_open_file_limit();
        let (after, hard_after) = read();
        assert!(
            after >= before && after <= hard && hard_after == hard,
            "{before} -> {after}"
        );
        // Linux always lets a process raise its soft limit up to the hard one (macOS may refuse
        // past kern.maxfilesperproc, and the limit then stays as it was)
        #[cfg(target_os = "linux")]
        assert!(
            after >= before.max(hard.min(10240)),
            "{before} -> {after} (hard {hard})"
        );
    }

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

    /// An npm-style `.cmd` launcher starts its real work (here a heartbeat writer) as its very
    /// first act. With the child created suspended and assigned to its job before it runs, that
    /// grandchild is in the job and dies with it.
    #[cfg(windows)]
    #[test]
    fn a_cmd_launchers_grandchild_dies_when_the_job_is_closed() {
        use std::process::Stdio;
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("grand.py"),
            "import sys, time\nwhile True:\n    open(sys.argv[1], 'a').write('x')\n    time.sleep(0.05)\n",
        )
        .unwrap();
        let launcher = d.path().join("launch.cmd");
        std::fs::write(
            &launcher,
            "@echo off\r\nstart /B python grand.py hb.txt\r\nping -n 60 127.0.0.1 >NUL\r\n",
        )
        .unwrap();
        let hb = d.path().join("hb.txt");
        let mut c = command(&[launcher.to_string_lossy().into_owned()]);
        let mut child = spawn(
            c.current_dir(d.path())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .unwrap();
        let pid = child.id();
        let t = Instant::now();
        while std::fs::metadata(&hb).map(|m| m.len()).unwrap_or(0) < 3 {
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "the grandchild never started"
            );
            thread::sleep(Duration::from_millis(50));
        }
        kill_group(pid);
        assert!(wait_grace(&mut child, Duration::from_secs(5)).is_some());
        thread::sleep(Duration::from_millis(700));
        let n1 = std::fs::metadata(&hb).unwrap().len();
        thread::sleep(Duration::from_millis(700));
        let n2 = std::fs::metadata(&hb).unwrap().len();
        assert_eq!(
            n1, n2,
            "the grandchild is still writing after the job was closed"
        );
    }

    /// A failed job assignment fails closed: the spawn returns an error and no process is left.
    #[cfg(windows)]
    #[test]
    fn a_failed_job_assignment_returns_an_error_and_leaves_no_process() {
        use std::process::Stdio;
        force_assign_failure(true);
        let r = spawn(
            command(&sh("ping -n 30 127.0.0.1 >NUL"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        force_assign_failure(false);
        assert!(
            r.is_err(),
            "the spawn must fail when the job assignment fails"
        );
        let pid = last_failed_pid();
        assert_ne!(pid, 0);
        assert!(!pid_exists(pid), "the unmanaged child is still alive");
    }
}
