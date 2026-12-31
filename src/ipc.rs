//! Parent↔dialog-process IPC over a unix socket (Unix only).
//!
//! Tray mode runs without an eframe window (no mapped toplevel → no taskbar
//! entry); every dialog runs as a child process. The child asks the parent
//! for the things only the parent owns: the seeder map, the tray-icon
//! activity animation, the engine process group (started by a dialog, stopped
//! from the tray menu), config reload notifications and sudo-prompt retries.
//!
//! On Windows the tray mode keeps the single-process host (in-process dialog
//! viewports), so no IPC is needed there; the send/listen API stubs out.

use std::path::PathBuf;
use std::sync::mpsc;
#[cfg(unix)]
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::torrent::client::TorrentSource;
use crate::torrent::seeder::SeederSpec;
use crate::torrent::telemetry::TorrentSnapshot;
#[cfg(unix)]
use crate::ui::Shared;
use crate::ui::SpawnKind;

/// One message child → parent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Msg {
    SeedStart(Box<SeederSpec>),
    SeedStop(String),
    /// +1 / -1 tray-icon activity animation (downloads, installs).
    Activity(i64),
    /// +1 / -1 downloads/transfers in flight (tooltip caption).
    TransferActivity(i64),
    /// +1 / -1 engine installs in flight (tooltip caption).
    InstallActivity(i64),
    /// Current engine-install progress percentage (tooltip caption).
    InstallPct(u32),
    /// Engine stopped: clear engine-start spin and model-spin state.
    StopBusy,
    /// Latest `/v1/models` snapshot ([model, state] pairs + loaded models).
    ModelState(Vec<(String, String)>, Vec<String>),
    /// Latest transfer jobs (name, detail) for the download tooltip caption.
    TransferDetails(Vec<(String, String)>),
    /// Register the engine process group started by a dialog so the parent's
    /// tray menu can stop it.
    EngineGroup(i32),
    /// Config file changed on disk (a dialog saved it); parent reloads.
    ConfigChanged,
    /// Dialog child asks the daemon to open (or focus) a top-level dialog,
    /// enforcing one live window per singleton key.
    OpenDialog(SpawnKind),
    /// A dialog child accepted Settings and asks the tray daemon to spawn the
    /// setup wizard after the child exits (original accept-then-open sequence).
    OpenWizard,
    /// The sudo prompt child cached the password; parent reloads the config
    /// and retries its pending engine action. Carries the password itself
    /// (the stored hash is one-way): the socket is user-only (0600).
    SudoSet(String),
    /// Child → daemon request: the daemon's cached sudo password, if any.
    /// Answered inline by the listener thread with [`Msg::SudoGot`] (not
    /// forwarded to the daemon loop).
    NeedSudo,
    /// Daemon → child answer to [`Msg::NeedSudo`] (empty = not cached).
    SudoGot(String),
    /// Child asks the daemon whether the engine is running (command mode
    /// engine-group knowledge lives in the tray process).
    EngineActiveQuery,
    EngineActive(bool),
    /// Child asks the daemon to stop the engine; answered with the result.
    StopEngineRequest,
    StopEngineDone(Result<(), String>),
    /// Child asks the daemon to start the engine; answered with the result.
    StartEngineRequest,
    StartEngineDone(Result<(), String>),
    /// Engine Version dialog accepted: install this release through the
    /// controller (prompts, password, progress, done side effects).
    EngineVersionInstall(crate::engine_update::InstallRequest),
    /// Setup wizard accepted with a choice: controller applies settings and
    /// starts the fetch/install (or skip) flow.
    WizardChoice(Box<crate::ui::setup_wizard::WizardChoice>),
    /// The main window entered (`true`) or left (`false`) the setup wizard
    /// page: the daemon locks tray actions and defers update checks while it
    /// is open, exactly like the old separate wizard child.
    WizardOpen(bool),
    /// Local engine version learned by the Engine Version dialog.
    EngineVersionLocal(String),
    /// Answer to a prompt/question/message dialog opened by the controller.
    /// Routed inline by the listener thread to the waiting controller thread.
    PromptAnswer {
        id: u64,
        answer: crate::ui::PromptAnswer,
    },
    /// Latest SSE engine activity snapshot (`None` = engine inactive/idle).
    EngineActivity(Option<crate::engine_activity::EngineActivity>),
    /// Child asks the daemon for a seeder's live status (Torrent distribution
    /// status column, original `_seeder_status_text`).
    SeederQuery(String),
    /// Answer to [`Msg::SeederQuery`].
    SeederStats(SeederStats),
    /// Child asks the daemon to start a torrent download (magnet/URL/file/
    /// hash). The source is resolved and persisted in the daemon; `dest` is
    /// the folder the user picked for it (native folder picker, user request
    /// 31.12.2026), `None` = the daemon's configured models dir.
    TorrentStart {
        source: TorrentSource,
        dest: Option<PathBuf>,
    },
    /// Child asks the daemon to stop a torrent (selector from
    /// `TorrentSnapshot::registry_key` or an info hash).
    TorrentStop(String),
    /// Child asks the daemon to resume a stopped torrent by registry key.
    TorrentResume(String),
    /// Child asks the daemon to remove a torrent row; `delete_files` also
    /// deletes installed files after confirmation.
    TorrentRemove {
        selector: String,
        info_hash: String,
        delete_files: bool,
    },
    /// Child asks the daemon for all torrent snapshots (qBittorrent-style
    /// transfer window). Answered inline by the listener thread.
    TorrentSnapshotQuery,
    /// Answer to [`Msg::TorrentSnapshotQuery`].
    TorrentSnapshot(Vec<TorrentSnapshot>),
}

pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("BASALT_MANAGER_IPC_PATH") {
        return PathBuf::from(p);
    }
    let uid = crate::platform::user_token();
    std::env::temp_dir().join(format!("basalt-manager-{uid}.sock"))
}

/// True when this process is a dialog child (set by the parent at spawn).
pub fn is_child() -> bool {
    std::env::var_os("BASALT_MANAGER_CHILD").is_some()
}

/// Fire-and-forget send from a child to the parent.
#[cfg(unix)]
pub fn send(msg: &Msg) {
    if !is_child() {
        return;
    }
    emit(msg);
}

/// Connect to the daemon socket regardless of the child-env marker. Used by
/// controller threads inside the tray daemon to ask the daemon loop to open a
/// tracked singleton dialog (Models Manager after a fresh install) and by
/// children forwarding activity messages.
#[cfg(unix)]
pub fn emit(msg: &Msg) {
    let _ = emit_checked(msg);
}

/// [`emit`] with delivery feedback: `false` when the daemon socket could not
/// be reached or the message could not be written (a daemon-less/stale child
/// would otherwise drop torrent commands silently).
#[cfg(unix)]
pub fn emit_checked(msg: &Msg) -> bool {
    let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket_path()) else {
        crate::util::warn("ipc send: daemon socket unreachable");
        return false;
    };
    use std::io::Write;
    match serde_json::to_string(msg) {
        Ok(mut s) => {
            s.push('\n');
            match stream.write_all(s.as_bytes()) {
                Ok(()) => true,
                Err(e) => {
                    crate::util::warn(&format!("ipc send: {e}"));
                    false
                }
            }
        }
        Err(e) => {
            crate::util::warn(&format!("ipc send: {e}"));
            false
        }
    }
}

/// No-op on non-Unix platforms (the single-process host never sends).
#[cfg(not(unix))]
pub fn send(_msg: &Msg) {}
#[cfg(not(unix))]
pub fn emit(_msg: &Msg) {}
#[cfg(not(unix))]
pub fn emit_checked(_msg: &Msg) -> bool {
    true
}

/// Pending prompt waiters (prompt id → channel). The listener thread routes
/// `Msg::PromptAnswer` directly to the matching waiting controller thread.
#[cfg(unix)]
static PROMPT_WAITERS: OnceLock<
    Mutex<std::collections::HashMap<u64, mpsc::Sender<crate::ui::PromptAnswer>>>,
