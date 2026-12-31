//! Service control: systemctl queries (plain with sudo fallback), engine
//! argv/working-dir resolution, command-mode process spawning (new process
//! group), activity checks and the command log path/rotation. Mirrors
//! `_query_systemd`, `_service_argv_and_dir`, `is_active`, `_start_backend`,
//! `_stop_command_backend`, `command_log_path`.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::config::Config;
use crate::paths;
use crate::sudo::{CmdResult, Sudo};
use crate::util::{expanduser, log_component, shlex_split, split_command_line};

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
    // Plain `systemctl` only: background queries must never fall back to
    // sudo (user complaint 29.12.2026: repeated sudo attempts with a stale
    // cached password burn faillock and block sudo). Read-only systemctl
    // queries work without root; privileged actions go through the explicit
    // start/stop/restart paths instead.
    let _ = sudo;
    let mut plain = crate::platform::hidden_command("systemctl");
    plain
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match plain.output() {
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
    let argv = if res.code == 0 {
        parse_execstart_argv(&res.stdout)
    } else {
        Vec::new()
    };

    let mut work_dir: Option<PathBuf> = None;
    let shown = query_systemd(
        sudo,
        &["show", service, "-p", "WorkingDirectory", "--value"],
    );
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
        let argv = split_command_line(command);
        let mut work_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        if let Some(first) = argv.first() {
            let exe = expanduser(first);
            if exe.is_absolute() {
                if let Some(p) = exe.parent() {
                    if p.file_name().map(|n| n == "bin").unwrap_or(false)
                        && p.parent().map(|g| g.is_dir()).unwrap_or(false)
                    {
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
        // Daemon mode on Windows: the manager's service runner binPath embeds
        // the engine argv after `--service-runner --name … --log …`; unwrap
        // it so API key/port/config resolution sees the engine arguments. The
        // working dir is the engine install dir (`bin/` parent). No service →
        // empty argv (config search falls back to the well-known roots).
        let _ = sudo;
        match win_services::bin_path(svc) {
            Some(bp) => {
                let argv = crate::util::parse_service_runner_bin_path(&bp)
                    .map(|p| p.engine_argv)
                    .unwrap_or_else(|| win_services::parse_bin_path(&bp));
                let work_dir = crate::util::engine_argv_work_dir(&argv);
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
            let argv = crate::util::parse_service_runner_bin_path(&bp)
                .map(|p| p.engine_argv)
                .unwrap_or_else(|| win_services::parse_bin_path(&bp));
            if let Some(exe) = argv.first() {
                let exec_path = PathBuf::from(exe.clone());
                let work_dir = crate::util::engine_argv_work_dir(&argv)
                    .or_else(|| exec_path.parent().map(|p| p.to_path_buf()));
                return (Some(exec_path), work_dir);
            }
        }
        // No service: fall back to the Windows default engine dir (never the
        // Unix `/opt/...` paths).
        let cand = crate::engine_update::engine_default_dir();
        let work_dir = if cand.exists() { Some(cand) } else { None };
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
        &[
            "show",
            service,
            "-p",
            "ExecStart",
            "-p",
            "WorkingDirectory",
            "--value",
        ],
    );
    if res_show.code == 0 {
        let lines: Vec<&str> = res_show
            .stdout
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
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
                } else if !matches!(
                    pstr.as_str(),
                    "" | "/" | "/usr/bin" | "/bin" | "/usr/local/bin"
                ) {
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
    command_log_path_for(&cfg.service, &cfg.launch_command)
}

/// Log path from the service name and launch command (also used when building
/// the Windows service runner binPath during an engine install).
pub fn command_log_path_for(service: &str, launch_command: &str) -> PathBuf {
    let svc = log_component(service);
    let command = launch_command.trim();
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
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path);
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
        let svc = if service.trim().is_empty() {
            paths::DEFAULT_SERVICE
        } else {
            service
        };
        matches!(win_services::query_state(svc), Ok(SvcState::Running))
    }
    #[cfg(unix)]
    {
        // Plain `is-active` only: background status polls must not fall back
        // to sudo (stale-password retries burn faillock and block sudo,
        // user complaint 29.12.2026). `is-active` is readable without root.
        let _ = sudo;
        let mut plain = crate::platform::hidden_command("systemctl");
        plain.args(["is-active", "--quiet", service]);
        match plain.output() {
            Ok(out) => out.status.code().unwrap_or(-1) == 0,
            Err(_) => false,
        }
    }
}

/// Start the engine (Unix: `systemctl start`; Windows: SCM `StartService`).
/// Returns Err(message) on failure.
pub fn start_daemon(sudo: &Sudo, service: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let _ = sudo;
        let svc = if service.trim().is_empty() {
            paths::DEFAULT_SERVICE
        } else {
            service
        };
        win_services::start(svc)
    }
    #[cfg(unix)]
    {
        let res = sudo.run_sudo(
            &[
                "systemctl".to_string(),
                "start".to_string(),
                service.to_string(),
            ],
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

/// Whether the command-mode engine process is still running. `pid` is the
/// process-group id on Unix (the child is its own group leader) and the pid on
/// Windows. A zombie process counts as dead (original `_pid_is_alive`).
pub fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    #[cfg(unix)]
    {
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            if let Some((_, rest)) = stat.rsplit_once(") ") {
                if rest.split_whitespace().next() == Some("Z") {
                    return false;
                }
            }
        }
        // kill(pid, 0) probes existence without signalling.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            true
        } else {
            std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }
    #[cfg(windows)]
    {
        windows_process_alive(pid as u32)
    }
}

/// PIDs of all processes in process group `pgid` (Unix `/proc` scan, skipping
/// self). Mirrors `_process_group_pids`; Windows has no process groups.
#[cfg(unix)]
pub fn process_group_pids(pgid: i32) -> Vec<i32> {
    if pgid <= 0 {
        return Vec::new();
    }
    let my_pid = std::process::id() as i32;
    let mut pids: Vec<i32> = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = name.parse::<i32>() else {
            continue;
        };
        if pid == my_pid {
            continue;
        }
        let g = unsafe { libc::getpgid(pid as libc::pid_t) };
        if g == pgid {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

#[cfg(not(unix))]
pub fn process_group_pids(_pgid: i32) -> Vec<i32> {
    Vec::new()
}

/// Descendant PIDs of `root_pids` (Unix `/proc/<pid>/stat` ppid scan).
/// Mirrors `_process_tree_pids`.
#[cfg(unix)]
pub fn process_tree_pids(root_pids: &std::collections::HashSet<i32>) -> Vec<i32> {
    if root_pids.is_empty() {
        return Vec::new();
    }
    let my_pid = std::process::id() as i32;
    let mut parents: std::collections::HashMap<i32, i32> = std::collections::HashMap::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let Ok(pid) = name.parse::<i32>() else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some((_, rest)) = stat.rsplit_once(") ") else {
                continue;
            };
            let mut parts = rest.split_whitespace();
            let _state = parts.next();
            let Some(ppid) = parts.next().and_then(|s| s.parse::<i32>().ok()) else {
                continue;
            };
            parents.insert(pid, ppid);
        }
    }
    let mut result: std::collections::HashSet<i32> =
        root_pids.iter().copied().filter(|p| *p != my_pid).collect();
    let mut changed = true;
    while changed {
        changed = false;
        for (pid, ppid) in &parents {
            if result.contains(ppid) && !result.contains(pid) && *pid != my_pid {
                result.insert(*pid);
                changed = true;
            }
        }
    }
    let mut out: Vec<i32> = result.into_iter().collect();
    out.sort_unstable();
    out
}

#[cfg(not(unix))]
pub fn process_tree_pids(_root_pids: &std::collections::HashSet<i32>) -> Vec<i32> {
    Vec::new()
}

/// Argument flags/values of a command (original `_command_argument_tokens`):
/// flags are `--name` (also `--name=value` split into `--name`) and `-x`;
/// values are basenames of non-flag tokens and of `--name=value` values.
#[cfg(unix)]
fn command_argument_tokens(
    argv: &[String],
) -> (
    std::collections::HashSet<String>,
    std::collections::HashSet<String>,
) {
    let mut flags = std::collections::HashSet::new();
    let mut values = std::collections::HashSet::new();
    for arg in argv.iter().skip(1) {
        if arg.starts_with("--") {
            if let Some((flag, value)) = arg.split_once('=') {
                flags.insert(flag.to_string());
                if !value.is_empty() {
                    values.insert(path_basename(value.trim_end_matches('/')));
                }
                continue;
            }
        }
        if arg.starts_with('-') && arg.len() > 1 {
            flags.insert(arg.clone());
        } else {
            values.insert(path_basename(arg.trim_end_matches('/')));
        }
    }
    (flags, values)
}

#[cfg(unix)]
fn path_basename(value: &str) -> String {
    Path::new(value)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(unix)]
fn command_args_compatible(target_argv: &[String], proc_argv: &[String]) -> bool {
    if target_argv.len() <= 1 {
        return true;
    }
    let (target_flags, target_values) = command_argument_tokens(target_argv);
    let (proc_flags, proc_values) = command_argument_tokens(proc_argv);
    target_flags.is_subset(&proc_flags) && target_values.is_subset(&proc_values)
}

#[cfg(unix)]
const GENERIC_EXE_NAMES: &[&str] = &[
    "bash", "dash", "env", "fish", "nohup", "pkexec", "python", "python3", "setsid", "sh", "sudo",
    "zsh",
];

/// Path-like argument values of an argv (original `_command_path_values`):
/// values containing `/` plus every `/<non-space-quote>` substring when
/// `embedded` is set; URLs and flags are skipped.
#[cfg(unix)]
fn command_path_values(argv: &[String], embedded: bool) -> std::collections::HashSet<String> {
    let mut values = std::collections::HashSet::new();
    for arg in argv {
        let raw: &str = if arg.starts_with('-') {
            arg.split_once('=').map(|(_, v)| v).unwrap_or(arg.as_str())
        } else {
            arg.as_str()
        };
        if raw.is_empty() || raw.starts_with('-') {
            continue;
        }
        if raw.contains("://") {
            continue;
        }
        if raw.contains('/') {
            values.insert(raw.to_string());
        }
        if embedded {
            let bytes = raw.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'/' {
                    let start = i;
                    i += 1;
                    while i < bytes.len() {
                        let b = bytes[i];
                        if b.is_ascii_whitespace() || b == b'\'' || b == b'"' || b == b'`' {
                            break;
                        }
                        i += 1;
                    }
                    let found =
                        raw[start..i].trim_end_matches(|c| c == ',' || c == ';' || c == ':');
                    if !found.is_empty() {
                        values.insert(found.to_string());
                    }
                } else {
                    i += 1;
                }
            }
        }
    }
    values.retain(|v| !v.is_empty());
    values
}

#[cfg(unix)]
fn identity_path(value: &str, base: &str) -> String {
    let value = value
        .trim()
        .trim_end_matches(|c| c == ',' || c == ';' || c == ':');
    if value.is_empty() {
        return String::new();
    }
    let joined = if Path::new(value).is_absolute() {
        PathBuf::from(value)
    } else {
        Path::new(base).join(value)
    };
    std::fs::canonicalize(&joined)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| {
            std::path::absolute(&joined)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| joined.to_string_lossy().into_owned())
        })
}

