//! Model catalog + local scan. Fetches the Hugging Face `.basalt` catalog for an
//! owner, scans the local models directory, detects updates, and supports
//! HF-wide search. Mirrors `fetch_hf_models_catalog`,
//! `scan_local_and_remote_models` and `search_hf_basalt_models`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// A `.basalt` file entry from an HF repository tree.
#[derive(Debug, Clone, Deserialize)]
pub struct TreeEntry {
    pub path: String,
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(default)]
    pub lfs: Option<Lfs>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Lfs {
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(default)]
    pub oid: Option<String>,
}

impl TreeEntry {
    pub fn effective_size(&self) -> Option<i64> {
        self.lfs.as_ref().and_then(|l| l.size).or(self.size)
    }
    pub fn oid(&self) -> String {
        self.lfs.as_ref().and_then(|l| l.oid.clone()).unwrap_or_default()
    }
}

/// A model available on HF (catalog or search result).
#[derive(Debug, Clone)]
pub struct RemoteModel {
    pub name: String,
    pub repo: String,
    pub size: Option<i64>,
    pub oid: String,
    pub download_url: String,
    pub official: bool,
}

/// A locally present model with update status.
#[derive(Debug, Clone)]
pub struct LocalModel {
    pub name: String,
    pub path: PathBuf,
    pub repo: String,
    pub status: String, // up_to_date | update_available | not_on_hf
    pub has_update: bool,
    pub local_size: i64,
    pub remote_size: Option<i64>,
    pub download_url: String,
    pub oid: String,
    pub mtime: String,
    /// GGUF-derived info (empty/zero when the pack has no readable meta).
    pub arch: String,
    pub experts: i64,
    pub expert_used: i64,
    pub context: i64,
    /// FACTS-only model advice for this machine (GPU/MoE/KV), pre-localised.
    pub advice: Vec<String>,
}

/// Result of a local + remote scan.
#[derive(Debug, Clone, Default)]
pub struct ScanResult {
    pub local: Vec<LocalModel>,
    pub remote_only: Vec<RemoteModel>,
    pub hf_error: String,
}

const HF_API: &str = "https://huggingface.co/api";

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("basalt-manager")
        .build()
        .unwrap_or_default()
}

