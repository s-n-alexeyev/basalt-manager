//! BitTorrent peer wire protocol: the handshake, length-prefixed message
//! framing, and a *seeding* peer-connection handler (serves pieces on request
//! plus the `ut_metadata` extension). Mirrors the peer-wire side of
//! `TorrentSeeder` (`_handshake`, `_peer_*`, `_ext_handshake_msg`,
//! `_bitfield_msg`, `_peer_extended`, `_read_span`).

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::bencode::{encode, Bencode};
use super::dht::Addr;
use super::telemetry::{client_name_from_peer_id, PeerRecord, TorrentTelemetry};

/// Peer-wire message ids.
const MSG_UNCHOKE: u8 = 1;
const MSG_INTERESTED: u8 = 2;
const MSG_REQUEST: u8 = 6;
const MSG_PIECE: u8 = 7;
const MSG_EXTENDED: u8 = 20;
const MSG_HAVE: u8 = 4;
const MSG_BITFIELD: u8 = 5;
/// Extension protocol id used for the ut_metadata handshake.
const EXT_HANDSHAKE: u8 = 0;
/// Our ut_metadata extension id. PEER wire extension messages addressed to us
/// use *our* id (the mapping in our extended handshake), while replies to a
/// peer use the id *it* announced. Confusing the two breaks ut_metadata with
/// clients whose id differs from 1 (qBittorrent/libtorrent).
const OUR_UT_METADATA_ID: u8 = 1;
/// ut_metadata message types.
const META_REQUEST: u8 = 0;
const META_DATA: u8 = 1;
const META_REJECT: u8 = 2;
/// ut_metadata piece size.
const META_PIECE_SIZE: usize = 16384;
/// Timeout for the initial handshake exchange.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Idle timeout for a peer connection.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// Largest accepted message body (1 MiB).
const MAX_MSG_LEN: usize = 1 << 20;

/// Shared seeding data for all peer connections of one torrent.
pub struct SeedData {
    /// (relative path in the torrent, file on disk), in torrent order.
    pub entries: Vec<(String, PathBuf)>,
    /// Per-file sizes (torrent order).
    pub sizes: Vec<u64>,
    /// Per-file start offsets in the concatenated data.
    pub offsets: Vec<u64>,
    /// Total data size.
    pub total: u64,
    /// Piece length.
    pub piece_length: u64,
    /// 20-byte info hash.
    pub info_hash: [u8; 20],
    /// Raw bencoded `info` dictionary (served via ut_metadata).
    pub info_raw: Vec<u8>,
    /// 20-byte peer id announced to peers.
    pub peer_id: [u8; 20],
    /// Total bytes served to inbound peers (seeder status caption).
    pub uploaded: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Live torrent telemetry (peer rows, progress, rates) shared with the
    /// torrent window. `None` in unit tests.
    pub telemetry: Option<std::sync::Arc<TorrentTelemetry>>,
}

impl SeedData {
    /// Number of pieces.
    pub fn piece_count(&self) -> usize {
        if self.total == 0 || self.piece_length == 0 {
            0
        } else {
            ((self.total + self.piece_length - 1) / self.piece_length) as usize
        }
    }

    /// Read a byte span across the concatenated files (mirrors `_read_span`).
    /// Returns `None` if the span runs past the end or a file cannot be read.
    pub fn read_span(&self, gstart: u64, length: usize) -> Option<Vec<u8>> {
        let mut out: Vec<u8> = Vec::with_capacity(length);
        let mut cur = gstart;
        let mut remaining = length;
        // First file that contains `gstart`.
        let mut fidx = 0;
        while fidx < self.sizes.len() && gstart >= self.offsets[fidx] + self.sizes[fidx] {
            fidx += 1;
        }
        while remaining > 0 && fidx < self.sizes.len() {
            let local = cur - self.offsets[fidx];
            let avail = (self.sizes[fidx] - local) as usize;
            let take = remaining.min(avail);
            let path = &self.entries.get(fidx)?.1;
            let mut file = std::fs::File::open(path).ok()?;
            use std::io::{Read, Seek, SeekFrom};
            if file.seek(SeekFrom::Start(local)).is_err() {
                return None;
            }
            let mut buf = vec![0u8; take];
            if file.read_exact(&mut buf).is_err() {
                return None;
            }
            out.extend_from_slice(&buf);
            cur += take as u64;
            remaining -= take;
            fidx += 1;
        }
        if remaining == 0 {
            Some(out)
        } else {
            None
        }
    }
}

