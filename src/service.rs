//! Service control: systemctl queries (plain with sudo fallback), engine
//! argv/working-dir resolution, command-mode process spawning (new process
//! group), activity checks and the command log path/rotation. Mirrors
//! `_query_systemd`, `_service_argv_and_dir`, `is_active`, `_start_backend`,
//! `_stop_command_backend`, `command_log_path`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::Config;
use crate::paths;
use crate::sudo::{CmdResult, Sudo};
use crate::util::{expanduser, log_component, shlex_split};

#[cfg(windows)]
use crate::win_services::{self, SvcState};

/// Whether daemon mode requires a sudo password. Unix: yes (`systemctl` runs
/// through sudo). Windows: no — daemon mode controls a Windows service via the
/// SCM; elevation is a UAC matter, not a password.
pub fn daemon_requires_password() -> bool {
    #[cfg(unix)]
    {
        true
    }
    #[cfg(windows)]
    {
        false
    }
}

/// Run `systemctl args…` without root; retry with sudo only if the plain call
/// fails. Mirrors `_query_systemd`.
pub fn query_systemd(sudo: &Sudo, args: &[&str]) -> CmdResult {
    let mut plain = Command::new("systemctl");
    plain.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    let res = match plain.output() {
        Ok(out) => CmdResult {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        },
        Err(e) => CmdResult {
            code: -1,
            stdout: String::new(),
            stderr: e.to_string(),
        },
    };
    if res.code == 0 {
        return res;
    }
    let mut sargs = vec!["systemctl".to_string()];
    sargs.extend(args.iter().map(|s| s.to_string()));
    let fallback = sudo.run_sudo(&sargs, None);
    if fallback.code == 0 {
        fallback
    } else {
        res
    }
}

/// Parse an ExecStart= line (with continuations) into argv. Mirrors
/// `_parse_execstart_argv`.
fn parse_execstart_argv(text: &str) -> Vec<String> {
    let mut entries: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let stripped = line.trim();
        if !current.is_empty() {
            current = format!("{current} {stripped}").trim().to_string();
        } else if let Some(rest) = stripped.strip_prefix("ExecStart=") {
            current = rest.trim().to_string();
        } else {
            continue;
        }
        if current.ends_with('\\') {
            current = current.trim_end_matches('\\').trim_end().to_string();
            continue;
        }
        if !current.is_empty() {
            entries.push(std::mem::take(&mut current));
        }
    }
    if entries.is_empty() {
        return Vec::new();
    }
    let mut raw = entries.remove(0);
    while raw.starts_with(|c: char| matches!(c, '-' | '@' | '+' | '!')) {
        raw = raw[1..].trim_start().to_string();
    }
    shlex_split(&raw)
}

/// Read the unit's ExecStart argv and WorkingDirectory. Mirrors
/// `_systemd_service_argv`.
pub fn systemd_service_argv(service: &str, sudo: &Sudo) -> (Vec<String>, Option<PathBuf>) {
    let res = query_systemd(sudo, &["cat", service]);
    let argv = if res.code == 0 { parse_execstart_argv(&res.stdout) } else { Vec::new() };

    let mut work_dir: Option<PathBuf> = None;
    let shown = query_systemd(sudo, &["show", service, "-p", "WorkingDirectory", "--value"]);
    if shown.code == 0 {
        let raw = shown.stdout.trim();
        if !raw.is_empty() && raw != "[not set]" {
            work_dir = Some(expanduser(raw));
        }
    }
    (argv, work_dir)
}

