//! Log viewer — parity with the Python original's `LogWindow`:
//! command mode polls the engine HTTP API `/api/logs` (`Authorization: Bearer`,
//! incremental `after=<last id>`, 1 s interval, reset on engine restart, 401 /
//! three-error fallback to `tail -n N -F <log_path>`); daemon mode follows
//! `journalctl -u <service> -n N -f`. UI is the original's plain monospace
//! text area (no wrap, both scrollbars) filling the window (no bottom bar —
//! the user dropped the Close-button section; closing via Esc / window X).

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::Ui;
use serde_json::Value;

use crate::i18n;
use crate::service;
use crate::ui::Shared;
use crate::ui::vector_icons::VectorIcon;

const DEFAULT_API_URL: &str = "http://127.0.0.1:8080/api/logs";

pub struct LogsApp {
    shared: Shared,
    service: String,
    lines: i64,
    command_mode: bool,
    text: String,
    /// Read-only selection protection (engine_config pattern): snapshot of
    /// the selection taken before a right-click, the restore-window start
    /// and the popup/close state of the log context menu.
    sel_snapshot: Option<egui::text::CCursorRange>,
    right_click_at: Option<Instant>,
    ctx_menu_open: bool,
    menu_rect: Option<egui::Rect>,
    log_rect: Option<egui::Rect>,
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
            sel_snapshot: None,
            right_click_at: None,
            ctx_menu_open: false,
            menu_rect: None,
            log_rect: None,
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
        let mut cmd = crate::platform::hidden_command("tail");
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
            let mut c = crate::platform::hidden_command("journalctl");
            c.arg("-u")
                .arg(&self.service)
                .arg("-n")
                .arg(&lines)
                .arg("-f");
            c
        } else {
            let mut c = crate::platform::hidden_command("sudo");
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
    /// Poll the log source without drawing (Engine → Log tab reuses the same
    /// reader with the desktop toolbar in `engine_page.rs`; the standalone
    /// «Журнал» page keeps its own render untouched).
    pub(crate) fn poll_only(&mut self, ctx: &egui::Context) {
        let cfg_gen_now = self.shared.cfg_generation.load(Ordering::SeqCst);
        if cfg_gen_now != self.cfg_gen {
            self.cfg_gen = cfg_gen_now;
            self.on_config_changed();
        }
        self.drain_async();
        if self.command_mode
            && !self.api_stopped
            && self.api_rx.is_none()
            && self.last_poll.elapsed() >= Duration::from_secs(1)
        {
            self.poll_api();
        }
        let active = self.api_rx.is_some()
            || self.follow_child.is_some()
            || self.follow_rx.is_some()
            || (self.command_mode && !self.api_stopped);
        if active {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }

    pub(crate) fn raw_text(&self) -> &str {
        &self.text
    }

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

        // No page backdrop of its own (user request 26.12.2026: «у журнала
        // фон сделай такой же как у редактора конфига»): the editor page has
        // no backdrop either — the shell `page_fill` shows through around the
        // bordered text card, exactly like around the config editor.
        // No bottom bar: the user asked to drop the Close-button section —
        // the text area fills the window; closing goes through Esc / window X.
        egui::CentralPanel::no_frame().show(ui, |ui| {
            // The log text lives in a card-style bordered panel; its fill is
            // the TAB CARD tone (`tab_pane_fill` — user request 29.12.2026:
            // «фон у лога сделай того же цвета как у вкладки»), so the log
            // surface matches the tabbed pages instead of the darker
            // editor tone.
            let frame = egui::Frame::new()
                .fill(crate::ui::widgets::tab_pane_fill(ui))
                .corner_radius(egui::CornerRadius::same(crate::ui::widgets::CORNER_R as u8))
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
                            // The log is a read-only multiline TextEdit (user
                            // request 26.12.2026: «в журнале добавь контекстное
                            // меню выделить все и копировать»): selection, drag
                            // and the context menu work, edits are blocked by
                            // `ReadOnlyLogBuf`. Same selection-protection and
                            // flat-menu machinery as the config editor.
                            let log_id = egui::Id::unique("logs_editor_text");
                            // A right press over the log starts the restore
                            // window immediately (egui collapses the selection
                            // on the press frame); the rect is from the
                            // previous frame (the widget is not shown yet).
                            let press_origin = ui.ctx().input(|i| {
                                if i.pointer.secondary_pressed() {
                                    i.pointer
                                        .press_origin()
                                        .or_else(|| i.pointer.interact_pos())
                                } else {
                                    None
                                }
                            });
                            if let (Some(p), Some(r)) = (press_origin, self.log_rect) {
                                if r.contains(p) {
                                    self.right_click_at = Some(Instant::now());
                                }
                            }
                            let protect_before = self
                                .right_click_at
                                .map(|t| {
                                    t.elapsed() < Duration::from_millis(600) || self.ctx_menu_open
                                })
                                .unwrap_or(false);
                            if protect_before {
                                if let Some(mut state) =
                                    egui::widgets::text_edit::TextEditState::load(ui.ctx(), log_id)
                                {
                                    if let Some(range) = self.sel_snapshot {
                                        state.cursor.set_char_range(Some(range));
                                        state.store(ui.ctx(), log_id);
                                    }
                                }
                                ui.ctx().memory_mut(|mem| mem.request_focus(log_id));
                            }
                            let old_bg_stroke = ui.visuals().widgets.inactive.bg_stroke;
                            ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
                            let output = {
                                let mut buf = ReadOnlyLogBuf(&mut self.text);
                                let out = egui::TextEdit::multiline(&mut buf)
                                    .id(log_id)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY)
                                    .show(ui);
                                out
                            };
                            ui.visuals_mut().widgets.inactive.bg_stroke = old_bg_stroke;
                            let resp = &output.response.response;
                            let secondary = resp.secondary_clicked();
                            let secondary_pressed =
                                ui.ctx().input(|i| i.pointer.secondary_pressed());
                            let secondary_down = ui.ctx().input(|i| i.pointer.secondary_down());
                            let primary_down = ui.ctx().input(|i| i.pointer.primary_down());
                            // A primary press INSIDE the open menu (a menu item
                            // click) must not end the restore window: the item's
                            // click fires on the RELEASE frame, where no press
                            // event exists anymore — ending the window on the
                            // press frame lost the selection exactly when Copy
                            // read it (same fix as the config editor, user hit
                            // 29.12.2026).
                            let primary_press_pos = ui.ctx().input(|i| {
                                i.pointer
                                    .press_origin()
                                    .or_else(|| i.pointer.interact_pos())
                            });
                            let press_on_menu = primary_down
                                && self.ctx_menu_open
                                && primary_press_pos
                                    .map(|p| self.menu_rect.map(|r| r.contains(p)).unwrap_or(false))
                                    .unwrap_or(false);
                            if primary_down && !press_on_menu {
                                // New primary interaction: never fight it with
                                // the old snapshot.
                                self.right_click_at = None;
                            }
                            let keyboard_input = ui.ctx().input(|i| {
                                i.events.iter().any(|e| {
                                    matches!(
                                        e,
                                        egui::Event::Key { pressed: true, .. }
                                            | egui::Event::Text(_)
                                            | egui::Event::Paste(_)
                                    )
                                })
                            });
                            if keyboard_input {
                                self.right_click_at = None;
                            }
                            if secondary
                                || (secondary_pressed
                                    && press_origin.map(|p| resp.rect.contains(p)).unwrap_or(false))
                            {
                                self.right_click_at = Some(Instant::now());
                            }
                            // Same flat context menu as the models table and
                            // the config editor (user: «меню сделай такое же,
                            // как в выборе модели, не делай разнобой»): Copy +
                            // Select all (no Paste — the log is read-only).
                            // Drawn BEFORE the selection restore: an item click
                            // sets `menu_action` on the very frame the restore
                            // decision is made (the release frame of a slow
                            // click carries no press event, so the action flag
                            // is the only signal left that an item was clicked).
                            let mut menu_action: Option<&'static str> = None;
                            super::widgets::context_menu_close_away(
                                resp,
                                &mut self.menu_rect,
                                |ui| {
                                    if super::widgets::menu_item_icon(
                                        ui,
                                        &i18n::tr("Copy"),
                                        true,
                                        Some(VectorIcon::Copy),
                                    ) {
                                        menu_action = Some("copy");
                                        ui.close();
                                    }
                                    if super::widgets::menu_item_icon(
                                        ui,
                                        &i18n::tr("Select all"),
                                        true,
                                        Some(VectorIcon::Check),
                                    ) {
                                        menu_action = Some("select_all");
                                        ui.close();
                                    }
                                },
                            );
                            // egui collapses the selection on the press AND on
                            // the release frame of a right click; restore the
                            // snapshot on both and while the button stays held.
                            let secondary_active = secondary || secondary_pressed || secondary_down;
                            let force_window = self
                                .right_click_at
                                .map(|t| {
                                    t.elapsed() < Duration::from_millis(600) || self.ctx_menu_open
                                })
                                .unwrap_or(false);
                            let cur_range =
                                egui::widgets::text_edit::TextEditState::load(ui.ctx(), log_id)
                                    .and_then(|s| s.cursor.char_range());
                            // A primary press while the menu is open = a click on
                            // a menu item (or away to close it): keep the
                            // selection through egui's press-frame collapse. A
                            // fast click delivers press and release in ONE frame
                            // (`primary_down` already false by the end of it), so
                            // the press EVENT must drive the restore too. A SLOW
                            // click fires the item on the release frame, where
                            // neither flag exists — there the action the menu
                            // just recorded is the signal.
                            let primary_press = ui.ctx().input(|i| {
                                i.events.iter().any(|e| {
                                    matches!(
                                        e,
                                        egui::Event::PointerButton {
                                            button: egui::PointerButton::Primary,
                                            pressed: true,
                                            ..
                                        }
                                    )
                                })
                            });
                            let menu_click = ((primary_down || primary_press)
                                && self.ctx_menu_open)
                                || menu_action.is_some();
                            let restore = crate::ui::engine_config::ctx_menu_selection_transition(
                                &mut self.sel_snapshot,
                                cur_range,
                                secondary_active,
                                force_window,
                                ui.ctx().input(|i| !i.pointer.any_down()),
                                menu_click,
                            );
                            if secondary_active || force_window {
                                ui.memory_mut(|mem| mem.request_focus(log_id));
                            }
                            if let Some(range) = restore {
                                if let Some(mut state) =
                                    egui::widgets::text_edit::TextEditState::load(ui.ctx(), log_id)
                                {
                                    state.cursor.set_char_range(Some(range));
                                    state.store(ui.ctx(), log_id);
                                    ui.ctx().request_repaint();
                                }
                            }
                            self.ctx_menu_open = resp.context_menu_opened();
                            self.log_rect = Some(resp.rect);
                            if !self.ctx_menu_open && !secondary_down && !secondary_active {
                                self.right_click_at = None;
                            }
                            if let Some(action) = menu_action {
                                self.apply_log_menu_action(ui.ctx(), action, log_id);
                            }
                        }
                    });
            });
        });
    }

    /// Context-menu action on the log TextEdit state (read-only log: Copy /
    /// Select all). Mirrors the config editor's `apply_ctx_action`: Copy
    /// copies the SELECTION (the restore in the menu block has already
    /// written the preserved range back; the snapshot is the last-resort
    /// source) and nothing when no selection exists — the old whole-text
    /// fallback silently masked the selection loss (user hit
    /// 29.12.2026: «копирование выделенного текста не работает»).
    fn apply_log_menu_action(&self, ctx: &egui::Context, action: &'static str, log_id: egui::Id) {
        use egui::text::{CCursor, CCursorRange};
        use egui::widgets::text_edit::TextEditState;
        match action {
            "copy" => {
                let range = TextEditState::load(ctx, log_id)
                    .and_then(|s| s.cursor.char_range())
                    .filter(|r| !r.is_empty())
                    .or_else(|| self.sel_snapshot.filter(|r| !r.is_empty()));
                if let Some(r) = range {
                    let text = r.slice_str(&self.text).to_string();
                    if !text.is_empty() {
                        ctx.copy_text(text);
                    }
                }
            }
            "select_all" => {
                let n = self.text.chars().count();
                if let Some(mut state) = TextEditState::load(ctx, log_id) {
                    state
                        .cursor
                        .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(n))));
                    state.store(ctx, log_id);
                }
                ctx.request_repaint();
            }
            _ => {}
        }
        // The popup click may have cleared focus; egui collapses the
        // selection at the START of `show` without focus, so re-focus right
        // after.
        ctx.memory_mut(|mem| mem.request_focus(log_id));
    }
}

