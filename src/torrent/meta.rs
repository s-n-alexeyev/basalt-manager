//! Magnet URI and `.torrent` metadata parsing (pure Rust, BEP 3/9). Produces
//! the info dictionary/raw bytes, piece hashes, file list and discovery hints
//! (`tr`, `x.pe`, `ws`) used by the minimal downloader and the UI.

use sha1::{Digest, Sha1};

use super::bencode::{decode, decode_at, Bencode};

/// Decoded magnet link fields (magnet links carry no info dict, only the hash).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MagnetInfo {
    pub info_hash: [u8; 20],
    pub info_hash_hex: String,
    /// `dn` display name (percent-decoded; may be empty).
    pub name: String,
    /// `tr` tracker URLs (deduplicated, order preserved).
    pub trackers: Vec<String>,
    /// `x.pe` peer hints as `host:port` (IPv4 or hostname; resolved later).
    pub peer_hints: Vec<String>,
    /// `ws` web-seed URLs.
    pub webseeds: Vec<String>,
    /// The original magnet string (kept for resume/registry).
    pub raw: String,
}

/// One file entry in the `info` dictionary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TorrentFileEntry {
    /// Path joined with `/` (the torrent's path components).
    pub rel: String,
    pub size: u64,
}

/// Decoded torrent metadata.
#[derive(Clone, Debug)]
pub struct TorrentMeta {
    pub name: String,
    pub info_hash: [u8; 20],
    pub info_hash_hex: String,
    /// Exact raw bencoded `info` value (whose SHA-1 is the info hash).
    pub info_raw: Vec<u8>,
    pub piece_length: u64,
    /// One 20-byte SHA-1 per piece.
    pub pieces: Vec<[u8; 20]>,
    pub files: Vec<TorrentFileEntry>,
    pub total: u64,
    pub trackers: Vec<String>,
    pub webseeds: Vec<String>,
}

impl TorrentMeta {
    pub fn piece_count(&self) -> usize {
        self.pieces.len()
    }

    /// Path of a piece in the concatenated data (start offset).
    pub fn piece_offset(&self, index: usize) -> u64 {
        index as u64 * self.piece_length
    }

    /// Length of a piece (last piece is shorter).
    pub fn piece_len(&self, index: usize) -> u64 {
        let start = self.piece_offset(index);
        self.total
            .saturating_sub(start)
            .min(self.piece_length)
    }
}

/// Percent-decode a magnet/URL component (`%XX` → byte), lossy UTF-8 for
/// display (torrent info dicts use raw bytes; magnet names are UTF-8).
pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Decode a 32-character RFC 4648 base32 BTIH (magnet links may use base32
/// instead of 40-char hex). Returns the 20 info-hash bytes.
pub fn base32_decode_sha1(s: &str) -> Option<[u8; 20]> {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let s = s.trim_end_matches('=');
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 20];
    let mut buf: u32 = 0;
    let mut bits = 0u32;
    let mut oi = 0usize;
    for ch in s.bytes() {
        let val = ALPHABET.iter().position(|b| *b == ch.to_ascii_uppercase())? as u32;
        buf = (buf << 5) | val;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            if oi < 20 {
                out[oi] = ((buf >> bits) & 0xff) as u8;
                oi += 1;
            }
        }
    }
    if oi == 20 {
        Some(out)
    } else {
        None
    }
}

/// Parse a 40-char hex or 32-char base32 info-hash.
pub fn parse_info_hash(s: &str) -> Option<[u8; 20]> {
    let t = s.trim();
    if t.len() == 40 {
        let raw = hex::decode(t).ok()?;
        return raw.try_into().ok();
    }
    base32_decode_sha1(t)
}

fn push_unique(vec: &mut Vec<String>, value: String) {
    if !value.is_empty() && !vec.contains(&value) {
        vec.push(value);
    }
}