#[cfg(unix)]
fn is_server_command(argv: &[String]) -> bool {
    let joined = argv.join(" ").to_lowercase();
    if joined.contains("serve.server") || joined.contains("--serve") {
        return true;
    }
    if joined.match_indices("serve").any(|(idx, _)| {
        let before_ok = idx == 0
            || joined[..idx]
                .chars()
                .next_back()
                .map(|c| c.is_whitespace() || c == '/')
                .unwrap_or(true);
        let after = &joined[idx + "serve".len()..];
        let after_ok = after
            .chars()
            .next()
            .map(|c| c.is_whitespace())
            .unwrap_or(true);
        before_ok && after_ok
    }) {
        return true;
    }
    (joined.contains("--config") || joined.contains("--model")) && joined.contains("basalt")
}

#[cfg(unix)]
fn find_in_path(exe: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(exe);
        if let Ok(meta) = std::fs::metadata(&cand) {
            if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
                return Some(cand);
            }
        }
    }
    None
}

/// Normalised identity of the configured launch command (original
/// `_command_identity`): executable path, path arguments, relative names,
/// install root and the server-like/allow-root flags for process matching.
#[cfg(unix)]
struct CommandIdentity {
    command: String,
    argv: Vec<String>,
    exe_path: String,
    base: String,
    paths: std::collections::HashSet<String>,
    relative_names: std::collections::HashSet<String>,
    has_distinctive_paths: bool,
    install_root: String,
    server_like: bool,
    allow_root: bool,
}

