//! Log viewer — parity with the Python original's `LogWindow`:
//! command mode polls the engine HTTP API `/api/logs` (`Authorization: Bearer`,
//! incremental `after=<last id>`, 1 s interval, reset on engine restart, 401 /
//! three-error fallback to `tail -n N -F <log_path>`); daemon mode follows
//! `journalctl -u <service> -n N -f`. UI is the original's plain monospace
//! text area (no wrap, both scrollbars) filling the window (no bottom bar —
//! the user dropped the Close-button section; closing via Esc / window X).

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::Ui;
use serde_json::Value;

use crate::i18n;
use crate::service;
use crate::ui::Shared;

const DEFAULT_API_URL: &str = "http://127.0.0.1:8080/api/logs";

pub struct LogsApp {
    shared: Shared,
    service: String,
    lines: i64,
    command_mode: bool,
    text: String,
    /// Placeholder shown while the log is empty (waiting for API / API key
    /// required), like the original's QPlainTextEdit placeholder.
    placeholder: String,
    api_url: String,
    api_key: String,
    api_last_id: i64,
    api_initial: bool,
    api_failures: u32,
    api_stopped: bool,
    api_rx: Option<Receiver<ApiReply>>,
    last_poll: Instant,
    fallback_started: bool,
    log_path: Option<PathBuf>,
    /// Streaming `tail -F` fallback or `journalctl -f` child.
    follow_child: Option<Child>,
    follow_rx: Option<Receiver<String>>,
    /// Config generation this app last reacted to (the follow source is
    /// rebuilt from the new config when it changes — user request
    /// 22.12.2026: saved settings take effect immediately).
    cfg_gen: u64,
    /// Set by the Close button / Esc; the host closes the viewport.
    pub should_close: bool,
    /// Embedded as a main-window page: Esc does not close the window.
    pub page_mode: bool,
}

enum ApiReply {
    Network,
    Status(u16),
    Ok(String),
}

