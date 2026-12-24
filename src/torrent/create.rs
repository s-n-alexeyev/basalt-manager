//! Torrent file creation, magnet links and repair. Mirrors
//! `_torrent_piece_length`, `_build_torrent`, `_magnet_link`,
//! `_torrent_with_url_list` and `_repair_torrent_file`.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use sha1::{Digest, Sha1};

use super::bencode::{self, Bencode};

/// Piece size ≈ total/1500 rounded up to a power of two, clamped to 1–16 MiB.
pub fn torrent_piece_length(total: i64) -> i64 {
    let mut piece = 1i64;
    let target = (total / 1500).max(1);
    while piece < target {
        piece *= 2;
    }
    piece.max(1024 * 1024).min(16 * 1024 * 1024)
}

/// Build a `.torrent` for `[(relative path, file)]` — one entry becomes
/// `length`, several become a `files` list (pieces run continuously across
/// file boundaries). Returns (file bytes, info-hash hex).
///
/// `on_progress` is called with the count of finished pieces (may be `None`);
/// returning `false` aborts the build with an error (cancel support for the
/// "Create torrent…" progress dialog).
pub fn build_torrent(
    entries: &[(String, std::path::PathBuf)],
    title: &str,
    piece_length: i64,
    trackers: &[String],
    comment: &str,
    url_list: Option<&[String]>,
    mut on_progress: Option<&mut dyn FnMut(usize) -> bool>,
) -> Result<(Vec<u8>, String), String> {
    if entries.is_empty() {
        return Err("no files".to_string());
    }
    let mut sizes: Vec<i64> = Vec::new();
    for (_, path) in entries {
        let sz = std::fs::metadata(path).map_err(|e| e.to_string())?.len() as i64;
        sizes.push(sz);
    }
    let total: i64 = sizes.iter().sum();
    if total <= 0 {
        return Err("empty files".to_string());
    }

    let pl = piece_length as usize;
    let mut hashes: Vec<u8> = Vec::new();
    let mut done = 0usize;
    let mut buf: Vec<u8> = Vec::new();
    let mut read_buf = vec![0u8; 4 * 1024 * 1024];
    for (_, path) in entries {
        let mut fh = std::fs::File::open(path).map_err(|e| e.to_string())?;
        loop {
            let n = fh.read(&mut read_buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&read_buf[..n]);
            while buf.len() >= pl {
                let mut h = Sha1::new();
                h.update(&buf[..pl]);
                hashes.extend_from_slice(&h.finalize());
                buf.drain(..pl);
                done += 1;
                if let Some(cb) = on_progress.as_deref_mut() {
                    if !cb(done) {
                        return Err("cancelled".to_string());
                    }
                }
            }
        }
    }
    if !buf.is_empty() {
        let mut h = Sha1::new();
        h.update(&buf);
        hashes.extend_from_slice(&h.finalize());
        done += 1;
        if let Some(cb) = on_progress.as_deref_mut() {
            if !cb(done) {
                return Err("cancelled".to_string());
            }
        }
    }

    // info dict
    let mut info = BTreeMap::new();
    info.insert("name".to_string(), Bencode::str(title));
    info.insert("piece length".to_string(), Bencode::int(piece_length));
    info.insert("pieces".to_string(), Bencode::bytes(hashes));
    if entries.len() == 1 {
        info.insert("length".to_string(), Bencode::int(sizes[0]));
    } else {
        let files: Vec<Bencode> = entries
            .iter()
            .zip(sizes.iter())
            .map(|((rel, _), sz)| {
                let mut f = BTreeMap::new();
                // BEP 3: `path` is a list of path components, not one string
                // with slashes. libtorrent/qBittorrent reject the string form.
                let parts: Vec<String> = rel
                    .split('/')
                    .filter(|p| !p.is_empty())
                    .map(|p| p.to_string())
                    .collect();
                let parts = if parts.is_empty() { vec![rel.clone()] } else { parts };
                f.insert(
                    "path".to_string(),
                    Bencode::list(parts.into_iter().map(|p| Bencode::str(&p)).collect()),
                );
                f.insert("length".to_string(), Bencode::int(*sz));
                Bencode::Dict(f)
            })
            .collect();
        info.insert("files".to_string(), Bencode::list(files));
    }
    let info_benc = Bencode::Dict(info);
    let info_bencoded = bencode::encode(&info_benc);
    let mut ih = Sha1::new();
    ih.update(&info_bencoded);
    let info_hash = hex::encode(ih.finalize());

    // meta dict
    let mut meta = BTreeMap::new();
    if !trackers.is_empty() {
        meta.insert("announce".to_string(), Bencode::str(&trackers[0]));
        let announce_list: Vec<Bencode> = trackers
            .iter()
            .map(|t| Bencode::list(vec![Bencode::str(t)]))
            .collect();
        meta.insert("announce-list".to_string(), Bencode::list(announce_list));
    }
    if !comment.is_empty() {
        meta.insert("comment".to_string(), Bencode::str(comment));
    }
    if let Some(urls) = url_list {
        if !urls.is_empty() {
            meta.insert(
                "url-list".to_string(),
                Bencode::list(urls.iter().map(|u| Bencode::str(u)).collect()),
            );
        }
    }
    meta.insert("info".to_string(), info_benc);
    let file_bytes = bencode::encode(&Bencode::Dict(meta));
    Ok((file_bytes, info_hash))
}