#[cfg(unix)]
fn command_identity(command: &str) -> Option<CommandIdentity> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let target_argv = split_command_line(command);
    if target_argv.is_empty() {
        return None;
    }
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| ".".to_string());
    let exe = &target_argv[0];
    let exe_path = if Path::new(exe).is_absolute() || exe.contains('/') {
        identity_path(exe, &cwd)
    } else {
        find_in_path(exe)
            .map(|p| identity_path(&p.to_string_lossy(), &cwd))
            .unwrap_or_else(|| exe.clone())
    };
    let mut resolved_paths = std::collections::HashSet::new();
    let mut relative_names = std::collections::HashSet::new();
    for value in command_path_values(&target_argv, true) {
        let resolved = identity_path(&value, &cwd);
        if !resolved.is_empty() {
            resolved_paths.insert(resolved);
        }
        if !value.is_empty() && !Path::new(&value).is_absolute() {
            let name = path_basename(value.trim_end_matches('/'));
            if !name.is_empty() && !GENERIC_EXE_NAMES.contains(&name.as_str()) {
                relative_names.insert(name);
            }
        }
    }
    if !exe_path.is_empty() && Path::new(&exe_path).is_absolute() {
        resolved_paths.insert(exe_path.clone());
    }
    let mut key_paths = resolved_paths.clone();
    if key_paths.contains(&exe_path) && key_paths.len() > 1 {
        key_paths.remove(&exe_path);
    }
    let has_distinctive_paths = if exe_path.is_empty() {
        !resolved_paths.is_empty()
    } else {
        resolved_paths.iter().any(|p| p != &exe_path)
    };
    let mut install_root = String::new();
    if !exe_path.is_empty() && Path::new(&exe_path).is_absolute() {
        if let Some(bin_dir) = Path::new(&exe_path).parent() {
            if bin_dir.file_name().map(|n| n == "bin").unwrap_or(false) {
                if let Some(candidate) = bin_dir.parent() {
                    if candidate.is_dir() {
                        install_root = std::fs::canonicalize(candidate)
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|_| candidate.to_string_lossy().into_owned());
                    }
                }
            }
        }
    }
    let base = path_basename(exe_path.trim_end_matches('/'));
    let allow_root = target_argv
        .iter()
        .take(2)
        .any(|tok| matches!(path_basename(tok).as_str(), "sudo" | "doas" | "pkexec"));
    Some(CommandIdentity {
        command: command.to_string(),
        server_like: is_server_command(&target_argv),
        argv: target_argv,
        exe_path,
        base,
        paths: key_paths,
        relative_names,
        has_distinctive_paths,
        install_root,
        allow_root,
    })
}

