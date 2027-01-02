//! Privileged command execution and the sudo password cache.
//!
//! The Python original funnels every privileged operation through a single
//! `sudo_fn(args, body)` callable that runs `sudo -S <args>` with the cached
//! password on stdin. This module reproduces that: a [`Sudo`] holder plus the
//! password hashing / verification helpers, and privileged text-file I/O with
//! mandatory backup-before-overwrite.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};
use sha2::{Digest, Sha256};

/// Result of a captured subprocess run.
#[derive(Debug, Clone)]
pub struct CmdResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CmdResult {
    pub fn success(&self) -> bool {
        self.code == 0
    }

    /// stdout + stderr combined, preserving the installer's diagnostics.
    pub fn combined_output(&self) -> String {
        let mut out = self.stdout.trim().to_string();
        let err = self.stderr.trim();
        if !err.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(err);
        }
        out
    }
}

/// sha256(salt + password) hex digest — the stored sudo password hash.
pub fn sudo_password_hash(password: &str, salt: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt.as_bytes());
    hasher.update(password.as_bytes());
    hex::encode(hasher.finalize())
}

/// 16 random bytes, hex-encoded — the sudo password salt.
pub fn make_sudo_password_salt() -> String {
    use rand::Rng;
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill(&mut bytes[..]);
    hex::encode(bytes)
}

// ---------------------------------------------------------------------------
// Encrypted sudo password store (user request 22.12.2026): the password is
// restored from the config on start so privileged operations reuse it without
// a prompt. Format: `sudo_pass_enc` = hex(nonce ‖ AES-GCM ciphertext+tag)
// under a machine-local key (sha256(machine id ‖ uid ‖ fixed salt)). The
// machine-derived key protects the config FILE (backups, sync, other
// accounts) but NOT code running as this user — the accepted trade of
// "encrypted in the config". The legacy one-way salt+hash pair is still
// written in parallel so the PyQt copy sharing the config keeps verifying
// re-entered passwords with its own hash.
// ---------------------------------------------------------------------------

const SUDO_ENC_SALT: &[u8] = b"basalt-manager sudo password v1";
const SUDO_ENC_AAD: &[u8] = b"sudo_pass_enc";

/// Machine identity part of the encryption key (`/etc/machine-id` on Unix,
/// the `MachineGuid` registry value on Windows — same `reg query` pattern as
/// the accent detection; empty on other platforms).
fn machine_id_string() -> String {
    #[cfg(unix)]
    {
        std::fs::read_to_string("/etc/machine-id")
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }
    #[cfg(windows)]
    {
        let Ok(out) = crate::platform::hidden_command("reg")
            .args([
                "query",
                r"HKLM\SOFTWARE\Microsoft\Cryptography",
                "/v",
                "MachineGuid",
            ])
            .output()
        else {
            return String::new();
        };
        let text = String::from_utf8_lossy(&out.stdout);
        text.split_whitespace()
            .find(|tok| tok.len() >= 32 && tok.chars().all(|c| c.is_ascii_hexdigit()))
            .unwrap_or("")
            .to_string()
    }
    #[cfg(not(any(unix, windows)))]
    {
        String::new()
    }
}

/// Machine-local AES-GCM key: sha256(machine id ‖ uid ‖ fixed salt).
fn sudo_pass_key() -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(machine_id_string().as_bytes());
    hasher.update(b"|");
    hasher.update(crate::platform::user_token().to_string().as_bytes());
    hasher.update(SUDO_ENC_SALT);
    hasher.finalize().into()
}

/// Encrypt a sudo password for [`crate::config::Config::sudo_pass_enc`]:
/// hex(nonce ‖ ciphertext ‖ tag). Fails only on a random-source error.
pub fn encrypt_sudo_password(password: &str) -> Result<String, String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let key = ring::aead::LessSafeKey::new(
        ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &sudo_pass_key())
            .map_err(|e| e.to_string())?,
    );
    let mut nonce_bytes = [0u8; 12];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|e| e.to_string())?;
    let nonce =
        ring::aead::Nonce::try_assume_unique_for_key(&nonce_bytes).map_err(|e| e.to_string())?;
    let mut buf = password.as_bytes().to_vec();
    let tag = key
        .seal_in_place_separate_tag(nonce, ring::aead::Aad::from(SUDO_ENC_AAD), &mut buf)
        .map_err(|e| e.to_string())?;
    let mut blob = nonce_bytes.to_vec();
    blob.extend_from_slice(&buf);
    blob.extend_from_slice(tag.as_ref());
    Ok(hex::encode(blob))
}

