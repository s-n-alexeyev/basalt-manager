//! Runtime half of the start-failure remediation: watch a just-spawned
//! command-mode engine, classify an early exit from its log tail, run the
//! engine doctor/preflight for extra context, and offer an actionable remedy
//! (next free port / smaller memory) through the standard prompt dialogs.

use std::time::{Duration, Instant};

use crate::i18n;
use crate::service;
use crate::startfail::{self, StartFailure, StartRemedy};
use crate::ui::{self, Shared};

fn port_accepts(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

fn configured_port(shared: &Shared) -> u16 {
    let cfg = shared.config();
    crate::engine::resolve_monitor_port(&cfg, &shared.sudo).unwrap_or(8080)
}

fn read_log_since(path: &std::path::Path, offset: u64) -> String {
    let Ok(bytes) = std::fs::read(path) else {
        return String::new();
    };
    let start = if bytes.len() as u64 >= offset && offset <= bytes.len() as u64 {
        offset as usize
    } else {
        0
    };
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

fn post_failure_diag_lines(shared: &Shared, cfg_path: Option<&std::path::Path>) -> Vec<String> {
    let Some(path) = cfg_path else {
        return Vec::new();
    };
    let (text, err) = shared.sudo.read_text_file(path);
    if !err.is_empty() && text.trim().is_empty() {
        return Vec::new();
    }
    let cfg = shared.config();
    let (exe, work_dir) = crate::engine_diag::resolve_engine_binary(&cfg, &shared.sudo);
    let models_dir = {
        let raw = cfg.models_dir.trim();
        if raw.is_empty() {
            None
        } else {
            Some(crate::util::expanduser(raw))
        }
    };
    let report = shared.rt.block_on(crate::engine_diag::run_preflight(
        exe.as_deref(),
        work_dir.as_deref(),
        &text,
        models_dir.as_deref(),
    ));
    if report.available && report.has_problems() {
        report.summary_lines()
    } else {
        Vec::new()
    }
}

/// Apply a "start with port N" remedy: rewrite `--port` in the launch command
/// when present, else set `server.port` in the engine config file.
pub fn apply_port_remedy(shared: &Shared, port: u16) -> Result<(), String> {
    let cfg = shared.config();
    if !cfg.launch_mode_is_daemon() {
        if let Some(cmd) = startfail::rewrite_command_port(&cfg.launch_command, port) {
            {
                let mut c = shared.cfg.lock().unwrap();
                c.launch_command = cmd;
            }
            shared.save_config();
            return Ok(());
        }
    }
    let Some(path) = crate::engine::resolve_basalt_config_path(&cfg, &shared.sudo) else {
        return Err(i18n::tr("Engine config file was not found."));
    };
    let (raw, err) = shared.sudo.read_text_file(&path);
    if !err.is_empty() && raw.trim().is_empty() {
        return Err(err);
    }
    let Some(text) = startfail::set_config_port(&raw, port) else {
        return Err(i18n::tr("The engine config has no server port to change."));
    };
    let werr = shared.sudo.write_text_file_if_changed(&path, &text);
    if werr.is_empty() { Ok(()) } else { Err(werr) }
}

/// Apply a "start with less memory" remedy: halve model contexts/slots in the
/// engine config file.
pub fn apply_smaller_memory(shared: &Shared) -> Result<(), String> {
    let cfg = shared.config();
    let Some(path) = crate::engine::resolve_basalt_config_path(&cfg, &shared.sudo) else {
        return Err(i18n::tr("Engine config file was not found."));
    };
    let (raw, err) = shared.sudo.read_text_file(&path);
    if !err.is_empty() && raw.trim().is_empty() {
        return Err(err);
    }
    let Some(text) = startfail::shrink_config_memory(&raw) else {
        return Err(i18n::tr(
            "Nothing to reduce: no context or parallel slots above their minimum.",
        ));
    };
    let werr = shared.sudo.write_text_file_if_changed(&path, &text);
    if werr.is_empty() { Ok(()) } else { Err(werr) }
}

/// Pre-start port conflict: offer the next free port through the standard
/// prompt on a worker thread (Go StartServer refuses to spawn when the port is
/// taken and reports `portBusyFailure` directly). On "yes" the remedy applies
/// the new port and restarts the engine.
pub fn offer_port_busy_start(shared: Shared, port: u16) {
    std::thread::spawn(move || {
        let failure = startfail::explain_failure(
            &["bind: address already in use".to_string()],
            1,
            port,
        );
        handle_failure(&shared, failure);
    });
}

fn notify_failure(shared: &Shared, failure: &StartFailure, extra: &[String]) {
    let mut body = failure.detail.clone();
    if !extra.is_empty() {
        body.push_str("\n\n");
        body.push_str(&extra.join("\n"));
    }
    let level = ui::MessageLevel::Warning;
    ui::install::message_box(shared, level, &failure.title, &body);
}

fn handle_failure(shared: &Shared, failure: StartFailure) {
    match failure.remedy {
        StartRemedy::Port(next) => {
            let question = i18n::tr_f("Start with port {port}?", &[("port", &next.to_string())]);
            let text = format!("{}\n\n{}", failure.detail, question);
            if ui::install::ask_question(shared, &failure.title, &text, true) {
                match apply_port_remedy(shared, next) {
                    Ok(()) => {
                        if let Err(e) = ui::start_backend(shared) {
                            let f = StartFailure {
                                title: failure.title,
                                detail: e,
                                remedy: StartRemedy::None,
                            };
                            notify_failure(shared, &f, &[]);
                        }
                    }
                    Err(e) => {
                        ui::install::message_box(
                            shared,
                            ui::MessageLevel::Critical,
                            &i18n::tr("Error"),
                            &i18n::tr_f("Could not change the port: {err}", &[("err", &e)]),
                        );
                    }
                }
            }
        }
        StartRemedy::Smaller => {
            let question = i18n::tr("Start with less memory?");
            let text = format!("{}\n\n{}", failure.detail, question);
            if ui::install::ask_question(shared, &failure.title, &text, true) {
                match apply_smaller_memory(shared) {
                    Ok(()) => {
                        if let Err(e) = ui::start_backend(shared) {
                            let f = StartFailure {
                                title: failure.title,
                                detail: e,
                                remedy: StartRemedy::None,
                            };
                            notify_failure(shared, &f, &[]);
                        }
                    }
                    Err(e) => {
                        ui::install::message_box(
                            shared,
                            ui::MessageLevel::Critical,
                            &i18n::tr("Error"),
                            &i18n::tr_f(
                                "Could not reduce the memory settings: {err}",
                                &[("err", &e)],
                            ),
                        );
                    }
                }
            }
        }
        StartRemedy::None => {
            let cfg = shared.config();
            let cfg_path = crate::engine::resolve_basalt_config_path(&cfg, &shared.sudo);
            let extra = post_failure_diag_lines(shared, cfg_path.as_deref());
            notify_failure(shared, &failure, &extra);
        }
    }
}

/// Port used by the engine (from argv/config), for pre-start busy checks.
pub fn engine_port(shared: &Shared) -> u16 {
    configured_port(shared)
}

/// Spawn the watcher for a just-started command-mode engine. It watches the
/// new log bytes for an early exit around the API port opening; an exit that
/// is ours (cmd_group still tracked) is classified and turned into a prompt.
/// `port_busy_at_start` distinguishes a real port conflict (another program
/// was already listening, so `port_accepts` must not be mistaken for success)
/// from our engine coming up; after the port opens the process must survive a
/// short grace period so an immediate post-bind crash is still classified.
pub fn spawn_start_watch(
    shared: Shared,
    pid: u32,
    gid: i32,
    log_offset: u64,
    port: u16,
    port_busy_at_start: bool,
) {
    std::thread::spawn(move || {
        let cfg = shared.config();
        let log_path = service::command_log_path(&cfg);
        let deadline = Instant::now() + Duration::from_secs(150);
        let mut port_opened_at: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let alive = crate::service::pid_alive(pid as i32);
            if alive && !port_busy_at_start && port_accepts(port) {
                match port_opened_at {
                    None => port_opened_at = Some(Instant::now()),
                    Some(t) if t.elapsed() >= Duration::from_secs(5) => {
                        return; // engine listening and stable: start succeeded
                    }
                    Some(_) => {}
                }
            }
            if !alive {
                break; // exited before/around the API port opening: classify below
            }
            if Instant::now() >= deadline {
                return; // still alive, just slow: don't call it a failure
            }
        }
        // A launcher could have parented the real engine; wait briefly and
        // check for live command-matching processes / a surviving listener
        // before declaring a crash.
        std::thread::sleep(Duration::from_millis(500));
        {
            let tracks = service::command_process_pids(&cfg.launch_command);
            if tracks.iter().any(|p| *p != pid as i32) {
                return; // real engine still alive under a different pid
            }
        }
        if !port_busy_at_start && port_opened_at.is_some() && port_accepts(port) {
            return; // our engine is still listening (daemonized child)
        }
        // Deliberate stop (or a newer start replaced the group): not a crash.
        let still_ours = {
            let mut slot = shared.cmd_group.lock().unwrap();
            if *slot == Some(gid) {
                *slot = None;
                true
            } else {
                false
            }
        };
        if !still_ours {
            return;
        }
        shared
            .engine_starting
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let raw = read_log_since(&log_path, log_offset);
        let lines = startfail::tail_lines(&raw, 80);
        let failure = if port_busy_at_start {
            // Another program was already listening on this port when we
            // launched; the new process exits without binding. The engine may
            // not print the bind error, so force the port conflict remedy.
            startfail::explain_failure(
                &["bind: address already in use".to_string()],
                1,
                port,
            )
        } else {
            startfail::explain_failure(&lines, 1, port)
        };
        handle_failure(&shared, failure);
    });
}

/// Report a direct start error (daemon start failure before any log watcher)
/// through a standard message dialog. Runs on a worker thread to keep the UI
/// loop free.
pub fn report_start_error(shared: Shared, err: String) {
    std::thread::spawn(move || {
        let title = i18n::tr("Basalt could not continue.");
        let text = if err.trim().is_empty() {
            i18n::tr("Basalt stopped unexpectedly.")
        } else {
            err
        };
        let cfg = shared.config();
        let cfg_path = crate::engine::resolve_basalt_config_path(&cfg, &shared.sudo);
        let extra = post_failure_diag_lines(&shared, cfg_path.as_deref());
        let f = StartFailure {
            title,
            detail: text,
            remedy: StartRemedy::None,
        };
        notify_failure(&shared, &f, &extra);
    });
}
