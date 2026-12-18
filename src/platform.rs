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

/// Single-instance lock file path for `app` (e.g. `basalt-manager`).
pub fn lock_path(app: &str) -> PathBuf {
    temp_dir().join(format!("{app}-{}.lock", user_token()))
}

/// Lock file path for the legacy app name (`basalt-manage`).
pub fn legacy_lock_path() -> PathBuf {
    temp_dir().join(format!("basalt-manage-{}.lock", user_token()))
}

/// Engine install root on Linux (`/opt/basalt`). Windows has no `/opt`; the
/// engine would live under `%ProgramFiles%` or a user-chosen dir — resolve via
/// config `engine_dir` there. This is a placeholder returning the Linux path.
pub fn engine_default_dir() -> PathBuf {
    #[cfg(unix)]
    {
        PathBuf::from("/opt/basalt")
    }
    #[cfg(not(unix))]
    {
        // TODO(windows): resolve a Windows engine dir (e.g. %ProgramFiles%\basalt).
        PathBuf::from("basalt")
    }
}

/// Send a signal to a process group / pid.
///
/// Linux: real `kill(2)`. Windows: no signals — this is a stub that reports
/// "not alive" semantics via a best-effort check; the Windows port should use
/// `OpenProcess`/`TerminateProcess` or job objects. Kept cfg-gated so the Unix
/// path is unchanged and the Windows gap is explicit.
pub mod process {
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
