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

/// Decode `sockaddr_in.sin_addr.s_addr` into an `Ipv4Addr`.
///
/// The C field stores the address octets in network byte order in memory on
/// every host. Reading it as a `u32` and calling `to_be_bytes()` reversed the
/// octets on little-endian (`192.168.17.224` became `224.17.168.192`, and
/// `127.0.0.1` became `1.0.0.127`), which poisoned every magnet `x.pe`/`ws`
/// hint. `to_ne_bytes()` returns the bytes as they sit in memory regardless of
/// host endianness, preserving the wire order.
#[cfg(unix)]
fn ipv4_from_in_addr(s_addr: u32) -> std::net::Ipv4Addr {
    std::net::Ipv4Addr::from(s_addr.to_ne_bytes())
}

/// Local non-loopback IPv4 addresses (Unix: `getifaddrs`). Used to build
/// reachable web-seed URLs and to filter self-connections in the peer
/// connector. Windows returns an empty list (best effort).
#[cfg(unix)]
pub fn local_ipv4_set() -> Vec<std::net::Ipv4Addr> {
    let mut out = Vec::new();
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            let addr = ifa.ifa_addr;
            if !addr.is_null() && (*addr).sa_family as libc::c_int == libc::AF_INET {
                let sin = addr as *const libc::sockaddr_in;
                let ip = ipv4_from_in_addr((*sin).sin_addr.s_addr);
                if !ip.is_loopback() && !ip.is_unspecified() {
                    out.push(ip);
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(head);
    }
    out.sort();
    out.dedup();
    out
}

/// Local non-loopback IPv4 addresses. Stub for non-Unix targets.
#[cfg(not(unix))]
pub fn local_ipv4_set() -> Vec<std::net::Ipv4Addr> {
    Vec::new()
}

/// Primary LAN IPv4, mirroring the Python original's `_primary_lan_ip`:
/// prefer `192.168.*` (except the libvirt bridge), then `10.*`, then any
/// non-link-local address; falls back to `127.0.0.1`.
pub fn primary_lan_ip() -> String {
    let mut cands: Vec<String> = local_ipv4_set()
        .into_iter()
        .map(|ip| ip.to_string())
        .collect();
    cands.sort();
    for ip in &cands {
        if ip.starts_with("192.168.") && ip != "192.168.122.1" {
            return ip.clone();
        }
    }
    for ip in &cands {
        if ip.starts_with("10.") {
            return ip.clone();
        }
    }
    for ip in &cands {
        if !ip.starts_with("169.254.") && ip != "192.168.122.1" {
            return ip.clone();
        }
    }
    cands
        .into_iter()
        .next()
        .unwrap_or_else(|| "127.0.0.1".to_string())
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

/// Spawn helper: on Windows the child must NEVER open a console window
/// (user request 31.12.2026: «на windows появляются окна с консоли, часто
/// моргают, появляются и исчезают — подавить появление консольных окон»):
/// every console child (curl, uv, basalt, tar, reg, nvidia-smi, …) starts
/// with CREATE_NO_WINDOW; on Unix this is plain `Command::new`.
pub fn hidden_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Tokio variant of [`hidden_command`] (async probes: `basalt doctor`,
/// `--gpu-plan`, bench and seeding workers).
pub fn hidden_tokio_command(program: impl AsRef<std::ffi::OsStr>) -> tokio::process::Command {
    #[allow(unused_mut)]
    let mut cmd = tokio::process::Command::new(program);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd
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
mod local_ip_tests {
    use super::*;

    /// `sin_addr.s_addr` is written as raw network-order octets in memory;
    /// constructing it with `from_ne_bytes` reproduces exactly that layout on
    /// any host endianness. Decoding must not reverse the octets (the old
    /// `to_be_bytes` bug turned 192.168.17.224 into 224.17.168.192).
    #[test]
    fn ipv4_from_in_addr_preserves_wire_octet_order() {
        let lan = u32::from_ne_bytes([192, 168, 17, 224]);
        assert_eq!(
            ipv4_from_in_addr(lan),
            std::net::Ipv4Addr::new(192, 168, 17, 224)
        );
        let loopback = u32::from_ne_bytes([127, 0, 0, 1]);
        assert_eq!(
            ipv4_from_in_addr(loopback),
            std::net::Ipv4Addr::new(127, 0, 0, 1)
        );
        let private = u32::from_ne_bytes([10, 1, 2, 3]);
        assert_eq!(
            ipv4_from_in_addr(private),
            std::net::Ipv4Addr::new(10, 1, 2, 3)
        );
    }

    /// The live interface scan must only yield real addresses: no reversed
    /// octet patterns such as `1.0.0.127` (the bug's loopback signature) or
    /// `224.17.168.192` (the reversed LAN address).
    #[test]
    fn local_ipv4_set_contains_no_reversed_octets() {
        let ips = local_ipv4_set();
        for ip in &ips {
            let s = ip.to_string();
            assert_ne!(s, "1.0.0.127", "reversed loopback leaked into {ips:?}");
            assert_ne!(s, "224.17.168.192", "reversed LAN leaked into {ips:?}");
            assert_ne!(
                s, "1.122.168.192",
                "reversed libvirt bridge leaked into {ips:?}"
            );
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
