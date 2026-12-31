//! Minimal pure-Rust BitTorrent client: magnet/.torrent/URL/hash input,
//! metadata via BEP 10/9 `ut_metadata`, piece download with SHA-1 verification,
//! resumable `.part` staging, install into `models_dir`, and a ready-to-seed
//! result registered in the torrent registry. Peer discovery uses trackers
//! (UDP/HTTP), DHT, LDP, `x.pe` magnet hints and BEP 11 `ut_pex`; HTTP web
//! seeds (`ws`) are fetched with Range requests as an additional source.

use std::collections::{BTreeMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::bencode::{Bencode, decode, encode};
use super::dht::{Addr, compact_peers};
use super::ldp::spawn_ldp;
use super::meta::{
    MagnetInfo, TorrentMeta, flat_basename, parse_info_hash, parse_info_raw, parse_magnet,
    parse_torrent_bytes, safe_relative_path, torrent_bytes_from_info_raw,
};
use super::peer::{frame, handshake};
use super::telemetry::{
    FileDetail, PeerRecord, TorrentPhase, TorrentTelemetry, TrackerDetail, client_name_from_peer_id,
};
use super::tracker::announce_tracker;

/// How the user supplied a torrent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TorrentSource {
    Magnet(String),
    Url(String),
    TorrentFile(PathBuf),
    Hash(String),
}

impl TorrentSource {
    /// Short human caption for the «Source» fact.
    pub fn caption(&self) -> String {
        match self {
            TorrentSource::Magnet(_) => "magnet link".to_string(),
            TorrentSource::Url(u) => u.clone(),
            TorrentSource::TorrentFile(p) => p.to_string_lossy().to_string(),
            TorrentSource::Hash(h) => h.clone(),
        }
    }
}

/// Parameters of one download job.
pub struct DownloadParams {
    pub source: TorrentSource,
    /// Configured models directory: holds the resume staging under
    /// `.torrent-download/<hash>` (never the install target).
    pub models_dir: PathBuf,
    /// Install destination: the folder the user picked for this download
    /// (native folder picker, user request 31.12.2026), defaults to
    /// `models_dir`. Files are installed here flat; duplicate detection
    /// refuses existing files in it.
    pub dest_dir: PathBuf,
    /// Directory for canonical `.torrent` files.
    pub torrents_dir: PathBuf,
    /// Built-in tracker list appended when the source has none.
    pub default_trackers: Vec<String>,
    /// Listen port advertised to trackers (the seeder will bind it later).
    pub seeding_port: u16,
    pub dht_enabled: bool,
    pub dht_nodes: Vec<String>,
    /// Stop flag (user «Stop» / shutdown).
    pub running: Arc<AtomicBool>,
    pub telemetry: Arc<TorrentTelemetry>,
}

/// Terminal state of a download job.
pub enum DownloadEnd {
    Completed(DownloadOutcome),
    Stopped,
    Failed(String),
}

/// Result of a completed download (ready to seed).
pub struct DownloadOutcome {
    pub meta: TorrentMeta,
    pub torrent_path: PathBuf,
    /// (flat relative name, absolute file path in the download destination)
    /// in torrent order.
    pub entries: Vec<(String, PathBuf)>,
}

impl DownloadOutcome {
    pub fn name(&self) -> &str {
        &self.meta.name
    }
}

/// Protocol constants (BEP 3 wire ids).
const MSG_CHOKE: u8 = 0;
const MSG_UNCHOKE: u8 = 1;
const MSG_INTERESTED: u8 = 2;
const MSG_HAVE: u8 = 4;
const MSG_BITFIELD: u8 = 5;
const MSG_REQUEST: u8 = 6;
const MSG_PIECE: u8 = 7;
const MSG_REJECT: u8 = 16;
const MSG_EXTENDED: u8 = 20;
const MSG_HAVE_ALL: u8 = 14;
/// Our advertised extension ids (we send requests to a peer on the id IT
/// advertised; replies to us arrive on OUR advertised ids).
const OUR_UT_METADATA_ID: u8 = 1;
const OUR_UT_PEX_ID: u8 = 2;
const EXT_HANDSHAKE: u8 = 0;
const META_REQUEST: u8 = 0;
const META_DATA: u8 = 1;
const META_REJECT: u8 = 2;
const META_PIECE_SIZE: usize = 16384;
const BLOCK_SIZE: usize = 16384;
const PIPELINE: usize = 16;
const MAX_METADATA: usize = 16 * 1024 * 1024;
const MAX_MSG_LEN: usize = 2 * 1024 * 1024;
const MAX_TORRENT_FILE: u64 = 8 * 1024 * 1024;
const DEFAULT_ANNOUNCE: Duration = Duration::from_secs(1800);
const EARLY_ANNOUNCE_WINDOW: Duration = Duration::from_secs(180);
const EARLY_ANNOUNCE_STEP: Duration = Duration::from_secs(30);
const SESSION_IDLE: Duration = Duration::from_secs(30);
const MAX_SESSIONS: usize = 6;

/// Generate a 20-byte peer id with our `-BM0001-` prefix.
fn make_peer_id() -> [u8; 20] {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let mut id = [0u8; 20];
    id[..8].copy_from_slice(b"-BM0001-");
    for b in &mut id[8..] {
        *b = rng.gen_range(0..=255);
    }
    id
}

/// Extended handshake for the leecher: advertise receiving `ut_metadata` on
/// id 1 and `ut_pex` on id 2. We never advertise metadata_size (we do not have
/// the info dict yet).
fn leecher_ext_handshake() -> Vec<u8> {
    let mut m = BTreeMap::new();
    m.insert(
        "ut_metadata".to_string(),
        Bencode::int(OUR_UT_METADATA_ID as i64),
    );
    m.insert("ut_pex".to_string(), Bencode::int(OUR_UT_PEX_ID as i64));
    let mut hi = BTreeMap::new();
    hi.insert("m".to_string(), Bencode::Dict(m));
    let mut body = vec![MSG_EXTENDED, EXT_HANDSHAKE];
    body.extend_from_slice(&encode(&Bencode::Dict(hi)));
    frame(&body)
}

fn merge_trackers(primary: &[String], default: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for t in primary.iter().chain(default.iter()) {
        let t = t.trim();
        if !t.is_empty() && !out.iter().any(|x: &String| x == t) {
            out.push(t.to_string());
        }
    }
    out
}

/// Decode `m` mapping from an extended handshake payload (without the leading
/// `[20, 0]`). Returns `(ut_metadata_id, metadata_size)`.
fn parse_ext_handshake(body: &[u8]) -> (Option<u8>, Option<usize>) {
    let mut ut_id = None;
    let mut meta_size = None;
    if let Ok(Bencode::Dict(map)) = decode(body) {
        if let Some(m) = map.get("m").and_then(|v| v.as_dict()) {
            if let Some(uid) = m.get("ut_metadata").and_then(|v| v.as_int()) {
                if uid > 0 && uid <= 255 {
                    ut_id = Some(uid as u8);
                }
            }
        }
        if let Some(ms) = map.get("metadata_size").and_then(|v| v.as_int()) {
            if ms > 0 && (ms as usize) <= MAX_METADATA {
                meta_size = Some(ms as usize);
            }
        }
    }
    (ut_id, meta_size)
}

/// Read one length-prefixed BitTorrent message. Keep-alives return an empty
/// vector. A timeout or IO failure is an error.
async fn read_message(
    rd: &mut tokio::net::tcp::OwnedReadHalf,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let mut len_buf = [0u8; 4];
    tokio::time::timeout(timeout, rd.read_exact(&mut len_buf))
        .await
        .map_err(|_| "peer timeout".to_string())?
        .map_err(|e| e.to_string())?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 {
        return Ok(Vec::new());
    }
    if len > MAX_MSG_LEN {
        return Err("oversized peer message".to_string());
    }
    let mut body = vec![0u8; len];
    tokio::time::timeout(timeout, rd.read_exact(&mut body))
        .await
        .map_err(|_| "peer timeout".to_string())?
        .map_err(|e| e.to_string())?;
    Ok(body)
}

/// Write the BEP 3 handshake + extension handshake on a fresh outgoing
/// connection (connecting side sends first), then read and validate the
/// peer's handshake. Returns the peer's 20-byte id and remote address.
async fn handshake_exchange(
    rd: &mut tokio::net::tcp::OwnedReadHalf,
    wr: &mut tokio::net::tcp::OwnedWriteHalf,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
) -> Result<[u8; 20], String> {
    let hs = handshake(info_hash, peer_id);
    tokio::time::timeout(Duration::from_secs(10), wr.write_all(&hs))
        .await
        .map_err(|_| "handshake write timeout".to_string())?
        .map_err(|e| e.to_string())?;
    let mut peer_hs = [0u8; 68];
    tokio::time::timeout(Duration::from_secs(10), rd.read_exact(&mut peer_hs))
        .await
        .map_err(|_| "handshake read timeout".to_string())?
        .map_err(|e| e.to_string())?;
    if peer_hs[0] != 19 || &peer_hs[1..20] != b"BitTorrent protocol" {
        return Err("not a BitTorrent handshake".to_string());
    }
    if &peer_hs[28..48] != info_hash {
        return Err("info hash mismatch".to_string());
    }
    let mut pid = [0u8; 20];
    pid.copy_from_slice(&peer_hs[48..68]);
    // Advertise extension support right after our handshake.
    tokio::time::timeout(
        Duration::from_secs(10),
        wr.write_all(&leecher_ext_handshake()),
    )
    .await
    .map_err(|_| "ext handshake timeout".to_string())?
    .map_err(|e| e.to_string())?;
    Ok(pid)
}

/// Input parsed/resolved to an info hash plus any metadata already known.
struct ResolvedSource {
    info_hash: [u8; 20],
    info_hash_hex: String,
    name_hint: String,
    trackers: Vec<String>,
    peer_hints: Vec<String>,
    webseeds: Vec<String>,
    meta: Option<TorrentMeta>,
    magnet_raw: String,
    source_desc: String,
}