/// Parse a `magnet:?...` URI. Accepts `xt=urn:btih:...` (hex or base32),
/// `dn`, repeated `tr`, `x.pe` (host:port) and `ws` (web-seed URL).
pub fn parse_magnet(uri: &str) -> Result<MagnetInfo, String> {
    let trimmed = uri.trim();
    let rest = trimmed
        .strip_prefix("magnet:?")
        .or_else(|| trimmed.strip_prefix("MAGNET:?"));
    let Some(rest) = rest else {
        return Err("not a magnet link".to_string());
    };
    let mut hash: Option<[u8; 20]> = None;
    let mut out = MagnetInfo {
        raw: trimmed.to_string(),
        ..Default::default()
    };
    for pair in rest.split('&') {
        if pair.is_empty() {
            continue;
        }
        let Some((key, raw_val)) = pair.split_once('=') else {
            continue;
        };
        let val = percent_decode(raw_val);
        match key.to_ascii_lowercase().as_str() {
            "xt" => {
                if hash.is_none() {
                    let v = val.trim();
                    if let Some(h) = v
                        .strip_prefix("urn:btih:")
                        .or_else(|| v.strip_prefix("URN:BTIH:"))
                    {
                        hash = parse_info_hash(h);
                    }
                }
            }
            "dn" => {
                if out.name.is_empty() {
                    out.name = val;
                }
            }
            "tr" => push_unique(&mut out.trackers, val),
            "ws" => push_unique(&mut out.webseeds, val),
            "x.pe" => {
                let v = val.trim();
                if !v.is_empty() && !out.peer_hints.contains(&v.to_string()) {
                    out.peer_hints.push(v.to_string());
                }
            }
            _ => {}
        }
    }
    let hash = hash.ok_or_else(|| "magnet link has no btih info hash".to_string())?;
    out.info_hash = hash;
    out.info_hash_hex = hex::encode(hash);
    Ok(out)
}

/// Parse `host:port` peer hint (supports bracketed IPv6 literals). Returns the
/// host string and port.
pub fn parse_peer_hint(hint: &str) -> Option<(String, u16)> {
    let h = hint.trim();
    if let Some(rest) = h.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        let port: u16 = tail.strip_prefix(':')?.parse().ok()?;
        if port == 0 {
            return None;
        }
        return Some((host.to_string(), port));
    }
    let (host, port) = h.rsplit_once(':')?;
    let port: u16 = port.trim().parse().ok()?;
    if host.is_empty() || port == 0 {
        return None;
    }
    Some((host.trim().to_string(), port))
}

/// Extract the raw bencoded `info` value from a `.torrent` byte blob. The
/// exact on-disk span is required (re-encoding may reorder keys and change the
/// SHA-1).
pub fn extract_info_raw(torrent_bytes: &[u8]) -> Result<Vec<u8>, String> {
    if torrent_bytes.first() != Some(&b'd') {
        return Err("torrent has no info dict".to_string());
    }
    let mut p = 1;
    while p < torrent_bytes.len() && torrent_bytes[p] != b'e' {
        let (key, after_key) = decode_at(torrent_bytes, p)?;
        let key = key
            .as_str()
            .ok_or_else(|| "torrent has no info dict".to_string())?;
        let (_value, after_value) = decode_at(torrent_bytes, after_key)?;
        if key == "info" {
            return Ok(torrent_bytes[after_key..after_value].to_vec());
        }
        p = after_value;
    }
    Err("torrent has no info dict".to_string())
}

