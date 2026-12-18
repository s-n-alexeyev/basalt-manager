//! Single-instance lock via `flock(2)` on two paths (current + legacy name),
//! plus helpers to identify an already-running copy for the "another copy is
//! running" notice. Mirrors `acquire_single_instance_lock` and friends.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::path::Path;

use crate::paths;

/// Keeps the lock files open for the lifetime of the process; dropping it
/// releases both flocks.
pub struct InstanceLock {
    _files: Vec<File>,
}

/// Try to take both locks non-blockingly. Returns `Some` holder on success,
/// `None` if either lock is already held by another process.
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

/// PID recorded in either lock file, if that process still exists.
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
/// silently. Returns `None` when nothing recognizable is running.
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
