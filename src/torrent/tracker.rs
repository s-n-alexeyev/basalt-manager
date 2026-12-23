//! BitTorrent UDP tracker protocol (connect + announce), HTTP(S) announce
//! (URL building + fetch + response parsing), and an async UDP announce flow.
//! Mirrors `_udp_tracker_*`, `_http_announce_url`, `_http_announce` and
//! `_pct_encode`. All wire formats are big-endian.

use std::net::Ipv4Addr;

use super::bencode::{decode as bdecode, Bencode};
use super::dht::compact_peers;

/// UDP tracker connect magic (BEP 15, BE constant). The Python original
/// carried a corrupted value (`0x041727198AA3BA98`) that no real tracker
/// accepts; this is the protocol constant used by libtorrent/qBittorrent.
const UDP_TRACKER_MAGIC: u64 = 0x41727101980;

/// Parsed announce response.
#[derive(Debug, Clone, Default)]
pub struct AnnounceResponse {
    pub interval: u32,
    pub leechers: u32,
    pub seeds: u32,
    pub peers: Vec<(Ipv4Addr, u16)>,
}

fn be_u32(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

fn rd_u32(data: &[u8], off: usize) -> Option<u32> {
    let mut b = [0u8; 4];
    b.copy_from_slice(data.get(off..off + 4)?);
    Some(u32::from_be_bytes(b))
}

/// Connect request: magic + action(0) + transaction.
pub fn udp_connect_request(transaction: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&UDP_TRACKER_MAGIC.to_be_bytes());
    out.extend_from_slice(&be_u32(0));
    out.extend_from_slice(&be_u32(transaction));
    out
}

/// Parse a connect response; returns the connection id.
pub fn udp_connect_response(data: &[u8], transaction: u32) -> Option<u64> {
    if data.len() < 16 {
        return None;
    }
    let action = rd_u32(data, 0)?;
    let txn = rd_u32(data, 4)?;
    if action != 0 || txn != transaction {
        return None;
    }
    let mut b = [0u8; 8];
    b.copy_from_slice(data.get(8..16)?);
    Some(u64::from_be_bytes(b))
}

/// Announce request (98 bytes, big-endian).
#[allow(clippy::too_many_arguments)]
pub fn udp_announce_request(
    conn_id: u64,
    transaction: u32,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
    downloaded: u64,
    left: u64,
    uploaded: u64,
    event: u32,
    port: u16,
    key: i32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(98);
    out.extend_from_slice(&conn_id.to_be_bytes());
    out.extend_from_slice(&be_u32(1)); // action = announce
    out.extend_from_slice(&be_u32(transaction));
    out.extend_from_slice(info_hash);
    out.extend_from_slice(peer_id);
    out.extend_from_slice(&downloaded.to_be_bytes());
    out.extend_from_slice(&left.to_be_bytes());
    out.extend_from_slice(&uploaded.to_be_bytes());
    out.extend_from_slice(&be_u32(event));
    out.extend_from_slice(&be_u32(0)); // IP address = 0 (default)
    out.extend_from_slice(&key.to_be_bytes());
    out.extend_from_slice(&(-1i32).to_be_bytes()); // num_want = -1 (default)
    out.extend_from_slice(&port.to_be_bytes());
    out
}

/// Parse an announce response (action + transaction + interval + leechers +
/// seeds + compact peer list).
pub fn udp_announce_response(data: &[u8], transaction: u32) -> Option<AnnounceResponse> {
    if data.len() < 20 {
        return None;
    }
    let action = rd_u32(data, 0)?;
    let txn = rd_u32(data, 4)?;
    let interval = rd_u32(data, 8)?;
    let leechers = rd_u32(data, 12)?;
    let seeds = rd_u32(data, 16)?;
    if action != 1 || txn != transaction {
        return None;
    }
    let rest = &data[20..];
    let mut peers = Vec::new();
    let mut i = 0;
    while i + 6 <= rest.len() {
        let ip = Ipv4Addr::new(rest[i], rest[i + 1], rest[i + 2], rest[i + 3]);
        let port = u16::from_be_bytes([rest[i + 4], rest[i + 5]]);
        peers.push((ip, port));
        i += 6;
    }
    Some(AnnounceResponse {
        interval,
        leechers,
        seeds,
        peers,
    })
}

/// Percent-encode raw bytes (every byte as %XX), for HTTP announce query values.
pub fn pct_encode(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len() * 3);
    for b in raw {
        out.push_str(&format!("%{b:02X}"));
    }
    out
}

