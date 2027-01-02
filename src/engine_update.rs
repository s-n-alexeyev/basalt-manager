//! Engine version detection, GitHub release resolution and install/update.
//! Mirrors `_detect_local_engine_version`, `_fetch_remote_engine_info`,
//! `parse_engine_releases`, `_select_arch_asset`, `_engine_*` text helpers and
//! `EngineInstallWorker`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::Config;
use crate::i18n;
use crate::paths;
use crate::sudo::Sudo;

#[cfg(windows)]
use crate::win_services;

pub const ENGINE_RELEASES_LIMIT: usize = 15;
pub const ENGINE_DEFAULT_PORT: u16 = 8080;

// ---------------------------------------------------------------------------
// Version helpers
// ---------------------------------------------------------------------------

fn version_re() -> Regex {
    Regex::new(r"v?\d+\.\d+(?:\.\d+)?(?:[-+][A-Za-z0-9._-]+)?").unwrap()
}

/// First version-like token in `text` (e.g. from a VERSION file or --version).
pub fn extract_version_string(text: &str) -> String {
    for line in text.lines() {
        let s = line.trim();
        if s.is_empty() {
            continue;
        }
        if let Some(m) = version_re().find(s) {
            return m.as_str().to_string();
        }
    }
    String::new()
}

/// Numeric components of a version string, for tuple comparison.
pub fn parse_version_tuple(ver: &str) -> Vec<u32> {
    let re = Regex::new(r"\d+").unwrap();
    re.find_iter(ver)
        .filter_map(|m| m.as_str().parse().ok())
        .collect()
}

/// True when `remote` is strictly newer than `local`.
pub fn is_newer_version(remote: &str, local: &str) -> bool {
    let r = remote.trim();
    let l = local.trim();
    if r.is_empty() {
        return false;
    }
    if l.is_empty() {
        return true;
    }
    if r == l {
        return false;
    }
    let rt = parse_version_tuple(r);
    let lt = parse_version_tuple(l);
    if !rt.is_empty() && !lt.is_empty() && rt != lt {
        return rt > lt;
    }
    r != l
}

// ---------------------------------------------------------------------------
// Host architecture
// ---------------------------------------------------------------------------

/// (canonical, aliases, description) for the host machine.
pub fn host_arch_aliases() -> (&'static str, Vec<&'static str>, &'static str) {
    let machine = std::env::consts::ARCH;
    match machine {
        "x86_64" => (
            "x86_64",
            vec!["x86_64", "amd64", "x64", "linux_amd64", "linux-x86_64"],
            "x86-64",
        ),
        "aarch64" => (
            "aarch64",
            vec!["aarch64", "arm64", "linux_arm64", "linux-aarch64"],
            "ARM aarch64",
        ),
        other => {
            // Best effort for unusual arches.
            (
                Box::leak(other.to_string().into_boxed_str()),
                vec![Box::leak(other.to_string().into_boxed_str())],
                other,
            )
        }
    }
}

/// Pick the best asset download URL for the host architecture from a release's
/// asset list (`name` + `browser_download_url`).
pub fn select_arch_asset(assets: &[Value]) -> Option<String> {
    let (_, aliases, _) = host_arch_aliases();
    let is_x86 = aliases.iter().any(|a| *a == "x86_64" || *a == "amd64");
    let opposite: &[&str] = if is_x86 {
        &["aarch64", "arm64"]
    } else {
        &["x86_64", "amd64", "x64"]
    };
    let mut candidates: Vec<(i32, String)> = Vec::new();
    for asset in assets {
        let name = asset
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let dl = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if dl.is_empty() {
            continue;
        }
        let has_opposite = opposite.iter().any(|t| name.contains(t));
        let has_alias = aliases.iter().any(|t| name.contains(t));
        if has_opposite && !has_alias {
            continue;
        }
        let mut score = 0;
        if has_alias {
            score += 10;
        }
        #[cfg(unix)]
        {
            if name.contains("linux") {
                score += 3;
            }
        }
        #[cfg(windows)]
        {
            // Prefer Windows-named assets; deprioritize Linux ones.
            if name.contains("windows")
                || name.contains("win64")
                || name.contains("win_x64")
                || name.contains("win-x64")
            {
                score += 3;
            }
            if name.contains("linux") {
                score -= 3;
            }
        }
        if !name.ends_with(".sha256")
            && !name.ends_with(".sha512")
            && !name.ends_with(".sig")
            && !name.ends_with(".asc")
            && !name.ends_with(".txt")
            && !name.ends_with(".json")
        {
            score += 2;
        }
        candidates.push((score, dl));
    }
    if !candidates.is_empty() {
        candidates.sort_by(|a, b| b.0.cmp(&a.0));
        return Some(candidates.remove(0).1);
    }
    for asset in assets {
        let name = asset
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let dl = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if !dl.is_empty() && !opposite.iter().any(|t| name.contains(t)) {
            return Some(dl);
        }
    }
    None
}

/// Raise if a downloaded ELF binary's arch mismatches the host. Header-only
/// read (the first 64 bytes cover the whole check) — engine binaries can be
/// gigabytes.
pub fn verify_elf_matches_host(bin_path: &Path) -> Result<(), String> {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(bin_path) else {
        return Ok(());
    };
    let mut hdr = [0u8; 64];
    let mut file = file;
    let n = file.read(&mut hdr).unwrap_or(0);
    if n < 20 || &hdr[0..4] != b"\x7fELF" {
        return Ok(());
    }
    let endian_little = hdr[5] == 1;
    let mut buf = [0u8; 2];
    buf.copy_from_slice(&hdr[18..20]);
    let e_machine = if endian_little {
        u16::from_le_bytes(buf)
    } else {
        u16::from_be_bytes(buf)
    };
    let elf_arch = match e_machine {
        0x3E => Some("x86_64"),
        0xB7 => Some("aarch64"),
        _ => None,
    };
    let (host_arch, _, expected_desc) = host_arch_aliases();
    if let Some(ea) = elf_arch {
        if ea != host_arch {
            return Err(format!(
                "Downloaded binary is '{ea}', expected '{host_arch}' ({expected_desc})"
            ));
        }
    }
    Ok(())
}