/// Percent-encode per Python `urllib.parse.quote(s, safe)`: unreserved
/// `A-Za-z0-9_.-~` plus the `safe` characters are kept, everything else is
/// `%XX`-encoded.
fn quote(s: &str, safe: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric()
            || b == b'_'
            || b == b'.'
            || b == b'-'
            || b == b'~'
            || safe.as_bytes().contains(&b)
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Percent-encode a URL path component (safe='/'), matching the original's
/// `urllib.parse.quote(s)` default. Used for web-seed URLs.
pub fn quote_path(s: &str) -> String {
    quote(s, "/")
}

/// Build `host:port` peer hints for an explicit host (pure, testable).
fn peer_hints_for_host(host: &str, port: u16) -> Vec<String> {
    vec![format!("{host}:{port}")]
}

/// LAN/local `host:port` peer hints for a running seeder. Uses `primary_lan_ip`
/// (192.168.* preferred, then 10.*, then the first non-link-local address) and
/// falls back to loopback when no LAN address is available. Local clients and
/// qBittorrent on the same machine/LAN can connect directly without router
/// port-forwarding or hairpin NAT through the external address.
pub fn peer_hints_for_port(port: u16) -> Vec<String> {
    peer_hints_for_host(&crate::platform::primary_lan_ip(), port)
}

/// Build web-seed URLs for an explicit host (pure, testable).
fn web_seed_hints_for_host(host: &str, files: &[String], port: u16) -> Vec<String> {
    if files.len() == 1 {
        vec![format!(
            "http://{host}:{port}/{}",
            quote_path(&files[0])
        )]
    } else {
        vec![format!("http://{host}:{port}/")]
    }
}

/// LAN/local web-seed URLs for `ws=` magnet hints: a file URL for a single
/// file, a root URL for multi-file packs (BEP 12). The file name is
/// percent-encoded like `_save_webseed_torrent` does.
pub fn web_seed_hints_for_port(files: &[String], port: u16) -> Vec<String> {
    web_seed_hints_for_host(&crate::platform::primary_lan_ip(), files, port)
}

/// Build a magnet link. `dn` uses quote with safe='/', `tr` with safe=''.
pub fn magnet_link(info_hash: &str, title: &str, trackers: &[String]) -> String {
    magnet_link_with_hints(info_hash, title, trackers, &[], &[])
}

/// Build a magnet link with libtorrent/qBittorrent-compatible hints:
/// `x.pe=<ip:port>` direct peer addresses (BEP 9 magnet extension) and
/// `ws=<web-seed-url>` web seeds. Both make local/LAN transfers work without
/// relying on tracker-returned external NAT addresses (hairpin NAT often fails
/// on the same machine).
pub fn magnet_link_with_hints(
    info_hash: &str,
    title: &str,
    trackers: &[String],
    peer_hints: &[String],
    web_seeds: &[String],
) -> String {
    let mut parts = vec![
        format!("xt=urn:btih:{}", info_hash.trim().to_lowercase()),
        format!("dn={}", quote(title, "/")),
    ];
    for t in trackers {
        parts.push(format!("tr={}", quote(t, "")));
    }
    for p in peer_hints {
        // libtorrent/qBittorrent do NOT percent-decode `x.pe` values (empirically
        // verified against libtorrent-rasterbar 2.1.3: `x.pe=host%3Aport` parses
        // to zero peers, raw `x.pe=host:port` works). Keep the colon literal.
        parts.push(format!("x.pe={}", quote(p, ":")));
    }
    for w in web_seeds {
        parts.push(format!("ws={}", quote(w, "")));
    }
    format!("magnet:?{}", parts.join("&"))
}

/// Re-bencode an existing `.torrent` with a top-level `url-list`; the info dict
/// is untouched, so the info-hash is identical.
pub fn torrent_with_url_list(blob: &[u8], urls: &[String]) -> Result<Vec<u8>, String> {
    let (top, _) = bencode::decode_at(blob, 0)?;
    let Bencode::Dict(mut map) = top else {
        return Err("not a torrent file".to_string());
    };
    if !map.contains_key("info") {
        return Err("not a torrent file".to_string());
    }
    map.insert(
        "url-list".to_string(),
        Bencode::list(urls.iter().map(|u| Bencode::str(u)).collect()),
    );
    Ok(bencode::encode(&Bencode::Dict(map)))
}

/// Re-encode a `.torrent` whose `info` value was double-bencoded into a byte
/// string; the info bytes are untouched, so the info-hash is unchanged.
/// Repairs only when `want_hash` (if given) matches. Returns true when the
/// file was rewritten.
pub fn repair_torrent_file(path: &Path, want_hash: &str) -> Result<bool, String> {
    let Ok(blob) = std::fs::read(path) else {
        return Ok(false);
    };
    let Ok((top, _)) = bencode::decode_at(&blob, 0) else {
        return Ok(false);
    };
    let Bencode::Dict(mut map) = top else {
        return Ok(false);
    };
    if !map.contains_key("info") {
        return Ok(false);
    }
    let info = map.get("info").cloned();
    let info_bytes: Vec<u8> = match info {
        Some(Bencode::Bytes(b)) => b,
        _ => return Ok(false),
    };
    let (inner, _) = match bencode::decode_at(&info_bytes, 0) {
        Ok(v) => v,
        Err(_) => return Ok(false),
    };
    if !matches!(inner, Bencode::Dict(_)) {
        return Ok(false);
    }
    if !want_hash.trim().is_empty() {
        let mut h = Sha1::new();
        h.update(&info_bytes);
        if hex::encode(h.finalize()) != want_hash.trim().to_lowercase() {
            return Ok(false);
        }
    }
    map.insert("info".to_string(), inner);
    std::fs::write(path, bencode::encode(&Bencode::Dict(map))).map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cancel support: the progress callback returning `false` aborts the
    /// build (the "Create torrent…" dialog Cancel button).
    #[test]
    fn build_torrent_cancel_aborts() {
        let dir = std::env::temp_dir().join("bm_cancel_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("c.basalt");
        std::fs::write(&f, vec![1u8; 64 * 1024]).unwrap();
        let entries = vec![("c.basalt".to_string(), f)];
        let pl = 16 * 1024;
        let mut seen = 0usize;
        let res = build_torrent(
            &entries,
            "c",
            pl,
            &[],
            "",
            None,
            Some(&mut |done: usize| -> bool {
                seen = done;
                done < 2
            }),
        );
        assert!(res.is_err(), "cancel must abort the build");
        assert_eq!(seen, 2);
        // Without a cancel the same build succeeds.
        let ok = build_torrent(&entries, "c", pl, &[], "", None, None);
        assert!(ok.is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn piece_length_clamped() {
        assert_eq!(torrent_piece_length(0), 1024 * 1024);
        assert_eq!(torrent_piece_length(1500), 1024 * 1024);
        // 1500*1024 pieces target ~1024 -> pow2 -> clamped to >=1MiB
        assert_eq!(torrent_piece_length(16 * 1024 * 1024 * 1500), 16 * 1024 * 1024);
    }

    #[test]
    fn magnet_encodes() {
        let m = magnet_link(
            "ABC123",
            "My Model",
            &["udp://tracker.example:1337/announce".to_string()],
        );
        assert!(m.starts_with("magnet:?xt=urn:btih:abc123&dn="));
        assert!(m.contains("&tr=udp%3A%2F%2Ftracker.example%3A1337%2Fannounce"));
    }

    #[test]
    fn magnet_peer_hint_keeps_literal_colon_for_libtorrent() {
        let m = magnet_link_with_hints(
            "abc123",
            "x",
            &[],
            &["192.168.1.5:6881".to_string()],
            &["http://192.168.1.5:8081/model.basalt".to_string()],
        );
        // libtorrent parses x.pe literally: percent-encoded colon yields 0 peers.
        assert!(m.contains("&x.pe=192.168.1.5:6881"), "got {m}");
        assert!(m.contains("&ws=http%3A%2F%2F192.168.1.5%3A8081%2Fmodel.basalt"));
    }

    #[test]
    fn root_peer_and_webseed_hints_use_wire_order_lan_host() {
        // Regression for the byte-order bug that produced `1.0.0.127` hints:
        // the advertised LAN host must stay in wire octet order on every root
        // peer/web-seed hint and in the resulting magnet.
        let host = "192.168.17.224";
        assert_eq!(
            peer_hints_for_host(host, 36635),
            vec!["192.168.17.224:36635".to_string()]
        );
        assert_eq!(
            web_seed_hints_for_host(host, &["Qwen3.8-FN-UD-IQ3_XXS.basalt".to_string()], 34681),
            vec!["http://192.168.17.224:34681/Qwen3.8-FN-UD-IQ3_XXS.basalt".to_string()]
        );
        // Multi-file packs use a root web-seed URL (BEP 12).
        assert_eq!(
            web_seed_hints_for_host(
                host,
                &["pack-01.basalt".to_string(), "pack-02.basalt".to_string()],
                8081,
            ),
            vec!["http://192.168.17.224:8081/".to_string()]
        );
        let m = magnet_link_with_hints(
            "4a39fe6a525bdb7be8eeabca98a05f30eb32cca5",
            "Qwen",
            &[],
            &peer_hints_for_host(host, 36635),
            &web_seed_hints_for_host(
                host,
                &["Qwen3.8-FN-UD-IQ3_XXS.basalt".to_string()],
                34681,
            ),
        );
        assert!(m.contains("&x.pe=192.168.17.224:36635"), "got {m}");
        assert!(
            m.contains("&ws=http%3A%2F%2F192.168.17.224%3A34681%2FQwen3.8-FN-UD-IQ3_XXS.basalt"),
            "got {m}"
        );
        assert!(!m.contains("1.0.0.127") && !m.contains("224.17.168.192"), "got {m}");

        // Production helpers resolve the live primary LAN host and use it on
        // both x.pe and ws hints.
        let live_host = crate::platform::primary_lan_ip();
        assert_eq!(
            peer_hints_for_port(6881),
            vec![format!("{live_host}:6881")]
        );
        assert_eq!(
            web_seed_hints_for_port(&["Gemma-4-31B-it-NVFP4-F8.basalt".to_string()], 8081),
            vec![format!(
                "http://{live_host}:8081/Gemma-4-31B-it-NVFP4-F8.basalt"
            )]
        );
    }

    #[test]
    fn build_single_file_torrent() {
        let dir = std::env::temp_dir().join("bm_torrent_test_single");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("data.basalt");
        let payload: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&f, &payload).unwrap();

        let pl = torrent_piece_length(payload.len() as i64);
        let (bytes, info_hash) =
            build_torrent(&[("data.basalt".to_string(), f.clone())], "data", pl, &[], "", None, None)
                .unwrap();
        // info-hash is 40 hex chars (sha1).
        assert_eq!(info_hash.len(), 40);
        // Decode the torrent and check the info dict.
        let (top, _) = bencode::decode_at(&bytes, 0).unwrap();
        let map = top.as_dict().unwrap();
        let info = map.get("info").unwrap().as_dict().unwrap();
        assert_eq!(info.get("name").unwrap().as_str().unwrap(), "data");
        assert_eq!(info.get("length").unwrap().as_int(), Some(1000));
        assert!(info.get("pieces").unwrap().as_bytes().unwrap().len() == 20); // 1 piece

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_multi_file_torrent_has_files_list() {
        let dir = std::env::temp_dir().join("bm_torrent_test_multi");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("p1.basalt");
        let f2 = dir.join("p2.basalt");
        std::fs::write(&f1, vec![7u8; 500]).unwrap();
        std::fs::write(&f2, vec![9u8; 500]).unwrap();
        let pl = torrent_piece_length(1000);
        let entries = vec![
            ("pack-01.basalt".to_string(), f1),
            ("sub/pack-02.basalt".to_string(), f2),
        ];
        let (bytes, _hash) = build_torrent(
            &entries,
            "pack",
            pl,
            &["http://t/announce".to_string()],
            "c",
            None,
            None,
        )
        .unwrap();
        let (top, _) = bencode::decode_at(&bytes, 0).unwrap();
        let map = top.as_dict().unwrap();
        assert_eq!(map.get("announce").unwrap().as_str().unwrap(), "http://t/announce");
        let info = map.get("info").unwrap().as_dict().unwrap();
        let files = info.get("files").unwrap().as_list().unwrap();
        assert_eq!(files.len(), 2);
        // BEP 3: each `path` is a list of components, not a single string.
        let f0 = files[0].as_dict().unwrap();
        let p0: Vec<String> = f0.get("path").unwrap().as_list().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(p0, vec!["pack-01.basalt".to_string()]);
        let f1 = files[1].as_dict().unwrap();
        let p1: Vec<String> = f1.get("path").unwrap().as_list().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(p1, vec!["sub".to_string(), "pack-02.basalt".to_string()]);
        assert!(info.get("length").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