/// Split a URL into (scheme, netloc, path, query). Minimal parser for tracker
/// URLs; the query is preserved so passkeys and other pre-existing parameters
/// survive (`http://host/announce.php?passkey=…`).
fn split_url(base: &str) -> Option<(String, String, String, String)> {
    let (scheme, rest) = base.split_once("://")?;
    let (netloc, path_query) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (path, query) = match path_query.find('?') {
        Some(i) => (&path_query[..i], &path_query[i + 1..]),
        None => (path_query, ""),
    };
    Some((
        scheme.to_string(),
        netloc.to_string(),
        path.to_string(),
        query.to_string(),
    ))
}

/// Build an HTTP tracker announce URL with explicit `downloaded`/`left`
/// counts (BEP 3 leecher announcements need real remaining bytes; seeders use
/// zero). Returns "" when the base has no host. `key` is the stable per-torrent
/// tracker key; an existing query in `base` is preserved and joined with `&`.
#[allow(clippy::too_many_arguments)]
pub fn http_announce_url_full(
    base: &str,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
    port: u16,
    uploaded: u64,
    downloaded: u64,
    left: u64,
    key: i32,
    event: &str,
) -> String {
    let Some((scheme, netloc, path, query)) = split_url(base) else {
        return String::new();
    };
    if netloc.is_empty() {
        return String::new();
    }
    let path = if path.is_empty() { "/announce" } else { path.as_str() };
    let existing = query;
    let mut query = format!(
        "info_hash={}&peer_id={}&port={}&uploaded={}&downloaded={}&left={}&compact=1&key={}&event={}",
        pct_encode(info_hash),
        pct_encode(peer_id),
        port,
        uploaded,
        downloaded,
        left,
        key,
        event
    );
    if !existing.is_empty() {
        query = format!("{existing}&{query}");
    }
    format!("{scheme}://{netloc}{path}?{query}")
}

/// Build an HTTP tracker announce URL (seeder legacy signature: downloaded and
/// left are zero). Returns "" when the base has no host.
pub fn http_announce_url(
    base: &str,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
    port: u16,
    uploaded: u64,
    key: i32,
    event: &str,
) -> String {
    http_announce_url_full(base, info_hash, peer_id, port, uploaded, 0, 0, key, event)
}

/// Fetch an HTTP(S) tracker announce and parse the bencoded response.
/// `event`: "started" / "stopped" / "none" (regular). The original uses a raw
/// socket with manual HTTP parsing; here it goes through reqwest.
pub async fn http_announce(
    tracker_url: &str,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
    port: u16,
    uploaded: u64,
    key: i32,
    event: &str,
    timeout_secs: u64,
) -> Result<AnnounceResponse, String> {
    http_announce_full(
        tracker_url, info_hash, peer_id, port, uploaded, 0, 0, key, event, timeout_secs,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn http_announce_full(
    tracker_url: &str,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
    port: u16,
    uploaded: u64,
    downloaded: u64,
    left: u64,
    key: i32,
    event: &str,
    timeout_secs: u64,
) -> Result<AnnounceResponse, String> {
    let url = http_announce_url_full(
        tracker_url,
        info_hash,
        peer_id,
        port,
        uploaded,
        downloaded,
        left,
        key,
        event,
    );
    if url.is_empty() {
        return Err("invalid HTTP tracker URL".to_string());
    }
    let client = reqwest::Client::builder()
        .user_agent("basalt-manager")
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let body = resp.bytes().await.map_err(|e| e.to_string())?;
    parse_announce_response(&body)
}

/// Parse a bencoded tracker announce response (HTTP trackers). Mirrors the
/// response handling of `_http_poll`: `failure reason` is an error, otherwise
/// interval / leechers / seeds / peers.
pub fn parse_announce_response(data: &[u8]) -> Result<AnnounceResponse, String> {
    let decoded = bdecode(data)?;
    let map = decoded.as_dict().ok_or_else(|| "announce: not a dict".to_string())?;
    if let Some(reason) = map.get("failure reason").and_then(|v| v.as_str()) {
        return Err(reason.to_string());
    }
    let mut resp = AnnounceResponse::default();
    if let Some(i) = map.get("interval").and_then(|v| v.as_int()) {
        resp.interval = i.max(0) as u32;
    }
    if let Some(l) = map.get("leechers").and_then(|v| v.as_int()) {
        resp.leechers = l.max(0) as u32;
    }
    if let Some(s) = map.get("seeds").and_then(|v| v.as_int()) {
        resp.seeds = s.max(0) as u32;
    }
    if let Some(peers) = map.get("peers") {
        resp.peers = parse_announce_peers(peers);
    }
    Ok(resp)
}

/// Decode the `peers` field: a compact binary string (6 bytes each) or a list
/// of `{ip, port}` dicts.
fn parse_announce_peers(peers: &Bencode) -> Vec<(Ipv4Addr, u16)> {
    if let Some(raw) = peers.as_bytes() {
        return compact_peers(raw);
    }
    let mut out = Vec::new();
    if let Some(list) = peers.as_list() {
        for item in list {
            if let Some(obj) = item.as_dict() {
                let ip = obj
                    .get("ip")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<Ipv4Addr>().ok());
                let port = obj.get("port").and_then(|v| v.as_int()).unwrap_or(0);
                if let Some(ip) = ip {
                    if port > 0 && port <= u16::MAX as i64 {
                        out.push((ip, port as u16));
                    }
                }
            }
        }
    }
    out
}

fn random_transaction() -> u32 {
    use rand::Rng;
    rand::thread_rng().gen_range(0..u32::MAX)
}

/// Parse a `udp://host:port/announce` (or bare `host:port`) tracker URL into
/// (host, port). The path/query is ignored, and bracketed IPv6 literals are
/// supported. Hostname resolution (DNS) is left to the caller.
pub fn parse_tracker_url(url: &str) -> Option<(String, u16)> {
    let stripped = url
        .strip_prefix("udp://")
        .or_else(|| url.strip_prefix("udp4://"))
        .unwrap_or(url);
    // Authority = everything before the first '/' or '?'.
    let authority = stripped.split(['/', '?']).next().unwrap_or(stripped);
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        let port: u16 = tail.strip_prefix(':')?.parse().ok()?;
        if host.is_empty() || port == 0 {
            return None;
        }
        return Some((format!("[{host}]"), port));
    }
    let (host, port) = authority.rsplit_once(':')?;
    let host = host.trim().to_string();
    let port: u16 = port.trim().parse().ok()?;
    if host.is_empty() || port == 0 {
        return None;
    }
    Some((host, port))
}