/// Raise if a downloaded PE binary's arch mismatches the host (the Windows
/// counterpart of [`verify_elf_matches_host`]). Header-only: the first 0x40
/// bytes (MZ + `e_lfanew`) plus the 6 bytes at `e_lfanew` (PE signature +
/// machine). Cross-platform (plain file IO), so it is testable everywhere.
pub fn verify_pe_matches_host(bin_path: &Path) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(file) = std::fs::File::open(bin_path) else {
        return Ok(());
    };
    let mut file = file;
    let mut head = [0u8; 0x40];
    let n = file.read(&mut head).unwrap_or(0);
    if n < 0x40 || &head[0..2] != b"MZ" {
        return Ok(());
    }
    let e_lfanew = u32::from_le_bytes([head[0x3C], head[0x3D], head[0x3E], head[0x3F]]) as usize;
    if file.seek(SeekFrom::Start(e_lfanew as u64)).is_err() {
        return Ok(());
    }
    let mut pe_head = [0u8; 6];
    let n2 = file.read(&mut pe_head).unwrap_or(0);
    if n2 < 6 || &pe_head[0..4] != b"PE\0\0" {
        return Ok(());
    }
    let machine = u16::from_le_bytes([pe_head[4], pe_head[5]]);
    let (host_arch, _, expected_desc) = host_arch_aliases();
    let pe_arch = match machine {
        0x8664 => Some("x86_64"),
        0xAA64 => Some("aarch64"),
        _ => None,
    };
    if let Some(pa) = pe_arch {
        if pa != host_arch {
            return Err(format!(
                "Downloaded binary is '{pa}', expected '{host_arch}' ({expected_desc})"
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// GitHub release resolution
// ---------------------------------------------------------------------------

/// Parse "owner/repo" out of a github URL.
pub fn github_owner_repo(repo_url: &str) -> Result<(String, String), String> {
    let re = Regex::new(r"^https?://github\.com/([^/]+)/([^/#?]+?)(?:\.git)?/?$").unwrap();
    match re.captures(repo_url.trim()) {
        Some(caps) => Ok((caps[1].to_string(), caps[2].to_string())),
        None => Err("invalid github repository url".to_string()),
    }
}

/// Latest release tag + best download URL (falls back to branch VERSION).
pub async fn fetch_remote_engine_info(repo_url: &str) -> Result<(String, Option<String>), String> {
    let (owner, repo) = github_owner_repo(repo_url)?;
    let client = reqwest::Client::builder()
        .user_agent("basalt-manager")
        .build()
        .unwrap_or_default();
    let api_url = format!("https://api.github.com/repos/{owner}/{repo}/releases/latest");
    if let Ok(resp) = client.get(&api_url).send().await {
        if resp.status().is_success() {
            if let Ok(data) = resp.json::<Value>().await {
                let tag = data
                    .get("tag_name")
                    .or_else(|| data.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let assets = data
                    .get("assets")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let dl = select_arch_asset(&assets).or_else(|| {
                    data.get("tarball_url")
                        .or_else(|| data.get("zipball_url"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                });
                if !tag.is_empty() {
                    return Ok((tag, dl));
                }
            }
        }
    }
    // Fallback: branch VERSION file.
    for branch in ["main", "master"] {
        let ver_url = format!("https://raw.githubusercontent.com/{owner}/{repo}/{branch}/VERSION");
        if let Ok(resp) = client.get(&ver_url).send().await {
            if resp.status().is_success() {
                if let Ok(text) = resp.text().await {
                    let first = text.lines().next().unwrap_or("").trim().to_string();
                    if !first.is_empty() {
                        let archive = format!(
                            "https://github.com/{owner}/{repo}/archive/refs/heads/{branch}.tar.gz"
                        );
                        return Ok((first, Some(archive)));
                    }
                }
            }
        }
    }
    Err(format!(
        "Could not resolve release or VERSION for {owner}/{repo}"
    ))
}

/// A normalized engine release entry.
/// Strip markdown links/backticks/markers from a GitHub release body for the
/// single-line Versions-tab description.
pub(crate) fn plain_release_notes(body: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for raw in body.lines() {
        let mut line = raw.trim();
        while line.starts_with('#') || line.starts_with('-') || line.starts_with('*') {
            line = line.trim_start_matches(['#', '-', '*']).trim();
        }
        if line.is_empty() {
            continue;
        }
        let cleaned = strip_md_links(line).replace('`', "");
        if !cleaned.trim().is_empty() {
            parts.push(cleaned.trim().to_string());
        }
    }
    parts.join(" ")
}

fn strip_md_links(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '[' {
            if let Some(close_off) = chars[i + 1..].iter().position(|c| *c == ']') {
                let close = i + 1 + close_off;
                if close + 1 < chars.len() && chars[close + 1] == '(' {
                    if let Some(end_off) = chars[close + 2..].iter().position(|c| *c == ')') {
                        let end = close + 2 + end_off;
                        out.extend(&chars[i + 1..close]);
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[derive(Debug, Clone)]
pub struct EngineRelease {
    pub tag: String,
    pub url: String,
    pub date: String,
    pub prerelease: bool,
    /// First lines of the GitHub release notes (single line, capped), shown
    /// under the version tag in the Engine → Versions tab.
    pub notes: String,
    /// Selected asset size in bytes, when GitHub reports it.
    pub size: Option<u64>,
}

/// Normalize the GitHub /releases JSON into sorted entries (newest first).
pub fn parse_engine_releases(data: &[Value]) -> Vec<EngineRelease> {
    let mut out: Vec<EngineRelease> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for rel in data {
        if rel.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let tag = rel
            .get("tag_name")
            .or_else(|| rel.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if tag.is_empty() || !seen.insert(tag.to_lowercase()) {
            continue;
        }
        let assets = rel
            .get("assets")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let date = rel
            .get("published_at")
            .or_else(|| rel.get("created_at"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let url = select_arch_asset(&assets).unwrap_or_default();
        let size = assets
            .iter()
            .find(|a| a.get("browser_download_url").and_then(|v| v.as_str()) == Some(url.as_str()))
            .and_then(|a| a.get("size").and_then(|v| v.as_u64()));
        let notes_body = rel.get("body").and_then(|v| v.as_str()).unwrap_or("");
        let notes: String = plain_release_notes(notes_body).chars().take(240).collect();
        out.push(EngineRelease {
            tag,
            url,
            date: date.chars().take(10).collect(),
            prerelease: rel
                .get("prerelease")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            notes,
            size,
        });
    }
    out.sort_by(|a, b| {
        parse_version_tuple(&b.tag)
            .cmp(&parse_version_tuple(&a.tag))
            .then_with(|| b.date.cmp(&a.date))
    });
    out.truncate(ENGINE_RELEASES_LIMIT);
    out
}

pub async fn fetch_all_engine_releases(repo_url: &str) -> Result<Vec<EngineRelease>, String> {
    let (owner, repo) = github_owner_repo(repo_url)?;
    let client = reqwest::Client::builder()
        .user_agent("basalt-manager")
        .build()
        .unwrap_or_default();
    let api_url = format!("https://api.github.com/repos/{owner}/{repo}/releases?per_page=100");
    let resp = client
        .get(&api_url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    let arr = data.as_array().cloned().unwrap_or_default();
    Ok(parse_engine_releases(&arr))
}

// ---------------------------------------------------------------------------
// Local engine version
// ---------------------------------------------------------------------------

/// Detect the locally installed engine version (VERSION file, git, or --version).
pub fn detect_local_engine_version(service: &str, sudo: &Sudo) -> String {
    let (exec_path, work_dir) = crate::service::resolve_engine_target(service, sudo);
    let mut candidates: Vec<String> = Vec::new();
    if let Some(wd) = &work_dir {
        candidates.push(wd.to_string_lossy().into_owned());
    }
    if let Some(ep) = &exec_path {
        if let Some(p) = ep.parent() {
            candidates.push(p.to_string_lossy().into_owned());
        }
    }
    candidates.push(format!("/opt/{service}"));
    candidates.push("/opt/Basalt".to_string());
    candidates.push("/opt/basalt".to_string());
    candidates.push(format!("/usr/local/share/{service}"));
    #[cfg(windows)]
    {
        // Command mode on Windows: there is no systemd unit to ask, so the
        // engine dir comes from the manager config (+ the default dir).
        let mgr = crate::config::Config::load();
        if !mgr.engine_dir.trim().is_empty() {
            candidates.push(
                crate::util::expanduser(mgr.engine_dir.trim())
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        candidates.push(
            crate::platform::engine_default_dir()
                .to_string_lossy()
                .into_owned(),
        );
    }

    for d in candidates {
        if d.is_empty() {
            continue;
        }
        let p = Path::new(&d);
        let ver_file = p.join("VERSION");
        if ver_file.is_file() {
            if let Ok(text) = std::fs::read_to_string(&ver_file) {
                let v = extract_version_string(&text);
                if !v.is_empty() {
                    return v;
                }
            }
        }
        if p.join(".git").exists() {
            if let Ok(out) = crate::platform::hidden_command("git")
                .args(["-C", &d, "describe", "--tags", "--always"])
                .output()
            {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !s.is_empty() {
                        return s;
                    }
                }
            }
        }
    }

    if let Some(ep) = exec_path {
        if ep.is_file() {
            for flag in ["--version", "-version", "-v", "-V"] {
                if let Ok(out) = crate::platform::hidden_command(&ep).arg(flag).output() {
                    let combined = format!(
                        "{}\n{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let v = extract_version_string(&combined);
                    if !v.is_empty() {
                        return v;
                    }
                }
            }
        }
    }
    String::new()
}

// ---------------------------------------------------------------------------
// Engine paths / launch command / unit / seed config
// ---------------------------------------------------------------------------

pub fn engine_bin_path(target_dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        target_dir.join("bin").join("basalt.exe")
    }
    #[cfg(not(windows))]
    {
        target_dir.join("bin").join("basalt")
    }
}

pub fn engine_config_path(target_dir: &Path) -> PathBuf {
    target_dir.join("config").join("basalt_config.json")
}

fn shlex_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".to_string();
    }
    if s.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '_' | '%' | '+' | '=' | '/' | '.' | '-' | ':' | ',' | '@' | '~'
            )
    }) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r#"'\''"#))
    }
}

fn launch_command_text(windows: bool, exe: &str, cfg_path: &str, lazy: bool) -> String {
    if windows {
        // Windows: double quotes only, backslashes literal (never single
        // quotes — the engine spawned a bogus path when the generated command
        // used POSIX quoting).
        let cmd = format!(
            "{} serve --config {}",
            crate::util::windows_quote_arg(exe),
            crate::util::windows_quote_arg(cfg_path)
        );
        if lazy { format!("{cmd} --lazy") } else { cmd }
    } else {
        let cmd = format!(
            "{} serve --config {}",
            shlex_quote(exe),
            shlex_quote(cfg_path)
        );
        if lazy { format!("{cmd} --lazy") } else { cmd }
    }
}

pub fn engine_launch_command(target_dir: &Path, config_path: Option<&Path>, lazy: bool) -> String {
    let default_cfg = engine_config_path(target_dir);
    let cfg_path = config_path.unwrap_or(&default_cfg);
    launch_command_text(
        cfg!(windows),
        &engine_bin_path(target_dir).to_string_lossy(),
        &cfg_path.to_string_lossy(),
        lazy,
    )
}

pub fn engine_unit_text(
    service: &str,
    target_dir: &Path,
    config_path: Option<&Path>,
    lazy: bool,
) -> String {
    format!(
        "[Unit]\nDescription=Basalt System Service\nAfter=network.target\n\n[Service]\nType=simple\nExecStart={}\nRestart=on-failure\nRestartSec=5\n\n[Install]\nWantedBy=multi-user.target\n",
        engine_launch_command(target_dir, config_path, lazy)
    )
    .replace("{service}", service)
}

/// Seed engine config JSON text for a fresh install.
pub fn engine_seed_config_text(port: u16, tuning: Option<&Map<String, Value>>) -> String {
    let mut cfg = Map::new();
    cfg.insert("version".to_string(), Value::from(2));
    let mut server = Map::new();
    server.insert("port".to_string(), Value::from(port as i64));
    cfg.insert("server".to_string(), Value::Object(server));
    cfg.insert("models".to_string(), Value::Array(Vec::new()));
    if let Some(block) = tuning {
        if !block.is_empty() {
            cfg.insert("engine".to_string(), Value::Object(block.clone()));
        }
    }
    let mut text = serde_json::to_string_pretty(&Value::Object(cfg)).unwrap_or_default();
    text.push('\n');
    text
}

// ---------------------------------------------------------------------------
// Install / update
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMode {
    Replace,
    FreshUnit,
    FreshCommand,
}

#[derive(Debug, Clone)]
pub struct InstallSpec {
    pub download_url: String,
    pub version: String,
    pub service: String,
    pub mode: InstallMode,
    pub target_dir: PathBuf,
    pub exec_path: Option<PathBuf>,
    pub port: u16,
    pub unit_path: Option<PathBuf>,
    pub restart_backend: bool,
    pub config_path: Option<PathBuf>,
    pub models_dir: Option<PathBuf>,
    pub tuning: Option<Map<String, Value>>,
    pub lazy: bool,
}

/// Request the Engine Version dialog (or the update-check worker) hands to the
/// controller: which release to install and which local/latest versions it saw.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstallRequest {
    pub tag: String,
    pub url: String,
    pub local: String,
    pub latest: String,
}

/// Confirmation flavor for installing a release (original `_install_engine_version`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallConfirmKind {
    Install,
    Reinstall,
    Downgrade,
}

/// Pick the confirmation wording from the installed (`local`) and target
/// (`tag`) versions: lower target → downgrade, equal/older target → reinstall,
/// otherwise a fresh install confirmation.
pub fn install_confirm_kind(local: &str, tag: &str) -> InstallConfirmKind {
    let l = local.trim();
    if !l.is_empty() && is_newer_version(l, tag) {
        InstallConfirmKind::Downgrade
    } else if !l.is_empty() && !is_newer_version(tag, l) {
        InstallConfirmKind::Reinstall
    } else {
        InstallConfirmKind::Install
    }
}

/// Exact confirmation text of original `_install_engine_version`.
pub fn install_confirm_text(tag: &str, local: &str, latest: &str) -> String {
    match install_confirm_kind(local, tag) {
        InstallConfirmKind::Downgrade => i18n::tr_f(
            "Version {version} is lower than the installed {current}. After installing it, automatic engine update checks will be disabled (otherwise the app will immediately offer to update back to {latest}). Install anyway?",
            &[
                ("version", tag),
                ("current", local.trim()),
                (
                    "latest",
                    if latest.trim().is_empty() {
                        tag
                    } else {
                        latest.trim()
                    },
                ),
            ],
        ),
        InstallConfirmKind::Reinstall => i18n::tr_f(
            "Version {version} is already installed. Reinstall anyway?",
            &[("version", tag)],
        ),
        InstallConfirmKind::Install => i18n::tr_f(
            "Install engine version {version}? The currently installed version is {current}.",
            &[
                ("version", tag),
                (
                    "current",
                    if local.trim().is_empty() {
                        "unknown"
                    } else {
                        local.trim()
                    },
                ),
            ],
        ),
    }
}

/// Original `_engine_setup_plan`: an engine setup exists only when
/// `engine_dir` names a real directory (not empty and not `/`).
#[derive(Debug, Clone)]
pub struct EngineSetupPlan {
    pub install_dir: PathBuf,
    pub config_path: PathBuf,
    pub models_dir: Option<PathBuf>,
    pub port: u16,
    pub launch_mode: String,
    pub mode: InstallMode,
}

pub fn engine_setup_plan(cfg: &Config, sudo: &Sudo) -> Option<EngineSetupPlan> {
    let raw = cfg.engine_dir.trim();
    if raw.is_empty() {
        return None;
    }
    let target = crate::util::expanduser(raw);
    if target.as_os_str().is_empty() || target == Path::new("/") {
        return None;
    }
    let launch_mode = if cfg.launch_mode_is_daemon() {
        "daemon"
    } else {
        "command"
    };
    let config_raw = cfg.basalt_config.trim();
    let config_path = if config_raw.is_empty() {
        engine_config_path(&target)
    } else {
        crate::util::expanduser(config_raw)
    };
    let models_raw = cfg.models_dir.trim();
    let models_dir = if models_raw.is_empty() {
        None
    } else {
        Some(crate::util::expanduser(models_raw))
    };
    let port = crate::engine::resolve_monitor_port(cfg, sudo).unwrap_or(ENGINE_DEFAULT_PORT);
    Some(EngineSetupPlan {
        install_dir: target,
        config_path,
        models_dir,
        port,
        launch_mode: launch_mode.to_string(),
        mode: if launch_mode == "command" {
            InstallMode::FreshCommand
        } else {
            InstallMode::FreshUnit
        },
    })
}

/// Resolved install target before any interactive mode/port prompt. Mirrors the
/// first half of original `_start_engine_install`.
#[derive(Debug, Clone)]
pub struct InstallBase {
    pub mode: InstallMode,
    pub target_dir: Option<PathBuf>,
    pub exec_path: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
    pub models_dir: Option<PathBuf>,
    pub port: u16,
    /// No setup plan and no resolved engine dir: ask mode + port, then use the
    /// default engine directory.
    pub needs_mode_prompt: bool,
}

pub fn plan_engine_install(
    cfg: &Config,
    sudo: &Sudo,
    setup: Option<EngineSetupPlan>,
) -> InstallBase {
    if let Some(plan) = setup {
        let mut mode = plan.mode;
        let mut exec_path = None;
        if engine_bin_path(&plan.install_dir).is_file() {
            exec_path = Some(engine_bin_path(&plan.install_dir));
            mode = InstallMode::Replace;
        }
        return InstallBase {
            mode,
            target_dir: Some(plan.install_dir),
            exec_path,
            config_path: Some(plan.config_path),
            models_dir: plan.models_dir,
            port: plan.port,
            needs_mode_prompt: false,
        };
    }
    let service = {
        let s = cfg.service.trim();
        if s.is_empty() {
            paths::DEFAULT_SERVICE.to_string()
        } else {
            s.to_string()
        }
    };
    let (exec_path, work_dir) = crate::service::resolve_engine_target(&service, sudo);
    let target = work_dir.or_else(|| {
        exec_path.as_ref().and_then(|ep| {
            let parent = ep.parent();
            if parent
                .and_then(|p| p.file_name())
                .map(|n| n == "bin")
                .unwrap_or(false)
            {
                parent.and_then(|p| p.parent()).map(|p| p.to_path_buf())
            } else {
                parent.map(|p| p.to_path_buf())
            }
        })
    });
    let missing = target
        .as_ref()
        .map(|t| t.as_os_str().is_empty() || t == Path::new("/"))
        .unwrap_or(true);
    let target_dir = if missing { None } else { target };
    let config_path = crate::engine::resolve_basalt_config_path(cfg, sudo);
    InstallBase {
        mode: InstallMode::Replace,
        target_dir,
        exec_path,
        config_path,
        models_dir: None,
        port: ENGINE_DEFAULT_PORT,
        needs_mode_prompt: missing,
    }
}

#[derive(Debug, Clone, Default)]
pub struct InstallProgress {
    pub pct: u32,
    pub phase: String,
    pub done: bool,
    pub ok: bool,
    pub warning: String,
    pub error: String,
}

pub type InstallState = Arc<Mutex<InstallProgress>>;

fn set_progress(state: &InstallState, pct: u32, phase: &str) {
    if let Ok(mut s) = state.lock() {
        s.pct = pct;
        s.phase = phase.to_string();
    }
}

fn fail(state: &InstallState, err: String) -> InstallResult {
    if let Ok(mut s) = state.lock() {
        s.done = true;
        s.ok = false;
        s.error = err.clone();
    }
    InstallResult::Err(err)
}

pub enum InstallResult {
    Ok { warning: String },
    Err(String),
}

/// Unpack a uv release zip into `dest`: copy `uv.exe`/`uvx.exe` out of it.
/// Cross-platform (pure-Rust zip reader) so the download+install flow is
/// unit-testable on any host (user request: «сделай тест на скачивание и
/// установку»).
#[cfg_attr(not(windows), allow(dead_code))]
fn uv_install_from_zip(zip: &[u8], dest: &Path) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip.to_vec()))
        .map_err(|e| format!("uv zip parse failed: {e}"))?;
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let mut copied = 0;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = file.name().to_string();
        let base = name.rsplit('/').next().unwrap_or(&name).to_string();
        if base == "uv.exe" || base == "uvx.exe" {
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut buf).map_err(|e| e.to_string())?;
            std::fs::write(dest.join(&base), buf).map_err(|e| e.to_string())?;
            copied += 1;
        }
    }
    if copied == 0 {
        return Err("uv zip contains no uv.exe/uvx.exe".to_string());
    }
    Ok(())
}

/// Download `url` into memory (shared by the uv auto-install and its tests).
#[cfg_attr(not(windows), allow(dead_code))]
async fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .user_agent("basalt-manager")
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("download failed: HTTP {}", resp.status()));
    }
    resp.bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| e.to_string())
}

