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
    /// Hugging Face tree entry type (`file` / `directory`); older fixtures
    /// omit it, in which case the entry is treated as a file.
    #[serde(rename = "type", default)]
    pub file_type: Option<String>,
}

impl TreeEntry {
    pub fn is_file(&self) -> bool {
        match self.file_type.as_deref() {
            None | Some("file") => true,
            _ => false,
        }
    }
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
        self.lfs
            .as_ref()
            .and_then(|l| l.oid.clone())
            .unwrap_or_default()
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
    /// Repository download count from the HF search response (client-side
    /// «Popular» re-sorting; 0 when unknown).
    pub downloads: i64,
    /// Repository like count from the HF response (metrics columns; 0 when
    /// unknown).
    pub likes: i64,
    /// Repository last-modified date (ISO string) from the HF search
    /// response (client-side «Newest» re-sorting; empty when unknown).
    pub last_modified: String,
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
    /// Repo id -> (downloads, likes) from the owner-list response; feeds the
    /// models-table metrics columns (user request 27.12.2026).
    pub metrics: HashMap<String, (i64, i64)>,
}

const HF_API: &str = "https://huggingface.co/api";

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("basalt-manager")
        .build()
        .unwrap_or_default()
}

/// Fetch the official owner's catalog: repo id -> `.basalt` tree entries,
/// plus the per-repo popularity metrics (downloads, likes) carried by the
/// same owner-list response (user request 27.12.2026: downloads/likes
/// columns in the models table — no extra network round-trip).
pub async fn fetch_catalog(
    owner: &str,
) -> Result<(Vec<(String, Vec<TreeEntry>)>, HashMap<String, (i64, i64)>), reqwest::Error> {
    let client = client();
    let url = format!("{HF_API}/models?author={owner}&limit=100");
    let repos: Vec<HfRepo> = client.get(&url).send().await?.json().await?;
    let mut out = Vec::new();
    let mut metrics: HashMap<String, (i64, i64)> = HashMap::new();
    for repo in repos {
        if repo.id.is_empty() {
            continue;
        }
        metrics.insert(
            repo.id.clone(),
            (repo.downloads as i64, repo.likes as i64),
        );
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
    Ok((out, metrics))
}

#[derive(Debug, Deserialize)]
struct HfRepo {
    #[serde(default)]
    id: String,
    #[serde(default)]
    downloads: u64,
    /// Repository like count from the HF owner-list/search response
    /// (downloads/likes columns, user request 27.12.2026).
    #[serde(default)]
    likes: u64,
    /// The HF search response carries `createdAt` (no `lastModified` —
    /// checked live 26.12.2026), so the client-side «Newest» sort keys on
    /// it; `lastModified` stays as an alias for other endpoints.
    #[serde(default, rename = "createdAt", alias = "lastModified")]
    last_modified: String,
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
    let meta_dir = models_dir
        .join(".cache")
        .join("huggingface")
        .join("download");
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
        let l_size = std::fs::metadata(&path)
            .map(|m| m.len() as i64)
            .unwrap_or(0);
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
    let (catalog, metrics) = match fetch_catalog(owner).await {
        Ok(c) => c,
        Err(e) => {
            result.hf_error = e.to_string();
            result.local = current.to_vec();
            return result;
        }
    };
    result.metrics = metrics.clone();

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

    let meta_dir = models_dir
        .join(".cache")
        .join("huggingface")
        .join("download");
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
    let local_names: std::collections::HashSet<String> =
        current.iter().map(|m| m.name.clone()).collect();
    let mut keys: Vec<&String> = remote_by_file.keys().collect();
    keys.sort();
    for fname in keys {
        if local_names.contains(fname) {
            continue;
        }
        let (repo, entry, dl) = &remote_by_file[fname];
        let (dl_count, like_count) = metrics.get(repo.as_str()).copied().unwrap_or((0, 0));
        result.remote_only.push(RemoteModel {
            name: fname.clone(),
            repo: repo.clone(),
            size: entry.effective_size(),
            oid: entry.oid(),
            download_url: dl.clone(),
            official: repo.starts_with(&format!("{owner}/")),
            downloads: dl_count,
            likes: like_count,
            last_modified: String::new(),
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
    let etag = lines
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches('"')
        .to_string();
    (url, etag)
}

fn fmt_mtime(t: std::time::SystemTime) -> String {
    let dt: chrono::DateTime<chrono::Local> = t.into();
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Parse an `owner/repo` or full Hugging Face URL/repo input (mirrors the Go
/// port's `normalizeHFRepoInput`): trims, strips `https://…/`, `.git`, slashes
/// and accepts only `owner/repo` characters. Whitespace rejected.
pub fn parse_hf_repo_input(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = s.to_lowercase();
    let mut candidate = if let Some(pos) = lower.find("huggingface.co/") {
        let rest = &s[pos + "huggingface.co/".len()..];
        let rest = rest.split(['?', '#']).next().unwrap_or(rest);
        let mut parts = rest.split('/');
        let owner = parts.next()?;
        let repo = parts.next()?;
        format!("{owner}/{}", repo.trim_end_matches('/'))
    } else {
        s.trim_matches('/').to_string()
    };
    if candidate.to_lowercase().ends_with(".git") {
        candidate.truncate(candidate.len() - 4);
    }
    if !candidate.contains('/') {
        return None;
    }
    let mut parts = candidate.split('/');
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return None;
    }
    let ok_part = |p: &str| {
        !p.is_empty()
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    if ok_part(owner) && ok_part(repo) {
        Some(format!("{owner}/{repo}"))
    } else {
        None
    }
}

fn hf_quote_path(path: &str) -> String {
    path.split('/')
        .map(|seg| urlencoding(seg).replace('+', "%20"))
        .collect::<Vec<_>>()
        .join("/")
}

/// Fetch all `.basalt` files of one Hugging Face repository (recursive tree).
/// Mirrors the Go `FetchHFFiles`: nested paths supported, entries sorted by
/// path, byte size prefers the LFS size when present. Each `RemoteModel.name`
/// is the file's basename; `download_url` keeps the full repository path.
pub async fn fetch_repo_files(repo: &str) -> Result<Vec<RemoteModel>, reqwest::Error> {
    let repo = repo.trim().trim_matches('/');
    let client = client();
    let tree_url = format!("{HF_API}/models/{}/tree/main?recursive=true", repo);
    let resp = client.get(&tree_url).send().await?;
    let entries: Vec<TreeEntry> = resp.json().await.unwrap_or_default();
    Ok(repo_files_from_entries(repo, entries))
}

/// Pure builder behind [`fetch_repo_files`]: keeps only file entries ending
/// in `.basalt` (case-insensitive), sorts by path, dedupes basenames and keeps
/// the full nested path in the download URL (URL-escaped per segment).
pub fn repo_files_from_entries(repo: &str, entries: Vec<TreeEntry>) -> Vec<RemoteModel> {
    let mut kept: Vec<TreeEntry> = entries
        .into_iter()
        .filter(|e| e.is_file() && e.path.to_lowercase().ends_with(".basalt"))
        .collect();
    kept.sort_by(|a, b| a.path.cmp(&b.path));
    let mut out = Vec::new();
    let mut seen_names = std::collections::HashSet::new();
    for entry in kept {
        let name = entry
            .path
            .replace('\\', "/")
            .rsplit('/')
            .next()
            .unwrap_or(&entry.path)
            .to_string();
        if name.is_empty() || !seen_names.insert(name.to_lowercase()) {
            continue;
        }
        let dl = format!(
            "https://huggingface.co/{repo}/resolve/main/{}",
            hf_quote_path(&entry.path)
        );
        out.push(RemoteModel {
            name,
            repo: repo.to_string(),
            size: entry.effective_size(),
            oid: entry.oid(),
            download_url: dl,
            official: false,
            downloads: 0,
            likes: 0,
            last_modified: String::new(),
        });
    }
    out
}

/// HF-wide search for `.basalt` files, sorted by `sort`: `downloads` (popular)
/// or `lastModified` (newest). Enumerates the full query and each word, pages
/// the repo list in the requested order, then walks repo trees for matching
/// files. Repository order is preserved in the result (so Popular/Newest
/// changes which models appear first).
pub async fn search_sorted(query: &str, sort: &str) -> Result<Vec<RemoteModel>, reqwest::Error> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let sort_param = match sort {
        "lastModified" => "lastModified",
        _ => "downloads",
    };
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
    // Repository popularity metrics for client-side re-sorting (user
    // request 26.12.2026: switching Popular/Newest must NOT re-read the
    // repository).
    let mut metrics: std::collections::HashMap<String, (i64, i64, String)> =
        std::collections::HashMap::new();
    for src in sources {
        let url = format!("{HF_API}/models?{src}&sort={sort_param}&direction=-1&limit=100");
        if let Ok(resp) = client.get(&url).send().await {
            if let Ok(items) = resp.json::<Vec<HfRepo>>().await {
                for item in items {
                    if !item.id.is_empty() && seen.insert(item.id.clone()) {
                        metrics.insert(
                            item.id.clone(),
                            (
                                item.downloads as i64,
                                item.likes as i64,
                                item.last_modified.clone(),
                            ),
                        );
                        repos.push(item.id);
                    }
                }
            }
        }
    }

    let mut out: Vec<RemoteModel> = Vec::new();
    let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for repo in repos {
        let rl = repo.to_lowercase();
        let keep_all = q.contains(&rl) || tokens.iter().all(|t| rl.contains(t.as_str()));
        let tree_url = format!("{HF_API}/models/{}/tree/main", repo);
        let entries: Vec<TreeEntry> = match client.get(&tree_url).send().await {
            Ok(resp) => resp.json().await.unwrap_or_default(),
            Err(_) => continue,
        };
        let mut ordered = entries;
        ordered.sort_by(|a, b| a.path.cmp(&b.path));
        for entry in ordered {
            if !entry.is_file()
                || !entry.path.to_lowercase().ends_with(".basalt")
                || entry.path.contains('/')
            {
                continue;
            }
            let pl = entry.path.to_lowercase();
            if !(keep_all || tokens.iter().any(|t| pl.contains(t.as_str()))) {
                continue;
            }
            let key = entry.path.to_lowercase();
            if !seen_names.insert(key) {
                continue;
            }
            let dl = format!(
                "https://huggingface.co/{repo}/resolve/main/{}",
                hf_quote_path(&entry.path)
            );
            let (downloads, likes, last_modified) = metrics
                .get(&repo)
                .cloned()
                .unwrap_or((0, 0, String::new()));
            out.push(RemoteModel {
                name: entry.path.clone(),
                repo: repo.clone(),
                size: entry.effective_size(),
                oid: entry.oid(),
                download_url: dl,
                official: false,
                downloads,
                likes,
                last_modified,
            });
        }
    }
    Ok(out)
}

/// HF-wide search for `.basalt` files (popular order; convenience wrapper).
pub async fn search(query: &str) -> Result<Vec<RemoteModel>, reqwest::Error> {
    search_sorted(query, "downloads").await
}

fn urlencoding(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    /// The HF search response carries `createdAt` (not `lastModified`);
    /// both names must land in `last_modified` for the client-side
    /// «Newest» sort (user request 26.12.2026: sort did not work).
    #[test]
    fn hf_repo_parses_created_at_and_last_modified_alias() {
        let r: HfRepo = serde_json::from_str(
            r#"{"id":"a/b","downloads":5,"createdAt":"2026-01-02T03:04:05Z"}"#,
        )
        .unwrap();
        assert_eq!(r.last_modified, "2026-01-02T03:04:05Z");
        assert_eq!(r.downloads, 5);
        let r2: HfRepo =
            serde_json::from_str(r#"{"id":"a/b","lastModified":"2026-02-01"}"#).unwrap();
        assert_eq!(r2.last_modified, "2026-02-01");
        let r3: HfRepo = serde_json::from_str(r#"{"id":"a/b"}"#).unwrap();
        assert_eq!(r3.last_modified, "");
    }

    use super::*;

    #[test]
    fn parse_hf_repo_input_matches_go_normalizer() {
        assert_eq!(
            parse_hf_repo_input("owner/repo").as_deref(),
            Some("owner/repo")
        );
        assert_eq!(
            parse_hf_repo_input("  https://huggingface.co/ACME/Model-T.git/  ").as_deref(),
            Some("ACME/Model-T")
        );
        assert_eq!(parse_hf_repo_input("owner/repo/extra"), None);
        assert_eq!(parse_hf_repo_input("owner /repo"), None);
        assert_eq!(parse_hf_repo_input("justastring"), None);
        assert_eq!(parse_hf_repo_input(""), None);
    }

    #[test]
    fn repo_files_from_entries_supports_nested_escaped_paths_and_dedupes() {
        let entries: Vec<TreeEntry> = serde_json::from_str(
            r#"[
              {"path":"a/Model B.basalt","type":"file","size":40,"lfs":{"size":50,"oid":"abcdef"}},
              {"path":"root.basalt","type":"file","size":10},
              {"path":"readme.md","type":"file","size":1},
              {"path":"docs","type":"directory","size":0},
              {"path":"other/root.basalt","type":"file","size":20}
            ]"#,
        )
        .unwrap();
        let files = repo_files_from_entries("acme/pack", entries);
        assert_eq!(files.len(), 2); // duplicate basename root.basalt skipped
        assert_eq!(files[0].name, "Model B.basalt");
        assert_eq!(files[0].size, Some(50));
        assert_eq!(files[0].oid, "abcdef");
        assert_eq!(
            files[0].download_url,
            "https://huggingface.co/acme/pack/resolve/main/a/Model%20B.basalt"
        );
        assert_eq!(files[1].name, "root.basalt");
        assert!(files[1].download_url.ends_with("/root.basalt"));
    }
}