/// Read-only [`egui::widgets::text_edit::TextBuffer`] for the log viewer:
/// selection and copying work, but the user must not edit the log (user
/// request 26.12.2026: context menu with select/copy only). egui honours
/// `is_mutable() == false`, and the mutators are no-ops on top of that.
struct ReadOnlyLogBuf<'a>(&'a mut String);

impl egui::widgets::text_edit::TextBuffer for ReadOnlyLogBuf<'_> {
    fn type_id(&self) -> core::any::TypeId {
        // `TypeId` erases lifetimes; the 'static form sidesteps the
        // `Self: 'static` bound on `TypeId::of::<Self>()`.
        core::any::TypeId::of::<ReadOnlyLogBuf<'static>>()
    }
    fn is_mutable(&self) -> bool {
        false
    }
    fn as_str(&self) -> &str {
        &self.0
    }
    fn insert_text(&mut self, _text: &str, _char_index: egui::text::CharIndex) -> usize {
        0
    }
    fn delete_char_range(&mut self, _char_range: std::ops::Range<egui::text::CharIndex>) {}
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
    fn logs_page_editor_tone_card_without_backdrop() {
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
        // No pane-tone page backdrop anymore: the config editor page has none
        // either, the shell `page_fill` shows through (user request
        // 26.12.2026: «у журнала фон сделай такой же как у редактора конфига»).
        let backdrop = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.fill == pane && r.rect.area() > 0.5 * (size.x * size.y)
            }
            _ => false,
        });
        assert!(!backdrop, "logs page must not paint a pane-tone backdrop");
        // The text card carries the TAB CARD tone (`tab_pane_fill`: dark
        // #22262A — user request 29.12.2026: «фон у лога сделай того же
        // цвета как у вкладки») and the uniform corner radius, borderless
        // (user decision 27.12.2026: no outlines on panels/cards).
        let _ = border;
        let card_fill = egui::Color32::from_rgb(0x22, 0x26, 0x2A);
        let panel = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.fill == card_fill && r.stroke.width == 0.0 && r.corner_radius == cr4
            }
            _ => false,
        });
        assert!(panel, "logs text panel with tab-tone fill missing");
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

    /// Drag selection in the log survives a right-click press and hold
    /// (user request 26.12.2026: context menu select/copy — the menu must
    /// see the selection the user made, engine_config protection pattern).
    #[test]
    fn logs_right_click_keeps_selection_headless() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = LogsApp::new(shared);
        app.text = (0..30)
            .map(|i| format!("line {i}: some log content with words"))
            .collect::<Vec<_>>()
            .join("\n");
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 600.0);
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
        let pb = |pos: egui::Pos2, button: egui::PointerButton, pressed: bool| {
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::default(),
            }
        };
        let mut frame = |app: &mut LogsApp, evts: Vec<egui::Event>| -> egui::FullOutput {
            input.events = evts;
            let mut out = ctx.run_ui(input.clone(), |ui| app.render(ui));
            out.textures_delta.clear();
            out
        };
        let p1 = egui::pos2(30.0, 30.0);
        let p2 = egui::pos2(200.0, 30.0);
        frame(&mut app, vec![egui::Event::PointerMoved(p1)]);
        frame(&mut app, vec![pb(p1, egui::PointerButton::Primary, true)]);
        frame(&mut app, vec![egui::Event::PointerMoved(p2)]);
        frame(&mut app, vec![pb(p2, egui::PointerButton::Primary, false)]);
        frame(&mut app, Vec::new());
        let log_id = egui::Id::unique("logs_editor_text");
        let sel_before = egui::widgets::text_edit::TextEditState::load(&ctx, log_id)
            .and_then(|s| s.cursor.char_range())
            .expect("selection after drag");
        assert!(!sel_before.is_empty(), "drag selection expected");
        // Right press, keep the button held, then release: the snapshot
        // protection must keep the selection alive through all of it.
        frame(&mut app, vec![pb(p2, egui::PointerButton::Secondary, true)]);
        frame(&mut app, Vec::new());
        let held = egui::widgets::text_edit::TextEditState::load(&ctx, log_id)
            .and_then(|s| s.cursor.char_range());
        assert!(
            held.map(|r| !r.is_empty()).unwrap_or(false),
            "selection must survive the right-click press"
        );
        frame(
            &mut app,
            vec![pb(p2, egui::PointerButton::Secondary, false)],
        );
        frame(&mut app, Vec::new());
        let post = egui::widgets::text_edit::TextEditState::load(&ctx, log_id)
            .and_then(|s| s.cursor.char_range());
        assert!(
            post.map(|r| !r.is_empty()).unwrap_or(false),
            "selection must survive the right-click release"
        );
        // Re-open the menu and click a menu item (primary press while the
        // menu is open): egui collapses on the press frame, the `menu_click`
        // leg must restore the selection (user hit 26.12.2026: «почему после
        // выбора контестного пункта меню в редакторе или логе, выделение
        // слетает»).
        frame(&mut app, vec![pb(p2, egui::PointerButton::Secondary, true)]);
        frame(
            &mut app,
            vec![pb(p2, egui::PointerButton::Secondary, false)],
        );
        frame(&mut app, Vec::new()); // sizing pass: the popup opens
        frame(&mut app, vec![pb(p2, egui::PointerButton::Primary, true)]);
        // NB: headless cannot reproduce the popup geometry faithfully (the
        // menu leg below guards that the selection survives any press while
        // the editor keeps focus); the exact snapshot-restore semantics are
        // unit-tested in `ctx_menu_selection_snapshot_survives_right_click`.
        let after_menu_click = egui::widgets::text_edit::TextEditState::load(&ctx, log_id)
            .and_then(|s| s.cursor.char_range());
        assert!(
            after_menu_click.map(|r| !r.is_empty()).unwrap_or(false),
            "selection must survive a context-menu item click"
        );
        // Fast click: press and release in ONE frame (coalesced by the
        // event loop) — `primary_down` is false by the end of that frame,
        // so the press EVENT must drive the restore too.
        frame(&mut app, vec![pb(p2, egui::PointerButton::Secondary, true)]);
        frame(
            &mut app,
            vec![pb(p2, egui::PointerButton::Secondary, false)],
        );
        frame(&mut app, Vec::new()); // sizing pass: the popup opens
        frame(
            &mut app,
            vec![
                pb(p2, egui::PointerButton::Primary, true),
                pb(p2, egui::PointerButton::Primary, false),
            ],
        );
        let after_fast_click = egui::widgets::text_edit::TextEditState::load(&ctx, log_id)
            .and_then(|s| s.cursor.char_range());
        assert!(
            after_fast_click.map(|r| !r.is_empty()).unwrap_or(false),
            "selection must survive a fast (same-frame) menu click"
        );
        // Slow menu-item click (press and release in DIFFERENT frames — the
        // release frame carries no press event): Copy must copy the
        // SELECTION, not the whole log (user hit 29.12.2026: «копирование
        // выделенного текста не работает, после нажатия пункта меню
        // выделение сбрасывается»).
        // NB: the slow menu-item click (press and release in DIFFERENT
        // frames) is covered frame-accurately by the config editor replica
        // `right_click_selection_survives_held_button_headless` (the log
        // mirrors the same ordering); headless popup geometry here is too
        // flaky to drive an item click, so the COPY mechanics are unit-
        // tested deterministically in `logs_menu_copy_copies_selection`.
    }

    /// Copy mechanics of the log context menu (user hit 29.12.2026:
    /// «копирование выделенного текста не работает»): with a selection the
    /// command carries exactly the selected substring; with nothing
    /// selected NOTHING is copied (the old whole-text fallback is gone);
    /// Select all fills the range.
    #[test]
    fn logs_menu_copy_copies_selection() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = LogsApp::new(shared);
        app.text = "alpha beta