async fn fetch_url_bytes(url: &str) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .user_agent("basalt-manager")
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_TORRENT_FILE {
            return Err("torrent file too large".to_string());
        }
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_TORRENT_FILE {
        return Err("torrent file too large".to_string());
    }
    Ok(bytes.to_vec())
}

async fn resolve_source(
    source: &TorrentSource,
    default_trackers: &[String],
) -> Result<ResolvedSource, String> {
    match source {
        TorrentSource::Magnet(raw) => {
            let m: MagnetInfo = parse_magnet(raw)?;
            let trackers = merge_trackers(&m.trackers, default_trackers);
            let name_hint = if !m.name.trim().is_empty() {
                m.name.clone()
            } else {
                format!("{}…", &m.info_hash_hex[..12])
            };
            Ok(ResolvedSource {
                info_hash: m.info_hash,
                info_hash_hex: m.info_hash_hex,
                name_hint,
                trackers,
                peer_hints: m.peer_hints,
                webseeds: m.webseeds,
                meta: None,
                magnet_raw: raw.clone(),
                source_desc: "magnet".to_string(),
            })
        }
        TorrentSource::Hash(h) => {
            let hash = parse_info_hash(h)
                .ok_or_else(|| "invalid info hash (expected 40-hex or 32-base32)".to_string())?;
            let hex = hex::encode(hash);
            Ok(ResolvedSource {
                info_hash: hash,
                info_hash_hex: hex.clone(),
                name_hint: format!("{}…", &hex[..12]),
                trackers: merge_trackers(&[], default_trackers),
                peer_hints: Vec::new(),
                webseeds: Vec::new(),
                meta: None,
                magnet_raw: String::new(),
                source_desc: format!("hash:{hex}"),
            })
        }
        TorrentSource::TorrentFile(path) => {
            let md = std::fs::metadata(path).map_err(|e| e.to_string())?;
            if md.len() > MAX_TORRENT_FILE {
                return Err("torrent file too large".to_string());
            }
            let blob = std::fs::read(path).map_err(|e| e.to_string())?;
            let mut meta = parse_torrent_bytes(&blob)?;
            let trackers = merge_trackers(&meta.trackers, default_trackers);
            meta.trackers = trackers.clone();
            Ok(ResolvedSource {
                info_hash: meta.info_hash,
                info_hash_hex: meta.info_hash_hex.clone(),
                name_hint: meta.name.clone(),
                trackers,
                peer_hints: Vec::new(),
                webseeds: meta.webseeds.clone(),
                meta: Some(meta),
                magnet_raw: String::new(),
                source_desc: path.to_string_lossy().to_string(),
            })
        }
        TorrentSource::Url(url) => {
            let blob = fetch_url_bytes(url).await?;
            let mut meta = parse_torrent_bytes(&blob)?;
            let trackers = merge_trackers(&meta.trackers, default_trackers);
            meta.trackers = trackers.clone();
            Ok(ResolvedSource {
                info_hash: meta.info_hash,
                info_hash_hex: meta.info_hash_hex.clone(),
                name_hint: meta.name.clone(),
                trackers,
                peer_hints: Vec::new(),
                webseeds: meta.webseeds.clone(),
                meta: Some(meta),
                magnet_raw: String::new(),
                source_desc: url.clone(),
            })
        }
    }
}

/// Fetch the raw info dictionary from one peer via BEP 10/9 `ut_metadata`.
/// The response pieces use OUR advertised extension id (1); the requests use
/// the peer's advertised `ut_metadata` id (from its handshake). This mirrors
/// libtorrent/qBittorrent behavior and must also work against arbitrary peer
/// ids (e.g. 7), not just libtorrent's default.
async fn fetch_metadata_stream(
    stream: TcpStream,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
) -> Result<Vec<u8>, String> {
    let (mut rd, mut wr) = stream.into_split();
    let _remote_pid = handshake_exchange(&mut rd, &mut wr, info_hash, peer_id).await?;

    // Wait for the peer's extended handshake: it carries metadata_size and the
    // id under which that peer accepts ut_metadata requests.
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut peer_ut: Option<u8> = None;
    let mut meta_size: Option<usize> = None;
    while peer_ut.is_none() || meta_size.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let msg = match read_message(&mut rd, remaining).await {
            Ok(m) => m,
            Err(_) => break,
        };
        if msg.is_empty() || msg[0] != MSG_EXTENDED || msg.len() < 2 {
            continue;
        }
        if msg[1] == EXT_HANDSHAKE {
            let (ut, ms) = parse_ext_handshake(&msg[2..]);
            if ut.is_some() {
                peer_ut = ut;
            }
            if ms.is_some() {
                meta_size = ms;
            }
        }
    }
    let Some(peer_ut) = peer_ut else {
        return Err("peer does not advertise ut_metadata".to_string());
    };
    let Some(meta_size) = meta_size else {
        return Err("peer did not announce metadata_size".to_string());
    };
    if meta_size == 0 {
        return Err("empty metadata".to_string());
    }
    let npieces = (meta_size + META_PIECE_SIZE - 1) / META_PIECE_SIZE;
    // Request every metadata piece on the PEER's advertised id.
    let mut req_out = Vec::new();
    for piece in 0..npieces {
        let mut m = BTreeMap::new();
        m.insert("msg_type".to_string(), Bencode::int(META_REQUEST as i64));
        m.insert("piece".to_string(), Bencode::int(piece as i64));
        let mut body = vec![MSG_EXTENDED, peer_ut];
        body.extend_from_slice(&encode(&Bencode::Dict(m)));
        req_out.extend_from_slice(&frame(&body));
    }
    tokio::time::timeout(Duration::from_secs(10), wr.write_all(&req_out))
        .await
        .map_err(|_| "metadata request timeout".to_string())?
        .map_err(|e| e.to_string())?;

    let mut pieces: Vec<Bencode> = Vec::new();
    let mut got: Vec<bool> = vec![false; npieces];
    let mut got_count = 0usize;
    let deadline = Instant::now() + Duration::from_secs(30);
    while got_count < npieces {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("metadata timeout".to_string());
        }
        let msg = read_message(&mut rd, remaining).await?;
        if msg.is_empty() || msg.len() < 2 || msg[0] != MSG_EXTENDED {
            continue;
        }
        let ext_id = msg[1];
        // Replies to our requests arrive on OUR advertised ut_metadata id (1).
        if ext_id != OUR_UT_METADATA_ID {
            continue;
        }
        let rest = &msg[2..];
        let (head, pos) = super::bencode::decode_at(rest, 0).map_err(|e| e.to_string())?;
        let Some(map) = head.as_dict() else {
            continue;
        };
        let msg_type = map.get("msg_type").and_then(|v| v.as_int()).unwrap_or(-1);
        if msg_type == META_REJECT as i64 {
            return Err("peer rejected metadata request".to_string());
        }
        if msg_type != META_DATA as i64 {
            continue;
        }
        let piece = map.get("piece").and_then(|v| v.as_int()).unwrap_or(-1);
        let total = map.get("total_size").and_then(|v| v.as_int()).unwrap_or(-1);
        if piece < 0 || piece as usize >= npieces {
            return Err("bad metadata piece index".to_string());
        }
        if total != meta_size as i64 {
            return Err("metadata total_size mismatch".to_string());
        }
        let chunk = &rest[pos..];
        let expected = (meta_size - piece as usize * META_PIECE_SIZE).min(META_PIECE_SIZE);
        if chunk.len() != expected {
            return Err("metadata piece length mismatch".to_string());
        }
        let idx = piece as usize;
        if !got[idx] {
            got[idx] = true;
            got_count += 1;
        }
        // Store raw chunk bytes directly (Bencode::Bytes avoids UTF-8 mangling).
        while pieces.len() <= idx {
            pieces.push(Bencode::bytes(Vec::new()));
        }
        pieces[idx] = Bencode::bytes(chunk.to_vec());
    }
    let mut raw = Vec::with_capacity(meta_size);
    for p in pieces {
        if let Some(b) = p.as_bytes() {
            raw.extend_from_slice(b);
        }
    }
    raw.truncate(meta_size);
    let mut h = Sha1::new();
    h.update(&raw);
    let actual: [u8; 20] = h.finalize().into();
    if actual != *info_hash {
        return Err("metadata hash does not match info hash".to_string());
    }
    Ok(raw)
}

/// One connection attempt to obtain metadata from `addr`.
async fn attempt_metadata(
    addr: SocketAddr,
    info_hash: [u8; 20],
    peer_id: [u8; 20],
) -> Option<Vec<u8>> {
    let res = tokio::time::timeout(Duration::from_secs(45), async move {
        let stream = tokio::time::timeout(Duration::from_secs(8), TcpStream::connect(addr))
            .await
            .ok()?
            .ok()?;
        fetch_metadata_stream(stream, &info_hash, &peer_id)
            .await
            .ok()
    })
    .await
    .ok()
    .flatten();
    res
}

/// Resumable download state persisted in the staging directory: the raw info
/// dictionary (so resume works without re-fetching metadata) and the pieces
/// already verified/written.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedState {
    info_hash: String,
    info_raw: String,
    have: Vec<bool>,
    trackers: Vec<String>,
}

fn load_state(staging_dir: &Path) -> Option<PersistedState> {
    let raw = std::fs::read_to_string(staging_dir.join("state.json")).ok()?;
    let st: PersistedState = serde_json::from_str(&raw).ok()?;
    if st.info_hash.len() != 40 || st.info_raw.is_empty() {
        return None;
    }
    Some(st)
}

