//! Engine version detection, GitHub release resolution and install/update.
//! Mirrors `_detect_local_engine_version`, `_fetch_remote_engine_info`,
//! `parse_engine_releases`, `_select_arch_asset`, `_engine_*` text helpers and
//! `EngineInstallWorker`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use regex::Regex;
use serde_json::{Map, Value};

use crate::paths;
use crate::sudo::Sudo;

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
    re.find_iter(ver).filter_map(|m| m.as_str().parse().ok()).collect()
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
        "aarch64" => ("aarch64", vec!["aarch64", "arm64", "linux_arm64", "linux-aarch64"], "ARM aarch64"),
        other => {
            // Best effort for unusual arches.
            (Box::leak(other.to_string().into_boxed_str()), vec![Box::leak(other.to_string().into_boxed_str())], other)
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
        let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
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
        if name.contains("linux") {
            score += 3;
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
        let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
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

/// Raise if a downloaded ELF binary's arch mismatches the host.
pub fn verify_elf_matches_host(bin_path: &Path) -> Result<(), String> {
    if !bin_path.is_file() {
        return Ok(());
    }
    let Ok(bytes) = std::fs::read(bin_path) else {
        return Ok(());
    };
    if bytes.len() < 20 || &bytes[0..4] != b"\x7fELF" {
        return Ok(());
    }
    let endian_little = bytes[5] == 1;
    let mut buf = [0u8; 2];
    buf.copy_from_slice(&bytes[18..20]);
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
                let assets = data.get("assets").and_then(|v| v.as_array()).cloned().unwrap_or_default();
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
                        let archive = format!("https://github.com/{owner}/{repo}/archive/refs/heads/{branch}.tar.gz");
                        return Ok((first, Some(archive)));
                    }
                }
            }
        }
    }
    Err(format!("Could not resolve release or VERSION for {owner}/{repo}"))
}

/// A normalized engine release entry.
#[derive(Debug, Clone)]
pub struct EngineRelease {
    pub tag: String,
    pub url: String,
    pub date: String,
    pub prerelease: bool,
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
        let assets = rel.get("assets").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let date = rel
            .get("published_at")
            .or_else(|| rel.get("created_at"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        out.push(EngineRelease {
            tag,
            url: select_arch_asset(&assets).unwrap_or_default(),
            date: date.chars().take(10).collect(),
            prerelease: rel.get("prerelease").and_then(|v| v.as_bool()).unwrap_or(false),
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
    let resp = client.get(&api_url).send().await.map_err(|e| e.to_string())?;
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
            if let Ok(out) = std::process::Command::new("git")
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
                if let Ok(out) = std::process::Command::new(&ep).arg(flag).output() {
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
    target_dir.join("bin").join("basalt")
}

pub fn engine_config_path(target_dir: &Path) -> PathBuf {
    target_dir.join("config").join("basalt_config.json")
}

fn shlex_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".to_string();
    }
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '%' | '+' | '=' | '/' | '.' | '-' | ':' | ',' | '@' | '~'))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r#"'\''"#))
    }
}

pub fn engine_launch_command(target_dir: &Path, config_path: Option<&Path>, lazy: bool) -> String {
    let default_cfg = engine_config_path(target_dir);
    let cfg_path = config_path.unwrap_or(&default_cfg);
    let cmd = format!(
        "{} serve --config {}",
        shlex_quote(&engine_bin_path(target_dir).to_string_lossy()),
        shlex_quote(&cfg_path.to_string_lossy())
    );
    if lazy {
        format!("{cmd} --lazy")
    } else {
        cmd
    }
}

