//! Torrent search parsing: per-source row parsers (YourBittorrent, apibay,
//! therarbg, BTDigg, TorLock), relevance scoring, merge/dedup and magnet
//! normalisation. Mirrors `_torrent_source_url`, the `parse_*_torrents` family,
//! `_torrent_relevance`, `merge_torrent_rows`, `normalize_magnet_input`.

use regex::Regex;
use serde_json::Value;

/// A parsed torrent search result row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorrentRow {
    pub name: String,
    pub size: i64,
    pub seeds: i64,
    pub source: String,
    pub magnet: String,
    pub infohash: String,
    pub detail: String,
}

/// Search URL for a source (query already percent-encoded by the caller for
/// JSON sources; HTML sources encode via the URL path).
pub fn source_url(source: &str, query: &str) -> String {
    let q = form_encode(query);
    match source {
        "apibay" => format!("https://apibay.org/q.php?q={q}"),
        "therarbg" => format!("https://therarbg.com/api/v1/search/?q={q}&limit=100"),
        "BTDigg" => format!("https://btdig.com/search?q={q}"),
        "TorLock" => format!("https://www.torlock.com/all/torrents/{q}.html"),
        _ => format!("https://yourbittorrent.com/api/search.json?q={q}&limit=100"),
    }
}

/// Percent-encode for a query string component (space -> `+`), like
/// `urllib.parse.quote_plus`.
fn form_encode(s: &str) -> String {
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

/// Minimal HTML entity unescape (named + numeric references).
pub fn html_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi) = text[i..].find(';') {
                let entity = &text[i + 1..i + semi];
                let repl: Option<String> = match entity {
                    "amp" => Some("&".to_string()),
                    "lt" => Some("<".to_string()),
                    "gt" => Some(">".to_string()),
                    "quot" => Some("\"".to_string()),
                    "apos" => Some("'".to_string()),
                    "nbsp" => Some("\u{00a0}".to_string()),
                    _ => {
                        if let Some(num) = entity.strip_prefix('#') {
                            let parsed = match num.strip_prefix(|c| c == 'x' || c == 'X') {
                                Some(h) => u32::from_str_radix(h, 16).ok(),
                                None => num.parse::<u32>().ok(),
                            };
                            parsed.and_then(std::char::from_u32).map(|c| c.to_string())
                        } else {
                            None
                        }
                    }
                };
                if let Some(r) = repl {
                    out.push_str(&r);
                    i += semi + 1; // skip past "&entity;"
                    continue;
                }
            }
            out.push('&');
            i += 1;
        } else {
            // Push the next char (handle UTF-8 boundary safely).
            let c = text[i..].chars().next().unwrap_or('&');
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

fn strip_tags(s: &str) -> String {
    let re = Regex::new(r"<[^>]+>").unwrap();
    re.replace_all(s, "").trim().to_string()
}

fn tokens(text: &str) -> std::collections::HashSet<String> {
    let re = Regex::new(r"[^0-9a-z]+").unwrap();
    re.split(&text.to_lowercase())
        .filter(|t| t.len() > 1)
        .map(|s| s.to_string())
        .collect()
}

/// Token-overlap relevance score between a query and a torrent name.
pub fn relevance(query: &str, name: &str) -> i32 {
    let q = tokens(query);
    let n = tokens(name);
    let overlap = q.intersection(&n).count() as i32;
    let clean_re = Regex::new(r"[^0-9a-z]+").unwrap();
    let query_lower = query.to_lowercase();
    let name_lower = name.to_lowercase();
    let qn = clean_re.replace_all(&query_lower, "");
    let nn = clean_re.replace_all(&name_lower, "");
    if !qn.is_empty() && nn.contains(qn.as_ref()) {
        return overlap + 4;
    }
    overlap
}

/// Multi-word queries are precise (drop zero-overlap junk); single-word trusts
/// the index.
pub fn relevance_threshold(query: &str) -> i32 {
    if tokens(query).len() >= 2 {
        1
    } else {
        0
    }
}

/// File family by name without the last (quantization) segment:
/// `Qwen3.8-FN-UD-IQ1_M` -> `Qwen3.8-FN-UD`.
pub fn model_family(name: &str) -> String {
    let stem = if name.to_lowercase().ends_with(".basalt") {
        &name[..name.len() - ".basalt".len()]
    } else {
        name
    };
    let parts: Vec<&str> = stem.split('-').collect();
    if parts.len() < 2 {
        return String::new();
    }
    parts[..parts.len() - 1].join("-")
}

/// Query spellings to try in order: as typed, without .basalt, spaces instead
/// of dashes, name minus quantization.
pub fn query_variants(query: &str) -> Vec<String> {
    let q = query.trim();
    let mut out: Vec<String> = Vec::new();
    if q.is_empty() {
        return out;
    }
    out.push(q.to_string());
    let base = if q.to_lowercase().ends_with(".basalt") {
        q[..q.len() - ".basalt".len()].to_string()
    } else {
        q.to_string()
    };
    if base != q {
        out.push(base.clone());
    }
    let spaced_re = Regex::new(r"[_\-.]+").unwrap();
    let spaced = spaced_re.replace_all(&base, " ").to_string();
    if spaced != base {
        out.push(spaced);
    }
    let family = model_family(&base);
    if !family.is_empty() && !out.contains(&family) {
        out.push(family);
    }
    out.truncate(4);
    out
}

fn parse_size_text(text: &str) -> i64 {
    let unescaped = html_unescape(text);
    let re = Regex::new(r"^\s*([\d.,]+)[\s\u{00a0}]*([A-Za-z]+)").unwrap();
    let Some(caps) = re.captures(&unescaped) else {
        return 0;
    };
    let num = caps[1].replace(',', "");
    let mult = match caps[2].to_uppercase().as_str() {
        "KB" => 1024i64,
        "MB" => 1024 * 1024,
        "GB" => 1024 * 1024 * 1024,
        "TB" => 1024i64.pow(4),
        _ => 0,
    };
    if mult == 0 {
        return 0;
    }
    (num.parse::<f64>().unwrap_or(0.0) * mult as f64) as i64
}

fn json_i64(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn json_str(v: Option<&Value>) -> String {
    v.and_then(|x| x.as_str()).unwrap_or("").to_string()
}

/// YourBittorrent (JSON: {"results": [...]}).
pub fn parse_ytb(payload: &Value) -> Vec<TorrentRow> {
    let mut rows = Vec::new();
    let Some(results) = payload.get("results").and_then(|v| v.as_array()) else {
        return rows;
    };
    for item in results {
        let infohash = json_str(item.get("infohash")).trim().to_lowercase();
        if infohash.is_empty() {
            continue;
        }
        rows.push(TorrentRow {
            name: json_str(item.get("name")),
            size: json_i64(item.get("size_bytes")),
            seeds: json_i64(item.get("seeds")),
            source: "YourBittorrent".to_string(),
            magnet: json_str(item.get("magnet")),
            infohash,
            detail: String::new(),
        });
    }
    rows
}

/// apibay (JSON: list; id "0" is a sentinel to skip).
pub fn parse_apibay(payload: &Value) -> Vec<TorrentRow> {
    let mut rows = Vec::new();
    let Some(items) = payload.as_array() else {
        return rows;
    };
    for item in items {
        if json_str(item.get("id")) == "0" {
            continue;
        }
        let infohash = json_str(item.get("info_hash")).trim().to_lowercase();
        if infohash.is_empty() {
            continue;
        }
        let name = json_str(item.get("name"));
        let magnet = format!("magnet:?xt=urn:btih:{infohash}&dn={}", form_encode(&name));
        rows.push(TorrentRow {
            name,
            size: json_i64(item.get("size")),
            seeds: json_i64(item.get("seeders")),
            source: "apibay".to_string(),
            magnet,
            infohash,
            detail: String::new(),
        });
    }
    rows
}

/// therarbg (JSON: {"results": [...]}).
pub fn parse_rbg(payload: &Value) -> Vec<TorrentRow> {
    let mut rows = Vec::new();
    let Some(results) = payload.get("results").and_then(|v| v.as_array()) else {
        return rows;
    };
    for item in results {
        let infohash = json_str(item.get("infoHash")).trim().to_lowercase();
        if infohash.is_empty() {
            continue;
        }
        rows.push(TorrentRow {
            name: json_str(item.get("name")),
            size: json_i64(item.get("size")),
            seeds: json_i64(item.get("seeders")),
            source: "therarbg".to_string(),
            magnet: json_str(item.get("magnet")),
            infohash,
            detail: String::new(),
        });
    }
    rows
}

/// BTDigg (HTML).
pub fn parse_btdigg(html_str: &str) -> Vec<TorrentRow> {
    let mut rows = Vec::new();
    if !html_str.contains("one_result") {
        return rows;
    }
    let name_re = Regex::new(r#"<div class="torrent_name"[^>]*>\s*<a[^>]*>(.*?)</a>"#).unwrap();
    let mag_re = Regex::new(r#"href="(magnet:[^"]+)""#).unwrap();
    let ih_re = Regex::new(r"urn:btih:([0-9a-fA-F]{40})").unwrap();
    let size_re = Regex::new(r#"<span class="torrent_size"[^>]*>(.*?)</span>"#).unwrap();
    for block in html_str.split("<div class=\"one_result\"").skip(1) {
        let (Some(name_m), Some(mag_m)) = (name_re.captures(block), mag_re.captures(block)) else {
            continue;
        };
        let name_stripped = strip_tags(&name_m[1]);
        let name = html_unescape(&name_stripped).trim().to_string();
        let magnet = html_unescape(&mag_m[1]);
        let infohash = ih_re
            .captures(&magnet)
            .map(|c| c[1].to_lowercase())
            .unwrap_or_default();
        if infohash.is_empty() {
            continue;
        }
        let size = size_re
            .captures(block)
            .map(|c| parse_size_text(&c[1]))
            .unwrap_or(0);
        rows.push(TorrentRow {
            name,
            size,
            seeds: 0,
            source: "BTDigg".to_string(),
            magnet,
            infohash,
            detail: String::new(),
        });
    }
    rows
}

/// TorLock (HTML).
pub fn parse_torlock(html_str: &str) -> Vec<TorrentRow> {
    let mut rows = Vec::new();
    if !html_str.contains("tl-name") {
        return rows;
    }
    let name_re =
        Regex::new(r#"<a class="tl-name" href="(/torrent/\d+/[^"]+)"[^>]*>(.*?)</a>"#).unwrap();
    let size_re = Regex::new(r#"<td class="?ts"?>([^<]+)</td>"#).unwrap();
    let seeds_re = Regex::new(r#"<td class="tul[^"]*">(\d+)</td>"#).unwrap();
    for block in html_str.split("<tr").skip(1) {
        let Some(name_m) = name_re.captures(block) else {
            continue;
        };
        let name = html_unescape(&strip_tags(&name_m[2])).trim().to_string();
        if name.is_empty() {
            continue;
        }
        let size = size_re.captures(block).map(|c| parse_size_text(&c[1])).unwrap_or(0);
        let seeds = seeds_re
            .captures(block)
            .and_then(|c| c[1].parse::<i64>().ok())
            .unwrap_or(0);
        rows.push(TorrentRow {
            name,
            size,
            seeds,
            source: "TorLock".to_string(),
            magnet: String::new(),
            infohash: String::new(),
            detail: format!("https://www.torlock.com{}", &name_m[1]),
        });
    }
    rows
}

/// Extract a magnet link (or infohash) from a TorLock detail page.
pub fn parse_torlock_magnet(html_str: &str) -> String {
    let mag_re = Regex::new(r#"magnet:\?xt=[^\"'\s>]+"#).unwrap();
    if let Some(m) = mag_re.find(html_str) {
        return html_unescape(m.as_str());
    }
    let ih_re =
        Regex::new(r#"<div class="k">Infohash</div><div class="v mono">([0-9a-fA-F]{40})</div>"#)
            .unwrap();
    if let Some(c) = ih_re.captures(html_str) {
        return format!("magnet:?xt=urn:btih:{}", c[1].to_lowercase());
    }
    String::new()
}

/// Dedup by infohash (else detail/source:name) and sort by seeds desc, name asc.
pub fn merge_rows(rows: Vec<TorrentRow>) -> Vec<TorrentRow> {
    let mut seen = std::collections::HashSet::new();
    let mut merged: Vec<TorrentRow> = Vec::new();
    for row in rows {
        let infohash = row.infohash.to_lowercase();
        let key = if !infohash.is_empty() {
            infohash
        } else if !row.detail.is_empty() {
            row.detail.clone()
        } else {
            format!("{}:{}", row.source, row.name)
        };
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        merged.push(row);
    }
    merged.sort_by(|a, b| {
        b.seeds
            .cmp(&a.seeds)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    merged
}

/// Normalise a magnet/infohash input: a full magnet passes through, a bare 40-hex
/// infohash becomes a magnet, anything else is rejected ("").
pub fn normalize_magnet(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    if text.to_lowercase().starts_with("magnet:?") {
        return text.to_string();
    }
    if text.len() == 40 && text.chars().all(|c| c.is_ascii_hexdigit()) {
        return format!("magnet:?xt=urn:btih:{}", text.to_lowercase());
    }
    String::new()
}

/// Pre-fill a search query from a row name (strip .basalt).
pub fn torrent_prefill(name: &str) -> String {
    let name = name.trim();
    if name.to_lowercase().ends_with(".basalt") {
        name[..name.len() - ".basalt".len()].trim().to_string()
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tokens_and_relevance() {
        assert_eq!(relevance("qwen3.8 iq3", "qwen3.8 iq3 model"), 2 + 4); // substring bonus
        assert_eq!(relevance("foo", "bar"), 0);
        assert_eq!(relevance_threshold("qwen iq3"), 1);
        assert_eq!(relevance_threshold("qwen"), 0);
    }

    #[test]
    fn query_variants_order() {
        let v = query_variants("Qwen3.8-IQ1_M.basalt");
        assert_eq!(v[0], "Qwen3.8-IQ1_M.basalt");
        assert!(v.contains(&"Qwen3.8-IQ1_M".to_string()));
        assert!(v.len() <= 4);
    }

    #[test]
    fn model_family_strips_last() {
        assert_eq!(model_family("Qwen3.8-FN-UD-IQ1_M"), "Qwen3.8-FN-UD");
        assert_eq!(model_family("Single"), "");
    }

    #[test]
    fn parse_ytb_json() {
        let payload = json!({"results": [
            {"name": "model.basalt", "infohash": "ABC", "size_bytes": 100, "seeds": 5, "magnet": "magnet:?x"},
            {"name": "no-hash"}
        ]});
        let rows = parse_ytb(&payload);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].infohash, "abc");
        assert_eq!(rows[0].size, 100);
        assert_eq!(rows[0].seeds, 5);
    }

    #[test]
    fn parse_apibay_skips_zero() {
        let payload = json!([
            {"id": "0", "name": "sentinel"},
            {"id": "123", "info_hash": "DEF", "name": "m", "size": 50, "seeders": 2}
        ]);
        let rows = parse_apibay(&payload);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].infohash, "def");
        assert!(rows[0].magnet.starts_with("magnet:?xt=urn:btih:def&dn="));
    }

    #[test]
    fn parse_btdigg_html() {
        let html = r##"<div>noise</div><div class="one_result">
            <div class="torrent_name"><a href="#">My Model</a></div>
            <a href="magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01&amp;dn=x">m</a>
            <span class="torrent_size">1.5 GB</span>
        </div>"##;
        let rows = parse_btdigg(html);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "My Model");
        assert_eq!(rows[0].size, (1.5 * 1024.0 * 1024.0 * 1024.0) as i64);
        assert_eq!(rows[0].infohash.len(), 40);
    }

    #[test]
    fn parse_size_text_units() {
        assert_eq!(parse_size_text("512 KB"), 512 * 1024);
        assert_eq!(parse_size_text("1,024 MB"), 1024 * 1024 * 1024);
        assert_eq!(parse_size_text("no unit here"), 0);
    }

    #[test]
    fn merge_dedups_and_sorts() {
        let r = |name: &str, seeds: i64, ih: &str| TorrentRow {
            name: name.to_string(),
            size: 0,
            seeds,
            source: "s".into(),
            magnet: String::new(),
            infohash: ih.to_string(),
            detail: String::new(),
        };
        let merged = merge_rows(vec![
            r("b", 1, "aaa"),
            r("a", 9, "bbb"),
            r("dup", 1, "aaa"),
        ]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].name, "a"); // most seeds first
    }

    #[test]
    fn normalize_magnet_forms() {
        assert_eq!(
            normalize_magnet("magnet:?xt=urn:btih:abc"),
            "magnet:?xt=urn:btih:abc"
        );
        // Bare 40-hex infohash -> magnet (lowercased).
        let ih = "0123456789abcdef0123456789abcdef01234567"; // 40 hex chars
        assert_eq!(ih.len(), 40);
        assert_eq!(normalize_magnet(ih), format!("magnet:?xt=urn:btih:{ih}"));
        assert_eq!(
            normalize_magnet(&ih.to_uppercase()),
            format!("magnet:?xt=urn:btih:{ih}")
        );
        assert_eq!(normalize_magnet("not a hash"), "");
        assert_eq!(normalize_magnet(""), "");
    }

    #[test]
    fn html_unescape_basics() {
        assert_eq!(html_unescape("a &amp; b &lt;c&gt;"), "a & b <c>");
        assert_eq!(html_unescape("&#65;&#x42;"), "AB");
    }

    #[test]
    fn prefill_strips_basalt() {
        assert_eq!(torrent_prefill("Qwen3.8.basalt"), "Qwen3.8");
        assert_eq!(torrent_prefill("plain"), "plain");
    }
}
