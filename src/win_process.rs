//! Windows process discovery and termination — Windows-only.
//!
//! Used for command-mode engine detection/stopping (status after a manager
//! restart, the Stop action, install pre-stop) and by the install purge so a
//! running engine no longer locks `bin\basalt.exe` / `.venv\Scripts\python.exe`
//! (`Отказано в доступе` user report 30.12.2026). Images are matched by full
//! executable path (case-insensitive) via Toolhelp32 +
//! `QueryFullProcessImageNameW`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_EVENT, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE,
};

const SYNCHRONIZE: u32 = 0x0010_0000;

#[derive(Debug, Clone)]
pub struct ProcessEntry {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub image: Option<PathBuf>,
}

/// Normalise a Windows path for case-insensitive prefix comparison.
fn norm_path(p: &str) -> String {
    p.replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// Whether `image` lies inside directory `dir` (or equals it).
fn image_under_dir(image: &str, dir_norm: &str) -> bool {
    if dir_norm.is_empty() {
        return false;
    }
    let n = norm_path(image);
    n == dir_norm || n.starts_with(&format!("{dir_norm}\\"))
}

/// Full executable path of a process, or `None` when it cannot be queried
/// (system/protected process, already exited, access denied).
fn process_image(pid: u32) -> Option<PathBuf> {
    if pid == 0 || pid == unsafe { windows::Win32::System::Threading::GetCurrentProcessId() } {
        return None;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    let _ = unsafe { CloseHandle(handle) };
    if ok.is_err() || len == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
}

/// Snapshot of all processes with their full image path when available.
pub fn list_processes() -> Vec<ProcessEntry> {
    let snap = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(h) => h,
        Err(_) => return Vec::new(),
    };
    let mut entry = PROCESSENTRY32W::default();
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut out = Vec::new();
    let mut ok = unsafe { Process32FirstW(snap, &mut entry) }.is_ok();
    while ok {
        let end = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
        let pid = entry.th32ProcessID;
        let image = process_image(pid);
        out.push(ProcessEntry {
            pid,
            ppid: entry.th32ParentProcessID,
            name,
            image,
        });
        ok = unsafe { Process32NextW(snap, &mut entry) }.is_ok();
    }
    let _ = unsafe { CloseHandle(snap) };
    out
}

/// PIDs whose executable image lies inside `dir` (or equals it), excluding
/// the current process. Sorted ascending for stable diagnostics/tests.
pub fn pids_with_image_under(dir: &Path) -> Vec<u32> {
    let dir_norm = norm_path(&dir.to_string_lossy());
    if dir_norm.is_empty() {
        return Vec::new();
    }
    let myself = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
    let mut pids: Vec<u32> = list_processes()
        .into_iter()
        .filter(|p| p.pid != myself)
        .filter(|p| {
            p.image
                .as_ref()
                .map(|img| image_under_dir(&img.to_string_lossy(), &dir_norm))
                .unwrap_or(false)
        })
        .map(|p| p.pid)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// Descendant PIDs of `roots` (walking the Toolhelp32 parent links), excluding
/// the current process. Used when stopping the command-mode engine so a child
/// Python/tool process is not left behind on Windows (no process groups).
pub fn descendant_pids(roots: &[u32]) -> Vec<u32> {
    if roots.is_empty() {
        return Vec::new();
    }
    let myself = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
    let procs = list_processes();
    let mut children: std::collections::HashMap<u32, Vec<u32>> =
        std::collections::HashMap::new();
    for p in &procs {
        if p.ppid != p.pid && p.ppid != 0 {
            children.entry(p.ppid).or_default().push(p.pid);
        }
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut stack: Vec<u32> = roots.to_vec();
    while let Some(pid) = stack.pop() {
        let Some(kids) = children.get(&pid) else { continue };
        for &kid in kids {
            if kid == myself || !seen.insert(kid) {
                continue;
            }
            out.push(kid);
            stack.push(kid);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Terminate one process and wait up to `wait_ms` for it to exit. A process
/// that already exited is treated as success; access errors are reported.
pub fn terminate_pid_wait(pid: u32, wait_ms: u32) -> Result<(), String> {
    let access = PROCESS_ACCESS_RIGHTS(PROCESS_TERMINATE.0 | SYNCHRONIZE);
    let handle = match unsafe { OpenProcess(access, false, pid) } {
        Ok(h) => h,
        Err(e) => {
            // Gone between enumeration and kill: not an error.
            if !crate::service::pid_alive(pid as i32) {
                return Ok(());
            }
            return Err(format!("OpenProcess({pid}): {e}"));
        }
    };
    let term = unsafe { TerminateProcess(handle, 1) };
    let wait: WAIT_EVENT = unsafe { WaitForSingleObject(handle, wait_ms) };
    let _ = unsafe { CloseHandle(handle) };
    match term {
        Ok(()) => {
            // WAIT_OBJECT_0 = exited. A timeout still counts as stop requested
            // only if the process actually died; report the surviving pid.
            if wait == WAIT_OBJECT_0 || !crate::service::pid_alive(pid as i32) {
                Ok(())
            } else {
                Err(format!("process pid {pid} did not exit after termination"))
            }
        }
        Err(e) => {
            if !crate::service::pid_alive(pid as i32) {
                Ok(())
            } else {
                Err(format!("TerminateProcess({pid}): {e}"))
            }
        }
    }
}

/// Terminate a list of PIDs and wait for each to exit. Successful terminations
/// are returned in the result; failures are collected into one error message.
pub fn terminate_pids(pids: &[u32]) -> Result<(), String> {
    let mut errs = Vec::new();
    for &pid in pids {
        if pid == 0 || pid == unsafe { windows::Win32::System::Threading::GetCurrentProcessId() } {
            continue;
        }
        if let Err(e) = terminate_pid_wait(pid, 5000) {
            errs.push(e);
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

/// Stop every process whose executable image lies inside `dir`. Used before
/// the install purge so `bin\basalt.exe` and `.venv` Python workers release
/// their file locks. Returns the stopped PIDs.
pub fn stop_processes_in_dir(dir: &Path) -> Result<Vec<u32>, String> {
    let pids = pids_with_image_under(dir);
    if pids.is_empty() {
        return Ok(Vec::new());
    }
    terminate_pids(&pids)?;
    Ok(pids)
}

/// PIDs whose process image matches the executable of a Windows command line
/// (the generated launch command has an absolute exe path; a relative exe
/// falls back to a case-insensitive file-name match). Excludes the manager.
pub fn command_process_pids(command: &str) -> Vec<i32> {
    let command = command.trim();
    if command.is_empty() {
        return Vec::new();
    }
    let argv = crate::util::windows_split_command_line(command);
    let Some(exe) = argv.first() else {
        return Vec::new();
    };
    let exe_norm = norm_path(exe);
    let absolute = exe.contains(':') || exe.starts_with('\\');
    let exe_name = Path::new(exe)
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let myself = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
    let mut pids: Vec<i32> = Vec::new();
    for p in list_processes() {
        if p.pid == myself {
            continue;
        }
        let Some(image) = &p.image else { continue };
        let image_s = image.to_string_lossy();
        let image_norm = norm_path(&image_s);
        let matches = if absolute {
            image_norm == exe_norm
        } else if !exe_name.is_empty() {
            image
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase() == exe_name)
                .unwrap_or(false)
        } else {
            false
        };
        if matches {
            pids.push(p.pid as i32);
        }
    }
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// Wait helper used by the service runner (kept here so the runner does not
/// re-import the whole Threading module surface).
pub fn wait_handle(handle: HANDLE, ms: u32) -> WAIT_EVENT {
    unsafe { WaitForSingleObject(handle, ms) }
}

/// Best-effort close of a raw handle.
pub fn close_handle(handle: HANDLE) {
    let _ = unsafe { CloseHandle(handle) };
}

/// Wait for a set of PIDs to disappear (short bounded poll). Returns true if
/// all are dead before the deadline.
pub fn wait_pids_dead(pids: &[u32], timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if pids
            .iter()
            .all(|&p| p == 0 || !crate::service::pid_alive(p as i32))
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    pids.iter()
        .all(|&p| p == 0 || !crate::service::pid_alive(p as i32))
}