pub fn engine_unit_text(service: &str, target_dir: &Path, config_path: Option<&Path>, lazy: bool) -> String {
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

/// Download + install the engine. Runs blocking subprocess/network work; call
/// from a tokio task via `spawn_blocking` or directly (it awaits the download).
pub async fn install_engine(
    spec: InstallSpec,
    sudo: &Sudo,
    state: InstallState,
) -> InstallResult {
    let token = crate::platform::user_token();
    let tmp = crate::platform::temp_dir();
    let tmp_archive = tmp.join(format!("basalt-engine-{token}.pkg"));
    let tmp_config = tmp.join(format!("basalt-engine-config-{token}.bak"));
    let tmp_config_file = tmp.join(format!("basalt-engine-configfile-{token}.bak"));

    let result = async {
        set_progress(&state, 0, "download");
        download_archive(&spec.download_url, &tmp_archive, &state).await?;
        set_progress(&state, 85, "install");
        apply_archive(&spec, sudo, &tmp_archive, &tmp_config, &tmp_config_file)?;
        let mut warning = String::new();
        if let Some(md) = &spec.models_dir {
            warning = ensure_models_dir(sudo, md);
        }
        if matches!(spec.mode, InstallMode::FreshUnit | InstallMode::FreshCommand) {
            ensure_seed_config(&spec, sudo)?;
        }
        match spec.mode {
            InstallMode::FreshUnit => {
                let unit_warn = write_unit_and_enable(&spec, sudo)?;
                warning = if warning.is_empty() { unit_warn } else { format!("{warning}\n{unit_warn}") };
            }
            InstallMode::Replace if spec.restart_backend => {
                let res = sudo.run_sudo(
                    &["systemctl".to_string(), "restart".to_string(), spec.service.clone()],
                    None,
                );
                if res.code != 0 {
                    let err = res.stderr.trim();
                    let msg = format!(
                        "Engine files are installed, but the service failed to restart: {}",
                        if err.is_empty() { "systemctl restart" } else { err }
                    );
                    warning = if warning.is_empty() { msg } else { format!("{warning}\n{msg}") };
                }
            }
            _ => {}
        }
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

async fn download_archive(url: &str, tmp_archive: &Path, state: &InstallState) -> Result<(), String> {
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
    let mut file = tokio::fs::File::create(tmp_archive).await.map_err(|e| e.to_string())?;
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

fn sudo_run(sudo: &Sudo, args: &[&str]) -> crate::sudo::CmdResult {
    let v: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    sudo.run_sudo(&v, None)
}

fn apply_archive(
    spec: &InstallSpec,
    sudo: &Sudo,
    tmp_archive: &Path,
    tmp_config: &Path,
    tmp_config_file: &Path,
) -> Result<(), String> {
    let target_dir = &spec.target_dir;
    let cfg_target = target_dir.join("config");

    if !sudo_run(sudo, &["rm", "-rf", &tmp_config.to_string_lossy(), &tmp_config_file.to_string_lossy()]).success() {
        return Err("rm config backup failed".to_string());
    }
    let mut has_saved_config = false;
    if cfg_target.exists() {
        if !sudo_run(sudo, &["cp", "-a", &cfg_target.to_string_lossy(), &tmp_config.to_string_lossy()]).success() {
            return Err("backup config failed".to_string());
        }
        has_saved_config = true;
    }
    let config_path = spec.config_path.clone().unwrap_or_else(|| engine_config_path(target_dir));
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
            "tar", "-xf", &tmp_archive.to_string_lossy(), "-C", &target_dir.to_string_lossy(), "--strip-components=1",
        ],
    )
    .success();
    if !tar_ok {
        let res = sudo_run(
            sudo,
            &["tar", "-xf", &tmp_archive.to_string_lossy(), "-C", &target_dir.to_string_lossy()],
        );
        if !res.success() {
            let err = res.stderr.trim();
            return Err(if err.is_empty() { "tar extract failed".to_string() } else { err.to_string() });
        }
    }
    if has_saved_config && tmp_config.exists() {
        if !sudo_run(sudo, &["rm", "-rf", &cfg_target.to_string_lossy()]).success() {
            return Err("remove unpacked config failed".to_string());
        }
        if !sudo_run(sudo, &["cp", "-a", &tmp_config.to_string_lossy(), &cfg_target.to_string_lossy()]).success() {
            return Err("restore config failed".to_string());
        }
    }
    if has_saved_config_file && tmp_config_file.exists() {
        if !copy_preserve(sudo, tmp_config_file, &config_path) {
            return Err("restore engine config file failed".to_string());
        }
    }
    let exec_candidate = spec.exec_path.clone().unwrap_or_else(|| engine_bin_path(target_dir));
    if exec_candidate.is_file() {
        verify_elf_matches_host(&exec_candidate)?;
        sudo_run(sudo, &["chmod", "+x", &exec_candidate.to_string_lossy()]);
    }
    Ok(())
}

fn copy_preserve(sudo: &Sudo, src: &Path, dst: &Path) -> bool {
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::copy(src, dst).is_ok() {
        return true;
    }
    let parent_ok = sudo_run(sudo, &["mkdir", "-p", &dst.parent().unwrap_or(Path::new(".")).to_string_lossy()]).success();
    if !parent_ok {
        return false;
    }
    sudo_run(sudo, &["cp", "-a", &src.to_string_lossy(), &dst.to_string_lossy()]).success()
}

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

fn ensure_seed_config(spec: &InstallSpec, sudo: &Sudo) -> Result<(), String> {
    let cfg_path = spec.config_path.clone().unwrap_or_else(|| engine_config_path(&spec.target_dir));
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
    if !sudo_run(sudo, &["mkdir", "-p", &cfg_path.parent().unwrap_or(Path::new(".")).to_string_lossy()]).success() {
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

fn write_unit_and_enable(spec: &InstallSpec, sudo: &Sudo) -> Result<String, String> {
    let unit_path = spec
        .unit_path
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("/etc/systemd/system/{}.service", spec.service)));
    let unit = engine_unit_text(&spec.service, &spec.target_dir, spec.config_path.as_deref(), spec.lazy);
    if !sudo_run(sudo, &["mkdir", "-p", &unit_path.parent().unwrap_or(Path::new(".")).to_string_lossy()]).success() {
        return Err("unit dir mkdir failed".to_string());
    }
    let res = sudo.run_sudo(&["tee".to_string(), unit_path.to_string_lossy().into_owned()], Some(&unit));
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
            &[("err", if err.is_empty() { "systemctl enable" } else { err })],
        ));
    }
    Ok(String::new())
}

/// Convenience: engine home default dir (Unix `/opt/basalt`, Windows
/// `%ProgramFiles%\basalt`), delegating to [`crate::platform::engine_default_dir`].
pub fn engine_default_dir() -> PathBuf {
    crate::platform::engine_default_dir()
}

#[allow(dead_code)]
fn _unused() {
    let _ = paths::ENGINE_REPO_URL;
}

#[cfg(test)]
mod tests {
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
        assert_eq!(extract_version_string("basalt version 1.4.0-beta"), "1.4.0-beta");
        assert_eq!(extract_version_string("v0.8.0"), "v0.8.0");
        assert_eq!(extract_version_string("no version here"), "");
        assert_eq!(extract_version_string("line1\nrelease 2.10.1 done"), "2.10.1");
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
}