fn parse_info_dict(info: &Bencode, info_raw: &[u8]) -> Result<TorrentMeta, String> {
    let map = info.as_dict().ok_or_else(|| "info is not a dict".to_string())?;
    let name = map
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    // UTF-8 name (lossy) is required by BEP 3; refuse empty to keep a stable
    // display/registry key.
    let name = if name.trim().is_empty() {
        "torrent".to_string()
    } else {
        name
    };
    let piece_length = map
        .get("piece length")
        .and_then(|v| v.as_int())
        .ok_or_else(|| "missing piece length".to_string())?;
    if piece_length <= 0 || piece_length > 256 * 1024 * 1024 {
        return Err("invalid piece length".to_string());
    }
    let pieces_raw = map
        .get("pieces")
        .and_then(|v| v.as_bytes())
        .ok_or_else(|| "missing pieces".to_string())?;
    if pieces_raw.is_empty() || pieces_raw.len() % 20 != 0 {
        return Err("invalid pieces length".to_string());
    }
    let mut pieces = Vec::with_capacity(pieces_raw.len() / 20);
    for chunk in pieces_raw.chunks_exact(20) {
        let mut h = [0u8; 20];
        h.copy_from_slice(chunk);
        pieces.push(h);
    }
    let mut files = Vec::new();
    let mut total = 0u64;
    if let Some(length) = map.get("length").and_then(|v| v.as_int()) {
        if length < 0 {
            return Err("negative length".to_string());
        }
        total = length as u64;
        files.push(TorrentFileEntry {
            rel: name.clone(),
            size: total,
        });
    } else if let Some(list) = map.get("files").and_then(|v| v.as_list()) {
        for item in list {
            let f = item.as_dict().ok_or_else(|| "file entry not a dict".to_string())?;
            let length = f
                .get("length")
                .and_then(|v| v.as_int())
                .ok_or_else(|| "file without length".to_string())?;
            if length < 0 {
                return Err("negative file length".to_string());
            }
            let parts = f
                .get("path")
                .and_then(|v| v.as_list())
                .ok_or_else(|| "file without path".to_string())?;
            let mut comps = Vec::new();
            for p in parts {
                let Some(comp) = p.as_str() else {
                    continue;
                };
                if comp.is_empty() || comp == "." || comp == ".." || comp.contains('/')
                    || comp.contains('\\') || comp.contains('\0')
                {
                    return Err("unsafe path component".to_string());
                }
                comps.push(comp);
            }
            if comps.is_empty() {
                return Err("empty file path".to_string());
            }
            files.push(TorrentFileEntry {
                rel: format!("{}/{}", name, comps.join("/")),
                size: length as u64,
            });
            total = total.saturating_add(length as u64);
        }
    } else {
        return Err("info dict has neither length nor files".to_string());
    }
    if files.is_empty() || total == 0 {
        return Err("empty torrent".to_string());
    }
    let expected_pieces = (total + piece_length as u64 - 1) / piece_length as u64;
    if pieces.len() as u64 != expected_pieces {
        return Err("piece count does not match total size".to_string());
    }
    let mut hasher = Sha1::new();
    hasher.update(info_raw);
    let mut info_hash = [0u8; 20];
    info_hash.copy_from_slice(&hasher.finalize());
    Ok(TorrentMeta {
        name,
        info_hash,
        info_hash_hex: hex::encode(info_hash),
        info_raw: info_raw.to_vec(),
        piece_length: piece_length as u64,
        pieces,
        files,
        total,
        trackers: Vec::new(),
        webseeds: Vec::new(),
    })
}

/// Parse raw info dict bytes (received via ut_metadata or sliced from a
/// `.torrent`) into [`TorrentMeta`] (trackers/webseeds empty until filled by
/// the caller).
pub fn parse_info_raw(info_raw: &[u8]) -> Result<TorrentMeta, String> {
    let (value, _) = decode_at(info_raw, 0)?;
    let mut meta = parse_info_dict(&value, info_raw)?;
    meta.info_raw = info_raw.to_vec();
    Ok(meta)
}

/// Parse a complete `.torrent` file blob.
pub fn parse_torrent_bytes(blob: &[u8]) -> Result<TorrentMeta, String> {
    let (root, _) = decode_at(blob, 0)?;
    let map = root.as_dict().ok_or_else(|| "torrent is not a dict".to_string())?;
    let info_raw = extract_info_raw(blob)?;
    let info_value = decode(&info_raw)?;
    let mut meta = parse_info_dict(&info_value, &info_raw)?;
    if let Some(announce) = map.get("announce").and_then(|v| v.as_str()) {
        push_unique(&mut meta.trackers, announce);
    }
    if let Some(lists) = map.get("announce-list").and_then(|v| v.as_list()) {
        for tier in lists {
            if let Some(items) = tier.as_list() {
                for item in items {
                    if let Some(t) = item.as_str() {
                        push_unique(&mut meta.trackers, t);
                    }
                }
            } else if let Some(t) = tier.as_str() {
                push_unique(&mut meta.trackers, t);
            }
        }
    }
    if let Some(urls) = map.get("url-list") {
        if let Some(s) = urls.as_str() {
            push_unique(&mut meta.webseeds, s);
        } else if let Some(list) = urls.as_list() {
            for u in list {
                if let Some(s) = u.as_str() {
                    push_unique(&mut meta.webseeds, s);
                }
            }
        }
    }
    Ok(meta)
}