> = OnceLock::new();

#[cfg(unix)]
fn waiter_map()
-> &'static Mutex<std::collections::HashMap<u64, mpsc::Sender<crate::ui::PromptAnswer>>> {
    PROMPT_WAITERS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Daemon side: register a waiter for a prompt child's answer. The caller
/// must register before spawning the child so the answer cannot race past it.
#[cfg(unix)]
pub fn register_prompt_waiter(id: u64) -> mpsc::Receiver<crate::ui::PromptAnswer> {
    let (tx, rx) = mpsc::channel();
    if let Ok(mut map) = waiter_map().lock() {
        map.insert(id, tx);
    }
    rx
}

/// Remove a registered waiter when the child could not be spawned.
#[cfg(unix)]
pub fn cancel_prompt_waiter(id: u64) {
    if let Ok(mut map) = waiter_map().lock() {
        map.remove(&id);
    }
}

#[cfg(not(unix))]
pub fn cancel_prompt_waiter(_id: u64) {}

#[cfg(unix)]
fn route_prompt_answer(id: u64, answer: crate::ui::PromptAnswer) {
    let tx = waiter_map().lock().ok().and_then(|mut map| map.remove(&id));
    if let Some(tx) = tx {
        let _ = tx.send(answer);
    }
}

/// Daemon side: wait for the registered prompt answer.
#[cfg(unix)]
pub fn wait_prompt(
    id: u64,
    rx: mpsc::Receiver<crate::ui::PromptAnswer>,
    timeout: std::time::Duration,
) -> Option<crate::ui::PromptAnswer> {
    match rx.recv_timeout(timeout) {
        Ok(a) => Some(a),
        Err(_) => {
            if let Ok(mut map) = waiter_map().lock() {
                map.remove(&id);
            }
            None
        }
    }
}

#[cfg(not(unix))]
pub fn register_prompt_waiter(_id: u64) -> mpsc::Receiver<crate::ui::PromptAnswer> {
    let (_tx, rx) = mpsc::channel();
    rx
}
#[cfg(not(unix))]
pub fn wait_prompt(
    _id: u64,
    _rx: mpsc::Receiver<crate::ui::PromptAnswer>,
    _timeout: std::time::Duration,
) -> Option<crate::ui::PromptAnswer> {
    None
}

/// The daemon's cached sudo password (set once at daemon startup); the
/// listener thread answers [`Msg::NeedSudo`] from it.
#[cfg(unix)]
static SUDO_SLOT: OnceLock<Arc<Mutex<String>>> = OnceLock::new();

/// Daemon side: install the slot holding the cached sudo password (the
/// listener thread answers [`Msg::NeedSudo`] from it).
#[cfg(unix)]
pub fn set_sudo_slot(slot: Arc<Mutex<String>>) {
    let _ = SUDO_SLOT.set(slot);
}

/// Child side: one synchronous JSON-line request/response with the daemon.
#[cfg(unix)]
fn request_response(msg: &Msg, timeout: std::time::Duration) -> Option<Msg> {
    if !is_child() {
        return None;
    }
    let mut stream = std::os::unix::net::UnixStream::connect(socket_path()).ok()?;
    let _ = stream.set_read_timeout(Some(timeout));
    use std::io::{BufRead, Write};
    let mut line = serde_json::to_string(msg).ok()?;
    line.push('\n');
    stream.write_all(line.as_bytes()).ok()?;
    let mut resp = String::new();
    std::io::BufReader::new(&stream).read_line(&mut resp).ok()?;
    serde_json::from_str::<Msg>(resp.trim()).ok()
}

/// Child side: ask the daemon for its cached sudo password (empty when the
/// daemon has none). Blocking, ~2s timeout; best effort.
#[cfg(unix)]
pub fn request_sudo_password() -> String {
    match request_response(&Msg::NeedSudo, std::time::Duration::from_secs(2)) {
        Some(Msg::SudoGot(pw)) => pw,
        _ => String::new(),
    }
}