#[cfg(windows)]
fn uv_bin_dir() -> Result<PathBuf, String> {
    let profile = std::env::var("USERPROFILE").map_err(|e| e.to_string())?;
    Ok(Path::new(&profile).join(".local").join("bin"))
}

/// Download the latest uv release zip and install `uv.exe`/`uvx.exe` into
/// `%USERPROFILE%\.local\bin` (already probed by `Sudo::uv_program`).
#[cfg(windows)]
pub fn install_uv_auto() -> Result<(), String> {
    const URL: &str =
        "https://github.com/astral-sh/uv/releases/latest/download/uv-x86_64-pc-windows-msvc.zip";
    uv_log(&format!("zip fallback: downloading {URL}"));
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let bytes = rt.block_on(download_bytes(URL))?;
    uv_log(&format!("zip fallback: downloaded {} bytes", bytes.len()));
    let res = uv_install_from_zip(&bytes, &uv_bin_dir()?);
    match &res {
        Ok(()) => uv_log("zip fallback: uv.exe/uvx.exe extracted"),
        Err(e) => uv_log(&format!("zip fallback: extract failed: {e}")),
    }
    res
}

/// Run `uv --version` through the resolved program and log the outcome.
///
/// Runs in the process's own working directory — NOT in `target_dir`: on a
/// fresh install `target_dir` (`C:\Program Files\basalt`) does not exist yet
/// when the check runs from `ui/install.rs` (before `install_engine`'s
/// `mkdir`). `CreateProcess` with a missing current directory fails with
/// error 267, so the probe reported uv as missing even when uv was already
/// installed (user report 02.01.2027: «приложение всё равно не видит
/// установленный пакет»). `uv --version` does not depend on the cwd.
fn uv_probe(sudo: &Sudo) -> crate::sudo::CmdResult {
    let program = sudo.uv_program();
    let res = sudo.run_plain(&[program.clone(), "--version".to_string()]);
    uv_log(&format!(
        "uv probe: program={program} code={} stdout={:?} stderr={:?}",
        res.code,
        res.stdout.trim(),
        res.stderr.trim()
    ));
    res
}