#[cfg(unix)]
fn pid_uid(entry: &Path) -> Option<u32> {
    let status = std::fs::read_to_string(entry.join("status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next().and_then(|v| v.parse().ok());
        }
    }
    None
}

#[cfg(unix)]
fn process_paths(
    entry: &Path,
    argv: &[String],
) -> (std::collections::HashSet<String>, String, String) {
    let cwd = std::fs::read_link(entry.join("cwd"))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let base = if cwd.is_empty() {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".to_string())
    } else {
        cwd.clone()
    };
    let mut paths = std::collections::HashSet::new();
    for value in command_path_values(argv, false) {
        let resolved = identity_path(&value, &base);
        if !resolved.is_empty() {
            paths.insert(resolved);
        }
    }
    let exe_path = std::fs::read_link(entry.join("exe"))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !exe_path.is_empty() {
        paths.insert(exe_path.clone());
    }
    (paths, exe_path, cwd)
}

/// PIDs whose process matches the configured launch command (original
/// `_command_process_pids`): exact argv/command match, or server/executable
/// path/name/install-root matching with the same skip rules. Unix `/proc`
/// scan; Windows returns an empty list.
#[cfg(unix)]
pub fn command_process_pids(command: &str) -> Vec<i32> {
    let Some(identity) = command_identity(command) else {
        return Vec::new();
    };
    let my_pid = std::process::id() as i32;
    let my_uid = unsafe { libc::geteuid() };
    let mut pids = std::collections::HashSet::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = name.parse::<i32>() else {
            continue;
        };
        if pid == my_pid {
            continue;
        }
        let path = entry.path();
        let uid = pid_uid(&path);
        if my_uid != 0 && !identity.allow_root {
            if let Some(uid) = uid {
                if uid != my_uid {
                    continue;
                }
            }
        }
        let Ok(raw_cmdline) = std::fs::read(path.join("cmdline")) else {
            continue;
        };
        let argv: Vec<String> = raw_cmdline
            .split(|b| *b == 0)
            .filter(|chunk| !chunk.is_empty())
            .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
            .collect();
        if argv.is_empty() {
            continue;
        }
        let proc_raw = argv.join(" ");
        if argv == identity.argv || identity.command == proc_raw {
            pids.insert(pid);
            continue;
        }
        let proc_server = is_server_command(&argv);
        let (proc_paths, exe_path, cwd) = process_paths(&path, &argv);
        let proc_names: std::collections::HashSet<String> = proc_paths
            .iter()
            .map(|p| path_basename(p.trim_end_matches('/')))
            .filter(|n| !n.is_empty() && !GENERIC_EXE_NAMES.contains(&n.as_str()))
            .collect();
        let path_match = identity.paths.intersection(&proc_paths).next().is_some();
        let name_match = identity
            .relative_names
            .intersection(&proc_names)
            .next()
            .is_some();
        let root_match = !identity.install_root.is_empty()
            && !cwd.is_empty()
            && std::fs::canonicalize(&cwd)
                .map(|p| p.to_string_lossy().into_owned() == identity.install_root)
                .unwrap_or(false);
        if identity.server_like && proc_server {
            if path_match || name_match {
                pids.insert(pid);
                continue;
            }
            if root_match && !identity.has_distinctive_paths {
                pids.insert(pid);
                continue;
            }
            if identity.paths.is_empty() && !identity.base.is_empty() {
                let exe_base = path_basename(&exe_path);
                if proc_names.contains(&identity.base) || identity.base == exe_base {
                    pids.insert(pid);
                    continue;
                }
            }
        }
        if !identity.exe_path.is_empty() && !exe_path.is_empty() && exe_path == identity.exe_path {
            if identity.server_like {
                if proc_server && (identity.paths.is_empty() || path_match) {
                    pids.insert(pid);
                    continue;
                }
            } else if command_args_compatible(&identity.argv, &argv) {
                pids.insert(pid);
                continue;
            }
        }
    }
    pids.remove(&my_pid);
    let mut out: Vec<i32> = pids.into_iter().collect();
    out.sort_unstable();
    out
}