/// Build a complete `.torrent` from raw info bytes plus trackers, embedding
/// the exact raw `info` span (so the SHA-1 stays the info hash). Keys are
/// written in bencode-sorted order: `announce`, `announce-list`, `info`.
pub fn torrent_bytes_from_info_raw(info_raw: &[u8], trackers: &[String]) -> Vec<u8> {
    fn append_str(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(s.len().to_string().as_bytes());
        out.push(b':');
        out.extend_from_slice(s.as_bytes());
    }
    let mut out = Vec::new();
    out.push(b'd');
    if let Some(first) = trackers.first() {
        append_str(&mut out, "announce");
        append_str(&mut out, first);
    }
    if !trackers.is_empty() {
        append_str(&mut out, "announce-list");
        out.push(b'l');
        for t in trackers {
            out.push(b'l');
            append_str(&mut out, t);
            out.push(b'e');
        }
        out.push(b'e');
    }
    append_str(&mut out, "info");
    out.extend_from_slice(info_raw);
    out.push(b'e');
    out
}

/// Safe flat destination basename for a torrent file entry (models live flat
/// in `models_dir`): last path component, refusing traversal/absolute names.
pub fn flat_basename(rel: &str) -> Option<String> {
    rel.split('/')
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .next_back()
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty() && !s.contains('\0'))
}