/// Parse a UDP announce datagram, including the BEP 15 error response
/// (action 3 + failure string).
pub fn udp_announce_result(data: &[u8], transaction: u32) -> Result<AnnounceResponse, String> {
    if data.len() < 8 {
        return Err("bad announce response".to_string());
    }
    let action = rd_u32(data, 0).ok_or_else(|| "bad announce response".to_string())?;
    let txn = rd_u32(data, 4).ok_or_else(|| "bad announce response".to_string())?;
    if txn != transaction {
        return Err("bad announce transaction".to_string());
    }
    if action == 3 {
        let msg = data
            .get(8..)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        return Err(if msg.is_empty() {
            "tracker error".to_string()
        } else {
            msg
        });
    }
    udp_announce_response(data, transaction).ok_or_else(|| "bad announce response".to_string())
}

/// Run a full UDP tracker connect + announce, returning the response.
/// `event`: 0=none, 1=completed, 2=started, 3=stopped. `key` is the stable
/// per-seeder tracker key. Requests are re-sent every 5 s until `timeout_secs`
/// elapses (BEP 15 retransmission).
pub async fn udp_announce(
    tracker_url: &str,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
    port: u16,
    downloaded: u64,
    left: u64,
    uploaded: u64,
    event: u32,
    key: i32,
    timeout_secs: u64,
) -> Result<AnnounceResponse, String> {
    let (host, tracker_port) =
        parse_tracker_url(tracker_url).ok_or_else(|| "invalid tracker URL".to_string())?;
    let mut addrs = tokio::net::lookup_host((host.as_str(), tracker_port))
        .await
        .map_err(|e| e.to_string())?;
    let addr = addrs
        .next()
        .ok_or_else(|| "tracker host not found".to_string())?;
    let socket = tokio::net::UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|e| e.to_string())?;
    let total = std::time::Duration::from_secs(timeout_secs.max(1));
    let resend = std::time::Duration::from_secs(5).min(total);

    // Connect (retransmit until the connection id arrives).
    let txn = random_transaction();
    let start = std::time::Instant::now();
    let conn_id = 'connect: loop {
        socket
            .send_to(&udp_connect_request(txn), addr)
            .await
            .map_err(|e| e.to_string())?;
        let mut buf = [0u8; 64];
        loop {
            let remaining = total.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err("tracker connect timeout".to_string());
            }
            match tokio::time::timeout(remaining.min(resend), socket.recv(&mut buf)).await {
                Ok(Ok(n)) => {
                    if let Some(cid) = udp_connect_response(&buf[..n], txn) {
                        break 'connect cid;
                    }
                }
                Ok(Err(e)) => return Err(e.to_string()),
                Err(_) => {
                    if start.elapsed() >= total {
                        return Err("tracker connect timeout".to_string());
                    }
                    continue 'connect;
                }
            }
        }
    };

    // Announce (retransmit until a matching response arrives).
    let txn2 = random_transaction();
    let req = udp_announce_request(
        conn_id,
        txn2,
        info_hash,
        peer_id,
        downloaded,
        left,
        uploaded,
        event,
        port,
        key,
    );
    let start = std::time::Instant::now();
    'announce: loop {
        socket
            .send_to(&req, addr)
            .await
            .map_err(|e| e.to_string())?;
        let mut buf = [0u8; 1500];
        loop {
            let remaining = total.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err("tracker announce timeout".to_string());
            }
            match tokio::time::timeout(remaining.min(resend), socket.recv(&mut buf)).await {
                Ok(Ok(n)) => {
                    let parsed = udp_announce_result(&buf[..n], txn2);
                    // A non-matching transaction is another tracker packet;
                    // keep waiting until the deadline.
                    if !matches!(&parsed, Err(e) if e == "bad announce transaction") {
                        return parsed;
                    }
                }
                Ok(Err(e)) => return Err(e.to_string()),
                Err(_) => {
                    if start.elapsed() >= total {
                        return Err("tracker announce timeout".to_string());
                    }
                    continue 'announce;
                }
            }
        }
    }
}