/// Fetch the official owner's catalog: repo id -> `.basalt` tree entries.
pub async fn fetch_catalog(owner: &str) -> Result<Vec<(String, Vec<TreeEntry>)>, reqwest::Error> {
    let client = client();
    let url = format!("{HF_API}/models?author={owner}&limit=100");
    let repos: Vec<HfRepo> = client.get(&url).send().await?.json().await?;
    let mut out = Vec::new();
    for repo in repos {
        if repo.id.is_empty() {
            continue;
        }
        let tree_url = format!("{HF_API}/models/{}/tree/main", repo.id);
        let entries: Vec<TreeEntry> = match client.get(&tree_url).send().await {
            Ok(resp) => resp.json().await.unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let basalt: Vec<TreeEntry> = entries
            .into_iter()
            .filter(|e| e.path.ends_with(".basalt"))
            .collect();
        out.push((repo.id, basalt));
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
struct HfRepo {
    #[serde(default)]
    id: String,
}

/// Scan the local models dir and merge with the HF catalog.
/// Synchronous local scan: list `.basalt` packs with sizes, mtime and GGUF
/// info + advice (no HF access — the local list appears immediately, like
/// the original table; the HF check runs separately via [`scan_updates`]).
pub fn scan_local(models_dir: &Path) -> Vec<LocalModel> {
    let mut local = Vec::new();
    if !models_dir.is_dir() {
        return local;
    }
    let meta_dir = models_dir.join(".cache").join("huggingface").join("download");
    let mut files: Vec<PathBuf> = std::fs::read_dir(models_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().map(|x| x == "basalt").unwrap_or(false))
        .map(|e| e.path())
        .collect();
    files.sort();

    // Warm hardware once (no-op if already cached at startup) for per-model advice.
    let hw = crate::gguf::ensure_hardware();

    for path in files {
        let Some(fname) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let (meta_url, _etag) = read_metadata(&meta_dir.join(format!("{fname}.metadata")));
        let l_size = std::fs::metadata(&path).map(|m| m.len() as i64).unwrap_or(0);
        let mtime = std::fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .map(fmt_mtime)
            .unwrap_or_default();

        // GGUF pack info + per-model advice (best effort).
        let (arch, experts, expert_used, context, advice) = {
            let meta = crate::gguf::read_basalt_pack_meta(&path);
            let summary = crate::gguf::gguf_summary(&meta);
            let adv = crate::gguf::build_model_advice(l_size, &summary, &hw);
            (
                summary.arch.clone(),
                summary.experts as i64,
                summary.expert_used as i64,
                summary.context as i64,
                adv,
            )
        };

        local.push(LocalModel {
            name: fname,
            path: path.clone(),
            repo: String::new(),
            status: "not_on_hf".to_string(),
            has_update: false,
            local_size: l_size,
            remote_size: None,
            download_url: if meta_url.starts_with("http") {
                meta_url
            } else {
                String::new()
            },
            oid: String::new(),
            mtime,
            arch,
            experts,
            expert_used,
            context,
            advice,
        });
    }
    local
}

/// Asynchronous HF check: fetch the official catalog, patch update states on
/// the local list and compute the remote-only remainder.
pub async fn scan_updates(models_dir: &Path, owner: &str, current: &[LocalModel]) -> ScanResult {
    let mut result = ScanResult::default();
    let catalog = match fetch_catalog(owner).await {
        Ok(c) => c,
        Err(e) => {
            result.hf_error = e.to_string();
            result.local = current.to_vec();
            return result;
        }
    };

    // remote file name -> (repo, entry, download_url)
    let mut remote_by_file: HashMap<String, (String, TreeEntry, String)> = HashMap::new();
    for (repo, entries) in &catalog {
        for entry in entries {
            let dl = format!("https://huggingface.co/{repo}/resolve/main/{}", entry.path);
            remote_by_file
                .entry(entry.path.clone())
                .or_insert_with(|| (repo.clone(), entry.clone(), dl));
        }
    }

    let meta_dir = models_dir.join(".cache").join("huggingface").join("download");
    for m in current {
        let mut row = m.clone();
        if let Some((repo, entry, dl)) = remote_by_file.get(&row.name) {
            row.repo = repo.clone();
            row.remote_size = entry.effective_size();
            row.oid = entry.oid();
            if row.download_url.is_empty() {
                row.download_url = dl.clone();
            }
            let (_meta_url, etag) = read_metadata(&meta_dir.join(format!("{}.metadata", row.name)));
            let remote_size = row.remote_size;
            let l_size = row.local_size;
            let hash_ok = etag.is_empty() || row.oid.is_empty() || etag == row.oid;
            let size_ok = remote_size.is_none() || l_size == remote_size.unwrap();
            let upd = !(size_ok && hash_ok);
            row.has_update = upd;
            row.status = if upd {
                "update_available".to_string()
            } else {
                "up_to_date".to_string()
            };
        }
        result.local.push(row);
    }

    // remote-only models
    let mut local_names: std::collections::HashSet<String> =
        current.iter().map(|m| m.name.clone()).collect();
    let mut keys: Vec<&String> = remote_by_file.keys().collect();
    keys.sort();
    for fname in keys {
        if local_names.contains(fname) {
            continue;
        }
        let (repo, entry, dl) = &remote_by_file[fname];
        result.remote_only.push(RemoteModel {
            name: fname.clone(),
            repo: repo.clone(),
            size: entry.effective_size(),
            oid: entry.oid(),
            download_url: dl.clone(),
            official: repo.starts_with(&format!("{owner}/")),
        });
    }
    result
}

fn read_metadata(path: &Path) -> (String, String) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (String::new(), String::new());
    };
    let mut lines = text.lines();
    let url = lines.next().unwrap_or("").trim().to_string();
    let etag = lines.next().unwrap_or("").trim().trim_matches('"').to_string();
    (url, etag)
}

fn fmt_mtime(t: std::time::SystemTime) -> String {
    let dt: chrono::DateTime<chrono::Local> = t.into();
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// HF-wide search for `.basalt` files. Simplified: enumerates the full query and
/// each word, pages the repo list, then walks repo trees for matching files.
pub async fn search(query: &str) -> Result<Vec<RemoteModel>, reqwest::Error> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let client = client();
    let tokens: Vec<String> = query
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(|t| t.to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let q = query.to_lowercase();

    let mut repos: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    let mut sources = vec![format!("search={}", urlencoding(query))];
    if tokens.len() > 1 {
        for t in &tokens {
            sources.push(format!("search={}", urlencoding(t)));
        }
    }
    for src in sources {
        let url = format!("{HF_API}/models?{src}&sort=downloads&direction=-1&limit=100");
        if let Ok(resp) = client.get(&url).send().await {
            if let Ok(items) = resp.json::<Vec<HfRepo>>().await {
                for item in items {
                    if !item.id.is_empty() && seen.insert(item.id.clone()) {
                        repos.push(item.id);
                    }
                }
            }
        }
    }

    let mut found: HashMap<String, RemoteModel> = HashMap::new();
    for repo in repos {
        let rl = repo.to_lowercase();
        let keep_all = q.contains(&rl) || tokens.iter().all(|t| rl.contains(t.as_str()));
        let tree_url = format!("{HF_API}/models/{}/tree/main", repo);
        let entries: Vec<TreeEntry> = match client.get(&tree_url).send().await {
            Ok(resp) => resp.json().await.unwrap_or_default(),
            Err(_) => continue,
        };
        for entry in entries {
            if !entry.path.ends_with(".basalt") || entry.path.contains('/') {
                continue;
            }
            let pl = entry.path.to_lowercase();
            if !(keep_all || tokens.iter().any(|t| pl.contains(t.as_str()))) {
                continue;
            }
            let dl = format!("https://huggingface.co/{repo}/resolve/main/{}", entry.path);
            found
                .entry(entry.path.to_lowercase())
                .or_insert_with(|| RemoteModel {
                    name: entry.path.clone(),
                    repo: repo.clone(),
                    size: entry.effective_size(),
                    oid: entry.oid(),
                    download_url: dl,
                    official: false,
                });
        }
    }
    let mut out: Vec<RemoteModel> = found.into_values().collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(out)
}

fn urlencoding(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