#[cfg(windows)]
pub fn command_process_pids(command: &str) -> Vec<i32> {
    crate::win_process::command_process_pids(command)
}

/// `command_process_pids` with a short-lived cache: the tray loops evaluate
/// engine state dozens of times per second, while the full `/proc` scan costs
/// a few milliseconds. Keyed by the command string; `ttl` bounds staleness
/// (the status poll is ≥ 500 ms anyway).
pub fn command_process_pids_cached(command: &str, ttl: std::time::Duration) -> Vec<i32> {
    static CACHE: std::sync::Mutex<(Option<std::time::Instant>, String, Vec<i32>)> =
        std::sync::Mutex::new((None, String::new(), Vec::new()));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    if cache.1 == command
        && cache
            .0
            .map(|t| now.duration_since(t) < ttl)
            .unwrap_or(false)
    {
        return cache.2.clone();
    }
    let pids = command_process_pids(command);
    *cache = (Some(now), command.to_string(), pids.clone());
    pids
}

/// Stop the command-mode engine: matching processes by launch command, the
/// tracked process group and their process trees get SIGTERM, then SIGKILL
/// after a bounded wait. Mirrors `_stop_command_backend`.
pub fn stop_command(cfg: &Config, tracked_group: Option<i32>) -> Result<(), String> {
    #[cfg(unix)]
    {
        let command = cfg.launch_command.trim();
        let mut matching: std::collections::HashSet<i32> =
            command_process_pids(command).into_iter().collect();
        if let Some(gid) = tracked_group {
            if gid > 0 {
                matching.insert(gid);
                matching.extend(process_group_pids(gid));
            }
        }
        if !matching.is_empty() {
            matching.extend(process_tree_pids(&matching));
        }
        if matching.is_empty() {
            return Ok(());
        }
        let mut pids: Vec<i32> = matching.into_iter().collect();
        pids.sort_unstable();
        for pid in &pids {
            if pid_alive(*pid) {
                let _ = unsafe { libc::kill(*pid, libc::SIGTERM) };
            }
        }
        for _ in 0..10 {
            if pids.iter().all(|p| !pid_alive(*p)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        for pid in &pids {
            if pid_alive(*pid) {
                let _ = unsafe { libc::kill(*pid, libc::SIGKILL) };
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        let remaining: Vec<i32> = pids.iter().copied().filter(|p| pid_alive(*p)).collect();
        if remaining.is_empty() {
            Ok(())
        } else {
            let details: Vec<String> = remaining.iter().map(|p| format!("pid {p}")).collect();
            Err(details.join(", "))
        }
    }
    #[cfg(windows)]
    {
        let command = cfg.launch_command.trim();
        // Match by executable image rather than trusting a stored PID: after
        // an engine replacement Windows may reuse the old PID for an unrelated
        // process. The running engine is always found by its image path.
        let _ = tracked_group;
        let mut pids = crate::win_process::command_process_pids(command);
        let myself = std::process::id() as i32;
        pids.retain(|p| *p > 0 && *p != myself);
        // No process groups on Windows: also terminate the tree below the
        // engine launcher so Python/tool children don't keep the port/files.
        let roots: Vec<u32> = pids.iter().map(|p| *p as u32).collect();
        let mut extra = crate::win_process::descendant_pids(&roots);
        for d in extra.drain(..) {
            if d as i32 != myself && !pids.contains(&(d as i32)) {
                pids.push(d as i32);
            }
        }
        pids.sort_unstable();
        pids.dedup();
        if pids.is_empty() {
            return Ok(());
        }
        let u32s: Vec<u32> = pids.iter().map(|p| *p as u32).collect();
        crate::win_process::terminate_pids(&u32s)?;
        let remaining: Vec<i32> = pids.into_iter().filter(|p| pid_alive(*p)).collect();
        if remaining.is_empty() {
            Ok(())
        } else {
            let details: Vec<String> = remaining.iter().map(|p| format!("pid {p}")).collect();
            Err(details.join(", "))
        }
    }
}

/// Spawn the launch command in a new process group, logging to the command log.
/// Mirrors the command branch of `_start_backend`.
pub fn start_command(cfg: &Config) -> Result<CmdProcess, String> {
    let command = cfg.launch_command.trim();
    if command.is_empty() {
        return Err("launch command is empty".to_string());
    }
    let argv = split_command_line(command);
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
    let log_err = log_file.try_clone().map_err(|e| e.to_string())?;

    let mut cmd = crate::platform::hidden_command(&argv[0]);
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
    #[cfg(windows)]
    {
        // GUI-subsystem manager spawning basalt.exe must not flash a console
        // window for the engine.
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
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
            if gid > 0 { gid } else { pid as i32 }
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
        crate::win_process::terminate_pid_wait(group_id as u32, 5000)
    }
}

/// Stop the engine (Unix: `systemctl stop`; Windows: SCM `ControlService`
/// stop + bounded wait).
pub fn stop_daemon(sudo: &Sudo, service: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let _ = sudo;
        let svc = if service.trim().is_empty() {
            paths::DEFAULT_SERVICE
        } else {
            service
        };
        win_services::stop(svc)
    }
    #[cfg(unix)]
    {
        let res = sudo.run_sudo(
            &[
                "systemctl".to_string(),
                "stop".to_string(),
                service.to_string(),
            ],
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
        let svc = if service.trim().is_empty() {
            paths::DEFAULT_SERVICE
        } else {
            service
        };
        win_services::restart(svc)
    }
    #[cfg(unix)]
    {
        let res = sudo.run_sudo(
            &[
                "systemctl".to_string(),
                "restart".to_string(),
                service.to_string(),
            ],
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

/// Resolved service name for a config (empty `service` falls back to the
/// default name).
pub fn resolved_service_name(cfg: &Config) -> String {
    let s = cfg.service.trim();
    if s.is_empty() {
        paths::DEFAULT_SERVICE.to_string()
    } else {
        s.to_string()
    }
}

/// Desired Windows service binPath for the manager's service runner wrapping
/// the configured engine launch command.
#[cfg(windows)]
pub fn windows_service_desired_bin_path(
    launch_command: &str,
    service: &str,
) -> Result<String, String> {
    let argv = split_command_line(launch_command);
    if argv.is_empty() {
        return Err("launch command is empty".to_string());
    }
    let exe = std::env::current_exe()
        .map_err(|e| format!("current_exe: {e}"))?
        .to_string_lossy()
        .into_owned();
    let log = command_log_path_for(service, launch_command)
        .to_string_lossy()
        .into_owned();
    Ok(crate::util::service_runner_bin_path(
        &exe, service, &log, &argv,
    ))
}

/// Windows daemon mode: ensure the manager-owned Windows service exists and
/// its runner binPath matches the current config; create/update it through the
/// UAC helper when needed. If the service was running and its binPath changed,
/// restart it so the new command takes effect.
#[cfg(windows)]
pub fn ensure_windows_service(cfg: &Config) -> Result<(), String> {
    let svc = resolved_service_name(cfg);
    let desired = windows_service_desired_bin_path(cfg.launch_command.trim(), &svc)?;
    let state = win_services::query_state(&svc)
        .map_err(|e| format!("Windows service check failed: {e}"))?;
    let needs_install = match state {
        SvcState::Missing => true,
        _ => win_services::bin_path(&svc).as_deref() != Some(desired.as_str()),
    };
    if !needs_install {
        return Ok(());
    }
    let was_running = matches!(state, SvcState::Running);
    win_services::run_service_action(&win_services::ServiceRequest::install(&svc, &desired))?;
    if was_running {
        win_services::restart(&svc)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[cfg(unix)]
    #[test]
    fn command_argument_tokens_split_flags_and_values() {
        let a = argv(&[
            "basalt",
            "--config",
            "/opt/x/cfg.json",
            "--port=8080",
            "-v",
            "/opt/bin/basalt",
        ]);
        let (flags, values) = command_argument_tokens(&a);
        assert!(flags.contains("--config"));
        assert!(flags.contains("--port"));
        assert!(flags.contains("-v"));
        assert!(values.contains("cfg.json"));
        assert!(values.contains("8080"));
        assert!(values.contains("basalt"));
    }

    #[cfg(unix)]
    #[test]
    fn command_args_compatible_requires_target_subset() {
        let target = argv(&["basalt", "--config", "/x/cfg.json"]);
        let proc_ok = argv(&["basalt", "--config", "/x/cfg.json", "--lazy"]);
        let proc_bad = argv(&["basalt", "--port=1"]);
        assert!(command_args_compatible(&target, &proc_ok));
        assert!(!command_args_compatible(&target, &proc_bad));
        // A command without arguments matches anything.
        assert!(command_args_compatible(&argv(&["basalt"]), &proc_bad));
    }

    #[cfg(unix)]
    #[test]
    fn is_server_command_detects_serve_variants() {
        assert!(is_server_command(&argv(&[
            "basalt", "serve", "--config", "/x"
        ])));
        assert!(is_server_command(&argv(&["serve.server"])));
        assert!(is_server_command(&argv(&["basalt", "--model", "m"])));
        assert!(!is_server_command(&argv(&["basalt", "--lazy"])));
        assert!(!is_server_command(&argv(&["sleep", "30"])));
    }

    #[cfg(unix)]
    #[test]
    fn command_identity_resolves_paths_and_flags() {
        let id = command_identity("/bin/sleep 30 --config /etc/hostname").unwrap();
        assert!(Path::new(&id.exe_path).is_absolute());
        assert_eq!(id.base, "sleep");
        assert!(id.paths.contains("/etc/hostname"));
        assert!(!id.server_like);
        assert!(!id.allow_root);
        // A sudo wrapper allows root processes.
        let id2 = command_identity("sudo /bin/sleep 30").unwrap();
        assert!(id2.allow_root);
    }

    #[test]
    fn command_process_pids_finds_spawned_command() {
        let mut child = crate::platform::hidden_command("sleep")
            .arg("31.41")
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(150));
        let pids = command_process_pids("sleep 31.41");
        assert!(
            pids.contains(&(child.id() as i32)),
            "spawned process not found: {pids:?}"
        );
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn process_tree_pids_includes_descendants() {
        let mut sh = crate::platform::hidden_command("sh")
            .args(["-c", "sleep 31.53 & wait"])
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(250));
        // Find the sleep child by its cmdline.
        let mut sleep_pid = 0;
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
                    continue;
                };
                let a: Vec<String> = cmdline
                    .split(|b| *b == 0)
                    .filter(|c| !c.is_empty())
                    .map(|c| String::from_utf8_lossy(c).into_owned())
                    .collect();
                if a == argv(&["sleep", "31.53"]) {
                    sleep_pid = name.parse().unwrap();
                    break;
                }
            }
        }
        assert!(sleep_pid > 0, "sleep child not found");
        let roots: std::collections::HashSet<i32> = [sh.id() as i32].into_iter().collect();
        let tree = process_tree_pids(&roots);
        assert!(tree.contains(&sleep_pid), "tree missing child: {tree:?}");
        let _ = crate::platform::hidden_command("kill")
            .args(["-TERM", &sh.id().to_string()])
            .status();
        let _ = crate::platform::hidden_command("kill")
            .args(["-TERM", &sleep_pid.to_string()])
            .status();
        let _ = sh.wait();
    }

    #[test]
    fn stop_command_terminates_matching_processes() {
        let mut child = crate::platform::hidden_command("sleep")
            .arg("31.61")
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(150));
        let mut cfg = Config::default();
        cfg.launch_command = "sleep 31.61".to_string();
        let res = stop_command(&cfg, None);
        assert!(res.is_ok(), "{res:?}");
        assert!(!pid_alive(child.id() as i32));
        let _ = child.wait();
    }

    #[test]
    fn command_process_pids_cached_is_stable_within_ttl() {
        let a = command_process_pids_cached("sleep 31.71", std::time::Duration::from_secs(60));
        let b = command_process_pids_cached("sleep 31.71", std::time::Duration::from_secs(60));
        assert_eq!(a, b);
        let c = command_process_pids_cached("sleep 31.72", std::time::Duration::from_secs(60));
        assert!(c.is_empty());
    }
}