/// Decrypt [`encrypt_sudo_password`] output; `None` when the field is empty,
/// malformed, or the key/data do not match (tampered or foreign config).
pub fn decrypt_sudo_password(enc: &str) -> Option<String> {
    let enc = enc.trim();
    if enc.is_empty() {
        return None;
    }
    let blob = hex::decode(enc).ok()?;
    if blob.len() < 12 + 16 {
        return None;
    }
    let (nonce, ct_tag) = blob.split_at(12);
    let key = ring::aead::LessSafeKey::new(
        ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &sudo_pass_key()).ok()?,
    );
    let nonce = ring::aead::Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut buf = ct_tag.to_vec();
    let pt = key
        .open_in_place(nonce, ring::aead::Aad::from(SUDO_ENC_AAD), &mut buf)
        .ok()?;
    String::from_utf8(pt.to_vec()).ok()
}

/// Password the process starts with: the argv password wins (original
/// convention), then the encrypted config entry, then empty (prompt later).
pub fn initial_sudo_password(cfg: &crate::config::Config, argv_password: &str) -> String {
    if !argv_password.is_empty() {
        return argv_password.to_string();
    }
    decrypt_sudo_password(&cfg.sudo_pass_enc).unwrap_or_default()
}

/// Verify a password by running `sudo -S true` (exit 0 == correct). On Windows
/// there is no sudo and the password is unused, so it is accepted.
pub fn verify_password(password: &str) -> bool {
    #[cfg(unix)]
    {
        let res = run_sudo_raw(&["true"], Some(&format!("{password}\n")));
        res.success()
    }
    #[cfg(not(unix))]
    {
        let _ = password;
        true
    }
}

fn run_sudo_raw(args: &[&str], stdin_body: Option<&str>) -> CmdResult {
    run_sudo_raw_in_dir(args, stdin_body, None)
}

fn run_sudo_raw_in_dir(args: &[&str], stdin_body: Option<&str>, cwd: Option<&Path>) -> CmdResult {
    if args.is_empty() {
        return CmdResult {
            code: 127,
            stdout: String::new(),
            stderr: "empty command".into(),
        };
    }
    #[cfg(unix)]
    {
        let mut cmd = crate::platform::hidden_command("sudo");
        cmd.arg("-S").args(args);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        capture(cmd, stdin_body)
    }
    #[cfg(not(unix))]
    {
        // No sudo on Windows: run the command directly (best effort; operations
        // genuinely requiring elevation would need UAC, which is not implemented).
        let mut cmd = crate::platform::hidden_command(&args[0]);
        cmd.args(&args[1..]);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        capture(cmd, stdin_body)
    }
}

