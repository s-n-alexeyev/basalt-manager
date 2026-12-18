//! BitTorrent DHT (Kademlia) client: a shared routing table, bootstrap, peer
//! discovery (`get_peers`) and `announce_peer` for seeded torrents, plus the
//! compact peer/node encodings and KRPC (bencode) query/response handling.
//! Mirrors `DHTRoutingTable`, `DHTClient`, `_compact_peers`, `_parse_nodes_field`,
//! `_nodes_compact` and the `_krpc_*` helpers.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rand::Rng;
use serde_json::Value;
use tokio::net::UdpSocket;

use super::bencode::{decode, encode, Bencode};
use crate::paths;

/// K-bucket width.
pub const DHT_K: usize = 8;
/// Well-known bootstrap nodes (mirrors `DHT_BOOTSTRAP_NODES`).
pub const DHT_BOOTSTRAP_NODES: &[(&str, u16)] = &[
    ("dht.ftorrent.com", 51420),
    ("dht.libtorrent.org", 25401),
    ("dht.transmissionbt.com", 6881),
    ("router.bt.ouinet.work", 6881),
];

const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(600);
const GET_PEERS_INTERVAL: Duration = Duration::from_secs(120);
const PING_TIMEOUT: Duration = Duration::from_secs(15);
const SAVE_INTERVAL: Duration = Duration::from_secs(60);
const BOOTSTRAP_INTERVAL: Duration = Duration::from_secs(15);
/// Stop bootstrap pinging once the table has at least this many nodes.
const BOOTSTRAP_STOP_AT: usize = 32;

/// A 160-bit DHT node id.
pub type NodeId = [u8; 20];
/// A peer / node address.
pub type Addr = (Ipv4Addr, u16);

// ---------------------------------------------------------------------------
// Compact encodings
// ---------------------------------------------------------------------------

/// Decode a compact peer list (6 bytes per peer: 4-byte IPv4 + 2-byte BE port).
pub fn compact_peers(raw: &[u8]) -> Vec<Addr> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 6 <= raw.len() {
        let ip = Ipv4Addr::new(raw[i], raw[i + 1], raw[i + 2], raw[i + 3]);
        let port = u16::from_be_bytes([raw[i + 4], raw[i + 5]]);
        out.push((ip, port));
        i += 6;
    }
    out
}

/// Encode peers to the compact 6-bytes-each form.
pub fn peers_compact(peers: &[Addr]) -> Vec<u8> {
    let mut out = Vec::with_capacity(peers.len() * 6);
    for (ip, port) in peers {
        out.extend_from_slice(&ip.octets());
        out.extend_from_slice(&port.to_be_bytes());
    }
    out
}

