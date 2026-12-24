//! Isolated runtime probe for the torrent resume/seeding lifecycle (dev tool,
//! not shipped): reproduces the user's stopped registry entries against a
//! temporary HOME and verifies the fixed behaviour end to end:
//!
//! * `seed` mode — resume a stopped entry that can reuse its saved `.torrent`
//!   (validation signature match): the row must go Stopped → (Checking) →
//!   Seeding quickly (no re-hash), the listen/webseed ports must accept
//!   connections, the web seed must serve the first bytes, and `stop` must
//!   leave the registry stopped (`seeding=false, paused=true`) with the row
//!   back to Stopped.
//! * `cancel` mode — resume an entry that must RE-HASH (no valid cache): the
//!   row must show `Checking` with growing hash progress, then `stop` during
//!   the build must cancel it (row Stopped, registry stopped, NO error).
//!
//! Run through a wrapper that sets HOME/XDG_CONFIG_HOME to a temp dir with
//! copies of `config.json`, `torrent_registry.json` and `torrents/*.torrent`:
//!
//! ```text
//! HOME=$TMP XDG_CONFIG_HOME=$TMP/.config \
//!   cargo run --example torrent_resume_probe -- <registry-key> seed
//! HOME=$TMP XDG_CONFIG_HOME=$TMP/.config \
//!   cargo run --example torrent_resume_probe -- <registry-key> cancel 4
//! ```
//!
//! Exit codes: 0 = all checks passed, 2 = error phase, 3 = check failed.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use basalt_manager::config::Config;
use basalt_manager::sudo::Sudo;
use basalt_manager::torrent::telemetry::{TorrentPhase, TorrentSnapshot};
use basalt_manager::torrent::load_torrent_registry;
use basalt_manager::ui::torrent_runtime;
use basalt_manager::ui::{new_context, Shared};

fn row(shared: &Shared, key: &str) -> Option<TorrentSnapshot> {
    torrent_runtime::torrent_snapshots(shared)
        .into_iter()
        .find(|s| s.registry_key == key)
}

fn registry_flags(key: &str) -> (bool, bool, bool, Option<String>) {
    let reg = load_torrent_registry();
    match reg.get(key).and_then(|v| v.as_object()) {
        Some(obj) => (
            obj.get("seeding").and_then(|v| v.as_bool()).unwrap_or(false),
            obj.get("paused").and_then(|v| v.as_bool()).unwrap_or(false),
            obj.get("downloading").and_then(|v| v.as_bool()).unwrap_or(false),
            obj.get("error").and_then(|v| v.as_str()).map(String::from),
        ),
        None => (false, false, false, None),
    }
}

fn check(name: &str, ok: bool) -> bool {
    println!("[{}] {}", if ok { "OK" } else { "FAIL" }, name);
    ok
}

fn port_open(port: u16) -> bool {
    let addr = format!("127.0.0.1:{port}");
    addr.to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .map(|a| TcpStream::connect_timeout(&a, Duration::from_millis(800)).is_ok())
        .unwrap_or(false)
}