fn uv_missing(sudo: &Sudo) -> bool {
    !uv_probe(sudo).success()
}

/// winget command line for the uv install (user report 02.01.2027:
/// «winget install --id=astral-sh.uv -e это команда для установки»).
#[cfg(windows)]
fn winget_uv_command() -> Vec<String> {
    vec![
        "install".to_string(),
        "--id=astral-sh.uv".to_string(),
        "-e".to_string(),
    ]
}

/// One diagnostic line in `<config_dir>/uv_install.log`: the uv install path
/// used to be completely silent («ничего не происходит» on the Windows
/// machine, user report 02.01.2027), so every step now lands here. Best
/// effort — the log never breaks the install flow.
#[cfg(windows)]
fn uv_log(line: &str) {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let path = crate::paths::config_dir().join("uv_install.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::io::Write;
        let _ = writeln!(f, "{stamp} {line}");
    }
}

/// No-op on non-Windows: the uv offer/install flow is Windows-only.
#[cfg(not(windows))]
fn uv_log(_line: &str) {}

/// Install uv via winget in a SEPARATE non-modal console window: the user
/// asked to SEE the install progress (user report 02.01.2027: «надо
/// показывать прогресс во время установки, возможно немольное окно
/// терминала»; «это должно быть видно, чтобы видеть прогресс и ошибки»).
/// One command line: winget streams its progress into the new console; on
/// failure the window STAYS open with the error (`pause`) instead of
/// vanishing. `cmd /c` closes it on success.
#[cfg(windows)]
fn install_uv_winget() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    let mut line = String::from("winget");
    for arg in winget_uv_command() {
        line.push(' ');
        line.push_str(&arg);
    }
    line.push_str(" || (echo winget failed & pause)");
    uv_log(&format!("winget terminal: cmd /c \"{line}\""));
    let mut cmd = std::process::Command::new("cmd")
        .arg("/c")
        .arg(&line)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn();
    match &cmd {
        Ok(_) => uv_log("winget terminal spawned"),
        Err(e) => uv_log(&format!("winget spawn failed: {e}")),
    }
    let status = cmd
        .map_err(|e| format!("winget: {e}"))?
        .wait()
        .map_err(|e| format!("winget: {e}"))?;
    uv_log(&format!("winget exit {status}"));
    if status.success() {
        Ok(())
    } else {
        Err(format!("winget exit {status}"))
    }
}

/// Make sure `uv` is resolvable before a required `uv sync`: probe, and when
/// it is missing offer the automatic install (one simple dialog, Windows) or
/// install silently (`shared == None`, e.g. the hidden UAC worker). Without
/// an offer path the error carries the manual-install link.
pub fn ensure_uv_installed(
    shared: Option<&crate::ui::Shared>,
    sudo: &Sudo,
    target_dir: &Path,
) -> Result<(), String> {
    let missing = uv_missing(sudo);
    uv_log(&format!("uv check: missing={missing}"));
    if !missing {
        return Ok(());
    }
    #[cfg(windows)]
    {
        let text = i18n::tr("uv not found. Download and install automatically?");
        uv_log(&format!(
            "uv missing; offer lang={} translated={}",
            i18n::current_lang(),
            text != "uv not found. Download and install automatically?"
        ));
        let offer = shared.map(|sh| {
            crate::ui::install::ask_confirm(
                sh,
                crate::paths::APP_NAME,
                &text,
                None,
                &i18n::tr("Install"),
                &i18n::tr("Cancel"),
            )
        });
        match offer {
            None => uv_log("silent path (hidden UAC worker)"),
            Some(None) => uv_log("dialog closed without answer"),
            Some(Some(true)) => uv_log("user accepted the offer"),
            Some(Some(false)) => uv_log("user refused the offer"),
        }
        // Refusal (or a closed dialog) aborts with the manual link; the
        // silent path (shared == None, hidden UAC worker) installs.
        let mut winget_first = false;
        match offer {
            Some(Some(true)) => winget_first = true,
            Some(Some(false)) | Some(None) => {
                return Err(
                    "uv is not installed; manual install: https://github.com/astral-sh/uv"
                        .to_string(),
                );
            }
            None => {}
        }
        // Interactive install: winget first, in a visible terminal window so
        // the progress is seen (user report 02.01.2027); when winget is
        // missing or fails, fall back to the silent zip distribution. The
        // hidden UAC worker keeps the silent zip path.
        if let Some(sh) = shared {
            crate::ui::install::notify(sh, &i18n::tr("Installing uv…"));
        }
        let mut install = Ok(());
        if winget_first {
            match install_uv_winget() {
                Ok(()) => {}
                Err(e) => uv_log(&format!("{e}; winget did not report success")),
            }
            // `winget install` exits non-zero when the package is already
            // installed and no upgrade is available («Найден существующий
            // установленный пакет… Доступные обновления не найдены»), so its
            // exit code says nothing about whether uv is usable. Re-probe and
            // only fall back to the zip when uv is still missing.
            if uv_missing(sudo) {
                uv_log("uv still missing after winget; falling back to the zip distribution");
                install = install_uv_auto();
            } else {
                uv_log("uv resolvable after winget; zip fallback skipped");
            }
        } else {
            install = install_uv_auto();
        }
        if let Err(e) = install {
            uv_log(&format!("uv install failed: {e}"));
            return Err(format!(
                "uv install failed ({e}); manual install: https://github.com/astral-sh/uv"
            ));
        }
        let missing = uv_missing(sudo);
        uv_log(&format!("final probe missing={missing}"));
        if missing {
            return Err("uv installed but still not resolvable".to_string());
        }
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        let _ = (shared, sudo, target_dir);
        Err(
            "uv is not installed or not in PATH; manual install: https://github.com/astral-sh/uv"
                .to_string(),
        )
    }
}

/// Run the required `uv sync` in the installed engine directory. Missing `uv`
/// or a non-zero exit returns an error containing the captured output; the
/// caller propagates it before any unit/service restart.
fn run_required_uv_sync(sudo: &Sudo, target_dir: &Path) -> Result<(), String> {
    let res = sudo.run_uv_sync(target_dir);
    if res.success() {
        return Ok(());
    }
    let output = res.combined_output();
    let detail = if output.is_empty() {
        format!("exit {}", res.code)
    } else {
        output
    };
    let dl = detail.to_ascii_lowercase();
    let missing = dl.contains("program not found")
        || dl.contains("no such file")
        || res.code == 127
        || (dl.contains("uv") && dl.contains("not found"));
    Err(if missing {
        format!(
            "uv sync failed in {}: uv is not installed or not in PATH ({detail})",
            target_dir.display()
        )
    } else {
        format!("uv sync failed in {}: {detail}", target_dir.display())
    })
}

/// Download + install the engine. Runs blocking subprocess/network work; call
/// from a tokio task via `spawn_blocking` or directly (it awaits the download).
pub async fn install_engine(spec: InstallSpec, sudo: &Sudo, state: InstallState) -> InstallResult {
    let token = crate::platform::user_token();
    let tmp = crate::platform::temp_dir();
    let tmp_archive = tmp.join(format!("basalt-engine-{token}.pkg"));
    let tmp_config = tmp.join(format!("basalt-engine-config-{token}.bak"));
    let tmp_config_file = tmp.join(format!("basalt-engine-configfile-{token}.bak"));

    let result = async {
        set_progress(&state, 0, "download");
        download_archive(&spec.download_url, &tmp_archive, &state).await?;
        set_progress(&state, 85, "install");
        #[cfg(unix)]
        let mut warning = String::new();
        #[cfg(unix)]
        {
            apply_archive(&spec, sudo, &tmp_archive, &tmp_config, &tmp_config_file)?;
            // Required dependency sync after archive/config restore and before
            // seed/unit/service restart; failure aborts and does not restart.
            run_required_uv_sync(sudo, &spec.target_dir)?;
            if let Some(md) = &spec.models_dir {
                warning = ensure_models_dir(sudo, md);
            }
            if matches!(
                spec.mode,
                InstallMode::FreshUnit | InstallMode::FreshCommand
            ) {
                ensure_seed_config(&spec, sudo)?;
            }
            match spec.mode {
                InstallMode::FreshUnit => {
                    let unit_warn = write_unit_and_enable(&spec, sudo)?;
                    warning = if warning.is_empty() {
                        unit_warn
                    } else {
                        format!("{warning}\n{unit_warn}")
                    };
                }
                InstallMode::Replace if spec.restart_backend => {
                    let res = sudo.run_sudo(
                        &[
                            "systemctl".to_string(),
                            "restart".to_string(),
                            spec.service.clone(),
                        ],
                        None,
                    );
                    if res.code != 0 {
                        let err = res.stderr.trim();
                        let msg = format!(
                            "Engine files are installed, but the service failed to restart: {}",
                            if err.is_empty() {
                                "systemctl restart"
                            } else {
                                err
                            }
                        );
                        warning = if warning.is_empty() {
                            msg
                        } else {
                            format!("{warning}\n{msg}")
                        };
                    }
                }
                _ => {}
            }
        }
        #[cfg(windows)]
        let warning = {
            let _ = sudo;
            windows_install_phase(&spec, &tmp_archive, &tmp_config, &tmp_config_file, &token)
                .await?
        };
        set_progress(&state, 100, "done");
        Ok::<String, String>(warning)
    }
    .await;

    // cleanup
    let _ = std::fs::remove_file(&tmp_archive);

    match result {
        Ok(warning) => {
            if let Ok(mut s) = state.lock() {
                s.done = true;
                s.ok = true;
                s.warning = warning.clone();
            }
            InstallResult::Ok { warning }
        }
        Err(e) => fail(&state, e),
    }
}