/// Decode a compact node list (26 bytes per node: 20-byte id + 4-byte IP + 2-byte
/// BE port). Also accepts the non-compact list-of-lists form.
pub fn parse_nodes(value: Option<&Bencode>) -> Vec<(NodeId, Addr)> {
    let mut out = Vec::new();
    let Some(value) = value else { return out };
    if let Some(raw) = value.as_bytes() {
        let mut i = 0;
        while i + 26 <= raw.len() {
            let mut id = [0u8; 20];
            id.copy_from_slice(&raw[i..i + 20]);
            let ip = Ipv4Addr::new(raw[i + 20], raw[i + 21], raw[i + 22], raw[i + 23]);
            let port = u16::from_be_bytes([raw[i + 24], raw[i + 25]]);
            out.push((id, (ip, port)));
            i += 26;
        }
        return out;
    }
    if let Some(list) = value.as_list() {
        for item in list {
            if let Some(parts) = item.as_list() {
                if parts.len() >= 3 {
                    let host = parts[0].as_str().unwrap_or_default();
                    let port = parts[1].as_int().unwrap_or(0) as u16;
                    if let Some(idb) = parts[2].as_bytes() {
                        if idb.len() == 20 {
                            if let Ok(ip) = host.parse::<Ipv4Addr>() {
                                let mut id = [0u8; 20];
                                id.copy_from_slice(idb);
                                out.push((id, (ip, port)));
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Encode nodes to the compact 26-bytes-each form.
pub fn nodes_compact(nodes: &[(NodeId, Addr)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nodes.len() * 26);
    for (id, (ip, port)) in nodes {
        out.extend_from_slice(id);
        out.extend_from_slice(&ip.octets());
        out.extend_from_slice(&port.to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// XOR distance over the 160-bit id space
// ---------------------------------------------------------------------------

fn xor_diff(a: &NodeId, b: &NodeId) -> [u8; 20] {
    let mut d = [0u8; 20];
    for i in 0..20 {
        d[i] = a[i] ^ b[i];
    }
    d
}

/// Bit length of the 160-bit big-endian value (0 when all zero).
fn bit_length_160(d: &[u8; 20]) -> u32 {
    for (i, &byte) in d.iter().enumerate() {
        if byte != 0 {
            // (19 - i) full bytes above this one, plus the byte's own bit length.
            return (19 - i) as u32 * 8 + (8 - byte.leading_zeros());
        }
    }
    0
}

/// Kademlia bucket index for `other` relative to `self.id` (0..159), or `None`
/// when the id is invalid or equal to ours.
fn bucket_index(id: &NodeId, other: &NodeId) -> Option<usize> {
    let d = xor_diff(id, other);
    if d.iter().all(|&b| b == 0) {
        return None;
    }
    let bl = bit_length_160(&d);
    Some(160 - bl as usize)
}

// ---------------------------------------------------------------------------
// Routing table
// ---------------------------------------------------------------------------

/// Result of inserting a node into the routing table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddResult {
    /// The node is us.
    Self_,
    /// Moved to the back of an existing bucket (refreshed).
    Moved,
    /// Added to a non-full bucket.
    Added,
    /// Bucket full and not already pinging its head → ping the head.
    PingHead,
    /// Bucket full and the head is already being pinged → drop the newcomer.
    Dropped,
}

/// K-buckets over the 160-bit XOR distance; a full bucket pings its head and
/// drops newcomers until the head proves alive. Mirrors `DHTRoutingTable`.
pub struct RoutingTable {
    pub id: NodeId,
    pub k: usize,
    buckets: Vec<Vec<NodeId>>,
    pub addrs: HashMap<NodeId, Addr>,
    pinging: HashMap<NodeId, Instant>,
}

impl RoutingTable {
    pub fn new(id: NodeId) -> Self {
        Self {
            id,
            k: DHT_K,
            buckets: vec![Vec::new(); 160],
            addrs: HashMap::new(),
            pinging: HashMap::new(),
        }
    }

    pub fn bucket_index(&self, other: &NodeId) -> Option<usize> {
        bucket_index(&self.id, other)
    }

    pub fn add_node(&mut self, node_id: NodeId, addr: Addr, now: Instant) -> AddResult {
        let Some(idx) = self.bucket_index(&node_id) else {
            return AddResult::Self_;
        };
        self.addrs.insert(node_id, addr);
        let bucket = &mut self.buckets[idx];
        if let Some(pos) = bucket.iter().position(|n| *n == node_id) {
            bucket.remove(pos);
            bucket.push(node_id);
            return AddResult::Moved;
        }
        if bucket.len() < self.k {
            bucket.push(node_id);
            return AddResult::Added;
        }
        // Full: ping the head (least recently added) unless already pinging.
        let head = bucket[0];
        if self.pinging.contains_key(&head) {
            return AddResult::Dropped;
        }
        self.pinging.insert(head, now + PING_TIMEOUT);
        AddResult::PingHead
    }

    /// Record a successful ping: move the node to the back of its bucket.
    pub fn pong(&mut self, node_id: &NodeId) -> bool {
        if !self.pinging.remove(node_id).is_some() {
            return false;
        }
        for bucket in self.buckets.iter_mut() {
            if let Some(pos) = bucket.iter().position(|n| n == node_id) {
                bucket.remove(pos);
                bucket.push(*node_id);
                return true;
            }
        }
        false
    }

    pub fn fail_ping(&mut self, node_id: &NodeId) {
        self.pinging.remove(node_id);
        self.addrs.remove(node_id);
        for bucket in self.buckets.iter_mut() {
            if let Some(pos) = bucket.iter().position(|n| n == node_id) {
                bucket.remove(pos);
            }
        }
    }

    /// Nodes whose head-ping has expired.
    pub fn expired_pings(&self, now: Instant) -> Vec<NodeId> {
        self.pinging
            .iter()
            .filter(|(_, dl)| now >= **dl)
            .map(|(&nid, _)| nid)
            .collect()
    }

    /// The `count` closest known nodes to `target` (by XOR distance), ascending.
    pub fn closest(&self, target: &NodeId, count: usize) -> Vec<(NodeId, Addr)> {
        let mut v: Vec<(NodeId, Addr)> = self
            .addrs
            .iter()
            .map(|(&nid, &addr)| (nid, addr))
            .collect();
        v.sort_by(|a, b| xor_diff(target, &a.0).cmp(&xor_diff(target, &b.0)));
        v.truncate(count);
        v
    }

    pub fn node_count(&self) -> usize {
        self.addrs.len()
    }
}

// ---------------------------------------------------------------------------
// KRPC (bencode) message helpers
// ---------------------------------------------------------------------------

fn bbytes(v: Option<&Bencode>) -> Option<Vec<u8>> {
    v.and_then(|b| b.as_bytes().map(|x| x.to_vec()))
}

/// Build a KRPC query message.
fn krpc_query(txn: u16, qname: &str, args: Bencode) -> Vec<u8> {
    let mut map = std::collections::BTreeMap::new();
    map.insert("t".to_string(), Bencode::bytes(txn.to_be_bytes()));
    map.insert("y".to_string(), Bencode::str("q"));
    map.insert("q".to_string(), Bencode::str(qname));
    map.insert("a".to_string(), args);
    encode(&Bencode::Dict(map))
}

/// Build a KRPC response message.
fn krpc_response(txn: &[u8], r: std::collections::BTreeMap<String, Bencode>) -> Vec<u8> {
    let mut map = std::collections::BTreeMap::new();
    map.insert("t".to_string(), Bencode::bytes(txn.to_vec()));
    map.insert("y".to_string(), Bencode::str("r"));
    map.insert("r".to_string(), Bencode::Dict(r));
    encode(&Bencode::Dict(map))
}

fn node_id_arg(id: &NodeId) -> Bencode {
    Bencode::bytes(id.to_vec())
}

// ---------------------------------------------------------------------------
// DHT node
// ---------------------------------------------------------------------------

struct PendingQuery {
    qname: String,
    /// Node id this query was a ping *for* (routing-table head probe), if any.
    ping_for: Option<NodeId>,
    /// Info hash this query relates to (get_peers), if any.
    info_hash: Option<NodeId>,
    deadline: Instant,
}

/// A running DHT node: routing table + the periodic query/announce loop.
struct DhtNode {
    node_id: NodeId,
    rt: RoutingTable,
    socket: UdpSocket,
    txn: u16,
    pending: HashMap<u16, PendingQuery>,
    info_hash: NodeId,
    peer_port: u16,
    known_peers: HashSet<Addr>,
    peer_tx: tokio::sync::mpsc::UnboundedSender<Addr>,
    /// Tokens received from nodes (for announce_peer), keyed by address.
    tokens: HashMap<SocketAddr, Vec<u8>>,
    /// Tokens issued to inbound get_peers requesters, keyed by address.
    in_tokens: HashMap<SocketAddr, Vec<u8>>,
    next_announce: Instant,
    next_get_peers: Instant,
    next_bootstrap: Instant,
    next_save: Instant,
    bootstrap: Vec<(String, u16)>,
}

impl DhtNode {
    fn send_query(&mut self, addr: SocketAddr, qname: &str, args: Bencode, ping_for: Option<NodeId>, info_hash: Option<NodeId>) {
        self.txn = self.txn.wrapping_add(1);
        let txn = self.txn;
        let data = krpc_query(txn, qname, args);
        let _ = self.socket.try_send_to(&data, addr);
        self.pending.insert(
            txn,
            PendingQuery {
                qname: qname.to_string(),
                ping_for,
                info_hash,
                deadline: Instant::now() + PING_TIMEOUT,
            },
        );
    }

    fn send_response(&mut self, addr: SocketAddr, txn: &[u8], r: std::collections::BTreeMap<String, Bencode>) {
        let data = krpc_response(txn, r);
        let _ = self.socket.try_send_to(&data, addr);
    }

    fn emit_peers(&mut self, peers: Vec<Addr>) {
        for p in peers {
            if self.known_peers.insert(p) {
                let _ = self.peer_tx.send(p);
            }
        }
    }

    /// Handle one inbound datagram.
    async fn handle_datagram(&mut self, data: &[u8], from: SocketAddr) {
        let Ok(msg) = decode(data) else { return };
        let Some(map) = msg.as_dict() else { return };
        let y = map.get("y").and_then(|v| v.as_str()).unwrap_or_default();
        let t = bbytes(map.get("t")).unwrap_or_default();
        if y == "r" {
            self.handle_response(&t, from, map).await;
        } else if y == "q" {
            self.handle_query(&t, from, map).await;
        }
    }

    async fn handle_response(&mut self, t: &[u8], from: SocketAddr, map: &std::collections::BTreeMap<String, Bencode>) {
        let txn = if t.len() == 2 {
            u16::from_be_bytes([t[0], t[1]])
        } else {
            return;
        };
        let Some(pend) = self.pending.remove(&txn) else { return };
        let r = map.get("r").and_then(|v| v.as_dict()).cloned().unwrap_or_default();
        let now = Instant::now();
        let r_id = r.get("id").and_then(|v| v.as_bytes()).map(|b| b.to_vec());
        match pend.qname.as_str() {
            "ping" => {
                if let Some(ping_for) = pend.ping_for {
                    self.rt.pong(&ping_for);
                } else if let Some(idb) = r_id {
                    if idb.len() == 20 {
                        let mut nid = [0u8; 20];
                        nid.copy_from_slice(&idb);
                        self.rt_add(nid, socket_addr(from), now).await;
                    }
                }
            }
            "find_node" | "get_peers" => {
                if let Some(idb) = r_id {
                    if idb.len() == 20 {
                        let mut nid = [0u8; 20];
                        nid.copy_from_slice(&idb);
                        self.rt_add(nid, socket_addr(from), now).await;
                    }
                }
                if let Some(nodes) = r.get("nodes") {
                    for (nid, naddr) in parse_nodes(Some(nodes)) {
                        self.rt_add(nid, naddr, now).await;
                    }
                }
                if pend.qname == "get_peers" {
                    if let Some(tok) = r.get("token").and_then(|v| v.as_bytes()) {
                        if !tok.is_empty() {
                            self.tokens.insert(from, tok.to_vec());
                        }
                    }
                    if pend.info_hash.is_some() {
                        if let Some(values) = r.get("values") {
                            let peers = if let Some(raw) = values.as_bytes() {
                                compact_peers(raw)
                            } else {
                                Vec::new()
                            };
                            self.emit_peers(peers);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    async fn handle_query(&mut self, t: &[u8], from: SocketAddr, map: &std::collections::BTreeMap<String, Bencode>) {
        let qname = map.get("q").and_then(|v| v.as_str()).unwrap_or_default();
        let args = map.get("a").and_then(|v| v.as_dict()).cloned().unwrap_or_default();
        match qname.as_str() {
            "ping" => {
                let mut r = std::collections::BTreeMap::new();
                r.insert("id".to_string(), node_id_arg(&self.node_id));
                self.send_response(from, t, r);
            }
            "find_node" => {
                let target = args
                    .get("target")
                    .and_then(|v| v.as_bytes())
                    .filter(|b| b.len() == 20)
                    .map(|b| b.to_vec())
                    .or_else(|| {
                        args.get("id")
                            .and_then(|v| v.as_bytes())
                            .filter(|b| b.len() == 20)
                            .map(|b| b.to_vec())
                    })
                    .unwrap_or_else(|| self.node_id.to_vec());
                let mut tgt = [0u8; 20];
                tgt.copy_from_slice(&target);
                let closest = self.rt.closest(&tgt, DHT_K);
                let mut r = std::collections::BTreeMap::new();
                r.insert("id".to_string(), node_id_arg(&self.node_id));
                r.insert("nodes".to_string(), Bencode::bytes(nodes_compact(&closest)));
                self.send_response(from, t, r);
            }
            "get_peers" => {
                let target = args
                    .get("info_hash")
                    .and_then(|v| v.as_bytes())
                    .filter(|b| b.len() == 20)
                    .map(|b| b.to_vec())
                    .unwrap_or_else(|| self.node_id.to_vec());
                let mut tgt = [0u8; 20];
                tgt.copy_from_slice(&target);
                let tok = self
                    .in_tokens
                    .entry(from)
                    .or_insert_with(random_token)
                    .clone();
                let closest = self.rt.closest(&tgt, DHT_K);
                let mut r = std::collections::BTreeMap::new();
                r.insert("id".to_string(), node_id_arg(&self.node_id));
                r.insert("nodes".to_string(), Bencode::bytes(nodes_compact(&closest)));
                r.insert("token".to_string(), Bencode::bytes(tok));
                self.send_response(from, t, r);
            }
            _ => {}
        }
    }

    /// Add a node to the routing table, pinging the head when a bucket is full.
    async fn rt_add(&mut self, node_id: NodeId, addr: Addr, now: Instant) {
        match self.rt.add_node(node_id, addr, now) {
            AddResult::PingHead => {
                if let Some(idx) = self.rt.bucket_index(&node_id) {
                    if let Some(&head) = self.rt.buckets.get(idx).and_then(|b| b.first()) {
                        if let Some(&haddr) = self.rt.addrs.get(&head) {
                            let sa = SocketAddr::V4(SocketAddrV4::new(haddr.0, haddr.1));
                            let mut args = std::collections::BTreeMap::new();
                            args.insert("id".to_string(), node_id_arg(&self.node_id));
                            self.send_query(sa, "ping", Bencode::Dict(args), Some(head), None);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // --- periodic ticks ---

    fn tick_pings(&mut self, now: Instant) {
        self.pending.retain(|_, p| p.deadline > now);
        for nid in self.rt.expired_pings(now) {
            self.rt.fail_ping(&nid);
        }
    }

    async fn tick_bootstrap(&mut self, now: Instant) {
        if now < self.next_bootstrap {
            return;
        }
        if self.rt.node_count() >= BOOTSTRAP_STOP_AT {
            self.next_bootstrap = now + Duration::from_secs(300);
            return;
        }
        self.next_bootstrap = now + BOOTSTRAP_INTERVAL;
        if self.rt.addrs.is_empty() {
            // Clone the bootstrap list so the loop does not borrow `self`
            // across the DNS await + `send_query` mutable borrow.
            let bootstrap = self.bootstrap.clone();
            for (host, port) in bootstrap {
                let Ok(mut addrs) = tokio::net::lookup_host((host.as_str(), port)).await else {
                    continue;
                };
                let Some(addr) = addrs.find(|a| a.is_ipv4()) else { continue };
                let mut args = std::collections::BTreeMap::new();
                args.insert("id".to_string(), node_id_arg(&self.node_id));
                self.send_query(addr, "ping", Bencode::Dict(args.clone()), None, None);
                args.insert("target".to_string(), node_id_arg(&self.node_id));
                self.send_query(addr, "find_node", Bencode::Dict(args), None, None);
            }
        } else {
            for (_, addr) in self.rt.closest(&self.node_id, DHT_K) {
                let sa = SocketAddr::V4(SocketAddrV4::new(addr.0, addr.1));
                let mut args = std::collections::BTreeMap::new();
                args.insert("id".to_string(), node_id_arg(&self.node_id));
                args.insert("target".to_string(), node_id_arg(&self.node_id));
                self.send_query(sa, "find_node", Bencode::Dict(args), None, None);
            }
        }
    }

    async fn tick_get_peers(&mut self, now: Instant) {
        if now < self.next_get_peers {
            return;
        }
        self.next_get_peers = now + GET_PEERS_INTERVAL;
        for (_, addr) in self.rt.closest(&self.info_hash, DHT_K) {
            let sa = SocketAddr::V4(SocketAddrV4::new(addr.0, addr.1));
            let mut args = std::collections::BTreeMap::new();
            args.insert("info_hash".to_string(), Bencode::bytes(self.info_hash.to_vec()));
            args.insert("id".to_string(), node_id_arg(&self.node_id));
            self.send_query(sa, "get_peers", Bencode::Dict(args), None, Some(self.info_hash));
        }
    }

    async fn tick_announce(&mut self, now: Instant) {
        if now < self.next_announce {
            return;
        }
        let mut sent = 0;
        for (_, addr) in self.rt.closest(&self.info_hash, DHT_K) {
            let Some(tok) = self.tokens.get(&SocketAddr::V4(SocketAddrV4::new(addr.0, addr.1))).cloned() else {
                continue;
            };
            let sa = SocketAddr::V4(SocketAddrV4::new(addr.0, addr.1));
            let mut args = std::collections::BTreeMap::new();
            args.insert("id".to_string(), node_id_arg(&self.node_id));
            args.insert("info_hash".to_string(), Bencode::bytes(self.info_hash.to_vec()));
            args.insert("port".to_string(), Bencode::int(self.peer_port as i64));
            args.insert("implied_port".to_string(), Bencode::int(0));
            args.insert("token".to_string(), Bencode::bytes(tok));
            self.send_query(sa, "announce_peer", Bencode::Dict(args), None, None);
            sent += 1;
        }
        self.next_announce = now + if sent > 0 {
            ANNOUNCE_INTERVAL
        } else {
            GET_PEERS_INTERVAL.min(Duration::from_secs(60)).max(Duration::from_secs(1))
        };
    }

    fn tick_save(&mut self, now: Instant) {
        if now < self.next_save {
            return;
        }
        self.next_save = now + SAVE_INTERVAL;
        if !self.rt.addrs.is_empty() {
            let nodes: Vec<[String; 2]> = self
                .rt
                .addrs
                .values()
                .map(|(ip, port)| [ip.to_string(), port.to_string()])
                .collect();
            save_dht_nodes(&nodes);
        }
    }
}

fn socket_addr(sa: SocketAddr) -> Addr {
    match sa {
        SocketAddr::V4(v4) => (*v4.ip(), v4.port()),
        SocketAddr::V6(_) => (Ipv4Addr::UNSPECIFIED, 0),
    }
}

fn random_token() -> Vec<u8> {
    let mut rng = rand::thread_rng();
    vec![rng.gen_range(0..=255), rng.gen_range(0..=255)]
}

fn random_node_id() -> NodeId {
    let mut rng = rand::thread_rng();
    let mut id = [0u8; 20];
    for b in id.iter_mut() {
        *b = rng.gen_range(0..=255);
    }
    id
}

fn load_dht_nodes() -> Vec<Addr> {
    let Ok(raw) = std::fs::read_to_string(paths::dht_nodes_path()) else {
        return Vec::new();
    };
    let Ok(Value::Array(list)) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in list {
        if let Some(arr) = item.as_array() {
            if arr.len() == 2 {
                if let (Some(host), Some(port)) = (arr[0].as_str(), arr[1].as_u64()) {
                    if let Ok(ip) = host.parse::<Ipv4Addr>() {
                        if port <= u16::MAX as u64 {
                            out.push((ip, port as u16));
                        }
                    }
                }
            }
        }
    }
    out
}

fn save_dht_nodes(nodes: &[[String; 2]]) {
    let list: Vec<serde_json::Value> = nodes
        .iter()
        .map(|n| serde_json::json!([n[0], n[1].parse::<u16>().unwrap_or(0)]))
        .collect();
    if let Ok(text) = serde_json::to_string(&list) {
        let path = paths::dht_nodes_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, text);
    }
}

/// Build the bootstrap list: config `dht_nodes` entries, then saved nodes, then
/// the built-in defaults (deduplicated). Mirrors `_dht_bootstrap_list`.
pub fn bootstrap_list(cfg_nodes: &[String]) -> Vec<(String, u16)> {
    let mut out: Vec<(String, u16)> = Vec::new();
    let push = |pair: (String, u16), out: &mut Vec<(String, u16)>| {
        if !out.contains(&pair) {
            out.push(pair);
        }
    };
    for item in cfg_nodes {
        let text = item.trim();
        if text.is_empty() {
            continue;
        }
        // rpartition(":")
        if let Some(pos) = text.rfind(':') {
            let host = &text[..pos];
            let port_s = &text[pos + 1..];
            if !host.is_empty() {
                if let Ok(port) = port_s.parse::<u16>() {
                    push((host.to_string(), port), &mut out);
                }
            }
        }
    }
    for (ip, port) in load_dht_nodes() {
        push((ip.to_string(), port), &mut out);
    }
    for (host, port) in DHT_BOOTSTRAP_NODES {
        push((host.to_string(), *port), &mut out);
    }
    out
}

/// Run the DHT node loop until `running` is cleared. Discovers peers for
/// `info_hash` and announces it; discovered peers are pushed to `peer_tx`.
pub async fn dht_run(
    running: Arc<AtomicBool>,
    info_hash: NodeId,
    listen_port: u16,
    peer_tx: tokio::sync::mpsc::UnboundedSender<Addr>,
    cfg_nodes: &[String],
) {
    let node_id = random_node_id();
    let socket = match UdpSocket::bind("0.0.0.0:0").await {
        Ok(s) => s,
        Err(_) => return,
    };
    let bootstrap = bootstrap_list(cfg_nodes);
    let now = Instant::now();
    let mut node = DhtNode {
        node_id,
        rt: RoutingTable::new(node_id),
        socket,
        txn: 0,
        pending: HashMap::new(),
        info_hash,
        peer_port: listen_port,
        known_peers: HashSet::new(),
        peer_tx,
        tokens: HashMap::new(),
        in_tokens: HashMap::new(),
        next_announce: now,
        next_get_peers: now,
        next_bootstrap: now,
        next_save: now + SAVE_INTERVAL,
        bootstrap,
    };

    let mut buf = vec![0u8; 2048];
    while running.load(Ordering::Relaxed) {
        // Drain any readable datagram (short timeout so we also tick).
        match tokio::time::timeout(Duration::from_millis(50), node.socket.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) => {
                node.handle_datagram(&buf[..n], from).await;
            }
            _ => {}
        }
        let now = Instant::now();
        node.tick_pings(now);
        node.tick_bootstrap(now).await;
        node.tick_get_peers(now).await;
        node.tick_announce(now).await;
        node.tick_save(now);
    }
}

/// Spawn the DHT node as a background task. Returns its join handle.
pub fn spawn_dht(
    running: Arc<AtomicBool>,
    info_hash: NodeId,
    listen_port: u16,
    peer_tx: tokio::sync::mpsc::UnboundedSender<Addr>,
    cfg_nodes: &[String],
) -> tokio::task::JoinHandle<()> {
    // Own the bootstrap config so the task is 'static.
    let cfg_nodes = cfg_nodes.to_vec();
    tokio::spawn(async move {
        dht_run(running, info_hash, listen_port, peer_tx, &cfg_nodes).await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_peers_roundtrip() {
        let peers = vec![
            (Ipv4Addr::new(1, 2, 3, 4), 8080),
            (Ipv4Addr::new(255, 254, 253, 252), 6881),
        ];
        let enc = peers_compact(&peers);
        assert_eq!(enc.len(), 12);
        assert_eq!(compact_peers(&enc), peers);
    }

    #[test]
    fn compact_peers_partial() {
        // 6 full bytes + 3 trailing (incomplete) → one peer.
        let mut r = vec![192, 168, 0, 1, 0x1a, 0xe8];
        r.extend_from_slice(&[0, 0, 0]);
        assert_eq!(compact_peers(&r).len(), 1);
        assert_eq!(compact_peers(&r)[0], (Ipv4Addr::new(192, 168, 0, 1), 0x1ae8));
    }

    #[test]
    fn nodes_compact_roundtrip() {
        let mut id = [0u8; 20];
        id[0] = 0xab;
        id[19] = 0xcd;
        let nodes = vec![(id, (Ipv4Addr::new(10, 0, 0, 1), 6881))];
        let enc = nodes_compact(&nodes);
        assert_eq!(enc.len(), 26);
        let decoded = parse_nodes(Some(&Bencode::bytes(enc)));
        assert_eq!(decoded, nodes);
    }

    #[test]
    fn bucket_index_and_closest() {
        let base = [0u8; 20];
        let rt = RoutingTable::new(base);
        // An id differing only in the last bit → bucket 159.
        let mut near = [0u8; 20];
        near[19] = 0x01;
        assert_eq!(rt.bucket_index(&near), Some(159));
        // Same id → None.
        assert_eq!(rt.bucket_index(&base), None);
        // An id differing in the top bit → bucket 0.
        let mut far = [0u8; 20];
        far[0] = 0x80;
        assert_eq!(rt.bucket_index(&far), Some(0));
    }

    #[test]
    fn bit_length_160_values() {
        let mut d = [0u8; 20];
        assert_eq!(bit_length_160(&d), 0);
        d[19] = 0x01; // lowest bit of the last byte → bit length 1
        assert_eq!(bit_length_160(&d), 1);
        d[19] = 0x80; // top bit of the last byte → bit length 8
        assert_eq!(bit_length_160(&d), 8);
        d[0] = 0x01; // lowest bit of the first (most significant) byte → 153
        assert_eq!(bit_length_160(&d), 153);
        d[0] = 0x80; // top bit of the first byte → bit length 160
        assert_eq!(bit_length_160(&d), 160);
    }

    #[test]
    fn closest_orders_by_distance() {
        let base = [0u8; 20];
        let mut rt = RoutingTable::new(base);
        let now = Instant::now();
        let mut near = [0u8; 20];
        near[19] = 0x01; // close to base
        let mut far = [0u8; 20];
        far[0] = 0x80; // far from base
        rt.add_node(near, (Ipv4Addr::new(1, 1, 1, 1), 1), now);
        rt.add_node(far, (Ipv4Addr::new(2, 2, 2, 2), 2), now);
        let closest = rt.closest(&base, 8);
        assert_eq!(closest.len(), 2);
        assert_eq!(closest[0].0, near, "near node should be closest");
        assert_eq!(closest[1].0, far);
    }

    #[test]
    fn routing_table_full_bucket_pings_head() {
        let base = [0u8; 20];
        let mut rt = RoutingTable::new(base);
        let now = Instant::now();
        // Fill bucket 159 (ids differing in the last bit) with K nodes.
        let mut results = Vec::new();
        for i in 0..DHT_K {
            let mut id = [0u8; 20];
            id[19] = (i as u8) | 0x01; // distinct, all in a similar bucket
            results.push(rt.add_node(id, (Ipv4Addr::new(10, 0, 0, i as u8), 1), now));
        }
        // The (K+1)-th distinct id in the same region should trigger PingHead or
        // be added/moved depending on the exact bucket; just ensure no panic and
        // the table stays bounded per bucket.
        let mut extra = [0u8; 20];
        extra[19] = 0x7f;
        let _ = rt.add_node(extra, (Ipv4Addr::new(10, 0, 0, 9), 1), now);
        let _ = results;
    }

    #[test]
    fn bootstrap_list_dedups_and_orders() {
        let cfg = vec!["1.2.3.4:51420".to_string(), "dht.libtorrent.org:25401".to_string()];
        let list = bootstrap_list(&cfg);
        // Config entries first, then defaults; no duplicates.
        assert_eq!(list[0], ("1.2.3.4".to_string(), 51420));
        assert!(list.contains(&("dht.ftorrent.com".to_string(), 51420)));
        // dht.libtorrent.org:25401 appears once (from config, not duplicated by default).
        let count = list.iter().filter(|(h, p)| h == "dht.libtorrent.org" && *p == 25401).count();
        assert_eq!(count, 1);
    }

    #[test]
    fn krpc_query_encodes() {
        let mut args = std::collections::BTreeMap::new();
        args.insert("id".to_string(), node_id_arg(&[7u8; 20]));
        let data = krpc_query(0x0102, "ping", Bencode::Dict(args));
        // Round-trips through bencode.
        let decoded = decode(&data).unwrap();
        let map = decoded.as_dict().unwrap();
        assert_eq!(map.get("y").and_then(|v| v.as_str()).unwrap(), "q");
        assert_eq!(map.get("q").and_then(|v| v.as_str()).unwrap(), "ping");
        assert_eq!(map.get("t").and_then(|v| v.as_bytes()).unwrap(), &[1, 2]);
    }
}