/// Transport-agnostic tracker announce (UDP or HTTP(S)). `event` is the BEP 3
/// numeric code: 0=none, 1=completed, 2=started, 3=stopped. Reports real
/// `downloaded`/`left`/`uploaded` counts so leecher announces are correct.
#[allow(clippy::too_many_arguments)]
pub async fn announce_tracker(
    tracker_url: &str,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
    port: u16,
    uploaded: u64,
    downloaded: u64,
    left: u64,
    event: u32,
    key: i32,
    timeout_secs: u64,
) -> Result<AnnounceResponse, String> {
    if tracker_url.starts_with("udp://") || tracker_url.starts_with("udp4://") {
        udp_announce(
            tracker_url,
            info_hash,
            peer_id,
            port,
            downloaded,
            left,
            uploaded,
            event,
            key,
            timeout_secs,
        )
        .await
    } else if tracker_url.starts_with("http://") || tracker_url.starts_with("https://") {
        let event_str = match event {
            1 => "completed",
            2 => "started",
            3 => "stopped",
            _ => "none",
        };
        http_announce_full(
            tracker_url,
            info_hash,
            peer_id,
            port,
            uploaded,
            downloaded,
            left,
            key,
            event_str,
            timeout_secs,
        )
        .await
    } else {
        Err("unsupported tracker scheme".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_request_format() {
        let req = udp_connect_request(0x1234);
        assert_eq!(req.len(), 16);
        assert_eq!(&req[0..8], &UDP_TRACKER_MAGIC.to_be_bytes());
        // BEP 15 protocol id, big-endian: 00 00 04 17 27 10 19 80.
        assert_eq!(&req[0..8], &[0x00, 0x00, 0x04, 0x17, 0x27, 0x10, 0x19, 0x80]);
        assert_eq!(&req[8..12], &[0, 0, 0, 0]); // action 0
        assert_eq!(&req[12..16], &0x1234u32.to_be_bytes());
    }

    #[test]
    fn connect_response_roundtrip() {
        let txn = 999u32;
        let conn_id = 0xDEADBEEFCAFEBABEu64;
        let mut resp = Vec::new();
        resp.extend_from_slice(&0u32.to_be_bytes()); // action 0
        resp.extend_from_slice(&txn.to_be_bytes());
        resp.extend_from_slice(&conn_id.to_be_bytes());
        assert_eq!(udp_connect_response(&resp, txn), Some(conn_id));
        assert_eq!(udp_connect_response(&resp, txn + 1), None); // wrong txn
    }

    #[test]
    fn announce_request_length() {
        let req = udp_announce_request(
            1, 2, &[0u8; 20], &[1u8; 20], 100, 200, 50, 0, 6881, 42,
        );
        assert_eq!(req.len(), 98);
    }

    #[test]
    fn announce_response_peers() {
        let txn = 7u32;
        let mut data = Vec::new();
        data.extend_from_slice(&1u32.to_be_bytes()); // action 1
        data.extend_from_slice(&txn.to_be_bytes());
        data.extend_from_slice(&120u32.to_be_bytes()); // interval
        data.extend_from_slice(&3u32.to_be_bytes()); // leechers
        data.extend_from_slice(&5u32.to_be_bytes()); // seeds
        // one peer: 192.168.1.1:6881
        data.extend_from_slice(&[192, 168, 1, 1]);
        data.extend_from_slice(&6881u16.to_be_bytes());
        let r = udp_announce_response(&data, txn).unwrap();
        assert_eq!(r.interval, 120);
        assert_eq!(r.seeds, 5);
        assert_eq!(r.peers.len(), 1);
        assert_eq!(r.peers[0], (Ipv4Addr::new(192, 168, 1, 1), 6881));
    }

    #[test]
    fn http_announce_url_builds() {
        let url = http_announce_url(
            "http://tracker.example:80/announce",
            &[0xAA; 20],
            &[0xBB; 20],
            6881,
            0,
            42,
            "started",
        );
        assert!(url.starts_with("http://tracker.example:80/announce?info_hash=%AA"));
        assert!(url.contains("&port=6881&uploaded=0&downloaded=0&left=0&compact=1&key=42&event=started"));
    }

    #[test]
    fn http_announce_default_path() {
        let url = http_announce_url("http://tracker.example", &[0u8; 20], &[0u8; 20], 1, 0, 7, "none");
        assert!(url.contains("://tracker.example/announce?"));
    }

    #[test]
    fn http_announce_preserves_existing_query() {
        let url = http_announce_url(
            "http://tracker.example/announce.php?passkey=secret",
            &[0xAA; 20],
            &[0xBB; 20],
            6881,
            10,
            42,
            "none",
        );
        assert!(url.starts_with("http://tracker.example/announce.php?passkey=secret&info_hash=%AA"));
        assert!(url.contains("&key=42&event=none"));
    }

    #[test]
    fn parse_announce_response_compact_and_fields() {
        use crate::torrent::bencode::encode;
        let mut peers = Vec::new();
        peers.extend_from_slice(&[10, 0, 0, 1]);
        peers.extend_from_slice(&6881u16.to_be_bytes());
        let mut m = std::collections::BTreeMap::new();
        m.insert("interval".to_string(), Bencode::int(120));
        m.insert("leechers".to_string(), Bencode::int(3));
        m.insert("seeds".to_string(), Bencode::int(7));
        m.insert("peers".to_string(), Bencode::bytes(peers));
        let enc = encode(&Bencode::Dict(m));
        let r = parse_announce_response(&enc).unwrap();
        assert_eq!(r.interval, 120);
        assert_eq!(r.leechers, 3);
        assert_eq!(r.seeds, 7);
        assert_eq!(r.peers, vec![(Ipv4Addr::new(10, 0, 0, 1), 6881)]);
    }

    #[test]
    fn parse_announce_response_failure() {
        use crate::torrent::bencode::encode;
        let mut m = std::collections::BTreeMap::new();
        m.insert("failure reason".to_string(), Bencode::str("too many peers"));
        let enc = encode(&Bencode::Dict(m));
        assert_eq!(parse_announce_response(&enc).unwrap_err(), "too many peers");
    }

    #[test]
    fn parse_announce_response_peer_list() {
        use crate::torrent::bencode::encode;
        let mut p1 = std::collections::BTreeMap::new();
        p1.insert("ip".to_string(), Bencode::str("1.2.3.4"));
        p1.insert("port".to_string(), Bencode::int(7070));
        let mut m = std::collections::BTreeMap::new();
        m.insert("interval".to_string(), Bencode::int(900));
        m.insert("peers".to_string(), Bencode::list(vec![Bencode::Dict(p1)]));
        let enc = encode(&Bencode::Dict(m));
        let r = parse_announce_response(&enc).unwrap();
        assert_eq!(r.interval, 900);
        assert_eq!(r.peers, vec![(Ipv4Addr::new(1, 2, 3, 4), 7070)]);
    }

    #[test]
    fn parse_tracker_url_works() {
        assert_eq!(
            parse_tracker_url("udp://tracker.example:1337"),
            Some(("tracker.example".to_string(), 1337))
        );
        assert_eq!(
            parse_tracker_url("udp://1.2.3.4:1337"),
            Some(("1.2.3.4".to_string(), 1337))
        );
        // The default tracker list carries the `/announce` path.
        assert_eq!(
            parse_tracker_url("udp://tracker.opentrackr.org:1337/announce"),
            Some(("tracker.opentrackr.org".to_string(), 1337))
        );
        assert_eq!(
            parse_tracker_url("udp://[::1]:1337/announce"),
            Some(("[::1]".to_string(), 1337))
        );
        assert_eq!(parse_tracker_url("not a url"), None);
        assert_eq!(parse_tracker_url("udp://host:notaport"), None);
        assert_eq!(parse_tracker_url("udp://host:0"), None);
    }
}
