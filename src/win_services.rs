//! Windows Service Control Manager (SCM) control — Windows-only.
//!
//! Lets the manager *control* an existing Windows service (start/stop/query)
//! when `launch_mode` is daemon — e.g. a basalt engine wrapped in a service
//! wrapper (NSSM/srvany) or a service-aware build. The manager never
//! *registers* a service: a plain console executable cannot run as a Windows
//! service (it would have to call `StartServiceCtrlDispatcher`), so registering
//! `basalt.exe` would only produce a service that fails to start.
//!
//! Mirrors the Unix `systemctl` calls in [`crate::service`]: `query_state` ≈
//! `systemctl is-active`, `start`/`stop`/`restart` ≈ `systemctl
//! start|stop|restart`.

use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceConfigW,
    QueryServiceStatus, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_CONTROL_STOP, SERVICE_PAUSED,
    SERVICE_PAUSE_PENDING, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_START,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STOP, SERVICE_STOPPED, SERVICE_STOP_PENDING,
    SERVICE_RUNNING, StartServiceW, QUERY_SERVICE_CONFIGW,
};

/// Win32 error codes used for dispatch (from `Win32::Foundation`, but kept as
/// plain numbers to avoid pulling the whole error enum into every message).
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_SERVICE_ALREADY_RUNNING: u32 = 1056;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
const ERROR_SERVICE_NOT_ACTIVE: u32 = 1062;

/// Lifecycle state of a Windows service (SCM `dwCurrentState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvcState {
    Running,
    StartPending,
    StopPending,
    PausePending,
    Paused,
    Stopped,
    /// The service does not exist (SCM error 1060).
    Missing,
}

impl SvcState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SvcState::Running => "running",
            SvcState::StartPending => "start pending",
            SvcState::StopPending => "stop pending",
            SvcState::PausePending => "pause pending",
            SvcState::Paused => "paused",
            SvcState::Stopped => "stopped",
            SvcState::Missing => "not found",
        }
    }
}

/// RAII wrapper around a service-control-manager handle.
struct Scm(SC_HANDLE);

