//! Windows Service Control Manager (SCM) control and registration
//! — Windows-only.
//!
//! The manager registers its own Windows service for `launch_mode` daemon:
//! the service `binPath` runs the manager executable as a service runner
//! (`--service-runner …`), which starts `basalt.exe` in a job object and
//! reports proper service state (a plain console executable cannot be a
//! Windows service itself). Registration/update/delete need administrator
//! rights and go through the UAC worker (`--uac-service-worker`); the service
//! gets a DACL granting the current user start/stop/query so engine control
//! needs no UAC prompt after registration.
//!
//! Mirrors the Unix `systemctl` calls in [`crate::service`]: `query_state` ≈
//! `systemctl is-active`, `start`/`stop`/`restart` ≈ `systemctl
//! start|stop|restart`, plus create/update for the manager-owned service.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{
    AddAccessAllowedAce, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor,
    SetSecurityDescriptorDacl, TokenUser, ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    TOKEN_QUERY, TOKEN_USER, ACL_REVISION,
};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
    CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW, QueryServiceConfigW,
    QueryServiceStatus, SetServiceObjectSecurity, StartServiceW, SC_HANDLE, SC_MANAGER_CONNECT,
    SC_MANAGER_CREATE_SERVICE, SERVICE_ALL_ACCESS,
    QUERY_SERVICE_CONFIGW, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW,
    SERVICE_DEMAND_START, SERVICE_ERROR_NORMAL, SERVICE_INTERROGATE, SERVICE_PAUSE_CONTINUE,
    SERVICE_PAUSED, SERVICE_PAUSE_PENDING, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STOP,
    SERVICE_STOPPED, SERVICE_STOP_PENDING, SERVICE_WIN32_OWN_PROCESS,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Win32 error codes used for dispatch (from `Win32::Foundation`, but kept as
/// plain numbers to avoid pulling the whole error enum into every message).
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_SERVICE_ALREADY_RUNNING: u32 = 1056;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
const ERROR_SERVICE_NOT_ACTIVE: u32 = 1062;
const ERROR_SERVICE_EXISTS: u32 = 1073;
const DELETE_ACCESS: u32 = 0x0001_0000;
const READ_CONTROL: u32 = 0x0002_0000;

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

fn open_scm_admin() -> Result<Scm, String> {
    // Creation/changes need admin rights; used only from the elevated helper
    // or an already-elevated manager.
    unsafe { OpenSCManagerW(None, None, SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE) }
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
            " — access denied: administrator rights are required for this Windows service operation",
        );
    }
    msg
}

