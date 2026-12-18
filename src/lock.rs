//! Single-instance lock plus helpers to identify an already-running copy.
//!
//! Unix: `flock(2)` on two paths (current + legacy name) and `/proc` inspection
//! to name the running copy. Windows: a named mutex per name (single-instance);
//! the `/proc`-based "which copy is running" helpers are Unix-only and return
//! `None` on Windows. Mirrors `acquire_single_instance_lock` and friends.

#[cfg(unix)]
use std::path::Path;

#[cfg(unix)]
use crate::paths;

#[cfg(unix)]
use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::os::unix::io::AsRawFd;

/// Keeps the lock held for the lifetime of the process; dropping it releases
/// both flocks (Unix) or closes both mutex handles (Windows).
#[cfg(unix)]
pub struct InstanceLock {
    _files: Vec<File>,
}

#[cfg(windows)]
pub struct InstanceLock {
    _mutexes: Vec<windows::Win32::Foundation::HANDLE>,
}

#[cfg(windows)]
impl Drop for InstanceLock {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        for h in self._mutexes.drain(..) {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

/// Try to take both locks non-blockingly. Returns `Some` holder on success,
/// `None` if either lock is already held by another process.
#[cfg(unix)]
pub fn acquire() -> Option<InstanceLock> {
    let mut files: Vec<File> = Vec::new();
    for path in [paths::app_lock_path(), paths::legacy_lock_path()] {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .open(&path)
            .ok()?;
        // Non-blocking exclusive flock; on failure bail out entirely.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return None;
        }
        let pid = std::process::id().to_string();
        if file.set_len(0).is_ok() {
            let _ = file.write_all(pid.as_bytes());
            let _ = file.flush();
        }
        files.push(file);
    }
    if files.is_empty() {
        None
    } else {
        Some(InstanceLock { _files: files })
    }
}

/// Windows single-instance: a named mutex per name (app + legacy). If either
/// mutex already exists, another copy is running → `None`.
#[cfg(windows)]
pub fn acquire() -> Option<InstanceLock> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;

    let token = crate::platform::user_token();
    let mut handles: Vec<windows::Win32::Foundation::HANDLE> = Vec::new();
    for name in [
        format!("basalt-manager-{token}"),
        format!("basalt-manage-{token}"),
    ] {
        let hstring = HSTRING::from(name);
        let handle = unsafe { CreateMutexW(None, false, &hstring) };
        match handle {
            Ok(h) => {
                let err = unsafe { GetLastError() };
                if err == ERROR_ALREADY_EXISTS {
                    unsafe {
                        let _ = CloseHandle(h);
                        for prev in handles.drain(..) {
                            let _ = CloseHandle(prev);
                        }
                    }
                    return None;
                }
                handles.push(h);
            }
            Err(_) => {
                unsafe {
                    for prev in handles.drain(..) {
                        let _ = CloseHandle(prev);
                    }
                }
                return None;
            }
        }
    }
    if handles.is_empty() {
        None
    } else {
        Some(InstanceLock { _mutexes: handles })
    }
}

/// PID recorded in either lock file, if that process still exists. Unix only
/// (via `/proc`); Windows returns `None`.
#[cfg(unix)]
pub fn lock_holder_pid() -> Option<u32> {
    for path in [paths::app_lock_path(), paths::legacy_lock_path()] {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                if Path::new(&format!("/proc/{pid}")).is_dir() {
                    return Some(pid);
                }
            }
        }
    }
    None
}

#[cfg(windows)]
pub fn lock_holder_pid() -> Option<u32> {
    None
}

#[cfg(unix)]
fn proc_uid(pid_dir: &Path) -> Option<u32> {
    let status = std::fs::read_to_string(pid_dir.join("status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let uid = rest.split_whitespace().next()?.parse().ok()?;
            return Some(uid);
        }
    }
    None
}

#[cfg(unix)]
fn proc_cmdline(pid_dir: &Path) -> Option<Vec<String>> {
    let raw = std::fs::read(pid_dir.join("cmdline")).ok()?;
    let args: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|b| !b.is_empty())
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .collect();
    if args.is_empty() {
        None
    } else {
        Some(args)
    }
}

/// Path of an already-running basalt-manager copy (script or binary), used so a
/// second launch can say which file currently owns the tray instead of exiting
/// silently. Unix only (`/proc` enumeration); Windows returns `None`.
#[cfg(unix)]
pub fn running_instance_script() -> Option<String> {
    let my_uid = unsafe { libc::geteuid() };
    let my_pid = std::process::id();
    let holder = lock_holder_pid();
    let proc_dir = Path::new("/proc");
    let entries = std::fs::read_dir(proc_dir).ok()?;
    let mut fallback: Option<String> = None;
    let mut entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == my_pid {
            continue;
        }
        let pid_dir = proc_dir.join(&name);
        if proc_uid(&pid_dir) != Some(my_uid) {
            continue;
        }
        let Some(argv) = proc_cmdline(&pid_dir) else {
            continue;
        };
        let first = Path::new(&argv[0])
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        // Recognise the Python copy (interpreter + script) and any basalt-manage*
        // binary/script.
        let is_python = first.starts_with("python");
        let mentions_script = argv.iter().skip(1).any(|arg| {
            let base = Path::new(arg)
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            base.starts_with("basalt-manage")
        });
        let is_binary = first.starts_with("basalt-manage");
        if !(is_python || is_binary || mentions_script) {
            continue;
        }
        // Prefer the holder; otherwise the first match becomes the fallback.
        let candidate = if is_binary {
            argv[0].clone()
        } else if mentions_script {
            argv.iter()
                .skip(1)
                .find(|arg| {
                    let base = Path::new(arg.as_str())
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    base.starts_with("basalt-manage")
                })
                .cloned()
                .unwrap_or_else(|| argv[0].clone())
        } else {
            argv[0].clone()
        };
        if holder == Some(pid) {
            return Some(candidate);
        }
        if fallback.is_none() {
            fallback = Some(candidate);
        }
    }
    fallback
}

#[cfg(windows)]
pub fn running_instance_script() -> Option<String> {
    None
}

/// realpath of the current executable (best effort).
pub fn own_program_path() -> String {
    let raw = std::env::current_exe().unwrap_or_default();
    if raw.as_os_str().is_empty() {
        return String::new();
    }
    std::fs::canonicalize(&raw)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| raw.to_string_lossy().into_owned())
}