impl LogsApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let cfg = shared.config();
        let command_mode = !cfg.launch_mode_is_daemon() && !cfg.launch_command.trim().is_empty();
        let log_path = if command_mode {
            Some(service::command_log_path(&cfg))
        } else {
            None
        };
        // Original `LogWindow.__init__`: the URL/key are resolved from the
        // launch command/config and normalised to scheme://host:port/api/logs.
        let base = crate::engine::resolve_monitor_url(&cfg, &shared.sudo);
        let api_key = crate::engine::resolve_api_key(&cfg, &shared.sudo);
        let api_url = logs_api_url(&base);
        let service_name = cfg.service.clone();
        let lines = cfg.log_lines;
        let cfg_gen = shared.cfg_generation.load(Ordering::SeqCst);
        let mut app = Self {
            shared,
            service: service_name,
            lines,
            command_mode,
            text: String::new(),
            placeholder: String::new(),
            api_url,
            api_key,
            api_last_id: 0,
            api_initial: true,
            api_failures: 0,
            api_stopped: false,
            api_rx: None,
            last_poll: Instant::now() - Duration::from_secs(2),
            fallback_started: false,
            log_path,
            follow_child: None,
            follow_rx: None,
            cfg_gen,
            should_close: false,
            page_mode: false,
        };
        if command_mode {
            app.placeholder = i18n::tr_f(
                "Waiting for Basalt logs at {url}…",
                &[("url", &app.api_url)],
            );
            app.poll_api();
        } else {
            app.placeholder = i18n::tr_f("{service} Service Log", &[("service", &app.service)]);
            app.start_journal_follow();
        }
        app
    }

    /// One `/api/logs` poll (original `_poll_api_logs`).
    fn poll_api(&mut self) {
        if self.api_stopped || self.api_rx.is_some() {
            return;
        }
        let limit = self.lines.clamp(1, 500);
        let mut url = format!("{}?limit={}", self.api_url, limit);
        if !self.api_initial && self.api_last_id > 0 {
            url = format!("{}?after={}&limit=500", self.api_url, self.api_last_id);
        }
        let key = self.api_key.clone();
        let (tx, rx) = channel();
        self.api_rx = Some(rx);
        self.last_poll = Instant::now();
        self.shared.rt.spawn(async move {
            // Transfer timeout covers headers AND body (original
            // QNetworkRequest.setTransferTimeout(3000)).
            let msg = match tokio::time::timeout(Duration::from_secs(3), async {
                let client = reqwest::Client::new();
                let mut req = client.get(&url);
                if !key.is_empty() {
                    req = req.bearer_auth(key);
                }
                match req.send().await {
                    Ok(resp) => {
                        let status = resp.status().as_u16();
                        if status == 200 {
                            match resp.text().await {
                                Ok(body) => ApiReply::Ok(body),
                                Err(_) => ApiReply::Network,
                            }
                        } else {
                            ApiReply::Status(status)
                        }
                    }
                    Err(_) => ApiReply::Network,
                }
            })
            .await
            {
                Ok(reply) => reply,
                Err(_) => ApiReply::Network,
            };
            let _ = tx.send(msg);
        });
    }

    /// Apply one API reply (original `_on_api_logs`).
    fn handle_api_reply(&mut self, reply: ApiReply) {
        match reply {
            ApiReply::Status(401) => {
                self.api_stopped = true;
                self.placeholder = i18n::tr(
                    "Basalt requires an API key; add --api-key KEY or --api-key-file FILE to the launch command.",
                );
                self.start_command_fallback();
            }
            ApiReply::Network | ApiReply::Status(_) => {
                self.api_failures = self.api_failures.saturating_add(1);
                if self.api_failures >= 3 {
                    self.start_command_fallback();
                }
            }
            ApiReply::Ok(body) => {
                let parsed = parse_api_payload(&body);
                let Some((fresh, last)) = parsed else {
                    self.api_failures = self.api_failures.saturating_add(1);
                    if self.api_failures >= 3 {
                        self.start_command_fallback();
                    }
                    return;
                };
                self.api_failures = 0;

                // API recovered after a tail fallback: restart from scratch.
                if self.fallback_started {
                    self.stop_command_fallback();
                    self.text.clear();
                    self.api_last_id = 0;
                    self.api_initial = true;
                    self.last_poll = Instant::now() - Duration::from_secs(2);
                    return;
                }
                // Engine restarted (log ids went backwards): restart too.
                if !self.api_initial && last < self.api_last_id {
                    self.text.clear();
                    self.api_last_id = 0;
                    self.api_initial = true;
                    self.last_poll = Instant::now() - Duration::from_secs(2);
                    return;
                }

                let mut rows = Vec::new();
                for line in &fresh {
                    let Some(obj) = line.as_object() else {
                        continue;
                    };
                    let message = obj
                        .get("msg")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim_end();
                    if message.is_empty() {
                        continue;
                    }
                    let stamp = format_log_timestamp(log_timestamp(obj.get("t")));
                    let source = obj.get("src").and_then(Value::as_str).unwrap_or("");
                    let tag = match source {
                        "srv" => "server",
                        "eng" => "engine",
                        other => other,
                    };
                    rows.push(format_log_row(&stamp, tag, message));
                }
                if !rows.is_empty() {
                    append_text(&mut self.text, &rows.join("\n"));
                }
                // Original: last id is the last fresh line's id, else payload.last.
                let fresh_last = fresh
                    .last()
                    .and_then(|l| l.as_object())
                    .and_then(|o| o.get("id"))
                    .map(json_i64)
                    .unwrap_or(0);
                self.api_last_id = if fresh_last != 0 { fresh_last } else { last };
                self.api_initial = false;
            }
        }
    }

    /// Original `_start_command_fallback`: `tail -n N -F <log_path>`.
    fn start_command_fallback(&mut self) {
        if self.fallback_started || !self.command_mode {
            return;
        }
        let Some(path) = self.log_path.clone() else {
            return;
        };
        // Original `_command_output_log_path` yields None when no log file /
        // running command exists yet.
        if !path.is_file() {
            return;
        }
        let lines = self.lines.max(1).to_string();
        let mut cmd = Command::new("tail");
        cmd.args(["-n", &lines, "-F"]).arg(&path);
        cmd.stdout(Stdio::piped()).stderr(Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                let stdout = child.stdout.take();
                self.follow_child = Some(child);
                self.follow_rx = Some(spawn_line_reader(stdout));
                self.fallback_started = true;
            }
            Err(_) => {
                self.fallback_started = false;
            }
        }
    }

    fn stop_command_fallback(&mut self) {
        self.kill_follow();
        self.fallback_started = false;
    }

    /// Daemon mode: stream `journalctl -u <service> -n N -f` (original QProcess).
    fn start_journal_follow(&mut self) {
        let password = self.shared.sudo.password();
        let lines = self.lines.max(1).to_string();
        let mut cmd = if password.is_empty() {
            let mut c = Command::new("journalctl");
            c.arg("-u")
                .arg(&self.service)
                .arg("-n")
                .arg(&lines)
                .arg("-f");
            c
        } else {
            let mut c = Command::new("sudo");
            c.args(["-S", "journalctl", "-u"])
                .arg(&self.service)
                .arg("-n")
                .arg(&lines)
                .arg("-f");
            c
        };
        cmd.stdin(if password.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        });
        cmd.stdout(Stdio::piped()).stderr(Stdio::null());
        if let Ok(mut child) = cmd.spawn() {
            if !password.is_empty() {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(format!("{password}\n").as_bytes());
                }
            }
            let stdout = child.stdout.take();
            self.follow_child = Some(child);
            self.follow_rx = Some(spawn_line_reader(stdout));
        }
    }

    fn kill_follow(&mut self) {
        if let Some(mut child) = self.follow_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.follow_rx = None;
    }

    /// React to a config change made elsewhere (user request 22.12.2026):
    /// service / log lines / launch mode / monitor URL may have changed —
    /// tear the old follow source down and start from the new config.
    fn on_config_changed(&mut self) {
        let cfg = self.shared.config();
        let command_mode = !cfg.launch_mode_is_daemon() && !cfg.launch_command.trim().is_empty();
        let log_path = if command_mode {
            Some(service::command_log_path(&cfg))
        } else {
            None
        };
        let base = crate::engine::resolve_monitor_url(&cfg, &self.shared.sudo);
        let api_key = crate::engine::resolve_api_key(&cfg, &self.shared.sudo);
        let api_url = logs_api_url(&base);
        let changed = self.command_mode != command_mode
            || self.log_path != log_path
            || self.api_url != api_url
            || self.api_key != api_key
            || self.service != cfg.service
            || self.lines != cfg.log_lines;
        if !changed {
            return;
        }
        self.kill_follow();
        self.fallback_started = false;
        self.api_stopped = false;
        self.api_failures = 0;
        self.api_last_id = 0;
        self.api_initial = true;
        self.command_mode = command_mode;
        self.log_path = log_path;
        self.api_url = api_url;
        self.api_key = api_key;
        self.service = cfg.service.clone();
        self.lines = cfg.log_lines;
        self.text.clear();
        self.placeholder = if command_mode {
            i18n::tr_f(
                "Waiting for Basalt logs at {url}…",
                &[("url", &self.api_url)],
            )
        } else {
            i18n::tr_f("{service} Service Log", &[("service", &self.service)])
        };
        if command_mode {
            self.poll_api();
        } else {
            self.start_journal_follow();
        }
    }

    /// Drain API replies and streaming process output.
    fn drain_async(&mut self) {
        if let Some(rx) = self.api_rx.take() {
            match rx.try_recv() {
                Ok(reply) => self.handle_api_reply(reply),
                Err(TryRecvError::Empty) => self.api_rx = Some(rx),
                Err(TryRecvError::Disconnected) => {}
            }
        }
        if let Some(rx) = self.follow_rx.take() {
            let mut lines = Vec::new();
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok(line) => lines.push(line),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if !disconnected {
                self.follow_rx = Some(rx);
            }
            if !lines.is_empty() {
                let chunk = lines.join("\n");
                append_text(&mut self.text, &chunk);
            }
        }
    }

    fn cleanup(&mut self) {
        self.kill_follow();
        self.api_rx = None;
    }

    /// Render the dialog into `ui` (host viewport).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity); hosted as a
        // main-window page it is ignored.
        if !self.page_mode && super::esc_pressed(ui) {
            self.cleanup();
            self.should_close = true;
            return;
        }

        // Config generation hook (user request 22.12.2026): rebuild the
        // follow source when the service/log lines/launch mode/monitor URL
        // changed in another window or process.
        let cfg_gen_now = self.shared.cfg_generation.load(Ordering::SeqCst);
        if cfg_gen_now != self.cfg_gen {
            self.cfg_gen = cfg_gen_now;
            self.on_config_changed();
        }

        self.drain_async();
        // The original QTimer polls /api/logs once per second.
        if self.command_mode
            && !self.api_stopped
            && self.api_rx.is_none()
            && self.last_poll.elapsed() >= Duration::from_secs(1)
        {
            self.poll_api();
        }
        // Keep repainting while a poll/follow stream is active: QTimer/QProcess
        // parity — API replies and tail/journal lines must appear without user
        // input.
        let active = self.api_rx.is_some()
            || self.follow_child.is_some()
            || self.follow_rx.is_some()
            || (self.command_mode && !self.api_stopped);
        if active {
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }

        // Page backdrop in the card tone (user request 26.12.2026: the
        // Logs page gets the same styling as the other screens — «у логов
        // тоже сделай такое же оформление»).
        ui.painter().rect_filled(
            ui.available_rect_before_wrap(),
            egui::CornerRadius::same(crate::ui::widgets::CORNER_R as u8),
            crate::ui::widgets::pane_fill(ui),
        );
        // No bottom bar: the user asked to drop the Close-button section —
        // the text area fills the window; closing goes through Esc / window X.
        egui::CentralPanel::no_frame().show(ui, |ui| {
            // The log text lives in a card-style bordered panel (same
            // outline and corner radius as the cards and the menu pane).
            let frame = egui::Frame::new()
                .fill(crate::ui::widgets::pane_fill(ui))
                .stroke(egui::Stroke::new(
                    1.0,
                    crate::ui::widgets::pane_border_color(ui),
                ))
                .corner_radius(egui::CornerRadius::same(
                    crate::ui::widgets::CORNER_R as u8,
                ))
                .inner_margin(egui::Margin::same(8));
            frame.show(ui, |ui| {
            egui::ScrollArea::both()
                .id_salt("logs_scroll")
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.text.is_empty() {
                        let msg = if self.placeholder.is_empty() {
                            i18n::tr("No log output yet.")
                        } else {
                            self.placeholder.clone()
                        };
                        ui.add(egui::Label::new(
                            egui::RichText::new(msg).monospace().weak(),
                        ));
                    } else {
                        ui.add(
                            egui::Label::new(egui::RichText::new(&self.text).monospace())
                                .wrap_mode(egui::TextWrapMode::Extend),
                        );
                    }
                });
            });
        });
    }
}