/// Wrap a message body in its 4-byte big-endian length prefix.
pub fn frame(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// The 68-byte handshake (not length-prefixed). BEP 10: `reserved[5] |= 0x10`
/// announces support for the extension protocol; without it clients such as
/// qBittorrent/libtorrent ignore our extended handshake (no ut_metadata).
pub fn handshake(info_hash: &[u8; 20], peer_id: &[u8; 20]) -> Vec<u8> {
    let mut out = Vec::with_capacity(68);
    out.push(19);
    out.extend_from_slice(b"BitTorrent protocol");
    let mut reserved = [0u8; 8];
    reserved[5] |= 0x10; // extension protocol (BEP 10)
    out.extend_from_slice(&reserved);
    out.extend_from_slice(info_hash);
    out.extend_from_slice(peer_id);
    out
}

/// The extended handshake announcing `ut_metadata` (extension id 1).
pub fn ext_handshake(metadata_size: usize) -> Vec<u8> {
    let mut m = std::collections::BTreeMap::new();
    let mut ut = std::collections::BTreeMap::new();
    ut.insert("ut_metadata".to_string(), Bencode::int(OUR_UT_METADATA_ID as i64));
    m.insert("m".to_string(), Bencode::Dict(ut));
    m.insert("metadata_size".to_string(), Bencode::int(metadata_size as i64));
    let mut body = vec![MSG_EXTENDED, EXT_HANDSHAKE];
    body.extend_from_slice(&encode(&Bencode::Dict(m)));
    frame(&body)
}

/// A bitfield with all `piece_count` pieces set (we are a seeder).
pub fn bitfield(piece_count: usize) -> Vec<u8> {
    if piece_count == 0 {
        return Vec::new();
    }
    let mut bits = vec![0u8; (piece_count + 7) / 8];
    for i in 0..piece_count {
        bits[i >> 3] |= 0x80 >> (i & 7);
    }
    let mut body = Vec::with_capacity(1 + bits.len());
    body.push(5); // bitfield id
    body.extend_from_slice(&bits);
    frame(&body)
}

/// An unchoke message (sent in response to `interested`).
fn unchoke_message() -> Vec<u8> {
    frame(&[MSG_UNCHOKE])
}

/// A piece message: id 7 + index + begin + block data.
fn piece_message(index: u32, begin: u32, block: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(9 + block.len());
    body.push(MSG_PIECE);
    body.extend_from_slice(&index.to_be_bytes());
    body.extend_from_slice(&begin.to_be_bytes());
    body.extend_from_slice(block);
    frame(&body)
}

/// Build a ut_metadata data/reject response for a requested piece.
fn metadata_response(rid: u8, piece: u32, info_raw: &[u8]) -> Vec<u8> {
    let start = piece as usize * META_PIECE_SIZE;
    let mut body = vec![MSG_EXTENDED, rid];
    if start >= info_raw.len() {
        // reject
        let mut m = std::collections::BTreeMap::new();
        m.insert("msg_type".to_string(), Bencode::int(META_REJECT as i64));
        m.insert("piece".to_string(), Bencode::int(piece as i64));
        body.extend_from_slice(&encode(&Bencode::Dict(m)));
    } else {
        let chunk = &info_raw[start..(start + META_PIECE_SIZE).min(info_raw.len())];
        let mut m = std::collections::BTreeMap::new();
        m.insert("msg_type".to_string(), Bencode::int(META_DATA as i64));
        m.insert("piece".to_string(), Bencode::int(piece as i64));
        m.insert("total_size".to_string(), Bencode::int(info_raw.len() as i64));
        body.extend_from_slice(&encode(&Bencode::Dict(m)));
        body.extend_from_slice(chunk);
    }
    frame(&body)
}

/// Handle one peer connection. `outbound` tells whether *we* initiated the TCP
/// connection: the connecting side must send its handshake first (BEP 3), so
/// an outbound handler writes before reading, while an inbound handler reads
/// first. After the exchange both serve piece requests and ut_metadata.
pub async fn handle_peer(stream: TcpStream, data: Arc<SeedData>, outbound: bool) {
    let remote = stream.peer_addr().ok().map(|a| match a {
        SocketAddr::V4(v4) => (*v4.ip(), v4.port()),
        SocketAddr::V6(v6) => {
            let ip = match v6.ip().to_ipv4_mapped() {
                Some(v4) => v4,
                None if v6.ip().is_loopback() => Ipv4Addr::LOCALHOST,
                None => Ipv4Addr::UNSPECIFIED,
            };
            (ip, v6.port())
        }
    });
    let (mut rd, mut wr) = stream.into_split();

    // --- handshake ---
    let hs_bytes = handshake(&data.info_hash, &data.peer_id);
    if outbound {
        if tokio::time::timeout(HANDSHAKE_TIMEOUT, wr.write_all(&hs_bytes))
            .await
            .is_err()
        {
            return;
        }
    }
    let mut hs = [0u8; 68];
    // Inbound: wait for the peer's handshake. Outbound: we already sent ours;
    // wait for the peer's answer (both sides exchange handshakes).
    if tokio::time::timeout(HANDSHAKE_TIMEOUT, rd.read_exact(&mut hs))
        .await
        .is_err()
    {
        return;
    }
    if hs[0] != 19 || &hs[1..20] != b"BitTorrent protocol" {
        return;
    }
    if hs[28..48] != data.info_hash {
        return;
    }
    let mut peer_id = [0u8; 20];
    peer_id.copy_from_slice(&hs[48..68]);
    let peer_key = data.telemetry.as_ref().map(|t| {
        let (ip, port) = remote.unwrap_or((Ipv4Addr::UNSPECIFIED, 0));
        t.register_peer(
            ip.to_string(),
            port,
            if outbound { "Outbound" } else { "Inbound" },
            if outbound { "UO" } else { "UI" },
            client_name_from_peer_id(&peer_id),
            false,
            0.0,
        )
    });
    let mut out = hs_bytes;
    out.extend_from_slice(&ext_handshake(data.info_raw.len()));
    out.extend_from_slice(&bitfield(data.piece_count()));
    if wr.write_all(&out).await.is_err() {
        if let (Some(t), Some(k)) = (data.telemetry.as_ref(), peer_key) {
            t.unregister_peer(k);
        }
        return;
    }
    let total_pieces = data.piece_count();
    let mut peer_have = 0usize;

    // --- message loop ---
    // The peer's announced ut_metadata extension id (default 1). Replies to
    // the peer use this id; requests FROM the peer arrive on OUR id.
    let mut peer_ut_id: u8 = OUR_UT_METADATA_ID;
    loop {
        let mut len_buf = [0u8; 4];
        match tokio::time::timeout(IDLE_TIMEOUT, rd.read_exact(&mut len_buf)).await {
            Ok(Ok(_)) => {}
            _ => break,
        }
        let len = u32::from_be_bytes(len_buf) as usize;
        if len == 0 {
            continue; // keep-alive
        }
        if len > MAX_MSG_LEN {
            break;
        }
        let mut body = vec![0u8; len];
        if tokio::time::timeout(IDLE_TIMEOUT, rd.read_exact(&mut body)).await.is_err() {
            break;
        }
        let mid = body[0];
        let payload = &body[1..];
        match mid {
            MSG_BITFIELD => {
                // Count set bits for the peer's progress column.
                let mut count = 0usize;
                for (i, byte) in payload.iter().enumerate() {
                    for bit in 0..8 {
                        if byte & (0x80 >> bit) != 0 && i * 8 + bit < total_pieces {
                            count += 1;
                        }
                    }
                }
                peer_have = count.max(peer_have);
                if let (Some(t), Some(k)) = (data.telemetry.as_ref(), peer_key) {
                    let full = total_pieces > 0 && peer_have >= total_pieces;
                    let prog = if total_pieces > 0 {
                        peer_have as f64 / total_pieces as f64
                    } else {
                        0.0
                    };
                    t.update_peer(k, |rec: &mut PeerRecord| {
                        rec.detail.progress = prog;
                        rec.seed = full;
                        rec.detail.state = if full { "Seed".to_string() } else { "Peering".to_string() };
                    });
                }
            }
            MSG_HAVE => {
                peer_have += 1;
                if let (Some(t), Some(k)) = (data.telemetry.as_ref(), peer_key) {
                    let full = total_pieces > 0 && peer_have >= total_pieces;
                    let prog = if total_pieces > 0 {
                        (peer_have as f64 / total_pieces as f64).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    t.update_peer(k, |rec: &mut PeerRecord| {
                        rec.detail.progress = prog;
                        rec.seed = full;
                    });
                }
            }
            MSG_INTERESTED => {
                if let (Some(t), Some(k)) = (data.telemetry.as_ref(), peer_key) {
                    t.update_peer(k, |rec: &mut PeerRecord| {
                        rec.detail.state = "Interested".to_string();
                    });
                }
                if wr.write_all(&unchoke_message()).await.is_err() {
                    break;
                }
            }
            // 3 = not_interested: nothing to do (we stay unchoke'd; harmless).
            MSG_REQUEST => {
                if payload.len() < 12 {
                    continue;
                }
                let index = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let begin = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                let blk_len = u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]) as usize;
                if blk_len == 0 || blk_len > 32768 {
                    continue;
                }
                // BEP 3: a request must stay inside one piece; ignore malformed
                // requests instead of serving data across a piece boundary.
                if index as u64 >= data.piece_count() as u64 {
                    continue;
                }
                if (begin as u64) + (blk_len as u64) > data.piece_length {
                    continue;
                }
                let gstart = index as u64 * data.piece_length + begin as u64;
                match data.read_span(gstart, blk_len) {
                    Some(chunk) => {
                        if wr.write_all(&piece_message(index, begin, &chunk)).await.is_err() {
                            break;
                        }
                        let len = chunk.len() as u64;
                        data.uploaded
                            .fetch_add(len, std::sync::atomic::Ordering::Relaxed);
                        if let (Some(t), Some(k)) = (data.telemetry.as_ref(), peer_key) {
                            t.update_peer(k, |rec: &mut PeerRecord| {
                                rec.up_bytes += len;
                            });
                        }
                    }
                    None => break,
                }
            }
            MSG_EXTENDED => {
                if payload.is_empty() {
                    continue;
                }
                let ext_id = payload[0];
                let rest = &payload[1..];
                if ext_id == EXT_HANDSHAKE {
                    // Peer's extension handshake: learn its ut_metadata id
                    // (used when WE send it a ut_metadata message; we never do,
                    // but the default keeps replies well-formed).
                    if let Ok(Bencode::Dict(map)) = super::bencode::decode(rest) {
                        if let Some(m) = map.get("m").and_then(|v| v.as_dict()) {
                            if let Some(uid) = m.get("ut_metadata").and_then(|v| v.as_int()) {
                                // 0 is reserved for the extended handshake; a
                                // peer mapping ut_metadata to 0 is malformed.
                                if uid > 0 && uid <= 255 {
                                    peer_ut_id = uid as u8;
                                }
                            }
                        }
                    }
                } else if ext_id == OUR_UT_METADATA_ID {
                    // A ut_metadata request addressed to OUR extension id:
                    // {msg_type, piece}. Reply using the peer's id.
                    if let Ok(Bencode::Dict(map)) = super::bencode::decode(rest) {
                        let msg_type = map.get("msg_type").and_then(|v| v.as_int()).unwrap_or(-1);
                        if msg_type == META_REQUEST as i64 {
                            if let Some(piece) = map.get("piece").and_then(|v| v.as_int()) {
                                if piece >= 0 {
                                    let resp = metadata_response(peer_ut_id, piece as u32, &data.info_raw);
                                    if wr.write_all(&resp).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if let (Some(t), Some(k)) = (data.telemetry.as_ref(), peer_key) {
        t.unregister_peer(k);
    }
}

/// Spawn a peer listener (inbound): accept connections and serve each with
/// `handle_peer` until `running` is cleared. `live` is the shared count of
/// in-flight peers (inbound + outbound), capped at `max_peers`. Returns the
/// bound port and the join handle.
pub async fn spawn_peer_listener(
    running: Arc<AtomicBool>,
    data: Arc<SeedData>,
    port: u16,
    max_peers: usize,
    live: Arc<AtomicUsize>,
) -> Result<(u16, tokio::task::JoinHandle<()>), String> {
    // Try the requested port; fall back to any free port if it is taken.
    let listener = match TcpListener::bind(("0.0.0.0", port)).await {
        Ok(l) => l,
        Err(_) => TcpListener::bind(("0.0.0.0", 0)).await.map_err(|e| e.to_string())?,
    };
    let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    let handle = tokio::spawn(async move {
        loop {
            if !running.load(Ordering::Relaxed) {
                break;
            }
            let accepted = tokio::select! {
                acc = listener.accept() => acc,
                _ = tokio::time::sleep(Duration::from_millis(200)) => continue,
            };
            let Ok((stream, _addr)) = accepted else { continue };
            if live.fetch_add(1, Ordering::Relaxed) >= max_peers {
                live.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            let data = data.clone();
            let live2 = live.clone();
            tokio::spawn(async move {
                handle_peer(stream, data, false).await;
                live2.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
    Ok((actual_port, handle))
}

/// Spawn an outbound peer connector: dial peers received on `peer_rx` (DHT /
/// tracker discovery) and serve them, capped by the shared `live` counter.
/// Duplicate addresses, addresses currently being dialed, and `skip_addrs`
/// (our own listen endpoints) are filtered; failed or short-lived connections
/// get a 30 s backoff so a churning peer cannot fill the connection slots.
/// Runs until `running` is cleared or the discovery channel closes.
pub fn spawn_peer_connector(
    running: Arc<AtomicBool>,
    data: Arc<SeedData>,
    mut peer_rx: tokio::sync::mpsc::UnboundedReceiver<Addr>,
    max_peers: usize,
    live: Arc<AtomicUsize>,
    skip_addrs: Vec<SocketAddr>,
) -> tokio::task::JoinHandle<()> {
    let skip: HashSet<SocketAddr> = skip_addrs.into_iter().collect();
    let inflight: Arc<Mutex<HashSet<Addr>>> = Arc::new(Mutex::new(HashSet::new()));
    let backoff: Arc<Mutex<HashMap<Addr, Instant>>> = Arc::new(Mutex::new(HashMap::new()));
    tokio::spawn(async move {
        loop {
            if !running.load(Ordering::Relaxed) {
                break;
            }
            tokio::select! {
                maybe_peer = peer_rx.recv() => {
                    let Some(addr) = maybe_peer else { break }; // discovery closed
                    let sa = SocketAddr::V4(SocketAddrV4::new(addr.0, addr.1));
                    let now = Instant::now();
                    {
                        let mut bo = backoff.lock().unwrap();
                        bo.retain(|_, t| *t > now);
                        if bo.contains_key(&addr) {
                            continue;
                        }
                    }
                    if skip.contains(&sa) {
                        continue;
                    }
                    {
                        let mut infl = inflight.lock().unwrap();
                        if infl.contains(&addr) {
                            continue;
                        }
                        infl.insert(addr);
                    }
                    let data = data.clone();
                    let live2 = live.clone();
                    let inflight2 = inflight.clone();
                    let backoff2 = backoff.clone();
                    tokio::spawn(async move {
                        let started = Instant::now();
                        let mut ok = false;
                        if let Ok(Ok(stream)) = tokio::time::timeout(
                            Duration::from_secs(10),
                            TcpStream::connect(sa),
                        ).await {
                            ok = true; // connected; the peer is not "bad"
                            let cur = live2.fetch_add(1, Ordering::Relaxed);
                            if cur < max_peers {
                                handle_peer(stream, data, true).await;
                            }
                            live2.fetch_sub(1, Ordering::Relaxed);
                        }
                        inflight2.lock().unwrap().remove(&addr);
                        // A connection that failed or died immediately is
                        // suspicious: back it off before trying again.
                        if !ok || started.elapsed() < Duration::from_secs(5) {
                            backoff2.lock().unwrap().insert(addr, Instant::now() + Duration::from_secs(30));
                        }
                    });
                }
                _ = tokio::time::sleep(Duration::from_millis(200)) => {
                    if peer_rx.is_closed() {
                        break;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn handshake_format() {
        let ih = [0xaa; 20];
        let pid = [0xbb; 20];
        let hs = handshake(&ih, &pid);
        assert_eq!(hs.len(), 68);
        assert_eq!(hs[0], 19);
        assert_eq!(&hs[1..20], b"BitTorrent protocol");
        // BEP 10 extension bit: reserved[5] (byte index 25) = 0x10.
        assert_eq!(hs[25], 0x10);
        assert_eq!(&hs[20..25], &[0, 0, 0, 0, 0]);
        assert_eq!(&hs[26..28], &[0, 0]);
        assert_eq!(&hs[28..48], &ih);
        assert_eq!(&hs[48..68], &pid);
    }

    #[test]
    fn bitfield_all_set() {
        let bf = bitfield(10);
        // body = id(1) + ceil(10/8)=2 bit bytes = 3; frame = 4 + 3 = 7 total.
        assert_eq!(bf.len(), 7);
        assert_eq!(&bf[0..4], &3u32.to_be_bytes()); // body length prefix
        assert_eq!(bf[4], 5); // bitfield id
        assert_eq!(bf[5], 0xFF); // first 8 bits set
        assert_eq!(bf[6], 0xC0); // next 2 bits set
        assert!(bitfield(0).is_empty());
    }

    #[test]
    fn frame_prefixes_length() {
        let body = vec![1, 2, 3];
        let f = frame(&body);
        assert_eq!(&f[0..4], &3u32.to_be_bytes());
        assert_eq!(&f[4..], &body[..]);
    }

    fn seed_with_files(dir: &Path, files: &[(&str, &[u8])]) -> SeedData {
        let mut entries = Vec::new();
        let mut sizes = Vec::new();
        for (name, content) in files {
            let p = dir.join(name);
            std::fs::write(&p, content).unwrap();
            entries.push((name.to_string(), p));
            sizes.push(content.len() as u64);
        }
        let mut offsets = Vec::new();
        let mut acc = 0u64;
        for s in &sizes {
            offsets.push(acc);
            acc += s;
        }
        SeedData {
            entries,
            sizes,
            offsets,
            total: acc,
            piece_length: 4,
            info_hash: [0; 20],
            info_raw: vec![],
            peer_id: [0; 20],
            uploaded: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            telemetry: None,
        }
    }

    #[test]
    fn read_span_within_and_across_files() {
        let dir = std::env::temp_dir().join("bm_peer_span");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // file a = "abcd" (4 bytes), file b = "efgh" (4 bytes).
        let data = seed_with_files(&dir, &[("a", b"abcd"), ("b", b"efgh")]);
        // Within file a.
        assert_eq!(data.read_span(0, 2).unwrap(), b"ab".to_vec());
        // Across the boundary: span 2..6 = "abcd"[2..] + "efgh"[..2] = "cd"+"ef".
        assert_eq!(data.read_span(2, 4).unwrap(), b"cdef".to_vec());
        // Whole thing.
        assert_eq!(data.read_span(0, 8).unwrap(), b"abcdefgh".to_vec());
        // Past the end → None.
        assert!(data.read_span(6, 4).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn metadata_response_data_and_reject() {
        let info = vec![0x41u8; 40000]; // > 2 pieces of 16384
        // piece 0 → data (first 16384 bytes).
        let r0 = metadata_response(1, 0, &info);
        // frame(4) + [20, 1] + bencoded head + 16384 bytes.
        assert!(r0.len() > 16384);
        assert_eq!(r0[4], MSG_EXTENDED);
        assert_eq!(r0[5], 1);
        // piece past the end → reject (no chunk).
        let r_reject = metadata_response(1, 9999, &info);
        assert!(r_reject.len() < 100);
        // The reject body contains msg_type 2.
        let text = String::from_utf8_lossy(&r_reject);
        assert!(text.contains("msg_type"));
    }

    #[test]
    fn piece_count() {
        let dir = std::env::temp_dir().join("bm_peer_pcount");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let data = seed_with_files(&dir, &[("a", b"abcdefghij")]); // 10 bytes, piece_length 4 → 3 pieces
        assert_eq!(data.piece_count(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Read one length-prefixed message body from the stream.
    async fn read_message(stream: &mut TcpStream) -> Vec<u8> {
        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf).await.unwrap();
        let len = u32::from_be_bytes(len_buf) as usize;
        let mut body = vec![0u8; len];
        if len > 0 {
            stream.read_exact(&mut body).await.unwrap();
        }
        body
    }



    #[tokio::test]
    async fn peer_serves_piece_end_to_end() {
        let dir = std::env::temp_dir().join("bm_peer_e2e");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let data = Arc::new(seed_with_files(&dir, &[("a", b"abcdefghij")]));
        let running = Arc::new(AtomicBool::new(true));
        let live = Arc::new(AtomicUsize::new(0));
        let (port, handle) =
            spawn_peer_listener(running.clone(), data.clone(), 0, 50, live.clone()).await.unwrap();

        // Connect as a peer and complete the handshake.
        let mut stream = tokio::time::timeout(
            Duration::from_secs(5),
            TcpStream::connect(("127.0.0.1", port)),
        )
        .await
        .unwrap()
        .unwrap();
        stream
            .write_all(&handshake(&data.info_hash, &data.peer_id))
            .await
            .unwrap();
        let mut hs = [0u8; 68];
        stream.read_exact(&mut hs).await.unwrap();
        assert_eq!(&hs[1..20], b"BitTorrent protocol");
        assert_eq!(&hs[28..48], &data.info_hash);

        // Read the extended handshake + bitfield we announced.
        let _ext = read_message(&mut stream).await;
        let _bf = read_message(&mut stream).await;

        // interested → unchoke.
        stream.write_all(&frame(&[MSG_INTERESTED])).await.unwrap();
        let unchoke = read_message(&mut stream).await;
        assert_eq!(unchoke, vec![MSG_UNCHOKE]);

        // request piece 0, begin 0, length 4 → "abcd".
        let mut req = vec![MSG_REQUEST];
        req.extend_from_slice(&0u32.to_be_bytes());
        req.extend_from_slice(&0u32.to_be_bytes());
        req.extend_from_slice(&4u32.to_be_bytes());
        stream.write_all(&frame(&req)).await.unwrap();
        let piece = read_message(&mut stream).await;
        assert_eq!(piece[0], MSG_PIECE);
        assert_eq!(&piece[1..5], &0u32.to_be_bytes()); // index
        assert_eq!(&piece[5..9], &0u32.to_be_bytes()); // begin
        assert_eq!(&piece[9..], b"abcd");

        running.store(false, Ordering::Relaxed);
        handle.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An outbound connection must send its handshake FIRST (BEP 3): the mock
    /// server here reads it before replying, which is what libtorrent/qBittorrent
    /// expect from a connecting seeder.
    #[tokio::test]
    async fn outbound_peer_sends_handshake_first() {
        let dir = std::env::temp_dir().join("bm_peer_outbound");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let data = Arc::new(seed_with_files(&dir, &[("a", b"abcdefghij")]));
        let data_for_handler = data.clone();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _addr) = listener.accept().await.unwrap();
            // 1) Our handshake must arrive before anything else.
            let mut hs = [0u8; 68];
            stream.read_exact(&mut hs).await.unwrap();
            assert_eq!(&hs[1..20], b"BitTorrent protocol");
            assert_eq!(&hs[28..48], &data.info_hash);
            assert_eq!(hs[25], 0x10);
            // 2) Reply with our own handshake.
            stream
                .write_all(&handshake(&data.info_hash, &data.peer_id))
                .await
                .unwrap();
            // 3) Then the seeder announces ext handshake + bitfield.
            let _ext = read_message(&mut stream).await;
            let _bf = read_message(&mut stream).await;
        });
        let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(("127.0.0.1", port)))
            .await
            .unwrap()
            .unwrap();
        let handler = tokio::spawn(handle_peer(stream, data_for_handler, true));
        // Give the mock server time to finish its assertions, then drop the
        // handler (its message loop would otherwise wait for the idle timeout).
        let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
        handler.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BEP 10/9 direction test: the remote peer maps `ut_metadata` to id 7 in
    /// ITS handshake, then sends a request on OUR advertised id (1). Our reply
    /// must use the peer's id (7) — confusing the two directions leaves real
    /// libtorrent/qBittorrent clients stuck at "downloading metadata 0%".
    #[tokio::test]
    async fn ut_metadata_replies_on_peers_extension_id() {
        let dir = std::env::temp_dir().join("bm_peer_meta");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut data = seed_with_files(&dir, &[("a", b"abcdefghij")]);
        // Fake info metadata > one piece so the response carries real bytes.
        data.info_raw = (0..30000u32).map(|i| (i % 251) as u8).collect();
        let expected = data.info_raw.clone();
        let data = Arc::new(data);
        let running = Arc::new(AtomicBool::new(true));
        let live = Arc::new(AtomicUsize::new(0));
        let (port, handle) =
            spawn_peer_listener(running.clone(), data.clone(), 0, 50, live.clone()).await.unwrap();
        let mut stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(("127.0.0.1", port)))
            .await
            .unwrap()
            .unwrap();
        stream
            .write_all(&handshake(&data.info_hash, &data.peer_id))
            .await
            .unwrap();
        let mut hs = [0u8; 68];
        stream.read_exact(&mut hs).await.unwrap();
        let _ext = read_message(&mut stream).await;
        let _bf = read_message(&mut stream).await;

        // Our extended handshake, declaring the peer-side ut_metadata id 7.
        let mut ut = std::collections::BTreeMap::new();
        ut.insert("ut_metadata".to_string(), Bencode::int(7));
        let mut m = std::collections::BTreeMap::new();
        m.insert("m".to_string(), Bencode::Dict(ut));
        let mut ext_body = vec![MSG_EXTENDED, EXT_HANDSHAKE];
        ext_body.extend_from_slice(&encode(&Bencode::Dict(m)));
        stream.write_all(&frame(&ext_body)).await.unwrap();

        // Request metadata piece 0 using OUR id (advertised as 1 in the seeder's
        // extended handshake).
        let mut req = std::collections::BTreeMap::new();
        req.insert("msg_type".to_string(), Bencode::int(META_REQUEST as i64));
        req.insert("piece".to_string(), Bencode::int(0));
        let mut body = vec![MSG_EXTENDED, OUR_UT_METADATA_ID];
        body.extend_from_slice(&encode(&Bencode::Dict(req)));
        stream.write_all(&frame(&body)).await.unwrap();

        let resp = read_message(&mut stream).await;
        assert_eq!(resp[0], MSG_EXTENDED);
        assert_eq!(resp[1], 7, "response must use the peer's ut_metadata id");
        let (head, pos) = crate::torrent::bencode::decode_at(&resp[2..], 0).unwrap();
        let map = head.as_dict().unwrap();
        assert_eq!(map.get("msg_type").unwrap().as_int(), Some(META_DATA as i64));
        assert_eq!(map.get("total_size").unwrap().as_int(), Some(expected.len() as i64));
        let chunk = &resp[2 + pos..];
        assert_eq!(chunk.len(), META_PIECE_SIZE);
        assert_eq!(chunk, &expected[..META_PIECE_SIZE]);

        running.store(false, Ordering::Relaxed);
        handle.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}