/// argv + working dir for the configured launch mode. Mirrors
/// `_service_argv_and_dir`.
pub fn service_argv_and_dir(cfg: &Config, sudo: &Sudo) -> (Vec<String>, Option<PathBuf>) {
    if !cfg.launch_mode_is_daemon() {
        let command = cfg.launch_command.trim();
        let argv = shlex_split(command);
        let mut work_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        if let Some(first) = argv.first() {
            let exe = expanduser(first);
            if exe.is_absolute() {
                if let Some(p) = exe.parent() {
                    if p.file_name().map(|n| n == "bin").unwrap_or(false) && p.parent().map(|g| g.is_dir()).unwrap_or(false) {
                        if let Some(gp) = p.parent() {
                            work_dir = gp.to_path_buf();
                        }
                    }
                }
            }
        }
        return (argv, Some(work_dir));
    }
    let svc = if cfg.service.trim().is_empty() {
        paths::DEFAULT_SERVICE
    } else {
        cfg.service.trim()
    };
    #[cfg(windows)]
    {
        // Daemon mode on Windows: the service's binary path is the argv; the
        // working dir is the exe's parent (services otherwise run with
        // System32 as CWD). No service → empty argv (config search falls back
        // to the well-known roots).
        let _ = sudo;
        match win_services::bin_path(svc) {
            Some(bp) => {
                let argv = win_services::parse_bin_path(&bp);
                let work_dir = argv
                    .first()
                    .and_then(|e| Path::new(e).parent())
                    .map(|p| p.to_path_buf());
                (argv, work_dir)
            }
            None => (Vec::new(), None),
        }
    }
    #[cfg(unix)]
    {
        systemd_service_argv(svc, sudo)
    }
}

/// Resolve the engine executable path and working directory. Unix: from the
/// systemd unit (mirrors `_resolve_engine_target`). Windows: from the Windows
/// service's binary path (SCM), falling back to the well-known engine dirs.
pub fn resolve_engine_target(service: &str, sudo: &Sudo) -> (Option<PathBuf>, Option<PathBuf>) {
    #[cfg(windows)]
    {
        let _ = sudo;
        if let Some(bp) = win_services::bin_path(service) {
            let argv = win_services::parse_bin_path(&bp);
            if let Some(exe) = argv.first() {
                let exec_path = PathBuf::from(exe.clone());
                let work_dir = exec_path.parent().map(|p| p.to_path_buf());
                return (Some(exec_path), work_dir);
            }
        }
        // No service: fall back to the well-known engine dirs.
        let svc = service.to_string();
        let mut work_dir = None;
        for cand in [
            PathBuf::from(format!("/opt/{svc}")),
            PathBuf::from("/opt/Basalt"),
            crate::engine_update::engine_default_dir(),
        ] {
            if cand.exists() {
                work_dir = Some(cand);
                break;
            }
        }
        (None, work_dir)
    }
    #[cfg(unix)]
    {
        resolve_engine_target_unix(service, sudo)
    }
}

#[cfg(unix)]
fn resolve_engine_target_unix(service: &str, sudo: &Sudo) -> (Option<PathBuf>, Option<PathBuf>) {
    let mut exec_path: Option<PathBuf> = None;
    let mut work_dir: Option<PathBuf> = None;

    let res_show = query_systemd(
        sudo,
        &["show", service, "-p", "ExecStart", "-p", "WorkingDirectory", "--value"],
    );
    if res_show.code == 0 {
        let lines: Vec<&str> = res_show.stdout.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        if let Some(first) = lines.first() {
            // Prefer an explicit "path=..." token, else the first shlex word.
            let re = regex::Regex::new(r"path=([^\s;]+)").unwrap();
            let raw_exec = match re.captures(first) {
                Some(c) => c[1].to_string(),
                None => {
                    let parts = crate::util::shlex_split(first);
                    parts.first().cloned().unwrap_or_default()
                }
            };
            if !raw_exec.is_empty() {
                exec_path = Some(PathBuf::from(raw_exec));
            }
        }
        if lines.len() > 1 && lines[1] != "[not set]" {
            work_dir = Some(crate::util::expanduser(lines[1]));
        }
    }

    if work_dir.is_none() {
        if let Some(ep) = &exec_path {
            if let Some(parent) = ep.parent() {
                let pstr = parent.to_string_lossy().to_string();
                if parent.file_name().map(|n| n == "bin").unwrap_or(false)
                    && !matches!(pstr.as_str(), "/" | "/usr" | "/usr/local")
                {
                    if let Some(gp) = parent.parent() {
                        work_dir = Some(gp.to_path_buf());
                    }
                } else if !matches!(pstr.as_str(), "" | "/" | "/usr/bin" | "/bin" | "/usr/local/bin") {
                    work_dir = Some(parent.to_path_buf());
                }
            }
        }
    }

    if work_dir.is_none() {
        let svc = service.to_string();
        for cand in [
            PathBuf::from(format!("/opt/{svc}")),
            PathBuf::from("/opt/Basalt"),
            crate::engine_update::engine_default_dir(),
        ] {
            if cand.exists() {
                work_dir = Some(cand);
                break;
            }
        }
    }

    (exec_path, work_dir)
}