impl Drop for LogsApp {
    fn drop(&mut self) {
        self.cleanup();
    }
}

type LineReader = Receiver<String>;

fn spawn_line_reader(stdout: Option<std::process::ChildStdout>) -> LineReader {
    let (tx, rx) = channel();
    if let Some(out) = stdout {
        std::thread::spawn(move || {
            let reader = BufReader::new(out);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }
    rx
}

fn append_text(text: &mut String, chunk: &str) {
    let filtered: Vec<&str> = chunk
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.starts_with("[sudo] password"))
        .collect();
    if filtered.is_empty() {
        return;
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&filtered.join("\n"));
    trim_log_text(text);
}

/// Keep the followed log bounded (user request 22.12.2026: memory): a long
/// session used to grow the buffer without limit. Retain the tail up to
/// `LOG_MAX_BYTES`, cutting at a line boundary so no partial line shows.
const LOG_MAX_BYTES: usize = 2_000_000;

fn trim_log_text(text: &mut String) {
    if text.len() <= LOG_MAX_BYTES {
        return;
    }
    let from = text.len() - LOG_MAX_BYTES / 2;
    let cut = match text[from..].find('\n') {
        Some(p) => from + p + 1,
        None => text.len(),
    };
    text.drain(..cut);
}

/// Normalise the monitor URL to `scheme://authority/api/logs`
/// (original `_start_api_logs`; invalid URLs fall back to
/// `http://127.0.0.1:8080/api/logs`).
fn logs_api_url(base: &str) -> String {
    let trimmed = base.trim();
    if let Some(idx) = trimmed.find("://") {
        let scheme = &trimmed[..idx];
        if scheme == "http" || scheme == "https" {
            let rest = &trimmed[idx + 3..];
            let authority = rest.split('/').next().unwrap_or("");
            if !authority.is_empty() {
                return format!("{scheme}://{authority}/api/logs");
            }
        }
    }
    DEFAULT_API_URL.to_string()
}

/// Original `float(line.get("t") or 0)`; missing/non-numeric `t` becomes 0
/// (epoch, formatted in local time) and invalid string types yield None.
fn log_timestamp(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) => Some(0.0),
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                Some(0.0)
            } else {
                t.parse::<f64>().ok()
            }
        }
        _ => None,
    }
}

