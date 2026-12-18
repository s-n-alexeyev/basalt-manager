//! BitTorrent UDP tracker protocol (connect + announce), HTTP announce URL
//! building, and an async UDP announce flow. Mirrors `_udp_tracker_*`,
//! `_http_announce_url` and `_pct_encode`. All wire formats are big-endian.

use std::net::Ipv4Addr;

/// UDP tracker connect magic (BE constant).
const UDP_TRACKER_MAGIC: u64 = 0x041727198AA3BA98;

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

/// Split a URL into (scheme, netloc, path). Minimal parser for tracker URLs.
fn split_url(base: &str) -> Option<(String, String, String)> {
    let (scheme, rest) = base.split_once("://")?;
    let (netloc, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    Some((scheme.to_string(), netloc.to_string(), path.to_string()))
}

/// Build an HTTP tracker announce URL. Returns "" when the base has no host.
pub fn http_announce_url(
    base: &str,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
    port: u16,
    uploaded: u64,
    event: &str,
) -> String {
    let Some((scheme, netloc, path)) = split_url(base) else {
        return String::new();
    };
    if netloc.is_empty() {
        return String::new();
    }
    let path = if path.is_empty() { "/announce" } else { path.as_str() };
    let query = format!(
        "info_hash={}&peer_id={}&port={}&uploaded={}&downloaded=0&left=0&compact=1&event={}",
        pct_encode(info_hash),
        pct_encode(peer_id),
        port,
        uploaded,
        event
    );
    format!("{scheme}://{netloc}{path}?{query}")
}

fn random_transaction() -> u32 {
    use rand::Rng;
    rand::thread_rng().gen_range(0..u32::MAX)
}

/// Parse a `udp://host:port` (or `host:port`) tracker URL into (host, port).
/// Hostname resolution (DNS) is left to the caller (`lookup_host`).
pub fn parse_tracker_url(url: &str) -> Option<(String, u16)> {
    let stripped = url.strip_prefix("udp://").unwrap_or(url);
    let (host, port) = stripped.split_once(':')?;
    let host = host.trim().to_string();
    let port: u16 = port.trim().parse().ok()?;
    if host.is_empty() {
        return None;
    }
    Some((host, port))
}

/// Run a full UDP tracker connect + announce, returning the response.
/// `event`: 0=none, 1=completed, 2=started, 3=stopped.
pub async fn udp_announce(
    tracker_url: &str,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
    port: u16,
    downloaded: u64,
    left: u64,
    uploaded: u64,
    event: u32,
    timeout_secs: u64,
) -> Result<AnnounceResponse, String> {
    let (host, tracker_port) = parse_tracker_url(tracker_url).ok_or_else(|| "invalid tracker URL".to_string())?;
    let mut addrs = tokio::net::lookup_host((host.as_str(), tracker_port))
        .await
        .map_err(|e| e.to_string())?;
    let addr = addrs
        .next()
        .ok_or_else(|| "tracker host not found".to_string())?;
    let socket = tokio::net::UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|e| e.to_string())?;
    let timeout = std::time::Duration::from_secs(timeout_secs);

    // Connect.
    let txn = random_transaction();
    socket
        .send_to(&udp_connect_request(txn), addr)
        .await
        .map_err(|e| e.to_string())?;
    let mut buf = [0u8; 64];
    let conn_id = loop {
        let recv = tokio::time::timeout(timeout, socket.recv(&mut buf)).await;
        match recv {
            Ok(Ok(n)) => {
                if let Some(cid) = udp_connect_response(&buf[..n], txn) {
                    break cid;
                }
            }
            Ok(Err(e)) => return Err(e.to_string()),
            Err(_) => return Err("tracker connect timeout".to_string()),
        }
    };

    // Announce.
    let txn2 = random_transaction();
    let key = random_transaction() as i32;
    let req = udp_announce_request(
        conn_id, txn2, info_hash, peer_id, downloaded, left, uploaded, event, port, key,
    );
    socket
        .send_to(&req, addr)
        .await
        .map_err(|e| e.to_string())?;
    let mut buf = [0u8; 1500];
    let recv = tokio::time::timeout(timeout, socket.recv(&mut buf)).await;
    match recv {
        Ok(Ok(n)) => udp_announce_response(&buf[..n], txn2).ok_or_else(|| "bad announce response".to_string()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("tracker announce timeout".to_string()),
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
            "started",
        );
        assert!(url.starts_with("http://tracker.example:80/announce?info_hash=%AA"));
        assert!(url.contains("&port=6881&uploaded=0&downloaded=0&left=0&compact=1&event=started"));
    }

    #[test]
    fn http_announce_default_path() {
        let url = http_announce_url("http://tracker.example", &[0u8; 20], &[0u8; 20], 1, 0, "none");
        assert!(url.contains("://tracker.example/announce?"));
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
        assert_eq!(parse_tracker_url("not a url"), None);
        assert_eq!(parse_tracker_url("udp://host:notaport"), None);
    }
}