fn is_access_denied_msg(s: &str) -> bool {
    s.contains("access denied") || s.contains("0x80070005")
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

fn start_direct(service: &str) -> Result<(), String> {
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

fn stop_direct(service: &str) -> Result<(), String> {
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
    let deadline = Instant::now() + Duration::from_secs(10);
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

fn restart_direct(service: &str) -> Result<(), String> {
    stop_direct(service)?;
    start_direct(service)
}

/// Start the service. Already-running is not an error (mirrors
/// `systemctl start` being idempotent). If the service DACL denies the
/// expected current-user right (older registration), falls back to the
/// elevated helper (one UAC prompt).
pub fn start(service: &str) -> Result<(), String> {
    match start_direct(service) {
        Ok(()) => Ok(()),
        Err(e) if is_access_denied_msg(&e) => {
            run_service_action(&ServiceRequest::control("start", service)).map(|_| ())
        }
        Err(e) => Err(e),
    }
}

/// Stop the service and wait (bounded) for it to actually stop, mirroring
/// `systemctl stop`'s synchronous semantics. A service that is still stopping
/// when the deadline passes is reported as success (the stop was requested).
pub fn stop(service: &str) -> Result<(), String> {
    match stop_direct(service) {
        Ok(()) => Ok(()),
        Err(e) if is_access_denied_msg(&e) => {
            run_service_action(&ServiceRequest::control("stop", service)).map(|_| ())
        }
        Err(e) => Err(e),
    }
}

/// Restart the service (stop, then start).
pub fn restart(service: &str) -> Result<(), String> {
    match restart_direct(service) {
        Ok(()) => Ok(()),
        Err(e) if is_access_denied_msg(&e) => {
            run_service_action(&ServiceRequest::control("restart", service)).map(|_| ())
        }
        Err(e) => Err(e),
    }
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

/// Split a service binary path into argv using the Windows command-line rules
/// (backslashes literal, double quotes group whitespace; never POSIX single
/// quotes).
pub fn parse_bin_path(raw: &str) -> Vec<String> {
    crate::util::windows_split_command_line(raw)
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// Service registration / update / deletion (elevated helper)
// ---------------------------------------------------------------------------

/// Request handled by the UAC service worker or executed directly when the
/// manager already runs elevated.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServiceRequest {
    pub action: String,
    pub service: String,
    #[serde(default)]
    pub bin_path: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
}

impl ServiceRequest {
    pub fn install(service: &str, bin_path: &str) -> Self {
        ServiceRequest {
            action: "install".to_string(),
            service: service.to_string(),
            bin_path: bin_path.to_string(),
            display_name: "Basalt Engine".to_string(),
            description: "Basalt inference engine (managed by basalt-manager)".to_string(),
        }
    }

    pub fn control(action: &str, service: &str) -> Self {
        ServiceRequest {
            action: action.to_string(),
            service: service.to_string(),
            ..Default::default()
        }
    }
}

fn grant_current_user_control(handle: SC_HANDLE) -> Result<(), String> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
        .map_err(|e| format!("OpenProcessToken: {e}"))?;
    let result = (|| -> Result<(), String> {
        let mut needed = 0u32;
        let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
        if needed == 0 {
            return Err("GetTokenInformation(TokenUser) size query failed".to_string());
        }
        let mut buf = vec![0u8; needed as usize];
        unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                needed,
                &mut needed,
            )
        }
        .map_err(|e| format!("GetTokenInformation(TokenUser): {e}"))?;
        let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };

        let mut acl_storage = vec![0u64; 64];
        let pacl = acl_storage.as_mut_ptr() as *mut ACL;
        unsafe { InitializeAcl(pacl, (acl_storage.len() * 8) as u32, ACL_REVISION) }
            .map_err(|e| format!("InitializeAcl: {e}"))?;
        let mask = SERVICE_START
            | SERVICE_STOP
            | SERVICE_QUERY_STATUS
            | SERVICE_QUERY_CONFIG
            | SERVICE_INTERROGATE
            | SERVICE_PAUSE_CONTINUE
            | READ_CONTROL;
        unsafe { AddAccessAllowedAce(pacl, ACL_REVISION, mask, sid) }
            .map_err(|e| format!("AddAccessAllowedAce: {e}"))?;

        let mut sd_storage = vec![0u64; 16];
        let sd = PSECURITY_DESCRIPTOR(sd_storage.as_mut_ptr() as *mut core::ffi::c_void);
        unsafe { InitializeSecurityDescriptor(sd, 1) }
            .map_err(|e| format!("InitializeSecurityDescriptor: {e}"))?;
        unsafe { SetSecurityDescriptorDacl(sd, true, Some(pacl as *const ACL), false) }
            .map_err(|e| format!("SetSecurityDescriptorDacl: {e}"))?;
        unsafe { SetServiceObjectSecurity(handle, DACL_SECURITY_INFORMATION, sd) }
            .map_err(|e| format!("SetServiceObjectSecurity: {e}"))?;
        Ok(())
    })();
    let _ = unsafe { CloseHandle(token) };
    result
}

fn set_description(handle: SC_HANDLE, description: &str) -> Result<(), String> {
    let mut desc_w = wide(description);
    let sd = SERVICE_DESCRIPTIONW {
        lpDescription: PWSTR(desc_w.as_mut_ptr()),
    };
    unsafe {
        ChangeServiceConfig2W(
            handle,
            SERVICE_CONFIG_DESCRIPTION,
            Some(&sd as *const _ as *const core::ffi::c_void),
        )
    }
    .map_err(|e| format!("ChangeServiceConfig2W(description): {e}"))
}