impl Drop for Scm {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid SCM handle or null; CloseServiceHandle
        // accepts null and ignores the result (best-effort cleanup).
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

/// RAII wrapper around a service handle (same handle type as the SCM one).
struct Svc(SC_HANDLE);

impl Drop for Svc {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn open_scm() -> Result<Scm, String> {
    // SAFETY: NULL machine/database names select the local machine's default
    // database; SC_MANAGER_CONNECT needs no elevation.
    unsafe { OpenSCManagerW(None, None, SC_MANAGER_CONNECT) }
        .map(Scm)
        .map_err(|e| format!("OpenSCManager: {}", svc_error(&e)))
}

fn open_service(scm: &Scm, service: &str, access: u32) -> Result<Svc, String> {
    let name = HSTRING::from(service);
    // SAFETY: `name` outlives the call; `scm.0` is a valid SCM handle.
    unsafe { OpenServiceW(scm.0, &name, access) }
        .map(Svc)
        .map_err(|e| format!("OpenService({service}): {}", svc_error(&e)))
}

/// Win32 error code of a `windows` error. Win32 failures are wrapped as
/// `HRESULT_FROM_WIN32(code)` — the Win32 code lives in the low 16 bits.
fn win32_code(e: &windows::core::Error) -> u32 {
    (e.code().0 as u32) & 0xFFFF
}

/// Format a Win32 error, appending an elevation hint for access-denied.
fn svc_error(e: &windows::core::Error) -> String {
    let mut msg = format!("{e}");
    if win32_code(e) == ERROR_ACCESS_DENIED {
        msg.push_str(
            " — access denied: run basalt-manager as administrator to control Windows services, or switch to command mode",
        );
    }
    msg
}

/// Query the service state. `Ok(SvcState::Missing)` when the service does not
/// exist; `Err` on SCM/open failures (e.g. access denied).
pub fn query_state(service: &str) -> Result<SvcState, String> {
    let scm = open_scm()?;
    let name = HSTRING::from(service);
    // SAFETY: `name` outlives the call; `scm.0` is a valid SCM handle.
    let svc = match unsafe { OpenServiceW(scm.0, &name, SERVICE_QUERY_STATUS) } {
        Ok(h) => Svc(h),
        Err(e) => {
            if win32_code(&e) == ERROR_SERVICE_DOES_NOT_EXIST {
                return Ok(SvcState::Missing);
            }
            return Err(format!("OpenService({service}): {}", svc_error(&e)));
        }
    };
    let mut status = SERVICE_STATUS::default();
    // SAFETY: `svc.0` is a valid service handle; `status` is valid for the
    // whole call (CopyType, fully initialized by Default).
    unsafe { QueryServiceStatus(svc.0, &mut status) }
        .map_err(|e| format!("QueryServiceStatus({service}): {}", svc_error(&e)))?;
    let s = status.dwCurrentState.0;
    Ok(
        if s == SERVICE_RUNNING.0 {
            SvcState::Running
        } else if s == SERVICE_START_PENDING.0 {
            SvcState::StartPending
        } else if s == SERVICE_STOP_PENDING.0 {
            SvcState::StopPending
        } else if s == SERVICE_PAUSE_PENDING.0 {
            SvcState::PausePending
        } else if s == SERVICE_PAUSED.0 {
            SvcState::Paused
        } else {
            SvcState::Stopped
        },
    )
}

/// Whether a service with this name exists (regardless of state). Access
/// problems count as "not usable" (false) — the caller cannot control it then.
pub fn exists(service: &str) -> bool {
    match query_state(service) {
        Ok(SvcState::Missing) => false,
        Ok(_) => true,
        Err(_) => false,
    }
}

/// Start the service. Already-running is not an error (mirrors
/// `systemctl start` being idempotent).
pub fn start(service: &str) -> Result<(), String> {
    let scm = open_scm()?;
    let svc = open_service(&scm, service, SERVICE_START)?;
    // SAFETY: `svc.0` is a valid service handle opened with SERVICE_START;
    // no argument vector is passed (the service's own binPath args are used).
    let res = unsafe { StartServiceW(svc.0, None) };
    match res {
        Ok(()) => Ok(()),
        Err(e) if win32_code(&e) == ERROR_SERVICE_ALREADY_RUNNING => Ok(()),
        Err(e) => Err(format!("StartService({service}): {}", svc_error(&e))),
    }
}

/// Stop the service and wait (bounded, ~5 s) for it to actually stop, mirroring
/// `systemctl stop`'s synchronous semantics. A service that is still stopping
/// when the deadline passes is reported as success (the stop was requested).
pub fn stop(service: &str) -> Result<(), String> {
    let scm = open_scm()?;
    let svc = open_service(&scm, service, SERVICE_STOP)?;
    let mut status = SERVICE_STATUS::default();
    // SAFETY: `svc.0` is a valid service handle opened with SERVICE_STOP.
    let res = unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut status) };
    if let Err(e) = res {
        if win32_code(&e) == ERROR_SERVICE_NOT_ACTIVE {
            return Ok(()); // already stopped
        }
        return Err(format!("ControlService({service}): {}", svc_error(&e)));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
        // SAFETY: same handle/status as above.
        match unsafe { QueryServiceStatus(svc.0, &mut status) } {
            Ok(_) => {
                if status.dwCurrentState.0 == SERVICE_STOPPED.0 {
                    return Ok(());
                }
            }
            // Handle invalid (service gone) — treat as stopped.
            Err(_) => return Ok(()),
        }
    }
    Ok(())
}

/// Restart the service (stop, then start).
pub fn restart(service: &str) -> Result<(), String> {
    stop(service)?;
    start(service)
}

/// The service's binary path (`QueryServiceConfigW` → `lpBinaryPathName`),
/// e.g. `"C:\Program Files\basalt\bin\basalt.exe" --config ...`. `None` when
/// the service cannot be opened/queried.
pub fn bin_path(service: &str) -> Option<String> {
    let scm = open_scm().ok()?;
    let svc = open_service(&scm, service, SERVICE_QUERY_CONFIG).ok()?;
    let mut needed = 0u32;
    // First pass: null buffer → the call fails with ERROR_INSUFFICIENT_BUFFER
    // but reports the required size in `needed`.
    // SAFETY: null config buffer is the documented way to query the size.
    let _ = unsafe { QueryServiceConfigW(svc.0, None, 0, &mut needed) };
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    // SAFETY: `buf` is `needed` bytes, aligned enough for the config struct
    // (the SCM only writes through it); the pointer is valid for the call.
    let res = unsafe {
        QueryServiceConfigW(
            svc.0,
            Some(buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW),
            needed,
            &mut needed,
        )
    };
    if res.is_err() {
        return None;
    }
    unsafe {
        let cfg = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
        let p = cfg.lpBinaryPathName;
        if p.0.is_null() {
            return None;
        }
        p.to_string().ok()
    }
}

/// Split a service binary path into argv. Windows convention: backslashes are
/// literal, double quotes group whitespace (unlike POSIX `shlex_split`, which
/// treats `\` as an escape).
pub fn parse_bin_path(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut in_quotes = false;
    for c in raw.chars() {
        if c == '"' {
            in_quotes = !in_quotes;
            in_word = true;
        } else if c.is_whitespace() && !in_quotes {
            if in_word {
                out.push(std::mem::take(&mut cur));
                in_word = false;
            }
        } else {
            cur.push(c);
            in_word = true;
        }
    }
    if in_word {
        out.push(cur);
    }
    out
}