//! Windows service runner — Windows-only.
//!
//! A plain `basalt.exe` cannot be a Windows service (it does not call
//! `StartServiceCtrlDispatcher` / handles stop control). The manager therefore
//! registers itself as the service (`--service-runner …`) and this module
//! implements the service lifecycle: it starts the engine child inside a job
//! object (so Stop terminates `basalt.exe` and its `.venv` Python workers,
//! releasing file locks for installs), redirects engine output to the command
//! log, reports `SERVICE_RUNNING` / `SERVICE_STOPPED`, and restarts a crashed
//! engine while the service stays running.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE,
    SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    SetServiceStatus, StartServiceCtrlDispatcherW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};
use windows::core::{PCWSTR, PWSTR};

const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

static RUNNER_SPEC: Mutex<Option<RunnerSpec>> = Mutex::new(None);
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static STATUS_HANDLE: AtomicUsize = AtomicUsize::new(0);
static CURRENT_STATE: AtomicU32 = AtomicU32::new(SERVICE_STOPPED.0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerSpec {
    pub service: String,
    pub log: String,
    pub engine_argv: Vec<String>,
}

/// Parse the arguments that follow `--service-runner` in the service binPath:
/// `--name <svc> --log <path> <engine argv…>`.
pub fn parse_runner_args(args: &[String]) -> Option<RunnerSpec> {
    let mut service = String::new();
    let mut log = String::new();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--name" => {
                if i + 1 < args.len() {
                    service = args[i + 1].clone();
                    i += 2;
                } else {
                    i += 1;
                }
            }
            "--log" => {
                if i + 1 < args.len() {
                    log = args[i + 1].clone();
                    i += 2;
                } else {
                    i += 1;
                }
            }
            _ => {
                let engine_argv = args[i..].to_vec();
                if engine_argv.is_empty() || service.is_empty() {
                    return None;
                }
                return Some(RunnerSpec {
                    service,
                    log,
                    engine_argv,
                });
            }
        }
    }
    None
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn write_log(log: &str, msg: &str) {
    if log.is_empty() {
        return;
    }
    let path = Path::new(log);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
    {
        let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(f, "[service {stamp}] {msg}");
    }
}

fn set_state(state: SERVICE_STATUS_CURRENT_STATE, exit_code: u32, checkpoint: u32, wait_hint: u32) {
    CURRENT_STATE.store(state.0, Ordering::SeqCst);
    let raw = STATUS_HANDLE.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let mut st = SERVICE_STATUS::default();
    st.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    st.dwCurrentState = state;
    st.dwControlsAccepted = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN;
    st.dwWin32ExitCode = exit_code;
    st.dwServiceSpecificExitCode = 0;
    st.dwCheckPoint = checkpoint;
    st.dwWaitHint = wait_hint;
    unsafe {
        let _ = SetServiceStatus(SERVICE_STATUS_HANDLE(raw as *mut core::ffi::c_void), &st);
    }
}

unsafe extern "system" fn service_handler(
    control: u32,
    _event: u32,
    _data: *mut core::ffi::c_void,
    _context: *mut core::ffi::c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            STOP_REQUESTED.store(true, Ordering::SeqCst);
            0
        }
        SERVICE_CONTROL_INTERROGATE => {
            let raw = STATUS_HANDLE.load(Ordering::SeqCst);
            if raw != 0 {
                let mut st = SERVICE_STATUS::default();
                st.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
                st.dwCurrentState =
                    SERVICE_STATUS_CURRENT_STATE(CURRENT_STATE.load(Ordering::SeqCst));
                st.dwControlsAccepted = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN;
                st.dwWin32ExitCode = 0;
                unsafe {
                    let _ =
                        SetServiceStatus(SERVICE_STATUS_HANDLE(raw as *mut core::ffi::c_void), &st);
                }
            }
            0
        }
        _ => 0,
    }
}

struct EngineRun {
    job: HANDLE,
    process: HANDLE,
    pid: u32,
}

fn spawn_engine(spec: &RunnerSpec) -> Result<EngineRun, String> {
    let exe = spec
        .engine_argv
        .first()
        .ok_or_else(|| "service runner has no engine executable".to_string())?;
    let mut cmd = crate::platform::hidden_command(exe);
    cmd.args(&spec.engine_argv[1..]).stdin(Stdio::null());
    if let Some(parent) = Path::new(&spec.log).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let out = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&spec.log)
        .map_err(|e| format!("service log open failed: {e}"))?;
    let err = out
        .try_clone()
        .map_err(|e| format!("service log clone failed: {e}"))?;
    cmd.stdout(Stdio::from(out)).stderr(Stdio::from(err));
    if let Some(wd) = crate::util::engine_argv_work_dir(&spec.engine_argv) {
        if wd.is_dir() {
            cmd.current_dir(wd);
        }
    }
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW_FLAG);
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("engine spawn failed: {e}"))?;
    let pid = child.id();
    // The process handle is owned by us below; leak the std Child wrapper so
    // it does not close/terminate the engine behind our back.
    std::mem::forget(child);

    let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
        .map_err(|e| format!("CreateJobObject: {e}"))?;
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let job_set = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    let access = windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS(
        PROCESS_SET_QUOTA.0 | PROCESS_TERMINATE.0 | PROCESS_QUERY_LIMITED_INFORMATION.0,
    );
    let process = match unsafe { OpenProcess(access, false, pid) } {
        Ok(h) => h,
        Err(e) => {
            let _ = unsafe { CloseHandle(job) };
            let _ = crate::win_process::terminate_pid_wait(pid, 5000);
            return Err(format!("OpenProcess({pid}): {e}"));
        }
    };
    if let Err(e) = job_set {
        let _ = unsafe { CloseHandle(process) };
        let _ = unsafe { CloseHandle(job) };
        let _ = crate::win_process::terminate_pid_wait(pid, 5000);
        return Err(format!("SetInformationJobObject: {e}"));
    }
    if let Err(e) = unsafe { AssignProcessToJobObject(job, process) } {
        let _ = unsafe { CloseHandle(process) };
        let _ = unsafe { CloseHandle(job) };
        let _ = crate::win_process::terminate_pid_wait(pid, 5000);
        return Err(format!("AssignProcessToJobObject({pid}): {e}"));
    }
    Ok(EngineRun { job, process, pid })
}