fn save_state(st: &SharedDl) {
    let persisted = PersistedState {
        info_hash: st.meta.info_hash_hex.clone(),
        info_raw: hex::encode(&st.meta.info_raw),
        have: st.have.clone(),
        trackers: st.trackers.clone(),
    };
    let Ok(text) = serde_json::to_string(&persisted) else {
        return;
    };
    let tmp = st.state_path.with_extension("json.tmp");
    if std::fs::write(&tmp, text.as_bytes()).is_ok() {
        let _ = std::fs::rename(&tmp, &st.state_path);
    }
}

/// Shared mutable download state between peer sessions and HTTP web-seed
/// fetchers: which pieces are done, which are claimed by an active session,
/// and the staging files.
struct SharedDl {
    meta: Arc<TorrentMeta>,
    have: Vec<bool>,
    claimed: Vec<bool>,
    files: Vec<Arc<std::fs::File>>,
    offsets: Vec<u64>,
    sizes: Vec<u64>,
    state_path: PathBuf,
    last_save: Instant,
    trackers: Vec<String>,
    downloaded: u64,
}

impl SharedDl {
    fn all_have(&self) -> bool {
        self.have.iter().all(|h| *h)
    }
}

fn write_at(file: &std::fs::File, buf: &[u8], offset: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        let mut done = 0usize;
        while done < buf.len() {
            let n = file.write_at(&buf[done..], offset + done as u64)?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "short write",
                ));
            }
            done += n;
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0usize;
        while done < buf.len() {
            let n = file.seek_write(&buf[done..], offset + done as u64)?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "short write",
                ));
            }
            done += n;
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        use std::io::{Seek, SeekFrom, Write};
        let _ = (file, buf, offset);
        // Fallback is unreachable on supported platforms.
        Ok(())
    }
}

/// Write a verified piece buffer into the concatenated staging files at its
/// global piece offset, splitting across file boundaries.
fn write_piece_to_files(
    meta: &TorrentMeta,
    files: &[Arc<std::fs::File>],
    offsets: &[u64],
    sizes: &[u64],
    global_start: u64,
    buf: &[u8],
) -> Result<(), String> {
    let mut written = 0usize;
    let mut pos = global_start;
    let end = global_start + buf.len() as u64;
    let mut fidx = 0usize;
    while fidx < offsets.len() && offsets[fidx] + sizes[fidx] <= pos {
        fidx += 1;
    }
    while pos < end && fidx < offsets.len() {
        let fstart = offsets[fidx];
        let fend = fstart + sizes[fidx];
        if pos < fstart || pos >= fend {
            fidx += 1;
            continue;
        }
        let take = ((fend - pos) as usize).min(buf.len() - written);
        write_at(&files[fidx], &buf[written..written + take], pos - fstart)
            .map_err(|e| format!("write staging file: {e}"))?;
        written += take;
        pos += take as u64;
        let _ = meta;
        fidx += 1;
    }
    if written != buf.len() {
        return Err("piece write did not cover the buffer".to_string());
    }
    Ok(())
}

/// Create/prepare staging files under `staging_dir` (sizes set to the
/// torrent's lengths) and compute byte offsets. Returns handles + offsets.
fn prepare_staging(
    meta: &TorrentMeta,
    staging_dir: &Path,
) -> Result<(Vec<Arc<std::fs::File>>, Vec<u64>, Vec<u64>), String> {
    std::fs::create_dir_all(staging_dir).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    let mut offsets = Vec::new();
    let mut sizes = Vec::new();
    let mut acc = 0u64;
    for entry in &meta.files {
        let Some(relp) = safe_relative_path(&entry.rel) else {
            return Err("unsafe torrent file path".to_string());
        };
        let path = staging_dir.join(&relp);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| format!("open staging file: {e}"))?;
        let cur_len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if cur_len != entry.size {
            file.set_len(entry.size).map_err(|e| e.to_string())?;
        }
        offsets.push(acc);
        sizes.push(entry.size);
        files.push(Arc::new(file));
        acc += entry.size;
    }
    if acc != meta.total {
        return Err("file sizes do not add up to total".to_string());
    }
    Ok((files, offsets, sizes))
}

/// Per-file progress (0..1) derived from completed pieces.
fn file_progress_from_have(
    meta: &TorrentMeta,
    offsets: &[u64],
    sizes: &[u64],
    have: &[bool],
    piece_length: u64,
) -> Vec<FileDetail> {
    let mut out = Vec::with_capacity(meta.files.len());
    for (i, entry) in meta.files.iter().enumerate() {
        let fstart = offsets[i];
        let fsize = sizes[i];
        let mut done = 0u64;
        let mut pos = fstart;
        let fend = fstart + fsize;
        while pos < fend {
            let pidx = (pos / piece_length) as usize;
            let pstart = pidx as u64 * piece_length;
            let pend = pstart + meta.piece_len(pidx);
            let overlap_end = fend.min(pend);
            if pidx < have.len() && have[pidx] {
                done += overlap_end.saturating_sub(pos);
            }
            pos = overlap_end;
        }
        let prog = if fsize > 0 {
            (done as f64 / fsize as f64).clamp(0.0, 1.0)
        } else {
            1.0
        };
        out.push(FileDetail {
            path: entry.rel.clone(),
            size: fsize,
            progress: prog,
        });
    }
    out
}

/// Sum of verified bytes represented by `have`.
fn verified_bytes(meta: &TorrentMeta, have: &[bool]) -> u64 {
    have.iter()
        .enumerate()
        .filter(|(_, h)| **h)
        .map(|(i, _)| meta.piece_len(i))
        .sum()
}

/// Persist completed pieces (throttled unless `force`).
fn persist_state(shared: &Arc<Mutex<SharedDl>>, force: bool) {
    let mut g = match shared.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if !force && g.last_save.elapsed() < Duration::from_secs(1) {
        return;
    }
    g.last_save = Instant::now();
    save_state(&g);
}

/// Claim the next piece not done, not claimed, and present on this peer.
fn claim_piece(
    shared: &Arc<Mutex<SharedDl>>,
    peer_have: &HashSet<usize>,
    have_all: bool,
) -> Option<usize> {
    let mut g = shared.lock().ok()?;
    let n = g.have.len();
    for i in 0..n {
        if !g.have[i] && !g.claimed[i] && (have_all || peer_have.contains(&i)) {
            g.claimed[i] = true;
            return Some(i);
        }
    }
    None
}

/// Release a claimed piece (failed session / hash mismatch).
fn release_piece(shared: &Arc<Mutex<SharedDl>>, index: usize) {
    if let Ok(mut g) = shared.lock() {
        if index < g.claimed.len() {
            g.claimed[index] = false;
        }
    }
}

/// Mark a piece verified+written and update telemetry/state.
fn finish_piece(shared: &Arc<Mutex<SharedDl>>, telemetry: &Arc<TorrentTelemetry>, index: usize) {
    let (file_progs, piece_len, done_bytes, all_done) = {
        let Ok(mut g) = shared.lock() else {
            return;
        };
        if g.have[index] {
            g.claimed[index] = false;
            return;
        }
        let plen = g.meta.piece_len(index);
        g.have[index] = true;
        g.claimed[index] = false;
        g.downloaded += plen;
        let done_bytes = g.downloaded;
        let fp =
            file_progress_from_have(&g.meta, &g.offsets, &g.sizes, &g.have, g.meta.piece_length);
        let all = g.all_have();
        (fp, plen, done_bytes, all)
    };
    let _ = piece_len;
    telemetry.set_piece_have(index as u64);
    telemetry.downloaded.store(done_bytes, Ordering::Relaxed);
    telemetry.set_files(file_progs);
    if all_done {
        telemetry.set_phase(TorrentPhase::Completed);
    }
    persist_state(shared, all_done);
}

fn parse_bitfield_into(payload: &[u8], total: usize, set: &mut HashSet<usize>) {
    for (byte_i, byte) in payload.iter().enumerate() {
        for bit in 0..8 {
            if byte & (0x80 >> bit) != 0 {
                let idx = byte_i * 8 + bit;
                if idx < total {
                    set.insert(idx);
                }
            }
        }
    }
}