/// Staging path (safe relative path below the torrent staging dir): keep the
/// file entry's components but sanitise traversal.
pub fn safe_relative_path(rel: &str) -> Option<std::path::PathBuf> {
    let mut out = std::path::PathBuf::new();
    for comp in rel.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." || comp.contains('\\') || comp.contains('\0') {
            return None;
        }
        out.push(comp);
    }
    if out.as_os_str().is_empty() {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use crate::torrent::bencode::encode;
    use crate::torrent::create::build_torrent;

    #[test]
    fn magnet_parses_hash_name_trackers_hints_and_webseeds() {
        let m = parse_magnet(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=My%20Model&tr=udp%3A%2F%2Ftracker.example%3A1337%2Fannounce&x.pe=192.168.1.5%3A6881&x.pe=127.0.0.1%3A6881&ws=http%3A%2F%2F192.168.1.5%3A8081%2Fmodel.basalt",
        )
        .unwrap();
        assert_eq!(m.info_hash_hex, "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(m.name, "My Model");
        assert_eq!(m.trackers, vec!["udp://tracker.example:1337/announce"]);
        assert_eq!(m.peer_hints.len(), 2);
        assert_eq!(m.webseeds.len(), 1);
    }

    #[test]
    fn magnet_accepts_base32_btih() {
        // SHA1 20 zero bytes encoded base32 = 32 'A's.
        let m = parse_magnet("magnet:?xt=urn:btih:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap();
        assert_eq!(m.info_hash, [0u8; 20]);
    }

    #[test]
    fn magnet_rejects_garbage() {
        assert!(parse_magnet("http://example.com").is_err());
        assert!(parse_magnet("magnet:?dn=x").is_err());
        assert!(parse_magnet("magnet:?xt=urn:btih:zz").is_err());
    }

    #[test]
    fn peer_hint_forms() {
        assert_eq!(parse_peer_hint("192.168.1.5:6881"), Some(("192.168.1.5".into(), 6881)));
        assert_eq!(parse_peer_hint("[::1]:6881"), Some(("::1".into(), 6881)));
        assert_eq!(parse_peer_hint("bad"), None);
        assert_eq!(parse_peer_hint("host:0"), None);
    }

    #[test]
    fn torrent_roundtrip_single_and_multi() {
        let dir = std::env::temp_dir().join("bm_meta_rt");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("a.basalt");
        std::fs::write(&f1, vec![7u8; 200_000]).unwrap();
        let entries = vec![("a.basalt".to_string(), f1)];
        let (blob, hash) =
            build_torrent(&entries, "My Model", 32768, &["udp://t.example:1/announce".into()], "", None, None)
                .unwrap();
        let meta = parse_torrent_bytes(&blob).unwrap();
        assert_eq!(meta.info_hash_hex, hash);
        assert_eq!(meta.name, "My Model");
        assert_eq!(meta.piece_length, 32768);
        assert_eq!(meta.pieces.len(), 7);
        assert_eq!(meta.total, 200_000);
        assert_eq!(meta.files.len(), 1);
        // Single-file torrents carry only `name` (BEP 3), not the source path.
        assert_eq!(meta.files[0].rel, "My Model");
        assert_eq!(meta.trackers, vec!["udp://t.example:1/announce"]);
        // Rebuilt torrent (magnet-only path) hashes to the same info hash.
        let rebuilt = torrent_bytes_from_info_raw(&meta.info_raw, &meta.trackers);
        let meta2 = parse_torrent_bytes(&rebuilt).unwrap();
        assert_eq!(meta2.info_hash_hex, hash);
        assert_eq!(meta2.total, 200_000);
        // parse_info_raw (ut_metadata path) agrees.
        let meta3 = parse_info_raw(&meta.info_raw).unwrap();
        assert_eq!(meta3.info_hash_hex, hash);
        assert_eq!(meta3.pieces.len(), 7);

        // Multi-file path components (BEP 3 list) flatten safely for install.
        let f2 = dir.join("b.basalt");
        std::fs::write(&f2, vec![3u8; 40_000]).unwrap();
        let entries2 = vec![
            ("part1.basalt".to_string(), dir.join("a.basalt")),
            ("part2.basalt".to_string(), f2),
        ];
        let (blob2, hash2) =
            build_torrent(&entries2, "Pack", 32768, &[], "", None, None).unwrap();
        let meta4 = parse_torrent_bytes(&blob2).unwrap();
        assert_eq!(meta4.info_hash_hex, hash2);
        assert_eq!(meta4.files.len(), 2);
        assert_eq!(flat_basename(&meta4.files[0].rel), Some("part1.basalt".to_string()));
        assert_eq!(flat_basename(&meta4.files[1].rel), Some("part2.basalt".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_traversal_and_bad_piece_count() {
        // Build a dict with `..` path.
        use crate::torrent::bencode::encode;
        let mut f = BTreeMap::new();
        f.insert("path".to_string(), Bencode::list(vec![Bencode::str(".."), Bencode::str("x")]));
        f.insert("length".to_string(), Bencode::int(1));
        let mut info = BTreeMap::new();
        info.insert("name".to_string(), Bencode::str("t"));
        info.insert("piece length".to_string(), Bencode::int(16));
        info.insert("pieces".to_string(), Bencode::bytes(vec![0u8; 20]));
        info.insert("files".to_string(), Bencode::list(vec![Bencode::Dict(f)]));
        let raw = encode(&Bencode::Dict(info));
        assert!(parse_info_raw(&raw).is_err());
        // Piece count mismatch (length 100 but only one 32-byte-hash piece).
        let mut info2 = BTreeMap::new();
        info2.insert("name".to_string(), Bencode::str("t"));
        info2.insert("piece length".to_string(), Bencode::int(16));
        info2.insert("pieces".to_string(), Bencode::bytes(vec![0u8; 20]));
        info2.insert("length".to_string(), Bencode::int(100));
        let raw2 = encode(&Bencode::Dict(info2));
        assert!(parse_info_raw(&raw2).is_err());
    }

    #[test]
    fn torrent_only_info_raw_matches_hash() {
        let info = {
            let mut m = BTreeMap::new();
            m.insert("length".to_string(), Bencode::int(100));
            m.insert("name".to_string(), Bencode::str("x"));
            m.insert("piece length".to_string(), Bencode::int(16));
            m.insert("pieces".to_string(), Bencode::bytes(vec![0u8; 140]));
            m
        };
        let enc = encode(&Bencode::Dict(info));
        let meta = parse_info_raw(&enc).unwrap();
        let full = torrent_bytes_from_info_raw(&enc, &[]);
        assert_eq!(parse_torrent_bytes(&full).unwrap().info_hash_hex, meta.info_hash_hex);
    }
}