async fn download_archive(
    url: &str,
    tmp_archive: &Path,
    state: &InstallState,
) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let client = reqwest::Client::builder()
        .user_agent("basalt-manager")
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_default();
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    let total: i64 = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut file = tokio::fs::File::create(tmp_archive)
        .await
        .map_err(|e| e.to_string())?;
    let mut written: i64 = 0;
    let mut stream = resp.bytes_stream();
    use futures::StreamExt;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        written += chunk.len() as i64;
        if total > 0 {
            let pct = ((written * 85 / total) as u32).min(85);
            set_progress(state, pct, "download");
        }
    }
    if written == 0 {
        return Err("Empty downloaded archive".to_string());
    }
    Ok(())
}

#[cfg(unix)]
fn sudo_run(sudo: &Sudo, args: &[&str]) -> crate::sudo::CmdResult {
    let v: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    sudo.run_sudo(&v, None)
}

#[cfg(unix)]
fn apply_archive(
    spec: &InstallSpec,
    sudo: &Sudo,
    tmp_archive: &Path,
    tmp_config: &Path,
    tmp_config_file: &Path,
) -> Result<(), String> {
    let target_dir = &spec.target_dir;
    let cfg_target = target_dir.join("config");

    if !sudo_run(
        sudo,
        &[
            "rm",
            "-rf",
            &tmp_config.to_string_lossy(),
            &tmp_config_file.to_string_lossy(),
        ],
    )
    .success()
    {
        return Err("rm config backup failed".to_string());
    }
    let mut has_saved_config = false;
    if cfg_target.exists() {
        if !sudo_run(
            sudo,
            &[
                "cp",
                "-a",
                &cfg_target.to_string_lossy(),
                &tmp_config.to_string_lossy(),
            ],
        )
        .success()
        {
            return Err("backup config failed".to_string());
        }
        has_saved_config = true;
    }
    let config_path = spec
        .config_path
        .clone()
        .unwrap_or_else(|| engine_config_path(target_dir));
    let mut has_saved_config_file = false;
    if config_path.is_file() {
        if !copy_preserve(sudo, &config_path, tmp_config_file) {
            return Err("backup engine config file failed".to_string());
        }
        has_saved_config_file = true;
    }
    if !sudo_run(sudo, &["mkdir", "-p", &target_dir.to_string_lossy()]).success() {
        return Err("mkdir failed".to_string());
    }
    let keep_prev = crate::config::Config::load().keep_prev_versions;
    keep_prev_engine_binary(target_dir, keep_prev, true);
    // Purge everything except the config dir.
    let purge = format!(
        "cd {} && find . -mindepth 1 -maxdepth 1 ! -name '.' ! -name 'config' -exec rm -rf -- {{}} +",
        shlex_quote(&target_dir.to_string_lossy())
    );
    if !sudo_run(sudo, &["sh", "-c", &purge]).success() {
        return Err("purge target dir failed".to_string());
    }
    let tar_ok = sudo_run(
        sudo,
        &[
            "tar",
            "-xf",
            &tmp_archive.to_string_lossy(),
            "-C",
            &target_dir.to_string_lossy(),
            "--strip-components=1",
        ],
    )
    .success();
    if !tar_ok {
        let res = sudo_run(
            sudo,
            &[
                "tar",
                "-xf",
                &tmp_archive.to_string_lossy(),
                "-C",
                &target_dir.to_string_lossy(),
            ],
        );
        if !res.success() {
            let err = res.stderr.trim();
            return Err(if err.is_empty() {
                "tar extract failed".to_string()
            } else {
                err.to_string()
            });
        }
    }
    if has_saved_config && tmp_config.exists() {
        if !sudo_run(sudo, &["rm", "-rf", &cfg_target.to_string_lossy()]).success() {
            return Err("remove unpacked config failed".to_string());
        }
        if !sudo_run(
            sudo,
            &[
                "cp",
                "-a",
                &tmp_config.to_string_lossy(),
                &cfg_target.to_string_lossy(),
            ],
        )
        .success()
        {
            return Err("restore config failed".to_string());
        }
    }
    if has_saved_config_file && tmp_config_file.exists() {
        if !copy_preserve(sudo, tmp_config_file, &config_path) {
            return Err("restore engine config file failed".to_string());
        }
    }
    keep_prev_engine_binary(target_dir, keep_prev, false);
    let exec_candidate = spec
        .exec_path
        .clone()
        .unwrap_or_else(|| engine_bin_path(target_dir));
    if exec_candidate.is_file() {
        verify_elf_matches_host(&exec_candidate)?;
        sudo_run(sudo, &["chmod", "+x", &exec_candidate.to_string_lossy()]);
    }
    Ok(())
}

#[cfg(unix)]
fn copy_preserve(sudo: &Sudo, src: &Path, dst: &Path) -> bool {
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::copy(src, dst).is_ok() {
        return true;
    }
    let parent_ok = sudo_run(
        sudo,
        &[
            "mkdir",
            "-p",
            &dst.parent().unwrap_or(Path::new(".")).to_string_lossy(),
        ],
    )
    .success();
    if !parent_ok {
        return false;
    }
    sudo_run(
        sudo,
        &["cp", "-a", &src.to_string_lossy(), &dst.to_string_lossy()],
    )
    .success()
}

#[cfg(unix)]
fn ensure_models_dir(sudo: &Sudo, models_dir: &Path) -> String {
    if models_dir.is_dir() {
        return String::new();
    }
    if std::fs::create_dir_all(models_dir).is_ok() {
        return String::new();
    }
    if sudo_run(sudo, &["mkdir", "-p", &models_dir.to_string_lossy()]).success() {
        return String::new();
    }
    crate::i18n::tr_f(
        "The models directory {dir} could not be created — set it in Settings.",
        &[("dir", &models_dir.to_string_lossy())],
    )
}

#[cfg(unix)]
fn ensure_seed_config(spec: &InstallSpec, sudo: &Sudo) -> Result<(), String> {
    let cfg_path = spec
        .config_path
        .clone()
        .unwrap_or_else(|| engine_config_path(&spec.target_dir));
    if cfg_path.exists() {
        return Ok(());
    }
    let text = engine_seed_config_text(spec.port, spec.tuning.as_ref());
    if let Some(parent) = cfg_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(&cfg_path, text.as_bytes()).is_ok() {
        return Ok(());
    }
    if !sudo_run(
        sudo,
        &[
            "mkdir",
            "-p",
            &cfg_path
                .parent()
                .unwrap_or(Path::new("."))
                .to_string_lossy(),
        ],
    )
    .success()
    {
        return Err("config dir mkdir failed".to_string());
    }
    let res = sudo.run_sudo(
        &["tee".to_string(), cfg_path.to_string_lossy().into_owned()],
        Some(&text),
    );
    if res.success() {
        Ok(())
    } else {
        Err("seed config write failed".to_string())
    }
}

#[cfg(unix)]
fn write_unit_and_enable(spec: &InstallSpec, sudo: &Sudo) -> Result<String, String> {
    let unit_path = spec
        .unit_path
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("/etc/systemd/system/{}.service", spec.service)));
    let unit = engine_unit_text(
        &spec.service,
        &spec.target_dir,
        spec.config_path.as_deref(),
        spec.lazy,
    );
    if !sudo_run(
        sudo,
        &[
            "mkdir",
            "-p",
            &unit_path
                .parent()
                .unwrap_or(Path::new("."))
                .to_string_lossy(),
        ],
    )
    .success()
    {
        return Err("unit dir mkdir failed".to_string());
    }
    let res = sudo.run_sudo(
        &["tee".to_string(), unit_path.to_string_lossy().into_owned()],
        Some(&unit),
    );
    if !res.success() {
        return Err("unit write failed".to_string());
    }
    if !sudo_run(sudo, &["systemctl", "daemon-reload"]).success() {
        return Err("systemctl daemon-reload failed".to_string());
    }
    let res = sudo_run(sudo, &["systemctl", "enable", &spec.service]);
    if !res.success() {
        let err = res.stderr.trim();
        return Ok(crate::i18n::tr_f(
            "Engine files are installed, but enabling the service failed: {err}",
            &[(
                "err",
                if err.is_empty() {
                    "systemctl enable"
                } else {
                    err
                },
            )],
        ));
    }
    Ok(String::new())
}

/// Rewrite the systemd unit with the current engine dir/config and reload
/// daemon (mirrors the original's `_rewrite_unit_config`): unlike
/// [`write_unit_and_enable`], the unit is *not* enabled — it already is.
/// Returns Err(warning text) on failure. Unix-only.
#[cfg(unix)]
pub fn rewrite_unit_config(
    service: &str,
    target_dir: &Path,
    config_path: &Path,
    lazy: bool,
    sudo: &Sudo,
) -> Result<(), String> {
    if sudo.password().is_empty() {
        return Err("The systemd unit still points to the old engine config: the administrator password was not provided.".to_string());
    }
    let unit_path = PathBuf::from(format!("/etc/systemd/system/{service}.service"));
    let unit = engine_unit_text(service, target_dir, Some(config_path), lazy);
    if let Some(parent) = unit_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(&unit_path, unit.as_bytes()).is_err() {
        let res = sudo.run_sudo(
            &["tee".to_string(), unit_path.to_string_lossy().into_owned()],
            Some(&unit),
        );
        if !res.success() {
            let err = res.stderr.trim();
            return Err(format!(
                "The systemd unit could not be updated: {}",
                if err.is_empty() {
                    "unit write failed"
                } else {
                    err
                }
            ));
        }
    }
    let res = sudo_run(sudo, &["systemctl", "daemon-reload"]);
    if !res.success() {
        let err = res.stderr.trim();
        return Err(format!(
            "The systemd unit was updated, but daemon-reload failed: {}",
            if err.is_empty() {
                "systemctl daemon-reload"
            } else {
                err
            }
        ));
    }
    Ok(())
}