fn update_peer_availability(
    telemetry: &Arc<TorrentTelemetry>,
    peer_key: u64,
    peer_have: &HashSet<usize>,
    have_all: bool,
    total: usize,
) {
    let prog = if have_all {
        1.0
    } else if total > 0 {
        (peer_have.len() as f64 / total as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    telemetry.update_peer(peer_key, |rec: &mut PeerRecord| {
        rec.detail.progress = prog;
        rec.seed = prog >= 0.999;
        rec.detail.state = if rec.seed {
            "Seed".to_string()
        } else {
            "Interested".to_string()
        };
    });
}

/// Handle a BEP 11 `ut_pex` message from the peer: discover extra peers.
fn handle_pex(
    rest: &[u8],
    peer_tx: &tokio::sync::mpsc::UnboundedSender<Addr>,
    telemetry: &Arc<TorrentTelemetry>,
) {
    let Ok(Bencode::Dict(map)) = decode(rest) else {
        return;
    };
    let mut added = 0usize;
    if let Some(raw) = map.get("added").and_then(|v| v.as_bytes()) {
        for addr in compact_peers(raw) {
            added += 1;
            let _ = peer_tx.send(addr);
        }
    }
    if added > 0 {
        telemetry.peers_known.fetch_max(added, Ordering::Relaxed);
    }
}

/// Download one piece from the connected peer: pipeline block requests, verify
/// the SHA-1, and write the verified bytes into staging files. Also mutates
/// peer availability/choke state while reading.
#[allow(clippy::too_many_arguments)]
async fn download_piece(
    rd: &mut tokio::net::tcp::OwnedReadHalf,
    wr: &mut tokio::net::tcp::OwnedWriteHalf,
    shared: &Arc<Mutex<SharedDl>>,
    piece_idx: usize,
    peer_have: &mut HashSet<usize>,
    have_all: &mut bool,
    choked: &mut bool,
    telemetry: &Arc<TorrentTelemetry>,
    peer_key: u64,
    peer_tx: &tokio::sync::mpsc::UnboundedSender<Addr>,
) -> Result<(), String> {
    let (plen, piece_hash, piece_offset, meta_clone, files, offsets, sizes, total_pieces) = {
        let Ok(g) = shared.lock() else {
            return Err("download state poisoned".to_string());
        };
        (
            g.meta.piece_len(piece_idx),
            g.meta.pieces[piece_idx],
            g.meta.piece_offset(piece_idx),
            g.meta.clone(),
            g.files.clone(),
            g.offsets.clone(),
            g.sizes.clone(),
            g.have.len(),
        )
    };
    let plen = plen as usize;
    let nblocks = (plen + BLOCK_SIZE - 1) / BLOCK_SIZE;
    let mut buf = vec![0u8; plen];
    let mut got = vec![false; nblocks];
    let mut sent = vec![false; nblocks];
    let mut outstanding = 0usize;
    let mut received = 0usize;
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        if got.iter().all(|g| *g) && received >= plen {
            break;
        }
        if Instant::now() >= deadline {
            return Err("piece timeout".to_string());
        }
        if !*choked && outstanding < PIPELINE {
            let mut sent_request = false;
            for blk in 0..nblocks {
                if got[blk] || sent[blk] {
                    continue;
                }
                let begin = blk * BLOCK_SIZE;
                let blen = (plen - begin).min(BLOCK_SIZE);
                let mut body = Vec::with_capacity(13);
                body.push(MSG_REQUEST);
                body.extend_from_slice(&(piece_idx as u32).to_be_bytes());
                body.extend_from_slice(&(begin as u32).to_be_bytes());
                body.extend_from_slice(&(blen as u32).to_be_bytes());
                tokio::time::timeout(Duration::from_secs(15), wr.write_all(&frame(&body)))
                    .await
                    .map_err(|_| "request write timeout".to_string())?
                    .map_err(|e| e.to_string())?;
                sent[blk] = true;
                outstanding += 1;
                sent_request = true;
                if outstanding >= PIPELINE {
                    break;
                }
            }
            if !sent_request && outstanding == 0 && *choked {
                // Choked and nothing outstanding: wait for an unchoke message
                // below (the read blocks on the peer).
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let msg = read_message(rd, remaining.min(SESSION_IDLE)).await?;
        if msg.is_empty() {
            continue;
        }
        match msg[0] {
            MSG_PIECE => {
                if msg.len() < 9 {
                    continue;
                }
                let idx = u32::from_be_bytes([msg[1], msg[2], msg[3], msg[4]]) as usize;
                let begin = u32::from_be_bytes([msg[5], msg[6], msg[7], msg[8]]) as usize;
                let data = &msg[9..];
                if idx != piece_idx || begin >= plen {
                    continue;
                }
                let blk = begin / BLOCK_SIZE;
                if blk >= nblocks || begin != blk * BLOCK_SIZE {
                    return Err("malformed piece block offset".to_string());
                }
                let expected = (plen - blk * BLOCK_SIZE).min(BLOCK_SIZE);
                if data.len() != expected {
                    return Err("malformed piece block length".to_string());
                }
                if !got[blk] {
                    got[blk] = true;
                    buf[begin..begin + data.len()].copy_from_slice(data);
                    received += data.len();
                    sent[blk] = false;
                    outstanding = outstanding.saturating_sub(1);
                    telemetry.update_peer(peer_key, |rec: &mut PeerRecord| {
                        rec.dl_bytes += data.len() as u64;
                    });
                }
            }
            MSG_CHOKE => {
                *choked = true;
                outstanding = 0;
                for s in sent.iter_mut() {
                    *s = false;
                }
                telemetry.update_peer(peer_key, |rec: &mut PeerRecord| {
                    rec.detail.state = "Choked".to_string();
                });
            }
            MSG_UNCHOKE => {
                *choked = false;
                telemetry.update_peer(peer_key, |rec: &mut PeerRecord| {
                    rec.detail.state = "Unchoked".to_string();
                });
            }
            MSG_HAVE => {
                if msg.len() >= 5 {
                    let idx = u32::from_be_bytes([msg[1], msg[2], msg[3], msg[4]]) as usize;
                    if idx < total_pieces && peer_have.insert(idx) {
                        update_peer_availability(
                            telemetry,
                            peer_key,
                            peer_have,
                            *have_all,
                            total_pieces,
                        );
                    }
                }
            }
            MSG_BITFIELD => {
                parse_bitfield_into(&msg[1..], total_pieces, peer_have);
                update_peer_availability(telemetry, peer_key, peer_have, *have_all, total_pieces);
            }
            MSG_HAVE_ALL => {
                *have_all = true;
                update_peer_availability(telemetry, peer_key, peer_have, *have_all, total_pieces);
            }
            MSG_REJECT => {
                if msg.len() >= 13 {
                    let begin = u32::from_be_bytes([msg[5], msg[6], msg[7], msg[8]]) as usize;
                    let blk = begin / BLOCK_SIZE;
                    if blk < nblocks {
                        sent[blk] = false;
                        outstanding = outstanding.saturating_sub(1);
                    }
                }
            }
            MSG_EXTENDED => {
                if msg.len() >= 2 && msg[1] == OUR_UT_PEX_ID {
                    handle_pex(&msg[2..], peer_tx, telemetry);
                }
            }
            _ => {}
        }
    }
    let mut h = Sha1::new();
    h.update(&buf);
    let actual: [u8; 20] = h.finalize().into();
    if actual != piece_hash {
        return Err("piece SHA-1 mismatch".to_string());
    }
    write_piece_to_files(&meta_clone, &files, &offsets, &sizes, piece_offset, &buf)?;
    Ok(())
}

/// Run one connected leecher session against a peer until it has no claimable
/// pieces left (or fails). The session stays connected and pipelined so a
/// fast peer can finish many pieces; other connectors run in parallel.
async fn run_download_session(
    stream: TcpStream,
    remote_addr: SocketAddr,
    info_hash: [u8; 20],
    peer_id: [u8; 20],
    shared: Arc<Mutex<SharedDl>>,
    telemetry: Arc<TorrentTelemetry>,
    running: Arc<AtomicBool>,
    peer_tx: tokio::sync::mpsc::UnboundedSender<Addr>,
) -> Result<(), String> {
    let (mut rd, mut wr) = stream.into_split();
    let remote_pid = handshake_exchange(&mut rd, &mut wr, &info_hash, &peer_id).await?;
    let (ip, port) = match remote_addr {
        SocketAddr::V4(v4) => (*v4.ip(), v4.port()),
        SocketAddr::V6(v6) => {
            let ip = match v6.ip().to_ipv4_mapped() {
                Some(v4) => v4,
                None if v6.ip().is_loopback() => Ipv4Addr::LOCALHOST,
                None => Ipv4Addr::UNSPECIFIED,
            };
            (ip, v6.port())
        }
    };
    let peer_key = telemetry.register_peer(
        ip.to_string(),
        port,
        "Outbound",
        "D",
        client_name_from_peer_id(&remote_pid),
        false,
        0.0,
    );
    let result = run_download_session_body(
        &mut rd,
        &mut wr,
        ip,
        port,
        peer_key,
        shared,
        &telemetry,
        &running,
        &peer_tx,
        &remote_pid,
    )
    .await;
    telemetry.unregister_peer(peer_key);
    result
}

#[allow(clippy::too_many_arguments)]
async fn run_download_session_body(
    rd: &mut tokio::net::tcp::OwnedReadHalf,
    wr: &mut tokio::net::tcp::OwnedWriteHalf,
    _ip: Ipv4Addr,
    _port: u16,
    peer_key: u64,
    shared: Arc<Mutex<SharedDl>>,
    telemetry: &Arc<TorrentTelemetry>,
    running: &Arc<AtomicBool>,
    peer_tx: &tokio::sync::mpsc::UnboundedSender<Addr>,
    _remote_pid: &[u8; 20],
) -> Result<(), String> {
    // Express interest immediately (BEP 3: a peer unchokes interested peers).
    tokio::time::timeout(
        Duration::from_secs(15),
        wr.write_all(&frame(&[MSG_INTERESTED])),
    )
    .await
    .map_err(|_| "interested write timeout".to_string())?
    .map_err(|e| e.to_string())?;
    let total_pieces = {
        let Ok(g) = shared.lock() else {
            return Err("download state poisoned".to_string());
        };
        g.have.len()
    };
    let mut peer_have: HashSet<usize> = HashSet::new();
    let mut have_all = false;
    let mut got_availability = false;
    let mut choked = true;
    // Wait up to 5 s for the peer's bitfield/HAVE_ALL so we know which pieces
    // it can serve; a peer with an empty bitfield is not useful as a source.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !got_availability {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let msg = match read_message(rd, remaining).await {
            Ok(m) => m,
            Err(_) => break,
        };
        if msg.is_empty() {
            continue;
        }
        match msg[0] {
            MSG_BITFIELD => {
                parse_bitfield_into(&msg[1..], total_pieces, &mut peer_have);
                got_availability = true;
            }
            MSG_HAVE_ALL => {
                have_all = true;
                got_availability = true;
            }
            MSG_UNCHOKE => choked = false,
            MSG_CHOKE => choked = true,
            MSG_HAVE => {
                if msg.len() >= 5 {
                    let idx = u32::from_be_bytes([msg[1], msg[2], msg[3], msg[4]]) as usize;
                    if idx < total_pieces {
                        peer_have.insert(idx);
                    }
                }
            }
            MSG_EXTENDED => {
                if msg.len() >= 2 && msg[1] == OUR_UT_PEX_ID {
                    handle_pex(&msg[2..], peer_tx, telemetry);
                }
            }
            _ => {}
        }
    }
    update_peer_availability(telemetry, peer_key, &peer_have, have_all, total_pieces);
    if !have_all && peer_have.is_empty() {
        return Err("peer has no pieces".to_string());
    }
    loop {
        if !running.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Some(piece_idx) = claim_piece(&shared, &peer_have, have_all) else {
            return Ok(());
        };
        match download_piece(
            rd,
            wr,
            &shared,
            piece_idx,
            &mut peer_have,
            &mut have_all,
            &mut choked,
            telemetry,
            peer_key,
            peer_tx,
        )
        .await
        {
            Ok(()) => finish_piece(&shared, telemetry, piece_idx),
            Err(e) => {
                release_piece(&shared, piece_idx);
                return Err(e);
            }
        }
    }
}

/// Claim any piece not done/claimed (used by HTTP web-seed fetchers).
fn claim_any_piece(shared: &Arc<Mutex<SharedDl>>) -> Option<usize> {
    let mut g = shared.lock().ok()?;
    let n = g.have.len();
    for i in 0..n {
        if !g.have[i] && !g.claimed[i] {
            g.claimed[i] = true;
            return Some(i);
        }
    }
    None
}

/// Build per-file HTTP URLs from the torrent's `url-list` (`ws` magnet hints).
/// Single-file torrents use the URL directly; multi-file root URLs become
/// `root/<name>/<path components>` per BEP 12.
fn webseed_file_urls(meta: &TorrentMeta) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    for base in &meta.webseeds {
        let b = base.trim();
        if b.is_empty() {
            continue;
        }
        if meta.files.len() == 1 {
            let url = if b.ends_with('/') {
                format!("{}{}", b, super::create::quote_path(&meta.files[0].rel))
            } else {
                b.to_string()
            };
            if !out.iter().any(|(u, _)| u == &url) {
                out.push((url, 0));
            }
        } else {
            for (i, entry) in meta.files.iter().enumerate() {
                let url = format!(
                    "{}/{}",
                    b.trim_end_matches('/'),
                    super::create::quote_path(&entry.rel)
                );
                if !out.iter().any(|(u, _)| u == &url) {
                    out.push((url, i));
                }
            }
        }
    }
    out
}