/// Fetch the first `n` bytes of the file through the web seed server.
fn webseed_first_bytes(port: u16, file: &str, n: usize) -> Option<Vec<u8>> {
    let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .ok()?;
    let req = format!(
        "GET /{} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nRange: bytes=0-{}\r\nConnection: close\r\n\r\n",
        basalt_manager::torrent::create::quote_path(file),
        n - 1
    );
    stream.write_all(req.as_bytes()).ok()?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).ok()?;
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let head = String::from_utf8_lossy(&buf[..split - 4]).into_owned();
    if !head.starts_with("HTTP/1.1 2") {
        println!("webseed head: {head}");
        return None;
    }
    let mut body = buf[split..].to_vec();
    body.truncate(n);
    Some(body)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let key = args.next().expect("usage: <registry-key> <seed|cancel> [cancel-after-secs]");
    let mode = args.next().unwrap_or_else(|| "seed".to_string());
    let cancel_after: u64 = args
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4);

    let cfg = Config::load();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let shared = new_context(cfg.clone(), Sudo::new(""), rt.handle().clone());
    let models_dir = {
        let d = cfg.models_dir.trim();
        if d.is_empty() {
            basalt_manager::paths::default_models_dir()
        } else {
            basalt_manager::util::expanduser(d)
        }
    };
    let file = key.clone();

    // 0. The row must exist and start STOPPED (the user's bug scenario).
    let (seeding0, _paused0, _dl0, _err0) = registry_flags(&key);
    let mut ok = check("registry entry exists and is stopped", !seeding0);
    let r0 = row(&shared, &key);
    ok &= check(
        "initial row phase is Stopped",
        r0.as_ref().map(|s| s.phase == TorrentPhase::Stopped).unwrap_or(false),
    );

    // 1. Resume the stopped row.
    torrent_runtime::resume_torrent(shared.clone(), &key);

    // 2. Poll the lifecycle.
    let budget = if mode == "cancel" {
        Duration::from_secs(cancel_after + 8)
    } else {
        Duration::from_secs(40)
    };
    let start = Instant::now();
    let mut saw_checking = false;
    let mut last_done = u64::MAX;
    let mut seeded_at: Option<Duration> = None;
    let mut cancelled = false;
    while start.elapsed() < budget {
        std::thread::sleep(Duration::from_millis(300));
        if let Some(s) = row(&shared, &key) {
            match s.phase {
                TorrentPhase::Checking => {
                    saw_checking = true;
                    if s.validate_done != last_done {
                        println!(
                            "  checking: {} / {} pieces ({} bytes)",
                            s.validate_done,
                            s.validate_total,
                            s.size
                        );
                        last_done = s.validate_done;
                    }
                    if mode == "cancel" && start.elapsed() >= Duration::from_secs(cancel_after) {
                        println!("  cancelling the build after {} s", cancel_after);
                        torrent_runtime::stop_torrent(&shared, &key);
                        cancelled = true;
                        break;
                    }
                }
                TorrentPhase::Seeding => {
                    seeded_at = Some(start.elapsed());
                    break;
                }
                TorrentPhase::Error => {
                    println!("  ERROR phase: {}", s.error);
                    std::process::exit(2);
                }
                _ => {}
            }
        }
    }

    if mode == "cancel" {
        // Cancelled build: row Stopped, registry stopped WITHOUT an error,
        // pending row gone.
        ok &= check("build was cancelled (stop during Checking)", cancelled);
        std::thread::sleep(Duration::from_millis(800));
        let r = row(&shared, &key);
        ok &= check(
            "row back to Stopped after cancel",
            r.as_ref().map(|s| s.phase == TorrentPhase::Stopped).unwrap_or(false),
        );
        let (seeding, paused, downloading, err) = registry_flags(&key);
        ok &= check(
            "registry stopped after cancel (no error)",
            !seeding && paused && !downloading && err.is_none(),
        );
        ok &= check(
            "no pending start left",
            shared.seeding_pending.lock().map(|m| m.is_empty()).unwrap_or(true),
        );
    } else {
        // Seeding mode (reuse expected): fast Seeding, ports + web seed live.
        let elapsed = seeded_at.unwrap_or_else(|| {
            println!("  never reached Seeding within 40 s");
            Duration::MAX
        });
        ok &= check("reached Seeding", seeded_at.is_some());
        ok &= check(
            "reused the saved .torrent (Seeding < 10 s, no re-hash)",
            elapsed < Duration::from_secs(10),
        );
        ok &= check(
            "Checking phase visible while starting (or instant reuse)",
            saw_checking || elapsed < Duration::from_secs(2),
        );
        let (seeding, paused, downloading, err) = registry_flags(&key);
        ok &= check(
            "registry seeding=true, paused=false, no error",
            seeding && !paused && !downloading && err.is_none(),
        );
        let seeding_port = cfg.seeding_port;
        let webseed_port = cfg.webseed_port;
        ok &= check(
            &format!("peer listen port {seeding_port} accepts connections"),
            port_open(seeding_port),
        );
        ok &= check(
            &format!("web seed port {webseed_port} accepts connections"),
            port_open(webseed_port),
        );
        let bytes = webseed_first_bytes(webseed_port, &file, 4096);
        ok &= check(
            "web seed serves the first 4 KiB of the model file",
            bytes.as_ref().map(|b| b.len() == 4096).unwrap_or(false),
        );
        // The live magnet must advertise the real LAN host in wire octet order
        // (the old byte-order bug produced 1.0.0.127 / 224.17.168.192).
        let lan = basalt_manager::platform::primary_lan_ip();
        let snap = row(&shared, &key);
        let magnet_ok = snap
            .as_ref()
            .map(|s| {
                let peer = format!("x.pe={lan}:{}", s.seeding_port);
                let webseed = format!(
                    "ws=http%3A%2F%2F{lan}%3A{}%2F",
                    s.webseed_port
                );
                let good = s.magnet.contains(&peer)
                    && s.magnet.contains(&webseed)
                    && !s.magnet.contains("1.0.0.127")
                    && !s.magnet.contains("224.17.168.192");
                println!(
                    "  magnet hints: host={lan} peer_port={} webseed_port={}",
                    s.seeding_port, s.webseed_port
                );
                good
            })
            .unwrap_or(false);
        ok &= check("magnet x.pe/ws hints use the live LAN host", magnet_ok);
        // Stop → registry stopped, row Stopped.
        torrent_runtime::stop_torrent(&shared, &key);
        std::thread::sleep(Duration::from_millis(800));
        let r = row(&shared, &key);
        ok &= check(
            "row back to Stopped after stop",
            r.as_ref().map(|s| s.phase == TorrentPhase::Stopped).unwrap_or(false),
        );
        let (seeding, paused, downloading, err) = registry_flags(&key);
        ok &= check(
            "registry stopped after stop (seeding=false, paused=true)",
            !seeding && paused && !downloading && err.is_none(),
        );
        ok &= check(
            "no pending start left",
            shared.seeding_pending.lock().map(|m| m.is_empty()).unwrap_or(true),
        );
        let _ = models_dir;
    }

    println!(
        "{}",
        if ok { "PROBE PASSED" } else { "PROBE FAILED" }
    );
    std::process::exit(if ok { 0 } else { 3 });
}
