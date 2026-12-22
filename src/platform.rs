//! Platform abstraction layer. Centralises the few OS-specific primitives the
//! app needs so the Windows port is a matter of filling in the `#[cfg(windows)]`
//! branches (checklist in `AGENTS.md` / the plan). Linux is the current,
//! complete implementation; Windows branches compile but are stubs/best-effort.

use std::path::PathBuf;

/// Compile-time platform flag.
#[inline]
pub const fn is_windows() -> bool {
    cfg!(windows)
}

/// Temp directory for lock/pid files: `/tmp` on Unix, `%TEMP%` on Windows.
pub fn temp_dir() -> PathBuf {
    std::env::temp_dir()
}

/// A stable per-user token for lock-file naming.
/// Unix: numeric uid. Windows: username (there is no uid concept).
pub fn user_token() -> String {
    #[cfg(unix)]
    {
        unsafe { libc::getuid() }.to_string()
    }
    #[cfg(not(unix))]
    {
        std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "user".to_string())
    }
}

/// Return freed heap pages to the OS (glibc Linux only; no-op elsewhere).
/// Heavy UI passes (markdown layout, directory scans) peak well above the
/// steady state and glibc keeps the freed arenas; trimming on the idle tick
/// keeps RSS near the baseline instead of the historical peak
/// (user request 22.12.2026: memory).
pub fn release_heap_pages() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> libc::c_int;
        }
        unsafe {
            malloc_trim(0);
        }
    }
}

/// Login name of the current user (the sudo password dialog shows an
/// "Authentication of user …" line like the system authentication dialog);
/// empty when it cannot be determined, and the line is then omitted.
pub fn user_login() -> String {
    #[cfg(unix)]
    {
        std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .unwrap_or_default()
    }
    #[cfg(not(unix))]
    {
        std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_default()
    }
}

/// Single-instance lock file path for `app` (e.g. `basalt-manager`).
pub fn lock_path(app: &str) -> PathBuf {
    temp_dir().join(format!("{app}-{}.lock", user_token()))
}

/// Lock file path for the legacy app name (`basalt-manage`).
pub fn legacy_lock_path() -> PathBuf {
    temp_dir().join(format!("basalt-manage-{}.lock", user_token()))
}

/// Engine install root: `/opt/basalt` on Unix, `%ProgramFiles%\basalt` on
/// Windows (overridable via the config `engine_dir`).
pub fn engine_default_dir() -> PathBuf {
    #[cfg(unix)]
    {
        PathBuf::from("/opt/basalt")
    }
    #[cfg(not(unix))]
    {
        let program_files =
            std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
        PathBuf::from(program_files).join("basalt")
    }
}

/// Send a signal to a process group / pid.
///
/// Linux: real `kill(2)`. Windows: no signals — this is a stub that reports
/// "not alive" semantics via a best-effort check; the Windows port should use
/// `OpenProcess`/`TerminateProcess` or job objects. Kept cfg-gated so the Unix
/// path is unchanged and the Windows gap is explicit.
pub mod process {
    #[cfg(unix)]
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Set by the `SIGUSR1` handler when another process asks this dialog
    /// child/window to focus itself (single-instance reuse on Wayland).
    #[cfg(unix)]
    static FOCUS_REQUESTED: AtomicBool = AtomicBool::new(false);
    /// Set by `SIGUSR2` when the tray requests closing a live dialog (Logs
    /// middle-click toggle; all other dialogs are focus-on-reuse).
    #[cfg(unix)]
    static CLOSE_REQUESTED: AtomicBool = AtomicBool::new(false);

    #[cfg(unix)]
    extern "C" fn focus_signal_handler(_: libc::c_int) {
        FOCUS_REQUESTED.store(true, Ordering::SeqCst);
    }

    #[cfg(unix)]
    extern "C" fn close_signal_handler(_: libc::c_int) {
        CLOSE_REQUESTED.store(true, Ordering::SeqCst);
    }

    /// Install the `SIGUSR1` focus / `SIGUSR2` close request handlers
    /// (async-signal-safe work happens in the handlers; the event loop
    /// consumes the flags).
    pub fn install_focus_signal_handler() {
        #[cfg(unix)]
        unsafe {
            libc::signal(
                libc::SIGUSR1,
                focus_signal_handler as *const () as libc::sighandler_t,
            );
            libc::signal(
                libc::SIGUSR2,
                close_signal_handler as *const () as libc::sighandler_t,
            );
        }
    }

    /// Consume a pending focus request (SIGUSR1 / daemon request).
    pub fn take_focus_request() -> bool {
        #[cfg(unix)]
        {
            FOCUS_REQUESTED.swap(false, Ordering::SeqCst)
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Consume a pending close request (SIGUSR2).
    pub fn take_close_request() -> bool {
        #[cfg(unix)]
        {
            CLOSE_REQUESTED.swap(false, Ordering::SeqCst)
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Ask a running dialog child process to close itself (`SIGUSR2`).
    pub fn signal_close(pid: u32) -> bool {
        #[cfg(unix)]
        {
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGUSR2) == 0 }
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            false
        }
    }

    /// Ask a running dialog child process to focus itself (`SIGUSR1`).
    pub fn signal_focus(pid: u32) -> bool {
        #[cfg(unix)]
        {
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGUSR1) == 0 }
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            false
        }
    }

    /// Whether a process with `pid` exists.
    pub fn alive(pid: u32) -> bool {
        #[cfg(unix)]
        {
            // signal 0 probes existence without sending a signal.
            unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
        }
        #[cfg(not(unix))]
        {
            // TODO(windows): OpenProcess + GetExitCodeProcess, or job object.
            let _ = pid;
            false
        }
    }

    /// Terminate one process (Unix `kill(pid, SIGTERM)`).
    ///
    /// Windows: `false` stub — the port should use OpenProcess /
    /// TerminateProcess (job objects) here.
    pub fn terminate(pid: u32) -> bool {
        #[cfg(unix)]
        {
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) == 0 }
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            false
        }
    }

    /// Signal a whole process group (Unix `kill(-pgid, sig)`).
    ///
    /// Windows has no process groups — the port should track spawned children
    /// and terminate them explicitly (job objects). Stub returns false.
    pub fn kill_group(_group_id: i32, _sig: i32) -> bool {
        #[cfg(unix)]
        {
            unsafe { libc::kill(-_group_id, _sig) == 0 }
        }
        #[cfg(not(unix))]
        {
            false
        }
    }
}

#[cfg(all(test, unix))]
mod focus_signal_tests {
    use super::process;

    #[test]
    fn sigusr1_sets_and_consumes_focus_flag() {
        process::install_focus_signal_handler();
        let _ = process::take_focus_request();
        assert!(process::signal_focus(std::process::id()));
        // Signal delivery is synchronous for the current thread; spin very
        // briefly to let the handler run if delivered asynchronously.
        let mut seen = false;
        for _ in 0..100 {
            if process::take_focus_request() {
                seen = true;
                break;
            }
            std::thread::yield_now();
        }
        assert!(seen, "SIGUSR1 handler must set the focus request flag");
        assert!(!process::take_focus_request());
    }

    #[test]
    fn sigusr2_sets_and_consumes_close_flag() {
        process::install_focus_signal_handler();
        let _ = process::take_close_request();
        assert!(process::signal_close(std::process::id()));
        let mut seen = false;
        for _ in 0..100 {
            if process::take_close_request() {
                seen = true;
                break;
            }
            std::thread::yield_now();
        }
        assert!(seen, "SIGUSR2 handler must set the close request flag");
        assert!(!process::take_close_request());
    }
}
