//! Local Peer Discovery (LDP): multicast `BT-SEARCH` so seeders on the same
//! LAN find each other directly (faster than tracker/DHT for local peers).
//! Mirrors the original's `_ldp_announce` / `_ldp_readable`. Best effort: if
//! the multicast socket cannot bind (port taken), LDP is simply disabled for
//! this seeder.
//!
//! Note: unlike the original (SO_REUSEADDR/SO_REUSEPORT), this does not set
//! reuse options, so only one seeder per host gets LDP on port 6771; a second
//! seeder's LDP is disabled. Acceptable for a best-effort LAN aid.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rand::Rng;
use tokio::net::UdpSocket;

use super::dht::Addr;

/// The LDP multicast group + port (BT-SEARCH standard).
pub const LDP_GROUP: Ipv4Addr = Ipv4Addr::new(239, 192, 152, 143);
pub const LDP_PORT: u16 = 6771;
const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(30);
const MULTICAST_TTL: u32 = 4;

/// Build a `BT-SEARCH` multicast message announcing our listen port + info
/// hash. `cookie` is a random per-message tag (mirrors `secrets.token_hex(4)`).
pub fn ldp_search_message(listen_port: u16, info_hash_hex: &str, cookie: u32) -> Vec<u8> {
    format!(
        "BT-SEARCH * HTTP/1.1\r\nHost: 239.192.152.143:6771\r\nPort: {listen_port}\r\nInfohash: {info_hash_hex}\r\ncookie: {cookie:08x}\r\n\r\n"
    )
    .into_bytes()
}

/// Parse an inbound `BT-SEARCH` datagram. Returns the peer's port when the
/// info hash matches ours and the port is neither zero nor our own listen port
/// (which would be our own multicast loopback).
pub fn parse_ldp_search(data: &[u8], own_info_hash: &[u8; 20], own_port: u16) -> Option<u16> {
    let text = String::from_utf8_lossy(data);
    if !text.starts_with("BT-SEARCH") {
        return None;
    }
    let mut port: Option<u16> = None;
    let mut infohash: Option<String> = None;
    for line in text.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            match k.trim().to_lowercase().as_str() {
                "port" => port = v.trim().parse().ok(),
                "infohash" => infohash = Some(v.trim().to_lowercase()),
                _ => {}
            }
        }
    }
    let infohash = infohash?;
    if infohash != hex::encode(own_info_hash) {
        return None;
    }
    let p = port?;
    if p == 0 || p == own_port {
        return None;
    }
    Some(p)
}

/// Run the LDP loop: announce every 30s and collect matching peers. Returns
/// immediately (LDP disabled) if the multicast socket cannot bind.
pub async fn ldp_run(
    running: Arc<AtomicBool>,
    info_hash: [u8; 20],
    listen_port: u16,
    peer_tx: tokio::sync::mpsc::UnboundedSender<Addr>,
) {
    let sock = match UdpSocket::bind(("0.0.0.0", LDP_PORT)).await {
        Ok(s) => s,
        Err(_) => return, // port taken; LDP disabled (best effort)
    };
    let _ = sock.join_multicast_v4(LDP_GROUP, Ipv4Addr::UNSPECIFIED);
    let _ = sock.set_multicast_ttl_v4(MULTICAST_TTL);

    let info_hash_hex = hex::encode(info_hash);
    let mut buf = [0u8; 2048];
    let mut tick = tokio::time::interval(ANNOUNCE_INTERVAL);
    loop {
        if !running.load(Ordering::Relaxed) {
            break;
        }
        tokio::select! {
            _ = tick.tick() => {
                let cookie: u32 = rand::thread_rng().gen_range(0..=u32::MAX);
                let msg = ldp_search_message(listen_port, &info_hash_hex, cookie);
                let _ = sock.send_to(&msg, (LDP_GROUP, LDP_PORT)).await;
            }
            res = sock.recv_from(&mut buf) => {
                if let Ok((n, from)) = res {
                    let ip = match from {
                        std::net::SocketAddr::V4(v4) => *v4.ip(),
                        std::net::SocketAddr::V6(_) => continue,
                    };
                    if let Some(port) = parse_ldp_search(&buf[..n], &info_hash, listen_port) {
                        let _ = peer_tx.send((ip, port));
                    }
                }
            }
        }
    }
}

/// Spawn the LDP task. Returns its join handle (add it to the seeder's peer
/// handles so `stop` aborts it).
pub fn spawn_ldp(
    running: Arc<AtomicBool>,
    info_hash: [u8; 20],
    listen_port: u16,
    peer_tx: tokio::sync::mpsc::UnboundedSender<Addr>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        ldp_run(running, info_hash, listen_port, peer_tx).await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_message_format() {
        let msg = ldp_search_message(6881, "aabbcc", 0x01020304);
        let text = String::from_utf8_lossy(&msg);
        assert!(text.starts_with("BT-SEARCH * HTTP/1.1\r\n"));
        assert!(text.contains("Host: 239.192.152.143:6771\r\n"));
        assert!(text.contains("Port: 6881\r\n"));
        assert!(text.contains("Infohash: aabbcc\r\n"));
        assert!(text.contains("cookie: 01020304\r\n"));
        assert!(text.ends_with("\r\n\r\n"));
    }

    #[test]
    fn parse_matching_peer() {
        let own = [0xAB; 20];
        let msg = ldp_search_message(7000, &hex::encode(own), 42);
        // A peer at 10.0.0.5:7000 announcing our info hash.
        assert_eq!(parse_ldp_search(&msg, &own, 6881), Some(7000));
    }

    #[test]
    fn parse_rejects_mismatches() {
        let own = [0xAB; 20];
        let other = [0xCD; 20];
        let msg = ldp_search_message(7000, &hex::encode(own), 1);
        // Different info hash → reject.
        assert_eq!(parse_ldp_search(&msg, &other, 6881), None);
        // Our own port (loopback) → reject.
        assert_eq!(parse_ldp_search(&msg, &own, 7000), None);
        // Not a BT-SEARCH → reject.
        assert_eq!(parse_ldp_search(b"GET / HTTP/1.1\r\n\r\n", &own, 6881), None);
        // Missing port → reject.
        let no_port = format!("BT-SEARCH * HTTP/1.1\r\nInfohash: {}\r\n\r\n", hex::encode(own));
        assert_eq!(parse_ldp_search(no_port.as_bytes(), &own, 6881), None);
    }
}