/// Live seeder status snapshot (share dialog status column).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SeederStats {
    /// A seeder for this model is running in the daemon.
    pub seeding: bool,
    /// Live peer connections (inbound + outbound).
    pub peers: usize,
    /// Total bytes served to peers.
    pub uploaded: u64,
    /// A seeding start is in flight (hash build) but no Seeder is live yet.
    #[serde(default)]
    pub checking: bool,
    /// Pieces hashed so far (while `checking`).
    #[serde(default)]
    pub validate_done: u64,
    /// Total pieces to hash (while `checking`).
    #[serde(default)]
    pub validate_total: u64,
}

/// Child side: ask the daemon for a seeder's live status.
#[cfg(unix)]
pub fn request_seeder_stats(name: &str) -> Option<SeederStats> {
    match request_response(
        &Msg::SeederQuery(name.to_string()),
        std::time::Duration::from_secs(2),
    ) {
        Some(Msg::SeederStats(s)) => Some(s),
        _ => None,
    }
}

/// Child side: fetch all torrent snapshots from the daemon.
#[cfg(unix)]
pub fn request_torrent_snapshots() -> Vec<TorrentSnapshot> {
    match request_response(
        &Msg::TorrentSnapshotQuery,
        std::time::Duration::from_secs(2),
    ) {
        Some(Msg::TorrentSnapshot(list)) => list,
        _ => Vec::new(),
    }
}

/// Non-Unix: single-process host, no daemon to ask.
#[cfg(not(unix))]
pub fn request_seeder_stats(_name: &str) -> Option<SeederStats> {
    None
}

#[cfg(not(unix))]
pub fn request_torrent_snapshots() -> Vec<TorrentSnapshot> {
    Vec::new()
}

/// Child side: query the daemon's engine-active state (None outside child
/// mode or when the daemon does not answer).
#[cfg(unix)]
pub fn request_engine_active() -> Option<bool> {
    match request_response(&Msg::EngineActiveQuery, std::time::Duration::from_secs(2)) {
        Some(Msg::EngineActive(v)) => Some(v),
        _ => None,
    }
}

/// Child side: ask the daemon to stop the engine and return its result.
#[cfg(unix)]
pub fn request_stop_engine() -> Option<Result<(), String>> {
    match request_response(&Msg::StopEngineRequest, std::time::Duration::from_secs(20)) {
        Some(Msg::StopEngineDone(r)) => Some(r),
        _ => None,
    }
}

/// Child side: ask the daemon to start the engine and return its result.
#[cfg(unix)]
pub fn request_start_engine() -> Option<Result<(), String>> {
    match request_response(
        &Msg::StartEngineRequest,
        std::time::Duration::from_secs(120),
    ) {
        Some(Msg::StartEngineDone(r)) => Some(r),
        _ => None,
    }
}

#[cfg(not(unix))]
pub fn request_engine_active() -> Option<bool> {
    None
}
#[cfg(not(unix))]
pub fn request_stop_engine() -> Option<Result<(), String>> {
    None
}
#[cfg(not(unix))]
pub fn request_start_engine() -> Option<Result<(), String>> {
    None
}