fn json_i64(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

/// `datetime.fromtimestamp(t).strftime("%H:%M:%S")` in local time; None
/// (invalid timestamp) -> empty string (original exception handler).
fn format_log_timestamp(t: Option<f64>) -> String {
    let Some(t) = t else { return String::new() };
    let secs = t.trunc() as i64;
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

fn format_log_row(stamp: &str, tag: &str, message: &str) -> String {
    let prefix = [stamp, tag]
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if prefix.is_empty() {
        message.to_string()
    } else {
        format!("{prefix} {message}")
    }
}

/// Parse `/api/logs`: `{"lines":[{...}],"last": N}` → `(lines, last)`.
/// Mirrors the original's strict checks: payload must be an object and lines a
/// list, otherwise `None` (counts as an API failure).
fn parse_api_payload(body: &str) -> Option<(Vec<Value>, i64)> {
    let value: Value = serde_json::from_str(body).ok()?;
    let obj = value.as_object()?;
    let fresh = match obj.get("lines") {
        Some(Value::Array(a)) => a.clone(),
        Some(Value::Null) | None => Vec::new(),
        _ => return None,
    };
    let last = match obj.get("last") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok()?,
        _ => return None,
    };
    Some((fresh, last))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Logs page carries the shared page styling: pane-tone backdrop
    /// and a card-style bordered panel around the text (user request
    /// 26.12.2026: «у логов тоже сделай такое же оформление»).
    #[test]
    fn logs_page_has_backdrop_and_bordered_panel() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = LogsApp::new(shared);
        let ctx = egui::Context::default();
        let size = egui::vec2(1000.0, 600.0);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
        let pane = egui::Color32::from_rgb(0x1B, 0x1E, 0x20);
        let border = egui::Color32::from_rgb(0x68, 0x6D, 0x77);
        let cr4 = egui::CornerRadius::same(crate::ui::widgets::CORNER_R as u8);
        let backdrop = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.fill == pane && r.rect.area() > 0.5 * (size.x * size.y) && r.corner_radius == cr4
            }
            _ => false,
        });
        assert!(backdrop, "logs page backdrop missing");
        let panel = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.stroke.width > 0.0 && r.stroke.color == border && r.corner_radius == cr4
            }
            _ => false,
        });
        assert!(panel, "logs text panel border missing");
    }

    #[test]
    fn api_url_normalises_origin() {
        assert_eq!(
            logs_api_url("http://127.0.0.1:8080"),
            "http://127.0.0.1:8080/api/logs"
        );
        assert_eq!(
            logs_api_url("http://127.0.0.1:8080/v1/"),
            "http://127.0.0.1:8080/api/logs"
        );
        assert_eq!(
            logs_api_url("https://host:443/x"),
            "https://host:443/api/logs"
        );
        assert_eq!(logs_api_url("bad-url"), DEFAULT_API_URL);
        assert_eq!(logs_api_url("ftp://host"), DEFAULT_API_URL);
    }

    #[test]
    fn payload_parsing_and_row_format() {
        let body = r#"{"lines":[{"id":11350,"t":1797613096.703,"src":"srv","msg":"hello\n"},{"id":11351,"t":1797613097.357,"src":"eng","msg":"world"},{"id":11352,"src":"custom","msg":"  "}],"last":11352}"#;
        let (lines, last) = parse_api_payload(body).unwrap();
        assert_eq!(last, 11352);
        assert_eq!(lines.len(), 3);
        let obj = lines[0].as_object().unwrap();
        let stamp = format_log_timestamp(log_timestamp(obj.get("t")));
        assert_eq!(stamp.len(), 8);
        assert_eq!(&stamp[2..3], ":");
        let row = format_log_row(&stamp, "server", "hello");
        assert!(row.ends_with(" server hello"));
        assert_eq!(format_log_row("", "engine", "world"), "engine world");
        assert_eq!(format_log_row("", "", "raw"), "raw");
        assert!(parse_api_payload("not json").is_none());
        assert!(parse_api_payload(r#"{"lines":"x","last":1}"#).is_none());
        assert!(parse_api_payload(r#"{"lines":[],"last":"oops"}"#).is_none());
        assert!(format_log_timestamp(log_timestamp(Some(&serde_json::json!("bad")))).is_empty());
    }
}