/// Create or update the manager-owned service and grant the current user
/// start/stop/query rights. Runs in the elevated helper (or elevated manager).
fn install_or_update(req: &ServiceRequest) -> Result<String, String> {
    if req.service.trim().is_empty() || req.bin_path.trim().is_empty() {
        return Err("service request is missing the service name or binPath".to_string());
    }
    let scm = open_scm_admin()?;
    let name = HSTRING::from(req.service.as_str());
    let display_s = req.display_name.trim();
    let display = HSTRING::from(if display_s.is_empty() {
        "Basalt Engine"
    } else {
        display_s
    });
    let bin = HSTRING::from(req.bin_path.as_str());
    let created = unsafe {
        CreateServiceW(
            scm.0,
            &name,
            &display,
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_DEMAND_START,
            SERVICE_ERROR_NORMAL,
            &bin,
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
    };
    let (handle, existed) = match created {
        Ok(h) => (Svc(h), false),
        Err(e) if win32_code(&e) == ERROR_SERVICE_EXISTS => {
            let svc = unsafe { OpenServiceW(scm.0, &name, SERVICE_ALL_ACCESS) }
                .map(Svc)
                .map_err(|e| format!("OpenService({}): {}", req.service, svc_error(&e)))?;
            (svc, true)
        }
        Err(e) => {
            return Err(format!(
                "CreateService({}): {}",
                req.service,
                svc_error(&e)
            ));
        }
    };
    unsafe {
        ChangeServiceConfigW(
            handle.0,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_DEMAND_START,
            SERVICE_ERROR_NORMAL,
            &bin,
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            &display,
        )
    }
    .map_err(|e| format!("ChangeServiceConfig({}): {}", req.service, svc_error(&e)))?;

    let _ = set_description(handle.0, req.description.trim());
    grant_current_user_control(handle.0)?;
    Ok(format!(
        "service «{}» {}",
        req.service,
        if existed { "updated" } else { "created" }
    ))
}

fn delete_service(service: &str) -> Result<String, String> {
    let scm = open_scm_admin()?;
    let name = HSTRING::from(service);
    let svc = match unsafe { OpenServiceW(scm.0, &name, DELETE_ACCESS | SERVICE_STOP) } {
        Ok(h) => Svc(h),
        Err(e) if win32_code(&e) == ERROR_SERVICE_DOES_NOT_EXIST => {
            return Ok(String::new());
        }
        Err(e) => return Err(format!("OpenService({service}): {}", svc_error(&e))),
    };
    let mut status = SERVICE_STATUS::default();
    let _ = unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut status) };
    // Give the runner a moment to terminate its engine job before deletion.
    std::thread::sleep(Duration::from_millis(500));
    unsafe { DeleteService(svc.0) }
        .map_err(|e| format!("DeleteService({service}): {}", svc_error(&e)))?;
    Ok(format!("service «{service}» deleted"))
}

fn execute_request(req: &ServiceRequest) -> Result<String, String> {
    match req.action.as_str() {
        "install" => install_or_update(req),
        "delete" => delete_service(&req.service),
        "start" => start_direct(&req.service).map(|_| String::new()),
        "stop" => stop_direct(&req.service).map(|_| String::new()),
        "restart" => restart_direct(&req.service).map(|_| String::new()),
        other => Err(format!("unknown service action: {other}")),
    }
}

fn service_result_path(manifest: &Path) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("{}.result.json", manifest.to_string_lossy()))
}

/// Run a privileged service request. If the manager is already elevated the
/// action runs in-process; otherwise it is handed to the hidden elevated
/// helper (`--uac-service-worker`, UAC prompt) and the result file is awaited.
pub fn run_service_action(req: &ServiceRequest) -> Result<String, String> {
    if crate::uac::is_elevated() {
        return execute_request(req);
    }
    let token = crate::platform::user_token();
    let manifest = crate::platform::temp_dir().join(format!(
        "basalt-service-uac-{token}-{}.json",
        req.action
    ));
    let result_path = service_result_path(&manifest);
    let _ = std::fs::remove_file(&result_path);
    std::fs::write(
        &manifest,
        serde_json::to_vec_pretty(req).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("service manifest write failed: {e}"))?;
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let args = vec![
        "--uac-service-worker".to_string(),
        manifest.to_string_lossy().into_owned(),
    ];
    let launch = crate::uac::run_elevated(&exe, &args);
    let outcome = if let Err(e) = launch {
        let _ = std::fs::remove_file(&manifest);
        Err(e)
    } else {
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut result = Err(
            "elevated service helper timed out (UAC declined or the helper crashed)".to_string(),
        );
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(250));
            if let Ok(text) = std::fs::read_to_string(&result_path) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                    let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                    let message =
                        v.get("message").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let error =
                        v.get("error").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    result = if ok {
                        Ok(message)
                    } else if error.is_empty() {
                        Err("elevated service action failed".to_string())
                    } else {
                        Err(error)
                    };
                    break;
                }
            }
        }
        let _ = std::fs::remove_file(&result_path);
        let _ = std::fs::remove_file(&manifest);
        result
    };
    outcome
}

/// Entry point of the elevated helper (`--uac-service-worker <manifest>`):
/// performs one service action with admin rights and writes the result file
/// the parent waits for. Returns the process exit code.
pub fn uac_service_worker(manifest_path: &str) -> i32 {
    let manifest = Path::new(manifest_path);
    let result_path = service_result_path(manifest);
    let outcome = (|| -> Result<String, String> {
        let text = std::fs::read_to_string(manifest)
            .map_err(|e| format!("service manifest read failed: {e}"))?;
        let req: ServiceRequest =
            serde_json::from_str(&text).map_err(|e| format!("service manifest parse failed: {e}"))?;
        execute_request(&req)
    })();
    let (ok, message, error) = match outcome {
        Ok(m) => (true, m, String::new()),
        Err(e) => (false, String::new(), e),
    };
    let out = serde_json::json!({ "ok": ok, "message": message, "error": error });
    let _ = std::fs::write(&result_path, serde_json::to_vec_pretty(&out).unwrap_or_default());
    if ok {
        0
    } else {
        1
    }
}