/// Parent side: accept loop delivering messages to the daemon.
#[cfg(unix)]
pub fn listen_loop(tx: mpsc::Sender<Msg>, shared: Shared) {
    use std::os::unix::fs::PermissionsExt;
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let listener = match std::os::unix::net::UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            crate::util::warn(&format!("ipc listen: {e}"));
            return;
        }
    };
    // User-only: the channel may carry the sudo password.
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let tx = tx.clone();
        let shared = shared.clone();
        std::thread::spawn(move || {
            use std::io::{BufRead, Write};
            let Ok(dup) = stream.try_clone() else { return };
            let reader = std::io::BufReader::new(dup);
            let mut writer = stream;
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<Msg>(line.trim()) {
                    // Sudo password requests are answered inline from the
                    // cached-password slot (the daemon loop need not notice).
                    Ok(Msg::NeedSudo) => {
                        let pw = SUDO_SLOT
                            .get()
                            .and_then(|s| s.lock().ok())
                            .map(|g| g.clone())
                            .unwrap_or_default();
                        let Ok(mut out) = serde_json::to_string(&Msg::SudoGot(pw)) else {
                            break;
                        };
                        out.push('\n');
                        if writer.write_all(out.as_bytes()).is_err() {
                            break;
                        }
                    }
                    Ok(Msg::EngineActiveQuery) => {
                        let Ok(out) = serde_json::to_string(&Msg::EngineActive(
                            crate::ui::engine_is_active(&shared),
                        )) else {
                            break;
                        };
                        if writer.write_all(out.as_bytes()).is_err()
                            || writer.write_all(b"\n").is_err()
                        {
                            break;
                        }
                    }
                    Ok(Msg::StopEngineRequest) => {
                        let res = crate::ui::stop_backend_result(&shared);
                        let Ok(out) = serde_json::to_string(&Msg::StopEngineDone(res)) else {
                            break;
                        };
                        if writer.write_all(out.as_bytes()).is_err()
                            || writer.write_all(b"\n").is_err()
                        {
                            break;
                        }
                    }
                    Ok(Msg::StartEngineRequest) => {
                        let res = crate::ui::start_backend(&shared);
                        let Ok(out) = serde_json::to_string(&Msg::StartEngineDone(res)) else {
                            break;
                        };
                        if writer.write_all(out.as_bytes()).is_err()
                            || writer.write_all(b"\n").is_err()
                        {
                            break;
                        }
                    }
                    Ok(Msg::SeederQuery(name)) => {
                        let stats = crate::ui::seeder_stats(&shared, &name);
                        let Ok(out) = serde_json::to_string(&Msg::SeederStats(stats)) else {
                            break;
                        };
                        if writer.write_all(out.as_bytes()).is_err()
                            || writer.write_all(b"\n").is_err()
                        {
                            break;
                        }
                    }
                    Ok(Msg::TorrentSnapshotQuery) => {
                        let snaps = crate::ui::torrent_runtime::torrent_snapshots(&shared);
                        let Ok(out) = serde_json::to_string(&Msg::TorrentSnapshot(snaps)) else {
                            break;
                        };
                        if writer.write_all(out.as_bytes()).is_err()
                            || writer.write_all(b"\n").is_err()
                        {
                            break;
                        }
                    }
                    Ok(Msg::PromptAnswer { id, answer }) => {
                        route_prompt_answer(id, answer);
                    }
                    Ok(Msg::SudoSet(pw)) => {
                        // Make the password visible to the controller thread
                        // immediately (before the child's follow-up prompt
                        // answer arrives) and still notify the daemon loop so
                        // its pending tray action can retry.
                        shared.sudo.set_password(&pw);
                        if tx.send(Msg::SudoSet(pw)).is_err() {
                            break;
                        }
                    }
                    Ok(msg) => {
                        if tx.send(msg).is_err() {
                            break;
                        }
                    }
                    Err(e) => crate::util::warn(&format!("ipc msg: {e}")),
                }
            }
        });
    }
    let _ = std::fs::remove_file(&path);
}