/// Run `program args…`, optionally feeding `stdin_body`, capturing output.
fn capture(mut cmd: Command, stdin_body: Option<&str>) -> CmdResult {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_body.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return CmdResult {
                code: 127,
                stdout: String::new(),
                stderr: e.to_string(),
            };
        }
    };
    if let Some(body) = stdin_body {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(body.as_bytes());
            // stdin dropped here -> EOF for the child.
        }
    }
    match child.wait_with_output() {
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

/// True when `res` is sudo REJECTING the supplied password (wrong password /
/// too many attempts / faillock block), as opposed to the command itself
/// failing. Used to drop the cached password so we never retry with it
/// (retrying burns faillock and blocks sudo).
#[cfg(unix)]
fn sudo_auth_failure(res: &CmdResult) -> bool {
    let e = res.stderr.to_ascii_lowercase();
    e.contains("sorry, try again")
        || e.contains("incorrect password")
        || e.contains("too many")
        || e.contains("blocked")
        || e.contains("authentication failure")
}

/// Holds the cached sudo password and runs privileged / plain commands.
pub struct Sudo {
    password: Mutex<String>,
}

impl Sudo {
    pub fn new(password: &str) -> Self {
        Self {
            password: Mutex::new(password.to_string()),
        }
    }

    pub fn set_password(&self, password: &str) {
        if let Ok(mut p) = self.password.lock() {
            *p = password.to_string();
        }
    }

    pub fn password(&self) -> String {
        self.password.lock().map(|p| p.clone()).unwrap_or_default()
    }

    /// Run `sudo -S args…` with the cached password (plus optional body) on
    /// stdin. Mirrors Python `_run_sudo`. On Windows there is no sudo: the
    /// command runs directly with `body` as stdin (no password).
    ///
    /// Faillock-safe (user complaint 29.12.2026: «он блокируется»): never
    /// spawns sudo with an empty (unknown / just-rejected) password and drops
    /// the cached password the moment sudo rejects it, so a stale password is
    /// never retried — retrying a bad password is what burns faillock and
    /// eventually blocks sudo.
    pub fn run_sudo(&self, args: &[String], body: Option<&str>) -> CmdResult {
        let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        self.run_sudo_guarded(&arg_refs, body, None)
    }

    /// Faillock-safe `sudo -S` runner shared by every privileged path.
    #[cfg(unix)]
    fn run_sudo_guarded(&self, args: &[&str], body: Option<&str>, cwd: Option<&Path>) -> CmdResult {
        let pw = self.password();
        if pw.is_empty() {
            // Spawning `sudo -S` with an empty password feeds sudo a wrong
            // password and burns a faillock attempt; require a fresh one
            // (the UI prompts) instead of hammering.
            return CmdResult {
                code: 126,
                stdout: String::new(),
                stderr: "sudo password not cached".into(),
            };
        }
        let mut stdin = pw.clone();
        stdin.push('\n');
        if let Some(b) = body {
            stdin.push_str(b);
        }
        let res = run_sudo_raw_in_dir(args, Some(&stdin), cwd);
        if sudo_auth_failure(&res) {
            // sudo rejected the cached password: drop it so no later call
            // retries with it. Surface a hard block instead of failing quiet.
            self.set_password("");
            let low = res.stderr.to_ascii_lowercase();
            if low.contains("blocked") || low.contains("too many") {
                let body = if res.stderr.trim().is_empty() {
                    "sudo blocked after too many attempts".to_string()
                } else {
                    res.stderr.trim().to_string()
                };
                crate::notify::notify(&crate::paths::APP_NAME, &body);
            }
        }
        res
    }
    #[cfg(not(unix))]
    fn run_sudo_guarded(
        &self,
        args: &[&str],
        body: Option<&str>,
        _cwd: Option<&Path>,
    ) -> CmdResult {
        run_sudo_raw(args, body)
    }

    /// Run a command without sudo.
    pub fn run_plain(&self, args: &[String]) -> CmdResult {
        if args.is_empty() {
            return CmdResult {
                code: 1,
                stdout: String::new(),
                stderr: "empty command".into(),
            };
        }
        let mut cmd = crate::platform::hidden_command(&args[0]);
        cmd.args(&args[1..]);
        capture(cmd, None)
    }

    /// Run a command without sudo in a specific working directory.
    pub fn run_plain_in_dir(&self, args: &[String], dir: &Path) -> CmdResult {
        if args.is_empty() {
            return CmdResult {
                code: 1,
                stdout: String::new(),
                stderr: "empty command".into(),
            };
        }
        let mut cmd = crate::platform::hidden_command(&args[0]);
        cmd.args(&args[1..]);
        cmd.current_dir(dir);
        capture(cmd, None)
    }

    /// Run `sudo args…` in a specific working directory (Unix), or plain on
    /// Windows. Equivalent to `cd <dir> && sudo <args…>` for the Unix path.
    pub fn run_sudo_in_dir(&self, args: &[String], dir: &Path) -> CmdResult {
        #[cfg(unix)]
        {
            let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
            self.run_sudo_guarded(&arg_refs, None, Some(dir))
        }
        #[cfg(not(unix))]
        {
            self.run_plain_in_dir(args, dir)
        }
    }

    /// Locate the `uv` executable. Windows: probe the known install
    /// locations before falling back to the bare name (PATH); other
    /// platforms: the manager tools dir, the standard uv installer
    /// locations and PATH (the process PATH can be stale right after an
    /// install). A uv installed outside PATH (cargo bin, pip/pipx, scoop,
    /// chocolatey, LocalAppData) still resolves (user report: «program not
    /// found» on Windows).
    pub fn uv_program(&self) -> String {
        #[cfg(windows)]
        {
            Self::uv_program_windows()
        }
        #[cfg(not(windows))]
        {
            Self::uv_program_unix()
        }
    }

    /// Unix: the manager tools dir and the standard uv installer locations
    /// first (the process PATH snapshot can be stale after an install), then
    /// the bare name (PATH).
    #[cfg(not(windows))]
    fn uv_program_unix() -> String {
        if let Ok(home) = std::env::var("HOME") {
            let p = std::path::Path::new(&home);
            for rel in [".basalt/bin/uv", ".local/bin/uv", ".cargo/bin/uv"] {
                let c = p.join(rel);
                if c.is_file() {
                    return c.to_string_lossy().into_owned();
                }
            }
        }
        "uv".to_string()
    }

    /// Windows: locate the `uv` executable in the known install locations
    /// before falling back to the bare name (PATH).
    #[cfg(windows)]
    fn uv_program_windows() -> String {
        // Bundled copy next to the executable first: the windows dist ships
        // uv.exe/uvx.exe together with the app (user request: «имеет смысл
        // эту утилиту скачать и поместить в инсталлятор windows»).
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let bundled = dir.join("uv.exe");
                if bundled.is_file() {
                    return bundled.to_string_lossy().into_owned();
                }
            }
        }
        let mut candidates: Vec<std::path::PathBuf> = Vec::new();
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(
                std::path::Path::new(&local)
                    .join("Programs")
                    .join("uv")
                    .join("uv.exe"),
            );
            // winget locations (user report 02.01.2027: after
            // `winget install --id=astral-sh.uv -e` the app kept offering
            // the install — WinGet\Links and the package dir were not
            // probed, and the bare-name fallback runs with the stale PATH
            // snapshot of the app process, so a fresh winget install stayed
            // invisible until a restart).
            let winget_dir = std::path::Path::new(&local)
                .join("Microsoft")
                .join("WinGet");
            candidates.push(winget_dir.join("Links").join("uv.exe"));
            // MSIX / AppX execution alias (user report 02.01.2027: uv 0.14.0
            // shows in Windows «Apps» yet the app kept offering the install
            // — the MSIX alias dir was not probed).
            candidates.push(
                std::path::Path::new(&local)
                    .join("Microsoft")
                    .join("WindowsApps")
                    .join("uv.exe"),
            );
            if let Ok(pkgs) = std::fs::read_dir(winget_dir.join("Packages")) {
                'outer: for pkg in pkgs.flatten() {
                    let direct = pkg.path().join("uv.exe");
                    if direct.is_file() {
                        candidates.push(direct);
                        break 'outer;
                    }
                    if let Ok(inner) = std::fs::read_dir(pkg.path()) {
                        if let Some(hit) = inner
                            .flatten()
                            .map(|e| e.path().join("uv.exe"))
                            .find(|p| p.is_file())
                        {
                            candidates.push(hit);
                            break 'outer;
                        }
                    }
                }
            }
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let p = std::path::Path::new(&profile);
            candidates.push(p.join(".cargo").join("bin").join("uv.exe"));
            candidates.push(p.join(".local").join("bin").join("uv.exe"));
            candidates.push(p.join("scoop").join("shims").join("uv.exe"));
        }
        // The manager's own tools dir (dep-repair / bundled-dist installs).
        candidates.push(
            crate::paths::engine_home_dir()
                .join("bin")
                .join("uv.exe"),
        );
        candidates
            .push(std::path::Path::new(r"C:\ProgramData\chocolatey\bin\uv.exe").to_path_buf());
        // MSI installs usually land in Program Files and add a machine PATH
        // entry (stale in this process right after the install).
        for var in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Ok(pf) = std::env::var(var) {
                candidates.push(std::path::Path::new(&pf).join("uv").join("uv.exe"));
            }
        }
        // Registry PATH (machine + user): the process PATH snapshot is stale
        // after a fresh install while the registry already carries the new
        // entry (user report 02.01.2027: «приложение упорно не видит uv»).
        for dir in Self::env_path_dirs_from_registry() {
            candidates.push(dir.join("uv.exe"));
        }
        for cand in &candidates {
            if cand.is_file() {
                return cand.to_string_lossy().into_owned();
            }
        }
        "uv".to_string()
    }

    /// Parse one `reg query <key> /v Path` output line into its value.
    /// Format: `<spaces>Path<spaces>REG_SZ|REG_EXPAND_SZ<spaces><value>`;
    /// the value may contain spaces, so only the first two fields are split
    /// off and the rest is kept verbatim.
    #[cfg(windows)]
    fn parse_reg_path_line(line: &str) -> Option<String> {
        let t = line.trim_start();
        let (name, rest) = t.split_once(char::is_whitespace)?;
        if !name.eq_ignore_ascii_case("Path") {
            return None;
        }
        let (typ, rest2) = rest.trim_start().split_once(char::is_whitespace)?;
        let _ = typ;
        let value = rest2.trim();
        (!value.is_empty()).then(|| value.to_string())
    }

    /// Directories from the machine + user `Path` values read out of the
    /// registry. Best effort: any `reg` hiccup just yields fewer candidates.
    #[cfg(windows)]
    fn env_path_dirs_from_registry() -> Vec<std::path::PathBuf> {
        let mut dirs = Vec::new();
        for key in [
            r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            r"HKCU\Environment",
        ] {
            let Ok(out) = std::process::Command::new("reg")
                .args(["query", key, "/v", "Path"])
                .output()
            else {
                continue;
            };
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some(value) = Self::parse_reg_path_line(line) {
                    for dir in value.split(';') {
                        // REG_EXPAND_SZ keeps `%NAME%` unexpanded in `reg`
                        // output; expand before probing.
                        let dir = expand_percent_vars(dir.trim());
                        let dir = dir.trim();
                        if !dir.is_empty() {
                            dirs.push(std::path::PathBuf::from(dir));
                        }
                    }
                }
            }
        }
        dirs
    }

    /// `cd <dir> && sudo uv sync` on Unix, plain `uv sync` in `<dir>` on
    /// Windows. Engine install/update requires this project sync after archive
    /// restore and before unit/service restart; failure/missing uv aborts.
    pub fn run_uv_sync(&self, dir: &Path) -> CmdResult {
        #[cfg(unix)]
        {
            self.run_sudo_guarded(&["uv", "sync"], None, Some(dir))
        }
        #[cfg(not(unix))]
        {
            self.run_plain_in_dir(&[self.uv_program(), "sync".to_string()], dir)
        }
    }

    /// Read a possibly root-owned file. Returns (text, error).
    pub fn read_text_file(&self, path: &Path) -> (String, String) {
        match std::fs::read_to_string(path) {
            Ok(t) => (t, String::new()),
            Err(_) => {
                #[cfg(unix)]
                {
                    let p = path.to_string_lossy().to_string();
                    let res = self.run_sudo(&["cat".to_string(), p], None);
                    if res.success() {
                        (res.stdout, String::new())
                    } else {
                        let err = if res.stderr.trim().is_empty() {
                            format!("exit {}", res.code)
                        } else {
                            res.stderr.trim().to_string()
                        };
                        (String::new(), err)
                    }
                }
                #[cfg(not(unix))]
                {
                    // No sudo on Windows; files are user-writable, so a read
                    // failure is reported directly.
                    (
                        String::new(),
                        format!("cannot read {}", path.to_string_lossy()),
                    )
                }
            }
        }
    }

    /// Write only when the parsed JSON differs from what is already on disk
    /// (key order ignored): a no-op save must not touch the engine config —
    /// no backup churn, no mtime churn, no reformatting (user request: don't
    /// break `~/.basalt` on every write).
    pub fn write_text_file_if_changed(&self, path: &Path, text: &str) -> String {
        if let Ok(current) = std::fs::read_to_string(path) {
            if let (Ok(a), Ok(b)) = (
                serde_json::from_str::<serde_json::Value>(&current),
                serde_json::from_str::<serde_json::Value>(text),
            ) {
                if json_equal_unordered(&a, &b) {
                    return String::new();
                }
            }
        }
        self.write_text_file(path, text)
    }

    /// Write a possibly root-owned file, backing it up first. Returns "" on
    /// success, error text otherwise. Mirrors `write_text_file_privileged`.
    pub fn write_text_file(&self, path: &Path, text: &str) -> String {
        let backup_err = self.backup_text_file(path);
        if !backup_err.is_empty() {
            return backup_err;
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::write(path, text) {
            Ok(()) => String::new(),
            Err(_) => {
                #[cfg(unix)]
                {
                    let p = path.to_string_lossy().to_string();
                    let res = self.run_sudo(&["tee".to_string(), p], Some(text));
                    if res.success() {
                        String::new()
                    } else if res.stderr.trim().is_empty() {
                        format!("exit {}", res.code)
                    } else {
                        res.stderr.trim().to_string()
                    }
                }
                #[cfg(not(unix))]
                {
                    format!("cannot write {}", path.to_string_lossy())
                }
            }
        }
    }

    /// Backup `<name>.bak-YYYYmmdd-HHMMSS` before overwrite. Returns "" on
    /// success / when there is nothing to back up, error text otherwise.
    pub fn backup_text_file(&self, path: &Path) -> String {
        if !path.is_file() {
            return String::new();
        }
        let stamp = timestamp_compact();
        let mut bak = path.with_file_name(format!(
            "{}.bak-{}",
            path.file_name().unwrap_or_default().to_string_lossy(),
            stamp
        ));
        let mut n = 1u32;
        while bak.exists() {
            bak = path.with_file_name(format!(
                "{}.bak-{}-{}",
                path.file_name().unwrap_or_default().to_string_lossy(),
                stamp,
                n
            ));
            n += 1;
        }
        match std::fs::copy(path, &bak) {
            Ok(_) => String::new(),
            Err(_) => {
                #[cfg(unix)]
                {
                    let src = path.to_string_lossy().to_string();
                    let dst = bak.to_string_lossy().to_string();
                    let res = self.run_sudo(
                        &[
                            "cp".to_string(),
                            "-p".to_string(),
                            "--".to_string(),
                            src,
                            dst,
                        ],
                        None,
                    );
                    if res.success() {
                        String::new()
                    } else {
                        let detail = if res.stderr.trim().is_empty() {
                            format!("cp exit {}", res.code)
                        } else {
                            res.stderr.trim().to_string()
                        };
                        format!("backup failed: {detail}")
                    }
                }
                #[cfg(not(unix))]
                {
                    format!("backup failed: cannot copy {}", path.to_string_lossy())
                }
            }
        }
    }
}