/// Log file for command-mode engine output. Mirrors `command_log_path`.
pub fn command_log_path(cfg: &Config) -> PathBuf {
    let svc = log_component(&cfg.service);
    let command = cfg.launch_command.trim();
    let digest = if command.is_empty() {
        "default".to_string()
    } else {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(command.as_bytes());
        hex::encode(h.finalize())[..12].to_string()
    };
    crate::platform::temp_dir().join(format!(
        "basalt-manager-command-{}-{}-{}.log",
        crate::platform::user_token(),
        svc,
        digest
    ))
}

/// Keep the command log under a size cap by retaining the tail. Mirrors
/// `_rotate_command_log`.
pub fn rotate_command_log(path: &Path, max_bytes: u64, keep_bytes: u64) {
    let Ok(meta) = std::fs::metadata(path) else {
        let _ = std::fs::OpenOptions::new().create(true).append(true).open(path);
        return;
    };
    if !meta.is_file() {
        return;
    }
    let size = meta.len();
    if size <= max_bytes {
        return;
    }
    if let Ok(mut src) = std::fs::File::open(path) {
        use std::io::{Read, Seek, SeekFrom};
        let start = size.saturating_sub(keep_bytes);
        if src.seek(SeekFrom::Start(start)).is_ok() {
            let mut tail = Vec::new();
            if src.read_to_end(&mut tail).is_ok() {
                let _ = std::fs::write(path, tail);
            }
        }
    }
}

/// Whether the systemd unit (Unix) / Windows service is active. On Windows the
/// SCM state is queried instead of `systemctl is-active`.
pub fn service_is_active(sudo: &Sudo, service: &str) -> bool {
    #[cfg(windows)]
    {
        let _ = sudo;
        matches!(win_services::query_state(service), Ok(SvcState::Running))
    }
    #[cfg(unix)]
    {
        let mut plain = Command::new("systemctl");
        plain.args(["is-active", "--quiet", service]);
        if let Ok(out) = plain.output() {
            match out.status.code().unwrap_or(-1) {
                0 => return true,
                1 | 3 | 4 => return false,
                _ => {}
            }
        }
        let res = sudo.run_sudo(
            &["systemctl".to_string(), "is-active".to_string(), "--quiet".to_string(), service.to_string()],
            None,
        );
        res.code == 0
    }
}

/// Start the engine (Unix: `systemctl start`; Windows: SCM `StartService`).
/// Returns Err(message) on failure.
pub fn start_daemon(sudo: &Sudo, service: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let _ = sudo;
        win_services::start(service)
    }
    #[cfg(unix)]
    {
        let res = sudo.run_sudo(
            &["systemctl".to_string(), "start".to_string(), service.to_string()],
            None,
        );
        if res.code == 0 {
            Ok(())
        } else if res.stderr.trim().is_empty() {
            Err(format!("exit {}", res.code))
        } else {
            Err(res.stderr.trim().to_string())
        }
    }
}

/// A spawned command-mode engine process. Unix: its own process group;
/// Windows: the process itself (there are no process groups — `group_id` is
/// the pid, and stopping terminates that single process).
pub struct CmdProcess {
    pid: u32,
    #[cfg(unix)]
    group_id: i32,
}

impl CmdProcess {
    pub fn pid(&self) -> u32 {
        self.pid
    }
    /// Identifier passed to `stop_command_group`. Unix: process-group id;
    /// Windows: the pid.
    pub fn group_id(&self) -> i32 {
        #[cfg(unix)]
        {
            self.group_id
        }
        #[cfg(windows)]
        {
            self.pid as i32
        }
    }
    pub fn is_alive(&self) -> bool {
        #[cfg(unix)]
        {
            // kill(pid, 0) probes existence without signalling.
            unsafe { libc::kill(self.pid as libc::pid_t, 0) == 0 }
        }
        #[cfg(windows)]
        {
            windows_process_alive(self.pid)
        }
    }
}

/// Whether a Windows process with `pid` is still running (OpenProcess +
/// GetExitCodeProcess == STILL_ACTIVE). Best effort: an unopenable process is
/// reported as not alive.
#[cfg(windows)]
fn windows_process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => h,
            Err(_) => return false,
        };
        let mut exit_code = 0u32;
        let alive = GetExitCodeProcess(handle, &mut exit_code).is_ok()
            && exit_code == STILL_ACTIVE.0 as u32;
        let _ = CloseHandle(handle);
        alive
    }
}