fn stop_engine_run(run: &EngineRun) {
    unsafe {
        let _ = TerminateJobObject(run.job, 1);
    }
    let _ = crate::win_process::wait_handle(run.process, 8000);
    crate::win_process::close_handle(run.process);
    crate::win_process::close_handle(run.job);
}

fn release_engine_run(run: &EngineRun) {
    // Closing the job with KILL_ON_JOB_CLOSE also reaps lingering children.
    crate::win_process::close_handle(run.process);
    crate::win_process::close_handle(run.job);
}

fn run_engine_forever(spec: &RunnerSpec) {
    loop {
        if STOP_REQUESTED.load(Ordering::SeqCst) {
            break;
        }
        match spawn_engine(spec) {
            Ok(run) => {
                write_log(&spec.log, &format!("engine started (pid {})", run.pid));
                let mut exited_normally = false;
                loop {
                    if STOP_REQUESTED.load(Ordering::SeqCst) {
                        set_state(SERVICE_STOP_PENDING, 0, 1, 8000);
                        write_log(&spec.log, "stop requested; terminating engine job");
                        stop_engine_run(&run);
                        set_state(SERVICE_STOPPED, 0, 0, 0);
                        return;
                    }
                    let w = crate::win_process::wait_handle(run.process, 250);
                    if w == WAIT_OBJECT_0 {
                        exited_normally = true;
                        break;
                    }
                    if w != WAIT_TIMEOUT {
                        break;
                    }
                }
                if exited_normally {
                    write_log(&spec.log, "engine process exited; restarting in 5 s");
                } else {
                    write_log(&spec.log, "engine wait failed; restarting in 5 s");
                }
                release_engine_run(&run);
            }
            Err(e) => write_log(
                &spec.log,
                &format!("engine start failed: {e}; retrying in 5 s"),
            ),
        }
        // Restart after a crash with a short pause that still honours stop.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if STOP_REQUESTED.load(Ordering::SeqCst) {
                set_state(SERVICE_STOPPED, 0, 0, 0);
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    set_state(SERVICE_STOPPED, 0, 0, 0);
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let spec = match RUNNER_SPEC.lock() {
        Ok(g) => g.clone(),
        Err(_) => None,
    };
    let Some(spec) = spec else {
        return;
    };
    let name_w = wide(&spec.service);
    let handle = match unsafe {
        RegisterServiceCtrlHandlerExW(
            PCWSTR::from_raw(name_w.as_ptr()),
            Some(service_handler),
            None,
        )
    } {
        Ok(h) => h,
        Err(e) => {
            write_log(
                &spec.log,
                &format!("RegisterServiceCtrlHandlerEx failed: {e}"),
            );
            return;
        }
    };
    STATUS_HANDLE.store(handle.0 as usize, Ordering::SeqCst);
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    set_state(SERVICE_START_PENDING, 0, 1, 5000);
    set_state(SERVICE_RUNNING, 0, 0, 0);
    write_log(&spec.log, "service runner entered SERVICE_RUNNING");
    run_engine_forever(&spec);
}

/// Entry point for `--service-runner …`: register the service dispatcher and
/// block until the service stops. Returns the process exit code.
pub fn run_service_runner(args: &[String]) -> i32 {
    let Some(spec) = parse_runner_args(args) else {
        crate::util::warn("--service-runner requires --name <svc> --log <path> <engine argv…>");
        return 2;
    };
    let name_w = wide(&spec.service);
    *RUNNER_SPEC.lock().unwrap_or_else(|e| e.into_inner()) = Some(spec);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name_w.as_ptr() as *mut u16),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    match unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } {
        Ok(()) => 0,
        Err(e) => {
            // 1063 = ERROR_FAILED_SERVICE_CONTROLLER_CONNECT (started outside
            // SCM); harmless diagnostic, never panics.
            let _ = e;
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_args_parse_name_log_and_engine_argv() {
        let args = vec![
            "--name".to_string(),
            "basalt".to_string(),
            "--log".to_string(),
            r"C:\log\command.log".to_string(),
            r"C:\eng\bin\basalt.exe".to_string(),
            "serve".to_string(),
            "--config".to_string(),
            r"C:\eng\config.json".to_string(),
            "--lazy".to_string(),
        ];
        let spec = parse_runner_args(&args).expect("runner args parse");
        assert_eq!(spec.service, "basalt");
        assert_eq!(spec.log, r"C:\log\command.log");
        assert_eq!(spec.engine_argv.len(), 5);
        assert_eq!(spec.engine_argv[0], r"C:\eng\bin\basalt.exe");
        assert!(parse_runner_args(&["--name".to_string()]).is_none());
    }
}
