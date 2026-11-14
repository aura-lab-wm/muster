//! Printing for `--selftest`. On Windows the release build is a GUI-subsystem program, so it has
//! no console unless one is attached: attach the parent's (the shell that ran us) when there is
//! no usable stdout, so the selftest output is visible. Redirected or piped stdout is used as is.

pub fn println(s: &str) {
    #[cfg(windows)]
    {
        if win::attach_if_needed() {
            win::write_console(s);
            return;
        }
    }
    println!("{s}");
}

#[cfg(windows)]
mod win {
    use std::io::Write;
    use std::sync::Once;

    extern "system" {
        fn GetStdHandle(n: u32) -> isize;
        fn AttachConsole(pid: u32) -> i32;
    }
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;

    static INIT: Once = Once::new();
    static mut NEEDS_CONSOLE: bool = false;

    /// True when stdout is missing and the parent console was attached instead.
    pub fn attach_if_needed() -> bool {
        INIT.call_once(|| {
            // SAFETY: plain Win32 queries; the static is written once inside `call_once`.
            unsafe {
                let h = GetStdHandle(STD_OUTPUT_HANDLE);
                if h == 0 || h == -1 {
                    NEEDS_CONSOLE = AttachConsole(ATTACH_PARENT_PROCESS) != 0;
                }
            }
        });
        // SAFETY: read after `call_once` finished; never written again.
        unsafe { NEEDS_CONSOLE }
    }

    pub fn write_console(s: &str) {
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
            let _ = writeln!(f, "{s}");
        }
    }
}