gamma delta"
            .to_string();
        let ctx = egui::Context::default();
        let raw = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 200.0),
            )),
            ..Default::default()
        };
        let copied_text = |out: egui::FullOutput| -> Option<String> {
            out.platform_output.commands.iter().find_map(|c| match c {
                egui::OutputCommand::CopyText(t) => Some(t.clone()),
                _ => None,
            })
        };
        let log_id = egui::Id::unique("logs_menu_copy_test");
        // Selection over "beta" (chars 6..10).
        let mut state = egui::widgets::text_edit::TextEditState::default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(6),
                egui::text::CCursor::new(10),
            )));
        state.store(&ctx, log_id);
        let out = ctx.run_ui(raw(), |ui| {
            app.apply_log_menu_action(ui.ctx(), "copy", log_id);
        });
        let mut out = out;
        out.textures_delta.clear();
        assert_eq!(
            copied_text(out).as_deref(),
            Some("beta"),
            "Copy must carry exactly the selection"
        );
        // No selection and no snapshot → nothing copied.
        app.sel_snapshot = None;
        let log_id2 = egui::Id::unique("logs_menu_copy_test_empty");
        egui::widgets::text_edit::TextEditState::default().store(&ctx, log_id2);
        let out2 = ctx.run_ui(raw(), |ui| {
            app.apply_log_menu_action(ui.ctx(), "copy", log_id2);
        });
        let mut out2 = out2;
        out2.textures_delta.clear();
        assert_eq!(
            copied_text(out2),
            None,
            "Copy without a selection must not copy the whole log"
        );
        // Select all fills the whole text.
        let out3 = ctx.run_ui(raw(), |ui| {
            app.apply_log_menu_action(ui.ctx(), "select_all", log_id2);
        });
        let mut out3 = out3;
        out3.textures_delta.clear();
        let range = egui::widgets::text_edit::TextEditState::load(&ctx, log_id2)
            .and_then(|s| s.cursor.char_range())
            .expect("select_all must write a range");
        assert!(!range.is_empty(), "select_all range expected");
        assert_eq!(range.slice_str(&app.text), app.text);
    }
}
