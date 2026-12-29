//! Async torrent search: fetches the selected sources (HTML or JSON) with
//! query variants, parses and scores rows, folds in the local registry's own
//! torrents, and merges/dedups. Mirrors `TorrentSearchWorker`.

use std::collections::HashMap;

use serde_json::Value;

use super::create::magnet_link;
use super::search::{
    TorrentRow, merge_rows, parse_apibay, parse_btdigg, parse_rbg, parse_torlock,
    parse_torlock_magnet, parse_ytb, query_variants, relevance, relevance_threshold, source_url,
};
use super::{load_torrent_registry, DEFAULT_TORRENT_TRACKERS};
use crate::i18n;

/// All searchable sources (menu order).
pub const TORRENT_SOURCES: &[&str] =
    &["YourBittorrent", "apibay", "therarbg", "BTDigg", "TorLock"];

/// Sources fetched as HTML (the rest are JSON APIs).
fn is_html_source(source: &str) -> bool {
    matches!(source, "BTDigg" | "TorLock")
}

const HTML_UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:132.0) Gecko/20100101 Firefox/132.0";
pub const LOCAL_SOURCE: &str = "Local";

/// Aggregate result of a torrent search.
#[derive(Debug, Clone, Default)]
pub struct SearchResult {
    pub ok: bool,
    pub rows: Vec<TorrentRow>,
    pub failed: Vec<(String, String)>,
    pub counts: HashMap<String, usize>,
    pub query: String,
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(HTML_UA)
        .connect_timeout(std::time::Duration::from_secs(12))
        .build()
        .unwrap_or_default()
}

/// Own torrents from the local registry that match the query (always first).
fn own_rows(query: &str) -> Vec<TorrentRow> {
    let thr = relevance_threshold(query).max(1);
    let reg = load_torrent_registry();
    let mut out = Vec::new();
    for (name, entry) in reg {
        let Some(obj) = entry.as_object() else { continue };
        let score = relevance(query, &name);
        if score < thr {
            continue;
        }
        let infohash = obj
            .get("info_hash")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        if infohash.is_empty() {
            continue;
        }
        let trackers: Vec<String> = obj
            .get("trackers")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|t| t.as_str()).map(|s| s.to_string()).collect())
            .filter(|t: &Vec<String>| !t.is_empty())
            .unwrap_or_else(|| DEFAULT_TORRENT_TRACKERS.iter().map(|s| s.to_string()).collect());
        let size = obj.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
        out.push(TorrentRow {
            name: name.clone(),
            size,
            seeds: 0,
            source: LOCAL_SOURCE.to_string(),
            magnet: magnet_link(&infohash, &name, &trackers),
            infohash,
            detail: String::new(),
        });
    }
    out
}

/// Parse a fetched payload for a source (JSON payload or HTML text).
fn parse_source(source: &str, payload: Option<&Value>, html: Option<&str>) -> Vec<TorrentRow> {
    match source {
        "YourBittorrent" => payload.map(parse_ytb).unwrap_or_default(),
        "apibay" => payload.map(parse_apibay).unwrap_or_default(),
        "therarbg" => payload.map(parse_rbg).unwrap_or_default(),
        "BTDigg" => html.map(parse_btdigg).unwrap_or_default(),
        "TorLock" => html.map(parse_torlock).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Run a torrent search across `sources` (defaults to all). Sequential per
/// source; up to 3 query variants each (500ms apart), stopping at the first
/// variant that yields rows.
pub async fn search_torrents(query: &str, sources: &[String]) -> SearchResult {
    let client = client();
    let mut result = SearchResult {
        ok: true,
        rows: Vec::new(),
        failed: Vec::new(),
        counts: HashMap::new(),
        query: query.to_string(),
    };

    // Own registry torrents first.
    let own = own_rows(query);
    if !own.is_empty() {
        result.counts.insert(LOCAL_SOURCE.to_string(), own.len());
        result.rows.extend(own);
    }

    let mut variants = query_variants(query);
    variants.truncate(3);

    for source in sources {
        let html_mode = is_html_source(source);
        let timeout_secs = if source.as_str() == "BTDigg" { 20 } else { 12 };
        let mut parsed: Vec<TorrentRow> = Vec::new();
        let mut err = String::new();
        for (vi, vq) in variants.iter().enumerate() {
            if vi > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            let url = source_url(source, vq);
            let req = client.get(&url).timeout(std::time::Duration::from_secs(timeout_secs));
            let outcome: Result<(Option<Value>, Option<String>), String> = match req.send().await {
                Err(e) => Err(e.to_string()),
                Ok(resp) => {
                    if html_mode {
                        match resp.text().await {
                            Ok(text) => Ok((None, Some(text))),
                            Err(e) => Err(e.to_string()),
                        }
                    } else {
                        match resp.json::<Value>().await {
                            Ok(v) => Ok((Some(v), None)),
                            Err(e) => Err(e.to_string()),
                        }
                    }
                }
            };
            match outcome {
                Ok((payload, html)) => {
                    let rows = parse_source(source, payload.as_ref(), html.as_deref());
                    if !rows.is_empty() {
                        parsed = rows;
                        break;
                    }
                }
                Err(e) => {
                    err = e;
                }
            }
        }
        if !err.is_empty() && parsed.is_empty() {
            result.failed.push((source.clone(), err));
        }
        result.counts.insert(source.clone(), parsed.len());
        result.rows.extend(parsed);
    }

    result.rows = merge_rows(result.rows);
    result
}

/// Fetch a torrent detail page (TorLock and similar indexers publish the
/// magnet only on the detail page) and extract the magnet link from it. Used
/// by the search tab's internal download for rows that carry no magnet of
/// their own (user request 29.12.2026: double-click adds to OUR torrent).
pub async fn resolve_detail_magnet(url: &str) -> Result<String, String> {
    let client = client();
    let resp = client
        .get(url)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {} — {url}", status.as_u16()));
    }
    let magnet = parse_torlock_magnet(&text);
    if magnet.is_empty() {
        return Err(i18n::tr("No magnet link found on the detail page"));
    }
    Ok(magnet)
}