/// Convenience: engine home default dir (Unix `/opt/basalt`, Windows
/// `%ProgramFiles%\basalt`), delegating to [`crate::platform::engine_default_dir`].
pub fn engine_default_dir() -> PathBuf {
    crate::platform::engine_default_dir()
}

// ---------------------------------------------------------------------------
// Windows: native install (no sudo/shell helpers) + UAC elevation worker
// ---------------------------------------------------------------------------

/// Recursively copy a directory (mirrors `cp -a` for the config backup).
#[cfg(windows)]
fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir_all(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn copy_file_to(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::copy(src, dst)
        .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))?;
    Ok(())
}

/// Clear the read-only attribute recursively so Windows lets us delete the
/// tree (read-only files fail removal with access denied / os error 5).
#[cfg(windows)]
fn clear_readonly_tree(path: &Path, errs: &mut Vec<String>) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() {
        if let Ok(entries) = std::fs::read_dir(path) {
            for e in entries.flatten() {
                clear_readonly_tree(&e.path(), errs);
            }
        }
    } else if meta.permissions().readonly() {
        let mut perm = meta.permissions();
        perm.set_readonly(false);
        if let Err(e) = std::fs::set_permissions(path, perm) {
            errs.push(format!("{}: read-only unlock: {e}", path.display()));
        }
    }
}

#[cfg(windows)]
fn remove_entry_force(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_dir() {
        let mut unlock_errs = Vec::new();
        clear_readonly_tree(path, &mut unlock_errs);
        std::fs::remove_dir_all(path)
    } else {
        if meta.permissions().readonly() {
            let mut perm = meta.permissions();
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(path, perm);
        }
        std::fs::remove_file(path)
    }
}

/// Remove everything in `target` except the entry named `keep` (mirrors the
/// Unix `find . -mindepth 1 -maxdepth 1 ! -name config -exec rm -rf`).
/// Windows retries with backoff: files just released by a stopped engine /
/// Python worker can stay locked for a moment (user report 30.12.2026:
/// `Отказано в доступе` on `.venv` and `bin` during engine install).
#[cfg(windows)]
fn purge_dir_except(target: &Path, keep: &str) -> Result<(), String> {
    // Longer backoff + a fresh kill sweep before every retry (user report
    // 31.12.2026: changing the engine version failed with `os error 32` on
    // `Engine\bin` — a restarted engine or a scanner held the files).
    const RETRY_DELAYS_MS: [u64; 5] = [0, 500, 1000, 2000, 4000];
    let mut last_errs: Vec<String> = Vec::new();
    for (attempt, delay) in RETRY_DELAYS_MS.iter().enumerate() {
        if *delay > 0 {
            let _ = crate::win_process::stop_processes_in_dir(target);
            std::thread::sleep(std::time::Duration::from_millis(*delay));
        }
        let entries = match std::fs::read_dir(target) {
            Ok(e) => e,
            Err(e) => {
                last_errs = vec![format!("{}: {e}", target.display())];
                continue;
            }
        };
        let mut errs: Vec<String> = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    errs.push(e.to_string());
                    continue;
                }
            };
            if entry.file_name() == keep {
                continue;
            }
            let path = entry.path();
            match remove_entry_force(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => errs.push(format!("{}: {e}", path.display())),
            }
        }
        if errs.is_empty() {
            return Ok(());
        }
        last_errs = errs;
        if attempt + 1 == RETRY_DELAYS_MS.len() {
            break;
        }
    }
    Err(format!(
        "purge target dir failed: {}; close programs using files in {} (for example a running engine or a scanner holding them) and retry",
        last_errs.join("; "),
        target.display()
    ))
}

/// Extract the downloaded archive into `target`. `tar.exe` (bsdtar, ships with
/// Windows 10 1803+) handles both `.tar.gz` and `.zip`. Same two-pass logic as
/// the Unix flow: try `--strip-components=1` (single top-level dir), fall back
/// to a plain extract.
#[cfg(windows)]
fn extract_tar(archive: &Path, target: &Path) -> Result<(), String> {
    let strip = crate::platform::hidden_command("tar")
        .args([
            "-xf",
            &archive.to_string_lossy(),
            "-C",
            &target.to_string_lossy(),
            "--strip-components=1",
        ])
        .output();
    if let Ok(o) = strip {
        if o.status.success() {
            return Ok(());
        }
    }
    let res = crate::platform::hidden_command("tar")
        .args([
            "-xf",
            &archive.to_string_lossy(),
            "-C",
            &target.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("tar extract failed (is tar.exe available?): {e}"))?;
    if res.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&res.stderr).trim().to_string();
        Err(if err.is_empty() {
            "tar extract failed".to_string()
        } else {
            err
        })
    }
}

/// Native (no sudo/shell) mirror of [`apply_archive`]: back up the config,
/// purge the target (keeping `config/`), extract, restore, verify the binary.
#[cfg(windows)]
fn apply_archive_native(
    spec: &InstallSpec,
    tmp_archive: &Path,
    tmp_config: &Path,
    tmp_config_file: &Path,
) -> Result<(), String> {
    let target_dir = &spec.target_dir;
    let cfg_target = target_dir.join("config");

    let _ = std::fs::remove_file(tmp_config);
    let _ = std::fs::remove_file(tmp_config_file);
    let mut has_saved_config = false;
    if cfg_target.is_dir() {
        copy_dir_all(&cfg_target, tmp_config).map_err(|e| format!("backup config failed: {e}"))?;
        has_saved_config = true;
    }
    let config_path = spec
        .config_path
        .clone()
        .unwrap_or_else(|| engine_config_path(target_dir));
    let mut has_saved_config_file = false;
    if config_path.is_file() {
        copy_file_to(&config_path, tmp_config_file)?;
        has_saved_config_file = true;
    }
    // Stop engine processes running from the target dir first: a running
    // `bin\basalt.exe` / `.venv` Python locks its DLLs and executables (and
    // the prev-binary rename), which made the purge fail with access denied.
    crate::win_process::stop_processes_in_dir(target_dir)?;
    std::fs::create_dir_all(target_dir)
        .map_err(|e| format!("mkdir {}: {e}", target_dir.display()))?;
    let keep_prev = crate::config::Config::load().keep_prev_versions;
    keep_prev_engine_binary(target_dir, keep_prev, true);
    // A directory pinned as another process's cwd (e.g. a console sitting in
    // Engine\bin — user report 31.12.2026) cannot be removed (`os error 32`)
    // even though its files can be overwritten: log the purge failure and
    // still extract over the existing tree; extract_tar reports the real
    // error if the archive cannot be applied.
    if let Err(err) = purge_dir_except(target_dir, "config") {
        crate::util::warn(&format!("engine update: purge incomplete ({err})"));
    }
    extract_tar(tmp_archive, target_dir)?;
    keep_prev_engine_binary(target_dir, keep_prev, false);
    if has_saved_config {
        let _ = std::fs::remove_dir_all(&cfg_target);
        copy_dir_all(tmp_config, &cfg_target).map_err(|e| format!("restore config failed: {e}"))?;
    }
    if has_saved_config_file && tmp_config_file.is_file() {
        copy_file_to(tmp_config_file, &config_path)?;
    }
    let exec_candidate = spec
        .exec_path
        .clone()
        .unwrap_or_else(|| engine_bin_path(target_dir));
    if exec_candidate.is_file() {
        verify_pe_matches_host(&exec_candidate)?;
    }
    Ok(())
}

/// Move the previous engine binary aside as `<name>.prev-<stamp>` before an
/// install purges the target dir (original updater parity: `keep_prev`),
/// then keep only `keep` newest backups (`0` = none). Best-effort: a target
/// dir the user cannot write simply skips the backup.
fn keep_prev_engine_binary(target_dir: &Path, keep: i64, before: bool) {
    let exec = engine_bin_path(target_dir);
    let Some(name) = exec.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return;
    };
    if before {
        if keep > 0 && exec.is_file() {
            let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
            let prev = exec.with_file_name(format!("{name}.prev-{stamp}"));
            let _ = std::fs::rename(&exec, &prev);
        }
        return;
    }
    let mut backups: Vec<PathBuf> = std::fs::read_dir(target_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let fname = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if fname.starts_with(&name) && fname.contains(".prev-") {
                Some(p)
            } else {
                None
            }
        })
        .collect();
    backups.sort();
    let to_remove = if keep <= 0 {
        backups.len()
    } else {
        backups.len().saturating_sub(keep as usize)
    };
    for p in backups.into_iter().take(to_remove) {
        let _ = std::fs::remove_file(p);
    }
}

/// Write the seed config if absent (native mirror of [`ensure_seed_config`]).
#[cfg(windows)]
fn ensure_seed_config_native(config_path: &Path, seed_text: &str) -> Result<(), String> {
    if config_path.exists() {
        return Ok(());
    }
    if let Some(parent) = config_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(config_path, seed_text.as_bytes())
        .map_err(|e| format!("seed config write failed: {e}"))
}

#[cfg(windows)]
fn append_warning(warning: String, note: &str) -> String {
    if warning.is_empty() {
        note.to_string()
    } else {
        format!("{warning}\n{note}")
    }
}

/// Result-file path for the elevated install worker.
#[cfg(windows)]
fn uac_result_path(manifest: &Path) -> PathBuf {
    PathBuf::from(format!("{}.result.json", manifest.to_string_lossy()))
}