/// Terminate a Windows process by pid (OpenProcess + TerminateProcess).
#[cfg(windows)]
fn windows_terminate_pid(pid: u32) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, false, pid)
            .map_err(|e| format!("OpenProcess({pid}): {e}"))?;
        let res = TerminateProcess(handle, 1);
        let _ = CloseHandle(handle);
        res.map_err(|e| format!("TerminateProcess({pid}): {e}"))
    }
}

/// Whether the command-mode engine process is still running. `pid` is the
/// process-group id on Unix (the child is its own group leader) and the pid on
/// Windows.
pub fn pid_alive(pid: i32) -> bool {
    #[cfg(unix)]
    {
        // kill(pid, 0) probes existence without signalling.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(windows)]
    {
        pid > 0 && windows_process_alive(pid as u32)
    }
}

/// Spawn the launch command in a new process group, logging to the command log.
/// Mirrors the command branch of `_start_backend`.
pub fn start_command(cfg: &Config) -> Result<CmdProcess, String> {
    let command = cfg.launch_command.trim();
    if command.is_empty() {
        return Err("launch command is empty".to_string());
    }
    let argv = shlex_split(command);
    if argv.is_empty() {
        return Err("launch command is empty".to_string());
    }
    let log = command_log_path(cfg);
    if let Some(parent) = log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    rotate_command_log(&log, 5 * 1024 * 1024, 2 * 1024 * 1024);
    let log_file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&log)
        .map_err(|e| e.to_string())?;
    let log_err = log_file
        .try_clone()
        .map_err(|e| e.to_string())?;

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err));
    #[cfg(unix)]
    {
        // New session => child becomes its own process-group leader.
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id();
    // Reap later; we track by pid. Leak the Child handle intentionally by
    // forgetting it (monitored via /proc + kill on Unix, Win32 by pid on Windows).
    std::mem::forget(child);
    Ok(CmdProcess {
        pid,
        #[cfg(unix)]
        group_id: {
            let gid = unsafe { libc::getpgid(pid as libc::pid_t) };
            if gid > 0 {
                gid
            } else {
                pid as i32
            }
        },
    })
}

/// Stop a command-mode process group. Mirrors `_stop_command_backend`. On
/// Windows `group_id` is the pid (no process groups) and the process is
/// terminated directly.
pub fn stop_command_group(group_id: i32) -> Result<(), String> {
    #[cfg(unix)]
    {
        // SIGTERM the whole group.
        let rc = unsafe { libc::kill(-group_id, libc::SIGTERM) };
        if rc == 0 {
            return Ok(());
        }
        // Fallback: signal the leader directly.
        let rc2 = unsafe { libc::kill(group_id, libc::SIGTERM) };
        if rc2 == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error().to_string())
        }
    }
    #[cfg(windows)]
    {
        if group_id <= 0 {
            return Err("invalid pid".to_string());
        }
        windows_terminate_pid(group_id as u32)
    }
}

/// Stop the engine (Unix: `systemctl stop`; Windows: SCM `ControlService`
/// stop + bounded wait).
pub fn stop_daemon(sudo: &Sudo, service: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let _ = sudo;
        win_services::stop(service)
    }
    #[cfg(unix)]
    {
        let res = sudo.run_sudo(
            &["systemctl".to_string(), "stop".to_string(), service.to_string()],
            None,
        );
        if res.code == 0 {
            Ok(())
        } else if res.stderr.trim().is_empty() {
            Err(format!("exit {}", res.code))
        } else {
            Err(res.stderr.trim().to_string())
        }
    }
}

/// Restart the engine (Unix: `systemctl restart`; Windows: SCM stop+start).
pub fn restart_daemon(sudo: &Sudo, service: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let _ = sudo;
        win_services::restart(service)
    }
    #[cfg(unix)]
    {
        let res = sudo.run_sudo(
            &["systemctl".to_string(), "restart".to_string(), service.to_string()],
            None,
        );
        if res.code == 0 {
            Ok(())
        } else if res.stderr.trim().is_empty() {
            Err(format!("exit {}", res.code))
        } else {
            Err(res.stderr.trim().to_string())
        }
    }
}