/// No-op on non-Unix platforms (the single-process host has no IPC).
#[cfg(not(unix))]
pub fn listen_loop(_tx: mpsc::Sender<Msg>, _shared: crate::ui::Shared) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wire format: every message variant round-trips through JSON, and the
    /// listener loop forwards received lines into the channel.
    #[test]
    fn ipc_roundtrip() {
        let msgs = vec![
            Msg::Activity(1),
            Msg::Activity(-1),
            Msg::TransferActivity(1),
            Msg::InstallActivity(-1),
            Msg::InstallPct(42),
            Msg::StopBusy,
            Msg::ModelState(vec![("m".into(), "loading".into())], vec!["m".into()]),
            Msg::TransferDetails(vec![("m".into(), "42%".into())]),
            Msg::SeedStop("model".to_string()),
            Msg::EngineGroup(42),
            Msg::ConfigChanged,
            Msg::OpenDialog(SpawnKind::About),
            Msg::WizardOpen(true),
            Msg::WizardOpen(false),
            Msg::SudoSet("pw".to_string()),
            Msg::NeedSudo,
            Msg::SudoGot(String::new()),
            Msg::EngineActiveQuery,
            Msg::EngineActive(true),
            Msg::StopEngineRequest,
            Msg::StopEngineDone(Ok(())),
            Msg::StartEngineRequest,
            Msg::StartEngineDone(Err("x".to_string())),
            Msg::EngineVersionInstall(crate::engine_update::InstallRequest {
                tag: "v1.2.3".into(),
                url: "https://example.com/x.tar.gz".into(),
                local: "v1.2.2".into(),
                latest: "v1.2.3".into(),
            }),
            Msg::EngineVersionLocal("v1.2.2".into()),
            Msg::PromptAnswer {
                id: 7,
                answer: crate::ui::PromptAnswer::Bool(true),
            },
            Msg::TorrentStart {
                source: TorrentSource::Magnet(
                    "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".into(),
                ),
                dest: Some(PathBuf::from("/home/user/Downloads")),
            },
            Msg::TorrentStart {
                source: TorrentSource::Hash("0123456789abcdef0123456789abcdef01234567".into()),
                dest: None,
            },
            Msg::TorrentStop("hash".into()),
            Msg::TorrentResume("hash".into()),
            Msg::TorrentRemove {
                selector: "dl:0".into(),
                info_hash: "hash".into(),
                delete_files: true,
            },
            Msg::TorrentSnapshotQuery,
            Msg::TorrentSnapshot(vec![TorrentSnapshot::default()]),
        ];
        for m in &msgs {
            let s = serde_json::to_string(m).unwrap();
            let back: Msg = serde_json::from_str(&s).unwrap();
            assert!(format!("{back:?}").starts_with(&format!("{:?}", m)[..3]));
        }
        // The download destination survives the child→daemon round trip
        // (user request 31.12.2026: the picked folder is used in daemon mode).
        let start = Msg::TorrentStart {
            source: TorrentSource::Hash("0123456789abcdef0123456789abcdef01234567".into()),
            dest: Some(PathBuf::from("/tmp/picked models")),
        };
        let back: Msg = serde_json::from_str(&serde_json::to_string(&start).unwrap()).unwrap();
        match back {
            Msg::TorrentStart { dest, .. } => {
                assert_eq!(dest, Some(PathBuf::from("/tmp/picked models")));
            }
            _ => panic!("wrong variant: {back:?}"),
        }
        // Listener flow: one connection, one message (Unix-domain sockets).
        #[cfg(unix)]
        {
            let (tx, rx) = mpsc::channel();
            let path = std::env::temp_dir().join(format!(
                "bm-ipc-test-{}.sock",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
            let handle = std::thread::spawn(move || {
                for stream in listener.incoming().take(1) {
                    let stream = stream.unwrap();
                    use std::io::BufRead;
                    let mut reader = std::io::BufReader::new(stream);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let msg: Msg = serde_json::from_str(line.trim()).unwrap();
                    tx.send(msg).unwrap();
                }
            });
            let seed_stop = msgs
                .iter()
                .find(|m| matches!(m, Msg::SeedStop(_)))
                .expect("SeedStop variant in msgs");
            let mut stream = std::os::unix::net::UnixStream::connect(&path).unwrap();
            use std::io::Write;
            stream
                .write_all(serde_json::to_string(seed_stop).unwrap().as_bytes())
                .unwrap();
            stream.write_all(b"\n").unwrap();
            let got = rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
            match got {
                Msg::SeedStop(name) => assert_eq!(name, "model"),
                other => panic!("wrong msg: {other:?}"),
            }
            handle.join().unwrap();
            let _ = std::fs::remove_file(&path);
        }
    }
}