/// Launch the elevated install worker (UAC prompt) and wait for its result
/// file. The worker only extracts an already-downloaded archive, so a few
/// minutes is a generous timeout.
#[cfg(windows)]
async fn run_elevated_install_worker(manifest: &Path) -> Result<String, String> {
    let result_path = uac_result_path(manifest);
    let _ = std::fs::remove_file(&result_path);
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let args = vec![
        "--uac-install-worker".to_string(),
        manifest.to_string_lossy().into_owned(),
    ];
    crate::uac::run_elevated(&exe, &args)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    while std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if let Ok(text) = std::fs::read_to_string(&result_path) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                let warning = v
                    .get("warning")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let error = v
                    .get("error")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let _ = std::fs::remove_file(&result_path);
                if ok {
                    return Ok(warning);
                }
                return Err(if error.is_empty() {
                    "elevated install failed".to_string()
                } else {
                    error
                });
            }
        }
    }
    Err("elevated install timed out (UAC declined or the helper crashed)".to_string())
}

/// The Windows filesystem phase of an install: apply the archive (directly, or
/// through an elevated worker when the target needs admin rights), seed the
/// config, ensure the models dir, then restart the backend (SCM, if a service
/// exists). Returns the warning text ("" when none).
#[cfg(windows)]
async fn windows_install_phase(
    spec: &InstallSpec,
    tmp_archive: &Path,
    tmp_config: &Path,
    tmp_config_file: &Path,
    token: &str,
) -> Result<String, String> {
    let mut warning = String::new();
    let seed_text = if matches!(
        spec.mode,
        InstallMode::FreshUnit | InstallMode::FreshCommand
    ) {
        Some(engine_seed_config_text(spec.port, spec.tuning.as_ref()))
    } else {
        None
    };
    let config_path = spec
        .config_path
        .clone()
        .unwrap_or_else(|| engine_config_path(&spec.target_dir));
    // Windows daemon mode: FreshUnit registers the manager-owned service;
    // Replace in daemon mode (restart_backend) updates/stops/restarts it.
    let service_mode = matches!(spec.mode, InstallMode::FreshUnit) || spec.restart_backend;
    let service_name = if spec.service.trim().is_empty() {
        crate::paths::DEFAULT_SERVICE.to_string()
    } else {
        spec.service.clone()
    };
    let was_service_running = service_mode
        && matches!(
            win_services::query_state(&service_name),
            Ok(win_services::SvcState::Running)
        );
    let launch = engine_launch_command(&spec.target_dir, Some(&config_path), spec.lazy);
    let service_bin = if service_mode {
        Some(crate::service::windows_service_desired_bin_path(
            &launch,
            &service_name,
        )?)
    } else {
        None
    };

    let elevated_route = !crate::uac::is_elevated()
        && (service_mode || crate::uac::needs_elevation(&spec.target_dir));
    if elevated_route {
        // Service registration (even for a user-writable engine dir) or a
        // protected target needs admin rights: one elevated helper does the
        // stop → replace → register → restart phase (single UAC prompt).
        let manifest_path =
            crate::platform::temp_dir().join(format!("basalt-engine-uac-{token}.json"));
        let manifest = serde_json::json!({
            "archive": tmp_archive.to_string_lossy(),
            "target_dir": spec.target_dir.to_string_lossy(),
            "config_path": config_path.to_string_lossy(),
            "seed_config": seed_text,
            "models_dir": spec.models_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "service_install": service_mode,
            "service_name": if service_mode { service_name.as_str() } else { "" },
            "service_bin_path": service_bin.as_deref().unwrap_or(""),
            "service_restart": was_service_running,
        });
        std::fs::write(
            &manifest_path,
            serde_json::to_vec_pretty(&manifest).unwrap_or_default(),
        )
        .map_err(|e| format!("manifest write failed: {e}"))?;
        let outcome = run_elevated_install_worker(&manifest_path).await;
        let _ = std::fs::remove_file(&manifest_path);
        warning = outcome?;
    } else {
        // Elevated manager or user-writable command-mode target: apply
        // directly. In daemon mode stop a running service first so its engine
        // job releases the target dir locks before the purge.
        if service_mode
            && !matches!(
                win_services::query_state(&service_name),
                Ok(win_services::SvcState::Missing)
            )
        {
            win_services::stop(&service_name)?;
        }
        apply_archive_native(spec, tmp_archive, tmp_config, tmp_config_file)?;
        ensure_uv_installed(None, &crate::sudo::Sudo::new(""), &spec.target_dir)?;
        run_required_uv_sync(&crate::sudo::Sudo::new(""), &spec.target_dir)?;
        if let Some(md) = &spec.models_dir {
            if !md.is_dir() && std::fs::create_dir_all(md).is_err() {
                warning = crate::i18n::tr_f(
                    "The models directory {dir} could not be created — set it in Settings.",
                    &[("dir", &md.to_string_lossy())],
                );
            }
        }
        if let Some(seed) = &seed_text {
            ensure_seed_config_native(&config_path, seed)?;
        }
        if service_mode {
            let req = win_services::ServiceRequest::install(
                &service_name,
                service_bin.as_deref().unwrap_or(""),
            );
            win_services::run_service_action(&req)?;
            if was_service_running {
                if let Err(e) = win_services::restart(&service_name) {
                    warning = append_warning(
                        warning,
                        &format!(
                            "Engine files are installed, but the service failed to restart: {e}"
                        ),
                    );
                }
            }
        }
    }
    Ok(warning)
}

/// Entry point of the elevated install worker (`--uac-install-worker
/// <manifest>`): performs the filesystem phase with admin rights and writes
/// the result file the parent waits for. Returns the process exit code.
#[cfg(windows)]
pub fn uac_install_worker(manifest_path: &str) -> i32 {
    let outcome: Result<String, String> = (|| {
        let text = std::fs::read_to_string(manifest_path)
            .map_err(|e| format!("manifest read failed: {e}"))?;
        let v: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("manifest parse failed: {e}"))?;
        let field = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let archive = PathBuf::from(field("archive"));
        let target_dir = PathBuf::from(field("target_dir"));
        if archive.to_string_lossy().is_empty() || target_dir.to_string_lossy().is_empty() {
            return Err("manifest is missing fields".to_string());
        }
        let config_path = {
            let s = field("config_path");
            if s.is_empty() {
                engine_config_path(&target_dir)
            } else {
                PathBuf::from(s)
            }
        };
        let seed_config = {
            let s = field("seed_config");
            if s.is_empty() { None } else { Some(s) }
        };
        let models_dir = {
            let s = field("models_dir");
            if s.is_empty() {
                None
            } else {
                Some(PathBuf::from(s))
            }
        };
        let flag = |k: &str| v.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
        let service_install = flag("service_install");
        let service_restart = flag("service_restart");
        let service_name = field("service_name");
        let service_bin = field("service_bin_path");

        // Stop a running Windows service before the purge: its engine job
        // holds bin\basalt.exe / .venv files (access denied otherwise).
        if service_install && !service_name.is_empty() {
            if !matches!(
                win_services::query_state(&service_name),
                Ok(win_services::SvcState::Missing)
            ) {
                win_services::stop(&service_name)?;
            }
        }

        let token = crate::platform::user_token();
        let tmp = crate::platform::temp_dir();
        let tmp_config = tmp.join(format!("basalt-engine-config-{token}.bak"));
        let tmp_config_file = tmp.join(format!("basalt-engine-configfile-{token}.bak"));
        let spec = InstallSpec {
            download_url: String::new(),
            version: String::new(),
            service: String::new(),
            // The mode only steers the caller's post steps; the worker just
            // applies files (+ seed/models from the manifest).
            mode: InstallMode::Replace,
            target_dir,
            exec_path: None,
            port: 0,
            unit_path: None,
            restart_backend: false,
            config_path: Some(config_path.clone()),
            models_dir: None,
            tuning: None,
            lazy: false,
        };
        apply_archive_native(&spec, &archive, &tmp_config, &tmp_config_file)?;
        ensure_uv_installed(None, &crate::sudo::Sudo::new(""), &spec.target_dir)?;
        run_required_uv_sync(&crate::sudo::Sudo::new(""), &spec.target_dir)?;
        let mut warning = String::new();
        if let Some(md) = models_dir {
            if !md.is_dir() && std::fs::create_dir_all(&md).is_err() {
                warning = format!(
                    "The models directory {} could not be created — set it in Settings.",
                    md.to_string_lossy()
                );
            }
        }
        if let Some(seed) = seed_config {
            ensure_seed_config_native(&config_path, &seed)?;
        }
        if service_install && !service_name.is_empty() {
            let req = win_services::ServiceRequest::install(&service_name, &service_bin);
            crate::win_services::run_service_action(&req)?;
            if service_restart {
                if let Err(e) = win_services::restart(&service_name) {
                    warning = append_warning(
                        warning,
                        &format!(
                            "Engine files are installed, but the service failed to restart: {e}"
                        ),
                    );
                }
            }
        }
        Ok(warning)
    })();
    let result_path = uac_result_path(Path::new(manifest_path));
    let (ok, warning, error) = match outcome {
        Ok(w) => (true, w, String::new()),
        Err(e) => (false, String::new(), e),
    };
    let out = serde_json::json!({ "ok": ok, "warning": warning, "error": error });
    let _ = std::fs::write(
        &result_path,
        serde_json::to_vec_pretty(&out).unwrap_or_default(),
    );
    if ok { 0 } else { 1 }
}

#[allow(dead_code)]
fn _unused() {
    let _ = paths::ENGINE_REPO_URL;
}