/// Expand `%NAME%` references in a registry PATH entry (`REG_EXPAND_SZ`
/// keeps them unexpanded in `reg query` output). Unknown names and an
/// unterminated `%` are kept verbatim. Matching is case-insensitive like
/// environment names on Windows.
#[cfg_attr(not(windows), allow(dead_code))]
fn expand_percent_vars(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                let found = if name.is_empty() {
                    None
                } else {
                    std::env::var(name).ok().or_else(|| {
                        std::env::vars()
                            .find(|(k, _)| k.eq_ignore_ascii_case(name))
                            .map(|(_, v)| v)
                    })
                };
                match found {
                    Some(val) => out.push_str(&val),
                    None => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// `%Y%m%d-%H%M%S` in local time.
fn timestamp_compact() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let dt = Local.timestamp_opt(now, 0).single();
    match dt {
        Some(dt) => dt.format("%Y%m%d-%H%M%S").to_string(),
        None => "00000000-000000".to_string(),
    }
}

/// Order-insensitive JSON equality: object keys compared as sets, arrays in
/// order, numbers numerically. Used to skip no-op config rewrites.
fn json_equal_unordered(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(nx), Some(ny)) => nx == ny,
            _ => x == y,
        },
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|(p, q)| json_equal_unordered(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter().all(|(k, v)| {
                    y.get(k)
                        .map(|w| json_equal_unordered(v, w))
                        .unwrap_or(false)
                })
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The WinGet install locations are probed before the bare-name
    /// fallback (user report 02.01.2027: after
    /// `winget install --id=astral-sh.uv -e` the app kept offering the
    /// install — WinGet\Links was not in the probe list and the bare name
    /// runs with the stale PATH snapshot of the app process).
    #[cfg(windows)]
    #[test]
    fn uv_program_windows_finds_winget_links() {
        let tmp = std::env::temp_dir().join(format!("bm-winget-probe-{}", std::process::id()));
        let links = tmp.join("Microsoft").join("WinGet").join("Links");
        std::fs::create_dir_all(&links).unwrap();
        std::fs::write(links.join("uv.exe"), b"x").unwrap();
        let old_local = std::env::var("LOCALAPPDATA").ok();
        let old_profile = std::env::var("USERPROFILE").ok();
        unsafe {
            std::env::set_var("LOCALAPPDATA", &tmp);
            std::env::set_var("USERPROFILE", &tmp);
        }
        let p = Sudo::new("").uv_program();
        match old_local {
            Some(v) => unsafe { std::env::set_var("LOCALAPPDATA", v) },
            None => unsafe { std::env::remove_var("LOCALAPPDATA") },
        }
        match old_profile {
            Some(v) => unsafe { std::env::set_var("USERPROFILE", v) },
            None => unsafe { std::env::remove_var("USERPROFILE") },
        }
        std::fs::remove_dir_all(&tmp).ok();
        assert!(p.contains("WinGet"), "winget links probed: {p}");
        assert!(p.ends_with("uv.exe"));
    }

    /// The MSIX / AppX execution alias dir is probed too (user report
    /// 02.01.2027: uv 0.14.0 shows in Windows «Apps» yet the app kept
    /// offering the install).
    #[cfg(windows)]
    #[test]
    fn uv_program_windows_finds_msix_alias() {
        let tmp = std::env::temp_dir().join(format!("bm-msix-probe-{}", std::process::id()));
        let alias = tmp.join("Microsoft").join("WindowsApps");
        std::fs::create_dir_all(&alias).unwrap();
        std::fs::write(alias.join("uv.exe"), b"x").unwrap();
        let old_local = std::env::var("LOCALAPPDATA").ok();
        let old_profile = std::env::var("USERPROFILE").ok();
        unsafe {
            std::env::set_var("LOCALAPPDATA", &tmp);
            std::env::set_var("USERPROFILE", &tmp);
        }
        let p = Sudo::new("").uv_program();
        match old_local {
            Some(v) => unsafe { std::env::set_var("LOCALAPPDATA", v) },
            None => unsafe { std::env::remove_var("LOCALAPPDATA") },
        }
        match old_profile {
            Some(v) => unsafe { std::env::set_var("USERPROFILE", v) },
            None => unsafe { std::env::remove_var("USERPROFILE") },
        }
        std::fs::remove_dir_all(&tmp).ok();
        assert!(p.contains("WindowsApps"), "msix alias probed: {p}");
    }

    /// Regression for the uv probe bug (user report 02.01.2027): spawning
    /// with a missing `current_dir` fails before the binary starts (Windows
    /// error 267 / Unix ENOENT) — capturing that as code 127 made every
    /// fresh-install uv check report «uv not found».
    #[test]
    fn run_plain_in_dir_missing_dir_fails_before_spawn() {
        let tmp = std::env::temp_dir().join(format!("bm-missing-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let res = Sudo::new("").run_plain_in_dir(&["true".to_string()], &tmp);
        assert!(!res.success(), "missing cwd must fail: {res:?}");
        assert_eq!(res.code, 127);
    }

    /// REG_EXPAND_SZ PATH entries reference `%LOCALAPPDATA%` etc.; `reg`
    /// prints them unexpanded, so the probe must expand them.
    #[test]
    fn expand_percent_vars_expands_known_names_only() {
        unsafe { std::env::set_var("BM_EXPAND_TEST_DIR", r"C:\Users\x\AppData\Local") };
        assert_eq!(
            expand_percent_vars(r"%BM_EXPAND_TEST_DIR%\Microsoft\WinGet\Links"),
            r"C:\Users\x\AppData\Local\Microsoft\WinGet\Links"
        );
        assert_eq!(
            expand_percent_vars(r"C:\a;%BM_EXPAND_UNSET%\b"),
            r"C:\a;%BM_EXPAND_UNSET%\b"
        );
        assert_eq!(expand_percent_vars("100% done"), "100% done");
        assert_eq!(expand_percent_vars(r"C:\plain\path"), r"C:\plain\path");
        unsafe { std::env::remove_var("BM_EXPAND_TEST_DIR") };
    }

    /// Unix probe: the manager tools dir and the standard uv installer
    /// locations come before the bare PATH name (user request 02.01.2027).
    #[cfg(unix)]
    #[test]
    fn uv_program_unix_finds_local_bin_first() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = std::env::temp_dir().join(format!("bm-uv-probe-{}", std::process::id()));
        let local = tmp.join(".local").join("bin");
        std::fs::create_dir_all(&local).unwrap();
        let uv = local.join("uv");
        std::fs::write(&uv, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&uv, std::fs::Permissions::from_mode(0o755)).unwrap();
        let old_home = std::env::var("HOME").ok();
        unsafe { std::env::set_var("HOME", &tmp) };
        let p = Sudo::new("").uv_program();
        match old_home {
            Some(v) => unsafe { std::env::set_var("HOME", v) },
            None => unsafe { std::env::remove_var("HOME") },
        }
        std::fs::remove_dir_all(&tmp).ok();
        assert_eq!(p, uv.to_string_lossy());
    }

    /// `reg query <key> /v Path` line parsing: the value may contain
    /// spaces, only the name and type fields are split off.
    #[cfg(windows)]
    #[test]
    fn parse_reg_path_line_splits_name_and_type_only() {
        assert_eq!(
            Sudo::parse_reg_path_line(
                "    Path    REG_EXPAND_SZ    C:\\Windows\\system32;C:\\Users\\x\\AppData\\Local\\Microsoft\\WindowsApps"
            )
            .as_deref(),
            Some("C:\\Windows\\system32;C:\\Users\\x\\AppData\\Local\\Microsoft\\WindowsApps")
        );
        assert_eq!(
            Sudo::parse_reg_path_line("    Path    REG_SZ    C:\\a b\\bin").as_deref(),
            Some("C:\\a b\\bin")
        );
        assert_eq!(Sudo::parse_reg_path_line("    Other    REG_SZ    x"), None);
        assert_eq!(Sudo::parse_reg_path_line("    Path    REG_SZ"), None);
    }

    #[test]
    #[cfg(unix)]
    fn sudo_auth_failure_detects_rejection_not_command_failure() {
        let mk = |code: i32, stderr: &str| CmdResult {
            code,
            stdout: String::new(),
            stderr: stderr.to_string(),
        };
        // sudo rejecting the password (these burn faillock):
        assert!(sudo_auth_failure(&mk(
            1,
            "sudo: [sudo] password for user:\nsorry, try again.\n"
        )));
        assert!(sudo_auth_failure(&mk(
            1,
            "sudo: 3 incorrect password attempts"
        )));
        assert!(sudo_auth_failure(&mk(1, "sudo: too many attempts")));
        assert!(sudo_auth_failure(&mk(1, "faillock: user is blocked")));
        // A plain command failure is NOT an auth rejection (must not clear
        // the cached password):
        assert!(!sudo_auth_failure(&mk(1, "cat: /x: Permission denied")));
        assert!(!sudo_auth_failure(&mk(127, "uv: command not found")));
        assert!(!sudo_auth_failure(&mk(0, "")));
    }

    #[test]
    fn sudo_guarded_never_spawns_with_empty_password() {
        // An empty (unknown / just-rejected) cache must not spawn `sudo -S`
        // (that would feed sudo a wrong password and burn a faillock attempt);
        // it returns a "password required" result instead.
        let s = Sudo::new("");
        let res = s.run_sudo(&["true".to_string()], None);
        assert_eq!(res.code, 126);
        assert!(res.stderr.contains("not cached"));
        let res2 = s.run_sudo_in_dir(&["true".to_string()], std::path::Path::new("/tmp"));
        assert_eq!(res2.code, 126);
    }

    #[test]
    fn unordered_json_equality_ignores_key_order() {
        let a: serde_json::Value =
            serde_json::from_str(r#"{"engine": {"kv": "fp8", "port": 8080}, "models": [1, 2]}"#)
                .unwrap();
        let b: serde_json::Value =
            serde_json::from_str(r#"{"models": [1, 2], "engine": {"port": 8080, "kv": "fp8"}}"#)
                .unwrap();
        assert!(json_equal_unordered(&a, &b));
        let c: serde_json::Value =
            serde_json::from_str(r#"{"engine": {"kv": "int8", "port": 8080}, "models": [1, 2]}"#)
                .unwrap();
        assert!(!json_equal_unordered(&a, &c));
        let d: serde_json::Value =
            serde_json::from_str(r#"{"engine": {"kv": "fp8", "port": 8080.0}, "models": [1, 2]}"#)
                .unwrap();
        assert!(json_equal_unordered(&a, &d));
    }

    #[test]
    fn config_round_trip_preserves_key_order() {
        // preserve_order: serialize must keep the on-disk key order instead of
        // alphabetizing the engine config catalog.
        let text = r#"{
  "models": [
    {
      "alias": "m",
      "model": "/m/x.basalt",
      "kv": "fp8"
    }
  ],
  "engine": {
    "port": 8080
  }
}"#;
        let v: serde_json::Value = serde_json::from_str(text).unwrap();
        let out = serde_json::to_string(&v).unwrap();
        let pos_alias = out.find("\"alias\"").unwrap();
        let pos_kv = out.find("\"kv\"").unwrap();
        assert!(pos_alias < pos_kv, "key order was alphabetized: {out}");
    }

    #[test]
    fn sudo_password_encryption_roundtrip_and_tamper() {
        let enc = encrypt_sudo_password("secret pw").unwrap();
        assert_eq!(decrypt_sudo_password(&enc).as_deref(), Some("secret pw"));
        // Empty field: nothing to decrypt.
        assert_eq!(decrypt_sudo_password(""), None);
        // Garbage / truncated hex: rejected.
        assert_eq!(decrypt_sudo_password("zz"), None);
        assert_eq!(decrypt_sudo_password(&hex::encode([0u8; 20])), None);
        // Tampered ciphertext (one nibble flipped): the tag check fails.
        let mut bytes = hex::decode(&enc).unwrap();
        bytes[14] ^= 0x01;
        assert_eq!(decrypt_sudo_password(&hex::encode(bytes)), None);
        // A second encryption of the same password differs (random nonce)
        // but decrypts to the same value.
        let enc2 = encrypt_sudo_password("secret pw").unwrap();
        assert_ne!(enc, enc2);
        assert_eq!(decrypt_sudo_password(&enc2).as_deref(), Some("secret pw"));
    }

    #[test]
    fn initial_sudo_password_prefers_argv_then_encrypted_store() {
        let mut cfg = crate::config::Config::default();
        assert_eq!(initial_sudo_password(&cfg, ""), "");
        cfg.sudo_pass_enc = encrypt_sudo_password("stored").unwrap();
        assert_eq!(initial_sudo_password(&cfg, ""), "stored");
        assert_eq!(initial_sudo_password(&cfg, "argv"), "argv");
        cfg.sudo_pass_enc = "broken".to_string();
        assert_eq!(initial_sudo_password(&cfg, ""), "");
    }
}