async fn range_get(
    client: &reqwest::Client,
    url: &str,
    start: u64,
    len: u64,
) -> Result<Vec<u8>, String> {
    let end = start + len.saturating_sub(1);
    let resp = client
        .get(url)
        .header("Range", format!("bytes={start}-{end}"))
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    if status != 206 {
        return Err(format!("web seed returned HTTP {status}"));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() as u64 != len {
        return Err(format!(
            "web seed length mismatch: {} != {len}",
            bytes.len()
        ));
    }
    Ok(bytes.to_vec())
}

/// Fetch pieces from HTTP web seeds with Range requests, SHA-1 verify and
/// write into the same staging files. Runs concurrently with peer sessions and
/// claims pieces through the shared bitset so sources never duplicate work.
async fn run_webseed_worker(
    urls: Vec<(String, usize)>,
    shared: Arc<Mutex<SharedDl>>,
    telemetry: Arc<TorrentTelemetry>,
    running: Arc<AtomicBool>,
    client: reqwest::Client,
) -> Result<(), String> {
    let mut failures = 0usize;
    let meta = {
        let Ok(g) = shared.lock() else {
            return Ok(());
        };
        g.meta.clone()
    };
    while running.load(Ordering::Relaxed) {
        let done = {
            let Ok(g) = shared.lock() else {
                return Ok(());
            };
            g.all_have()
        };
        if done {
            return Ok(());
        }
        let Some(piece_idx) = claim_any_piece(&shared) else {
            return Ok(());
        };
        let res: Result<(), String> = async {
            let pstart = meta.piece_offset(piece_idx);
            let plen = meta.piece_len(piece_idx);
            let mut buf = vec![0u8; plen as usize];
            let mut written = 0usize;
            let mut pos = pstart;
            let end = pstart + plen;
            let mut fidx = 0usize;
            while pos < end && fidx < meta.files.len() {
                let fsize = meta.files[fidx].size;
                let fstart = meta.files[..fidx].iter().map(|f| f.size).sum::<u64>();
                let fend = fstart + fsize;
                if pos < fstart || pos >= fend {
                    fidx += 1;
                    continue;
                }
                let take = ((fend - pos) as usize).min((end - pos) as usize);
                let Some((url, _)) = urls.iter().find(|(_, fi)| *fi == fidx) else {
                    fidx += 1;
                    continue;
                };
                telemetry.set_webseed_status(url, "Downloading");
                let data = range_get(&client, url, pos - fstart, take as u64).await?;
                telemetry.set_webseed_status(url, "Active");
                buf[written..written + take].copy_from_slice(&data);
                written += take;
                pos += take as u64;
                fidx += 1;
            }
            if written as u64 != plen {
                return Err("web seed did not cover piece (missing file URL)".to_string());
            }
            let mut h = Sha1::new();
            h.update(&buf);
            let actual: [u8; 20] = h.finalize().into();
            if actual != meta.pieces[piece_idx] {
                return Err("web seed piece SHA-1 mismatch".to_string());
            }
            let (files, offsets, sizes, meta_clone) = {
                let Ok(g) = shared.lock() else {
                    return Err("download state poisoned".to_string());
                };
                (
                    g.files.clone(),
                    g.offsets.clone(),
                    g.sizes.clone(),
                    g.meta.clone(),
                )
            };
            write_piece_to_files(&meta_clone, &files, &offsets, &sizes, pstart, &buf)?;
            Ok(())
        }
        .await;
        match res {
            Ok(()) => {
                finish_piece(&shared, &telemetry, piece_idx);
                failures = 0;
            }
            Err(e) => {
                release_piece(&shared, piece_idx);
                failures += 1;
                if failures >= 3 {
                    telemetry.set_webseed_status(
                        urls.first().map(|(u, _)| u.as_str()).unwrap_or(""),
                        "Error",
                    );
                    return Err(e);
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
    }
    Ok(())
}

/// Connect to discovered peers and run parallel leecher sessions, capped by
/// `MAX_SESSIONS`. Failed/hash-bad/short-lived connections get backoff.
fn spawn_download_connector(
    running: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedDl>>,
    telemetry: Arc<TorrentTelemetry>,
    info_hash: [u8; 20],
    peer_id: [u8; 20],
    mut peer_rx: tokio::sync::mpsc::UnboundedReceiver<Addr>,
    peer_tx: tokio::sync::mpsc::UnboundedSender<Addr>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let active_sessions = Arc::new(AtomicUsize::new(0));
        let inflight: Arc<Mutex<HashSet<Addr>>> = Arc::new(Mutex::new(HashSet::new()));
        let backoff: Arc<Mutex<std::collections::HashMap<Addr, Instant>>> =
            Arc::new(Mutex::new(std::collections::HashMap::new()));
        let mut session_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
        loop {
            if !running.load(Ordering::Relaxed) {
                break;
            }
            tokio::select! {
                maybe = peer_rx.recv() => {
                    let Some(addr) = maybe else { break };
                    if active_sessions.load(Ordering::Relaxed) >= MAX_SESSIONS {
                        continue;
                    }
                    let now = Instant::now();
                    {
                        let mut bo = backoff.lock().unwrap();
                        bo.retain(|_, t| *t > now);
                        if bo.contains_key(&addr) {
                            continue;
                        }
                    }
                    {
                        let mut infl = inflight.lock().unwrap();
                        if !infl.insert(addr) {
                            continue;
                        }
                    }
                    let shared = shared.clone();
                    let telemetry = telemetry.clone();
                    let running2 = running.clone();
                    let peer_tx2 = peer_tx.clone();
                    let active2 = active_sessions.clone();
                    let inflight2 = inflight.clone();
                    let backoff2 = backoff.clone();
                    session_tasks.push(tokio::spawn(async move {
                        let sa = SocketAddr::V4(SocketAddrV4::new(addr.0, addr.1));
                        let started = Instant::now();
                        let mut short_or_err = true;
                        if let Ok(Ok(stream)) = tokio::time::timeout(
                            Duration::from_secs(8),
                            TcpStream::connect(sa),
                        ).await {
                            active2.fetch_add(1, Ordering::Relaxed);
                            let res = run_download_session(
                                stream, sa, info_hash, peer_id, shared, telemetry,
                                running2, peer_tx2,
                            ).await;
                            active2.fetch_sub(1, Ordering::Relaxed);
                            if res.is_ok() && started.elapsed() >= Duration::from_secs(5) {
                                short_or_err = false;
                            }
                            if let Err(e) = res {
                                let mut bo = backoff2.lock().unwrap();
                                let secs = if e.contains("hash mismatch") { 300 } else { 45 };
                                bo.insert(addr, Instant::now() + Duration::from_secs(secs));
                            }
                        }
                        if short_or_err {
                            backoff2
                                .lock()
                                .unwrap()
                                .insert(addr, Instant::now() + Duration::from_secs(30));
                        }
                        inflight2.lock().unwrap().remove(&addr);
                    }));
                }
                _ = tokio::time::sleep(Duration::from_millis(200)) => {
                    if peer_rx.is_closed() && active_sessions.load(Ordering::Relaxed) == 0 {
                        break;
                    }
                }
            }
            // Keep the task list bounded (reap finished handles).
            session_tasks.retain(|h| !h.is_finished());
        }
        for h in session_tasks {
            h.abort();
        }
    })
}

fn announce_delay_leecher(now: Instant, interval: Duration, fast_until: Instant) -> Duration {
    if now < fast_until {
        interval.min(EARLY_ANNOUNCE_STEP)
    } else {
        interval
    }
}

/// Leecher tracker loop: announces `started` then regular with real
/// `downloaded`/`left`; sends `completed` + `stopped` when the download
/// finished (before the new seeder session announces with its own peer id).
async fn announce_loop_leecher(
    running: Arc<AtomicBool>,
    completed: Arc<AtomicBool>,
    info_hash: [u8; 20],
    trackers: Vec<String>,
    port: u16,
    peer_tx: tokio::sync::mpsc::UnboundedSender<Addr>,
    peer_id: [u8; 20],
    tracker_key: i32,
    telemetry: Arc<TorrentTelemetry>,
) {
    struct St {
        url: String,
        interval: Duration,
        next: Instant,
        fast_until: Instant,
    }
    let now = Instant::now();
    let mut states: Vec<St> = trackers
        .into_iter()
        .map(|url| St {
            url,
            interval: DEFAULT_ANNOUNCE,
            next: now,
            fast_until: now + EARLY_ANNOUNCE_WINDOW,
        })
        .collect();
    let mut first = true;
    while running.load(Ordering::Relaxed) {
        let now = Instant::now();
        let due: Vec<usize> = states
            .iter()
            .enumerate()
            .filter(|(_, s)| s.next <= now)
            .map(|(i, _)| i)
            .collect();
        if !due.is_empty() {
            let event = if first { 2u32 } else { 0u32 };
            first = false;
            telemetry.tracker_update(|rows| {
                for row in rows.iter_mut() {
                    row.status = "Updating".to_string();
                }
            });
            let total = telemetry.total.load(Ordering::Relaxed);
            let downloaded = telemetry.downloaded.load(Ordering::Relaxed);
            let left = total.saturating_sub(downloaded);
            let futures = due.iter().map(|&i| {
                let url = states[i].url.clone();
                async move {
                    (
                        i,
                        announce_tracker(
                            &url,
                            &info_hash,
                            &peer_id,
                            port,
                            0,
                            downloaded,
                            left,
                            event,
                            tracker_key,
                            8,
                        )
                        .await,
                    )
                }
            });
            for (i, res) in futures::future::join_all(futures).await {
                let url = states[i].url.clone();
                match res {
                    Ok(resp) => {
                        let peers_len = resp.peers.len();
                        for p in resp.peers {
                            let _ = peer_tx.send(p);
                        }
                        if resp.interval > 0 {
                            states[i].interval = Duration::from_secs(resp.interval as u64);
                        }
                        let now_after = Instant::now();
                        let delay = announce_delay_leecher(
                            now_after,
                            states[i].interval,
                            states[i].fast_until,
                        );
                        states[i].next = now_after + delay;
                        telemetry
                            .peers_known
                            .fetch_max((resp.seeds + resp.leechers) as usize, Ordering::Relaxed);
                        telemetry.tracker_set(
                            &url,
                            TrackerDetail {
                                url: url.clone(),
                                status: "Working".to_string(),
                                error: String::new(),
                                interval: Some(resp.interval),
                                next_announce_secs: Some(delay.as_secs()),
                                seeds: Some(resp.seeds),
                                leechers: Some(resp.leechers),
                                peers: peers_len,
                            },
                        );
                    }
                    Err(e) => {
                        let now_after = Instant::now();
                        let delay = announce_delay_leecher(
                            now_after,
                            states[i].interval,
                            states[i].fast_until,
                        );
                        states[i].next = now_after + delay;
                        telemetry.tracker_set(
                            &url,
                            TrackerDetail {
                                url: url.clone(),
                                status: "Error".to_string(),
                                error: e,
                                interval: Some(states[i].interval.as_secs() as u32),
                                next_announce_secs: Some(delay.as_secs()),
                                ..Default::default()
                            },
                        );
                    }
                }
            }
        }
        let next_due = states
            .iter()
            .map(|s| s.next)
            .min()
            .unwrap_or_else(|| Instant::now() + DEFAULT_ANNOUNCE);
        let mut elapsed = Duration::ZERO;
        let step = Duration::from_millis(300);
        while elapsed < next_due.saturating_duration_since(Instant::now())
            && running.load(Ordering::Relaxed)
        {
            tokio::time::sleep(step).await;
            elapsed += step;
        }
    }
    let total = telemetry.total.load(Ordering::Relaxed);
    let downloaded = telemetry.downloaded.load(Ordering::Relaxed);
    let finished = completed.load(Ordering::Relaxed);
    let futures = states.iter().map(|s| {
        let url = s.url.clone();
        async move {
            if finished {
                let _ = announce_tracker(
                    &url,
                    &info_hash,
                    &peer_id,
                    port,
                    0,
                    total,
                    0,
                    1, // completed
                    tracker_key,
                    8,
                )
                .await;
            }
            let res = announce_tracker(
                &url,
                &info_hash,
                &peer_id,
                port,
                0,
                downloaded,
                total.saturating_sub(downloaded),
                3, // stopped
                tracker_key,
                8,
            )
            .await;
            (url, res)
        }
    });
    for (url, res) in futures::future::join_all(futures).await {
        telemetry.tracker_update(|rows| {
            if let Some(row) = rows.iter_mut().find(|r| r.url == url) {
                row.status = "Stopped".to_string();
                if let Err(e) = res {
                    row.error = e;
                }
            }
        });
    }
}

fn safe_registry_name(name: &str, hash: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == '\0' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        hash[..12].to_string()
    } else {
        trimmed.to_string()
    }
}

/// Compute the install plan (flat basenames in `models_dir`), refusing
/// duplicate basenames and existing destination files (never overwrite).
fn install_plan(meta: &TorrentMeta, models_dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut names = HashSet::new();
    let mut out = Vec::new();
    for entry in &meta.files {
        let Some(base) = flat_basename(&entry.rel) else {
            return Err("torrent file has an unsafe name".to_string());
        };
        if base == "." || base == ".." || base.contains('\0') {
            return Err("torrent file has an unsafe name".to_string());
        }
        if !names.insert(base.clone()) {
            return Err(format!("duplicate file name in torrent: {base}"));
        }
        let dest = models_dir.join(&base);
        if dest.exists() {
            return Err(format!(
                "file already exists, not overwriting: {}",
                dest.to_string_lossy()
            ));
        }
        out.push((base, dest));
    }
    Ok(out)
}

/// Store the validated signature + torrent format for a completed download in
/// the registry so the seeder reuses the exact downloaded `.torrent` (matching
/// the magnet's info hash) instead of rebuilding it with a different piece
/// length.
pub fn mark_registry_for_reuse(outcome: &DownloadOutcome) -> Result<(), String> {
    use serde_json::{Map, Value, json};
    let mut sig = Vec::new();
    for (_, path) in &outcome.entries {
        let md = std::fs::metadata(path).map_err(|e| e.to_string())?;
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        sig.push([mtime, md.len() as i64]);
    }
    let name = &outcome.meta.name;
    let mut reg = super::load_torrent_registry();
    let mut entry = Map::new();
    entry.insert("info_hash".to_string(), json!(outcome.meta.info_hash_hex));
    entry.insert("size".to_string(), json!(outcome.meta.total as i64));
    entry.insert("trackers".to_string(), json!(outcome.meta.trackers));
    entry.insert("seeding".to_string(), json!(false));
    entry.insert("downloading".to_string(), json!(false));
    entry.insert("paused".to_string(), json!(false));
    entry.insert(
        "torrent_path".to_string(),
        json!(outcome.torrent_path.to_string_lossy()),
    );
    entry.insert(
        "torrent_format".to_string(),
        json!(super::seeder::TORRENT_FORMAT),
    );
    entry.insert("validated".to_string(), json!(sig));
    entry.insert(
        "files".to_string(),
        json!(
            outcome
                .entries
                .iter()
                .map(|(rel, _)| rel.clone())
                .collect::<Vec<String>>()
        ),
    );
    // The folder the download installed into (the user-picked destination,
    // user request 31.12.2026): resume/seeding must look for the files here.
    if let Some((_, first)) = outcome.entries.first() {
        if let Some(parent) = first.parent() {
            entry.insert("save_path".to_string(), json!(parent.to_string_lossy()));
        }
    }
    reg.insert(name.clone(), Value::Object(entry));
    super::save_torrent_registry(&reg);
    Ok(())
}

/// Fill telemetry with metadata-derived fields (name, total, pieces, files,
/// trackers, magnet, web seeds).
fn apply_meta_telemetry(
    telemetry: &Arc<TorrentTelemetry>,
    meta: &TorrentMeta,
    trackers: &[String],
    magnet: &str,
) {
    telemetry.set_name(&meta.name);
    telemetry.total.store(meta.total, Ordering::Relaxed);
    telemetry
        .pieces_total
        .store(meta.piece_count() as u64, Ordering::Relaxed);
    telemetry.set_pieces_have_len(meta.piece_count() as u64);
    telemetry
        .piece_length
        .store(meta.piece_length, Ordering::Relaxed);
    telemetry.set_trackers(trackers);
    telemetry.set_files(
        meta.files
            .iter()
            .map(|f| FileDetail {
                path: f.rel.clone(),
                size: f.size,
                progress: 0.0,
            })
            .collect(),
    );
    telemetry.set_magnet(magnet);
    telemetry.set_webseeds(&meta.webseeds);
}

/// Run a full download job: resolve input, discover peers (trackers/DHT/LDP/
/// x.pe/PEX), fetch metadata if needed, download pieces (peer wire + HTTP web
/// seeds) with resume/SHA-1 verification, install into `models_dir` and return
/// a ready-to-seed outcome.
pub async fn run_download(p: DownloadParams) -> DownloadEnd {
    let telemetry = p.telemetry.clone();
    let wire_running = Arc::new(AtomicBool::new(true));
    let completed = Arc::new(AtomicBool::new(false));
    let resolved = match resolve_source(&p.source, &p.default_trackers).await {
        Ok(r) => r,
        Err(e) => {
            telemetry.set_error(e.clone());
            return DownloadEnd::Failed(e);
        }
    };
    let staging_dir = p
        .models_dir
        .join(".torrent-download")
        .join(&resolved.info_hash_hex);
    let state_path = staging_dir.join("state.json");
    let saved = load_state(&staging_dir);
    let mut trackers = resolved.trackers.clone();
    if let Some(st) = &saved {
        if st.info_hash.eq_ignore_ascii_case(&resolved.info_hash_hex) {
            trackers = merge_trackers(&trackers, &st.trackers);
        }
    }

    // Resume without metadata fetch when the saved state carries the raw info
    // dict whose SHA-1 matches this info hash.
    let mut meta_opt = resolved.meta.clone();
    if meta_opt.is_none() {
        if let Some(st) = &saved {
            let same_hash = st.info_hash.eq_ignore_ascii_case(&resolved.info_hash_hex);
            if same_hash {
                if let Ok(raw) = hex::decode(&st.info_raw) {
                    if let Ok(mut m) = parse_info_raw(&raw) {
                        if m.info_hash == resolved.info_hash {
                            m.trackers = trackers.clone();
                            meta_opt = Some(m);
                        }
                    }
                }
            }
        }
    }
    if let Some(m) = meta_opt.as_mut() {
        m.trackers = trackers.clone();
    }

    {
        if let Ok(mut h) = telemetry.info_hash.lock() {
            *h = resolved.info_hash_hex.clone();
        }
    }
    telemetry.set_source(&resolved.source_desc);
    telemetry.set_ports(p.seeding_port, 0);
    telemetry.set_phase(if meta_opt.is_some() {
        TorrentPhase::Downloading
    } else {
        TorrentPhase::Metadata
    });
    if let Some(m) = meta_opt.as_ref() {
        let mut ws = m.webseeds.clone();
        for w in &resolved.webseeds {
            if !ws.contains(w) {
                ws.push(w.clone());
            }
        }
        let mut m2 = m.clone();
        m2.webseeds = ws;
        meta_opt = Some(m2);
        let magnet = if !resolved.magnet_raw.is_empty() {
            resolved.magnet_raw.clone()
        } else {
            super::create::magnet_link_with_hints(
                &resolved.info_hash_hex,
                &meta_opt.as_ref().unwrap().name,
                &trackers,
                &[],
                &meta_opt.as_ref().unwrap().webseeds,
            )
        };
        apply_meta_telemetry(&telemetry, meta_opt.as_ref().unwrap(), &trackers, &magnet);
    } else {
        telemetry.set_name(&resolved.name_hint);
        telemetry.set_trackers(&trackers);
        let magnet = if !resolved.magnet_raw.is_empty() {
            resolved.magnet_raw.clone()
        } else {
            super::create::magnet_link(&resolved.info_hash_hex, &resolved.name_hint, &trackers)
        };
        telemetry.set_magnet(&magnet);
        telemetry.set_webseeds(&resolved.webseeds);
    }

    let peer_id = make_peer_id();
    let tracker_key: i32 = {
        use rand::Rng;
        rand::thread_rng().gen_range(i32::MIN..=i32::MAX)
    };
    let (peer_tx, mut peer_rx) = tokio::sync::mpsc::unbounded_channel::<Addr>();

    // Peer discovery tasks (shared for metadata and download phases).
    let tracker_handle = tokio::spawn(announce_loop_leecher(
        wire_running.clone(),
        completed.clone(),
        resolved.info_hash,
        trackers.clone(),
        p.seeding_port,
        peer_tx.clone(),
        peer_id,
        tracker_key,
        telemetry.clone(),
    ));
    let dht_handle = if p.dht_enabled {
        Some(super::dht::spawn_dht(
            wire_running.clone(),
            resolved.info_hash,
            p.seeding_port,
            peer_tx.clone(),
            &p.dht_nodes,
            Some(telemetry.clone()),
        ))
    } else {
        None
    };
    let ldp_handle = Some(spawn_ldp(
        wire_running.clone(),
        resolved.info_hash,
        p.seeding_port,
        peer_tx.clone(),
    ));
    // Direct magnet peer hints (`x.pe`, BEP 9 extension): literal IPv4 or
    // hostnames resolved asynchronously.
    let hints_task = {
        let hints = resolved.peer_hints.clone();
        let peer_tx_hints = peer_tx.clone();
        tokio::spawn(async move {
            let mut direct: Vec<Addr> = Vec::new();
            for h in hints {
                let Some((host, port)) = super::meta::parse_peer_hint(&h) else {
                    continue;
                };
                if let Ok(ip) = host.parse::<Ipv4Addr>() {
                    direct.push((ip, port));
                } else if let Ok(addrs) = tokio::net::lookup_host((host.as_str(), port)).await {
                    for sa in addrs {
                        if let SocketAddr::V4(v4) = sa {
                            direct.push((*v4.ip(), v4.port()));
                        }
                    }
                }
            }
            for a in direct {
                let _ = peer_tx_hints.send(a);
            }
        })
    };

    // Peers consumed by the metadata fetcher are remembered so the download
    // phase can dial them again (the connector otherwise misses addresses that
    // arrived during metadata fetch until the next tracker announce).
    let mut known_addrs: Vec<Addr> = Vec::new();

    // Metadata phase: fetch the raw info dict via ut_metadata from discovered
    // peers (magnet/info-hash input only).
    if meta_opt.is_none() {
        let mut attempts = tokio::task::JoinSet::new();
        let mut rx_open = true;
        let mut raw_found: Option<Vec<u8>> = None;
        let mut stopped = false;
        while raw_found.is_none() {
            if !p.running.load(Ordering::Relaxed) {
                stopped = true;
                break;
            }
            if attempts.len() < 8 && rx_open {
                tokio::select! {
                    maybe = peer_rx.recv() => {
                        match maybe {
                            Some(addr) => {
                                let ih = resolved.info_hash;
                                let pid = peer_id;
                                known_addrs.push(addr);
                                attempts.spawn(async move {
                                    let sa = SocketAddr::V4(SocketAddrV4::new(addr.0, addr.1));
                                    attempt_metadata(sa, ih, pid).await
                                });
                            }
                            None => rx_open = false,
                        }
                    }
                    Some(joined) = attempts.join_next(), if !attempts.is_empty() => {
                        if let Ok(Some(raw)) = joined {
                            raw_found = Some(raw);
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                }
            } else if !attempts.is_empty() {
                tokio::select! {
                    Some(joined) = attempts.join_next() => {
                        if let Ok(Some(raw)) = joined {
                            raw_found = Some(raw);
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                }
            } else {
                tokio::select! {
                    maybe = peer_rx.recv(), if rx_open => {
                        match maybe {
                            Some(addr) => {
                                let ih = resolved.info_hash;
                                let pid = peer_id;
                                known_addrs.push(addr);
                                attempts.spawn(async move {
                                    let sa = SocketAddr::V4(SocketAddrV4::new(addr.0, addr.1));
                                    attempt_metadata(sa, ih, pid).await
                                });
                            }
                            None => rx_open = false,
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                }
            }
        }
        attempts.abort_all();
        if stopped {
            wire_running.store(false, Ordering::Relaxed);
            if let Some(h) = dht_handle {
                h.abort();
            }
            if let Some(h) = ldp_handle {
                h.abort();
            }
            hints_task.abort();
            telemetry.set_phase(TorrentPhase::Stopped);
            let _ = tracker_handle;
            return DownloadEnd::Stopped;
        }
        let raw = raw_found.unwrap_or_default();
        let mut meta = match parse_info_raw(&raw) {
            Ok(m) => m,
            Err(e) => {
                telemetry.set_error(e.clone());
                return DownloadEnd::Failed(e);
            }
        };
        if meta.info_hash != resolved.info_hash {
            let e = "metadata hash mismatch".to_string();
            telemetry.set_error(e.clone());
            return DownloadEnd::Failed(e);
        }
        meta.trackers = trackers.clone();
        let mut ws = meta.webseeds.clone();
        for w in &resolved.webseeds {
            if !ws.contains(w) {
                ws.push(w.clone());
            }
        }
        meta.webseeds = ws;
        meta_opt = Some(meta);
    }
    let mut meta = match meta_opt {
        Some(m) => m,
        None => {
            let e = "metadata unavailable".to_string();
            telemetry.set_error(e.clone());
            return DownloadEnd::Failed(e);
        }
    };
    meta.trackers = trackers.clone();

    // Final metadata-derived telemetry + magnet string.
    let magnet = if !resolved.magnet_raw.is_empty() {
        resolved.magnet_raw.clone()
    } else {
        super::create::magnet_link_with_hints(
            &resolved.info_hash_hex,
            &meta.name,
            &trackers,
            &[],
            &meta.webseeds,
        )
    };
    apply_meta_telemetry(&telemetry, &meta, &trackers, &magnet);
    telemetry.set_phase(TorrentPhase::Downloading);

    // Validate/plan install early (never overwrite existing files, refuse
    // duplicate basenames) before spending time on a huge download. The plan
    // targets `dest_dir` — the folder the user picked for this download.
    let entries = match install_plan(&meta, &p.dest_dir) {
        Ok(e) => e,
        Err(e) => {
            telemetry.set_error(e.clone());
            return DownloadEnd::Failed(e);
        }
    };
    let mut have = vec![false; meta.piece_count()];
    if let Some(st) = &saved {
        if st.info_hash.eq_ignore_ascii_case(&resolved.info_hash_hex)
            && st.have.len() == have.len()
            && st.info_raw == hex::encode(&meta.info_raw)
        {
            have = st.have.clone();
        }
    }
    let (files, offsets, sizes) = match prepare_staging(&meta, &staging_dir) {
        Ok(v) => v,
        Err(e) => {
            telemetry.set_error(e.clone());
            return DownloadEnd::Failed(e);
        }
    };
    let initial_bytes = verified_bytes(&meta, &have);
    telemetry.downloaded.store(initial_bytes, Ordering::Relaxed);
    telemetry.set_files(file_progress_from_have(
        &meta,
        &offsets,
        &sizes,
        &have,
        meta.piece_length,
    ));
    telemetry.set_save_path(&p.dest_dir.to_string_lossy());

    // Sync the piece-map have vector with the (possibly resumed) bitfield
    // before `have` is moved into the shared state.
    telemetry.set_pieces_have_from(&have);
    let shared = Arc::new(Mutex::new(SharedDl {
        meta: Arc::new(meta.clone()),
        have,
        claimed: vec![false; meta.piece_count()],
        files,
        offsets,
        sizes,
        state_path: state_path.clone(),
        last_save: Instant::now() - Duration::from_secs(2),
        trackers: trackers.clone(),
        downloaded: initial_bytes,
    }));
    persist_state(&shared, true);

    // `peer_tx`/`peer_rx` are the two ends of one channel: discovery sources
    // (tracker, DHT, PEX, hints) send addresses through clones of `peer_tx`,
    // and the connector consumes them from `peer_rx`.
    // Re-feed peers discovered during metadata fetch so download sessions
    // connect immediately rather than waiting for the next tracker announce.
    for addr in &known_addrs {
        let _ = peer_tx.send(*addr);
    }
    let connector = spawn_download_connector(
        wire_running.clone(),
        shared.clone(),
        telemetry.clone(),
        resolved.info_hash,
        peer_id,
        peer_rx,
        peer_tx.clone(),
    );

    // HTTP web-seed fetchers (if the torrent carried `url-list` / `ws`).
    let ws_urls = webseed_file_urls(&meta);
    let mut webseed_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    if !ws_urls.is_empty() {
        let client = reqwest::Client::builder()
            .user_agent("basalt-manager")
            .gzip(false)
            .build()
            .ok();
        if let Some(client) = client {
            for _ in 0..2 {
                let urls = ws_urls.clone();
                let shared2 = shared.clone();
                let telemetry2 = telemetry.clone();
                let running2 = wire_running.clone();
                let client2 = client.clone();
                let h = tokio::spawn(async move {
                    let _ = run_webseed_worker(urls, shared2, telemetry2, running2, client2).await;
                });
                webseed_tasks.push(h);
            }
        }
    }

    // Wait for all pieces (or user Stop).
    let mut stopped = false;
    loop {
        if !p.running.load(Ordering::Relaxed) {
            stopped = true;
            break;
        }
        let done = shared.lock().map(|g| g.all_have()).unwrap_or(false);
        if done {
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    if stopped {
        wire_running.store(false, Ordering::Relaxed);
        persist_state(&shared, true);
        connector.abort();
        for h in webseed_tasks {
            h.abort();
        }
        if let Some(h) = dht_handle {
            h.abort();
        }
        if let Some(h) = ldp_handle {
            h.abort();
        }
        hints_task.abort();
        telemetry.set_phase(TorrentPhase::Stopped);
        let _ = tracker_handle;
        return DownloadEnd::Stopped;
    }

    // Completed: signal trackers (completed + stopped), stop helpers, install.
    completed.store(true, Ordering::Relaxed);
    wire_running.store(false, Ordering::Relaxed);
    connector.abort();
    for h in webseed_tasks {
        h.abort();
    }
    if let Some(h) = dht_handle {
        h.abort();
    }
    if let Some(h) = ldp_handle {
        h.abort();
    }
    hints_task.abort();
    // Release staging file handles before renaming (Windows compatibility).
    if let Ok(mut g) = shared.lock() {
        g.files.clear();
    }
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Final safety: re-check collisions, verify sizes, move into dest_dir.
    if let Err(e) = std::fs::create_dir_all(&p.dest_dir) {
        telemetry.set_error(e.to_string());
        return DownloadEnd::Failed(e.to_string());
    }
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (i, entry) in meta.files.iter().enumerate() {
        let Some(relp) = safe_relative_path(&entry.rel) else {
            let e = "unsafe staging path".to_string();
            telemetry.set_error(e.clone());
            return DownloadEnd::Failed(e);
        };
        let src = staging_dir.join(&relp);
        let (_, dst) = &entries[i];
        if dst.exists() {
            let e = format!("file appeared during download: {}", dst.to_string_lossy());
            telemetry.set_error(e.clone());
            return DownloadEnd::Failed(e);
        }
        let md_ok = std::fs::metadata(&src)
            .map(|m| m.len() == entry.size)
            .unwrap_or(false);
        if !md_ok {
            let e = format!("staging file size mismatch: {}", src.to_string_lossy());
            telemetry.set_error(e.clone());
            return DownloadEnd::Failed(e);
        }
        if let Err(err) = std::fs::rename(&src, dst) {
            // Roll back already moved files so a partial install never stays.
            for (s, d) in moved.iter().rev() {
                let _ = std::fs::rename(d, s);
            }
            let e = format!("install failed: {err}");
            telemetry.set_error(e.clone());
            return DownloadEnd::Failed(e);
        }
        moved.push((src, dst.clone()));
    }
    let _ = std::fs::remove_dir_all(&staging_dir);

    // Canonical .torrent built around the exact raw info dict (same hash).
    let name = safe_registry_name(&meta.name, &resolved.info_hash_hex);
    meta.name = name.clone();
    if let Err(e) = std::fs::create_dir_all(&p.torrents_dir) {
        telemetry.set_error(e.to_string());
        return DownloadEnd::Failed(e.to_string());
    }
    let torrent_path = p.torrents_dir.join(format!("{name}.torrent"));
    let torrent_bytes = torrent_bytes_from_info_raw(&meta.info_raw, &trackers);
    if let Err(e) = std::fs::write(&torrent_path, &torrent_bytes) {
        telemetry.set_error(e.to_string());
        return DownloadEnd::Failed(e.to_string());
    }
    telemetry.set_torrent_path(&torrent_path.to_string_lossy());
    telemetry.total.store(meta.total, Ordering::Relaxed);
    telemetry.downloaded.store(meta.total, Ordering::Relaxed);
    telemetry.set_phase(TorrentPhase::Completed);
    telemetry.set_files(
        meta.files
            .iter()
            .map(|f| FileDetail {
                path: f.rel.clone(),
                size: f.size,
                progress: 1.0,
            })
            .collect(),
    );
    DownloadEnd::Completed(DownloadOutcome {
        meta,
        torrent_path,
        entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::torrent::create::magnet_link_with_hints;
    use crate::torrent::seeder::{SeederSpec, start_seeder};

    /// End-to-end magnet download against our own seeder through peer wire
    /// (x.pe hint, no tracker/DHT): ut_metadata fetch → piece download with
    /// SHA-1 verification → staging → install. Ignored by default because it
    /// writes `.torrent` files under the config dir (run with a temp HOME).
    #[tokio::test]
    #[ignore]
    async fn download_end_to_end_from_local_seeder() {
        let root = std::env::temp_dir().join("bm_client_e2e");
        let _ = std::fs::remove_dir_all(&root);
        let src_dir = root.join("src");
        let models = root.join("models");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&models).unwrap();
        let src_file = src_dir.join("test_model.basalt");
        let data: Vec<u8> = (0..1_500_000u32)
            .map(|i| ((i.wrapping_mul(2654435761)) >> 13) as u8)
            .collect();
        std::fs::write(&src_file, &data).unwrap();
        let spec = SeederSpec {
            name: "test_model.basalt".to_string(),
            entries: vec![("test_model.basalt".to_string(), src_file.clone())],
            trackers: vec![],
            webseed_port: 0,
            comment: String::new(),
            seeding_port: 0,
            dht_enabled: false,
            dht_nodes: vec![],
        };
        let mut seeder = start_seeder(spec).await.unwrap();
        assert_eq!(seeder.info_hash.len(), 40);
        let hints = vec![format!("127.0.0.1:{}", seeder.seeding_port)];
        let magnet = magnet_link_with_hints(
            &seeder.info_hash,
            &seeder.name,
            &[],
            &hints,
            &[] as &[String],
        );
        let telemetry = Arc::new(TorrentTelemetry::new("", ""));
        let running = Arc::new(AtomicBool::new(true));
        // The user-picked install destination differs from the configured
        // models dir (staging): the download must install into `dest`.
        let dest = root.join("picked");
        std::fs::create_dir_all(&dest).unwrap();
        let params = DownloadParams {
            source: TorrentSource::Magnet(magnet),
            models_dir: models.clone(),
            dest_dir: dest.clone(),
            torrents_dir: root.join("torrents"),
            default_trackers: vec![],
            seeding_port: 0,
            dht_enabled: false,
            dht_nodes: vec![],
            running,
            telemetry: telemetry.clone(),
        };
        let end = tokio::time::timeout(Duration::from_secs(120), run_download(params))
            .await
            .expect("download timed out");
        let outcome = match end {
            DownloadEnd::Completed(o) => o,
            DownloadEnd::Stopped => panic!("download stopped unexpectedly"),
            DownloadEnd::Failed(e) => panic!("download failed: {e}"),
        };
        assert_eq!(outcome.meta.info_hash_hex, seeder.info_hash);
        assert!(outcome.torrent_path.is_file());
        let dest_file = dest.join("test_model.basalt");
        assert!(dest_file.is_file(), "installed file missing in dest");
        assert_eq!(
            std::fs::read(&dest_file).unwrap(),
            data,
            "downloaded bytes differ"
        );
        // The configured models dir stays empty: staging never installs there.
        assert!(!models.join("test_model.basalt").exists());
        // Telemetry reports the picked folder as the save path.
        let snap = telemetry.snapshot();
        assert_eq!(snap.save_path, dest.to_string_lossy());
        // Resume state/staging is removed after install.
        assert!(
            !models
                .join(".torrent-download")
                .join(&seeder.info_hash)
                .exists()
        );
        seeder.stop();
        let _ = std::fs::remove_dir_all(&root);
    }
}