#[cfg(test)]
mod tests {
    /// Regression (user report 02.01.2027: «приложение всё равно не видит
    /// установленный пакет»): the probe used to run `uv --version` with
    /// `current_dir = target_dir`, which does not exist yet on a fresh
    /// install (the offer check runs before `install_engine` creates it) —
    /// spawn failed and uv was reported missing even when installed.
    #[cfg(unix)]
    #[test]
    fn uv_probe_does_not_depend_on_missing_target_dir() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("bm-fake-uv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let uv = dir.join("uv");
        std::fs::write(&uv, "#!/bin/sh\necho 'uv 0.14.0'\n").unwrap();
        std::fs::set_permissions(&uv, std::fs::Permissions::from_mode(0o755)).unwrap();
        let old_path = std::env::var_os("PATH");
        let mut new_path = dir.clone().into_os_string();
        if let Some(p) = &old_path {
            new_path.push(":");
            new_path.push(p);
        }
        unsafe { std::env::set_var("PATH", &new_path) };
        let missing = super::uv_missing(&crate::sudo::Sudo::new(""));
        match old_path {
            Some(v) => unsafe { std::env::set_var("PATH", v) },
            None => unsafe { std::env::remove_var("PATH") },
        }
        std::fs::remove_dir_all(&dir).ok();
        assert!(!missing, "uv found via PATH with no target_dir involved");
    }

    /// The winget command line matches the user-specified command
    /// (user report 02.01.2027: «winget install --id=astral-sh.uv -e это
    /// команда для установки»).
    #[cfg(windows)]
    #[test]
    fn winget_uv_command_matches_the_user_spec() {
        assert_eq!(
            super::winget_uv_command(),
            vec![
                "install".to_string(),
                "--id=astral-sh.uv".to_string(),
                "-e".to_string(),
            ]
        );
    }

    #[test]
    fn uv_install_from_zip_extracts_binaries() {
        // Fake release zip: dummy uv.exe/uvx.exe + an unrelated entry.
        use std::io::Write;
        let mut buf: Vec<u8> = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = zip::write::SimpleFileOptions::default();
            w.start_file("uv.exe", opts).unwrap();
            w.write_all(b"DUMMY-UV").unwrap();
            w.start_file("uvx.exe", opts).unwrap();
            w.write_all(b"DUMMY-UVX").unwrap();
            w.start_file("LICENSE", opts).unwrap();
            w.write_all(b"lic").unwrap();
            w.finish().unwrap();
        }
        let dest = std::env::temp_dir().join(format!("basalt-uv-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dest);
        uv_install_from_zip(&buf, &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("uv.exe")).unwrap(), b"DUMMY-UV");
        assert_eq!(std::fs::read(dest.join("uvx.exe")).unwrap(), b"DUMMY-UVX");
        assert!(!dest.join("LICENSE").exists());
        let _ = std::fs::remove_dir_all(&dest);
    }

    /// Real download + install of the uv release zip (network): run with
    /// `--ignored` (user request: «тест на скачивание и установку»).
    #[test]
    #[ignore]
    fn uv_release_zip_downloads_and_installs() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let bytes = rt
            .block_on(download_bytes(
                "https://github.com/astral-sh/uv/releases/latest/download/uv-x86_64-pc-windows-msvc.zip",
            ))
            .unwrap();
        assert!(bytes.len() > 1_000_000, "uv zip too small: {}", bytes.len());
        let dest = std::env::temp_dir().join(format!("basalt-uv-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dest);
        uv_install_from_zip(&bytes, &dest).unwrap();
        let meta = std::fs::metadata(dest.join("uv.exe")).unwrap();
        assert!(meta.len() > 1_000_000, "uv.exe too small: {}", meta.len());
        let _ = std::fs::remove_dir_all(&dest);
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn version_tuple_and_compare() {
        assert_eq!(parse_version_tuple("v1.2.3"), vec![1, 2, 3]);
        assert!(is_newer_version("v1.2.0", "v1.1.0"));
        assert!(!is_newer_version("v1.1.0", "v1.2.0"));
        assert!(!is_newer_version("v1.0", "v1.0"));
        assert!(is_newer_version("v2.0", ""));
        assert!(!is_newer_version("", "v1.0"));
    }

    #[test]
    fn extract_version_strings() {
        assert_eq!(
            extract_version_string("basalt version 1.4.0-beta"),
            "1.4.0-beta"
        );
        assert_eq!(extract_version_string("v0.8.0"), "v0.8.0");
        assert_eq!(extract_version_string("no version here"), "");
        assert_eq!(
            extract_version_string("line1\nrelease 2.10.1 done"),
            "2.10.1"
        );
    }

    #[test]
    fn github_url_parsing() {
        assert_eq!(
            github_owner_repo("https://github.com/owner/repo").unwrap(),
            ("owner".to_string(), "repo".to_string())
        );
        assert_eq!(
            github_owner_repo("https://github.com/owner/repo.git").unwrap(),
            ("owner".to_string(), "repo".to_string())
        );
        assert!(github_owner_repo("not a url").is_err());
    }

    #[test]
    fn select_arch_asset_prefers_host() {
        let assets = vec![
            json!({"name": "basalt-x86_64-linux.tar.gz", "browser_download_url": "https://x/x86.tar.gz"}),
            json!({"name": "basalt-aarch64-linux.tar.gz", "browser_download_url": "https://x/arm.tar.gz"}),
            json!({"name": "basalt-x86_64-linux.tar.gz.sha256", "browser_download_url": "https://x/x86.sha256"}),
        ];
        let sel = select_arch_asset(&assets).unwrap();
        // On x86_64 host: the x86 archive (not the .sha256, not arm).
        let (host, _, _) = host_arch_aliases();
        if host == "x86_64" {
            assert_eq!(sel, "https://x/x86.tar.gz");
        }
    }

    #[test]
    fn seed_config_text() {
        let text = engine_seed_config_text(8080, None);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["version"], json!(2));
        assert_eq!(v["server"]["port"], json!(8080));
        assert!(v["models"].is_array());
    }

    fn tmp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bm_arch_{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("bin");
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// Synthetic ELF header (64 bytes) with the given e_machine (offset 0x12).
    fn elf_header(machine: u16) -> Vec<u8> {
        let mut h = vec![0u8; 64];
        h[0..4].copy_from_slice(b"\x7fELF");
        h[5] = 1; // little endian
        h[18..20].copy_from_slice(&machine.to_le_bytes()); // e_machine @ 0x12
        h
    }

    #[test]
    fn verify_elf_arch_header_only() {
        let (host, _, _) = host_arch_aliases();
        // Matching arch → Ok.
        let m = if host == "aarch64" { 0xB7 } else { 0x3E };
        let p = tmp_file("elf_ok", &elf_header(m));
        assert!(verify_elf_matches_host(&p).is_ok());

        // Opposite known arch → Err (only meaningful on the two known hosts).
        if host == "x86_64" || host == "aarch64" {
            let other = if host == "x86_64" { 0xB7 } else { 0x3E };
            let p = tmp_file("elf_bad", &elf_header(other));
            assert!(verify_pe_matches_host(&p).is_ok()); // PE check ignores ELF
            assert!(verify_elf_matches_host(&p).is_err());
        }
        // Unknown machine → Ok (cannot judge).
        let p = tmp_file("elf_unknown", &elf_header(0x28));
        assert!(verify_elf_matches_host(&p).is_ok());
        // Not ELF / too short → Ok.
        let p = tmp_file("elf_not", b"not an elf file at all, really");
        assert!(verify_elf_matches_host(&p).is_ok());
        let p = tmp_file("elf_short", &elf_header(0x3E)[..10]);
        assert!(verify_elf_matches_host(&p).is_ok());
    }

    /// Synthetic PE: MZ stub (0x40 bytes, e_lfanew=0x80) + payload with the
    /// PE signature + machine at 0x80.
    fn pe_file(machine: u16, signature_ok: bool) -> PathBuf {
        let mut buf = vec![0u8; 0x100];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        if signature_ok {
            buf[0x80..0x84].copy_from_slice(b"PE\0\0");
            buf[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        }
        tmp_file("pe", &buf)
    }

    #[test]
    fn verify_pe_arch_header_only() {
        let (host, _, _) = host_arch_aliases();
        // Matching arch → Ok.
        let m = if host == "aarch64" { 0xAA64 } else { 0x8664 };
        let p = pe_file(m, true);
        assert!(verify_pe_matches_host(&p).is_ok());
        // Opposite known arch → Err.
        if host == "x86_64" || host == "aarch64" {
            let other = if host == "x86_64" { 0xAA64 } else { 0x8664 };
            let p = pe_file(other, true);
            assert!(verify_pe_matches_host(&p).is_err());
        }
        // Unknown machine → Ok.
        let p = pe_file(0x014C, true);
        assert!(verify_pe_matches_host(&p).is_ok());
        // No PE signature at e_lfanew → Ok.
        let p = pe_file(0x8664, false);
        assert!(verify_pe_matches_host(&p).is_ok());
        // Not MZ / missing → Ok.
        let p = tmp_file("pe_not", b"no mz here");
        assert!(verify_pe_matches_host(&p).is_ok());
        let p = tmp_file("pe_missing", b"");
        assert!(verify_pe_matches_host(&p).is_ok());
    }

    #[test]
    fn windows_engine_launch_command_uses_double_quotes_and_roundtrips() {
        let exe = r"C:\Users\user\basalt\Engine\bin\basalt.exe";
        let cfg = r"C:\Users\user\my configs\basalt_config.json";
        let cmd = launch_command_text(true, exe, cfg, true);
        assert_eq!(
            cmd,
            r#""C:\Users\user\basalt\Engine\bin\basalt.exe" serve --config "C:\Users\user\my configs\basalt_config.json" --lazy"#
        );
        assert!(!cmd.contains('\''), "no single-quote quoting: {cmd}");
        assert_eq!(
            crate::util::windows_split_command_line(&cmd),
            vec![
                exe.to_string(),
                "serve".to_string(),
                "--config".to_string(),
                cfg.to_string(),
                "--lazy".to_string()
            ]
        );
        // Unix keeps the POSIX single-quote form only when needed.
        let unix = launch_command_text(
            false,
            "/opt/basalt/bin/basalt",
            "/opt/basalt/c f.json",
            false,
        );
        assert_eq!(
            unix,
            "/opt/basalt/bin/basalt serve --config '/opt/basalt/c f.json'"
        );
    }
}
