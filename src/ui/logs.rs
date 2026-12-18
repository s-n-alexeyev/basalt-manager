//! Log viewer. Daemon mode reads the systemd journal (`journalctl -u <service>`);
//! command mode tails the command output log. Loads on a background thread and
//! refreshes on demand / periodically.

use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use egui::Ui;

use crate::i18n;
use crate::service;
use crate::ui::Shared;

pub struct LogsApp {
    shared: Shared,
    service: String,
    lines: i64,
    command_mode: bool,
    log_path: Option<PathBuf>,
    text: String,
    loading: bool,
    rx: Option<Receiver<String>>,
    auto_refresh: bool,
    last_refresh: Instant,
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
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
        let mut app = Self {
            shared,
            service: cfg.service.clone(),
            lines: cfg.log_lines,
            command_mode,
            log_path,
            text: String::new(),
            loading: false,
            rx: None,
            auto_refresh: true,
            last_refresh: Instant::now() - Duration::from_secs(10),
            should_close: false,
        };
        app.refresh();
        app
    }

    fn refresh(&mut self) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.last_refresh = Instant::now();
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let mode = if self.command_mode {
            LogMode::Command
        } else {
            LogMode::Journal
        };
        let service = self.service.clone();
        let lines = self.lines;
        let log_path = self.log_path.clone();
        let password = self.shared.sudo.password();
        std::thread::spawn(move || {
            let text = match mode {
                LogMode::Command => read_command_log(log_path.as_deref(), lines),
                LogMode::Journal => read_journal(&service, lines, &password),
            };
            let _ = tx.send(text);
        });
    }
}

enum LogMode {
    Journal,
    Command,
}

fn read_command_log(path: Option<&std::path::Path>, lines: i64) -> String {
    let Some(path) = path else {
        return String::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    tail_lines(&text, lines)
}

fn read_journal(service: &str, lines: i64, password: &str) -> String {
    // Try without sudo first (works when the user is in the journal group).
    let plain = Command::new("journalctl")
        .args(["-u", service, "-n", &lines.to_string(), "--no-pager"])
        .output();
    if let Ok(out) = plain {
        if out.status.success() {
            return String::from_utf8_lossy(&out.stdout).into_owned();
        }
    }
    // Fall back to sudo -S with the cached password.
    let mut child = match Command::new("sudo")
        .args(["-S", "journalctl", "-u", service, "-n", &lines.to_string(), "--no-pager"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return format!("journalctl failed: {e}"),
    };
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        let _ = stdin.write_all(format!("{password}\n").as_bytes());
    }
    match child.wait_with_output() {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            // Strip the sudo password prompt line if present.
            text.lines()
                .filter(|l| !l.starts_with("[sudo] password"))
                .collect::<Vec<_>>()
                .join("\n")
        }
        Err(e) => format!("journalctl failed: {e}"),
    }
}

fn tail_lines(text: &str, lines: i64) -> String {
    let v: Vec<&str> = text.lines().collect();
    let n = (lines.max(1) as usize).min(v.len());
    v[v.len() - n..].join("\n")
}

impl LogsApp {
    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }

        // Collect finished load results.
        if let Some(rx) = &self.rx {
            if let Ok(text) = rx.try_recv() {
                self.text = text;
                self.loading = false;
                self.rx = None;
            }
        }
        // Auto-refresh every 5s.
        if self.auto_refresh && !self.loading && self.last_refresh.elapsed() >= Duration::from_secs(5) {
            self.refresh();
        }

        let mut close = false;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(format!(
                    "{} {}",
                    i18n::tr("Service log"),
                    if self.command_mode {
                        format!("({})", i18n::tr("command"))
                    } else {
                        format!("({} — journalctl)", self.service)
                    }
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(i18n::tr("Close")).clicked() {
                        close = true;
                    }
                    if ui.button(i18n::tr("Refresh")).clicked() {
                        self.refresh();
                    }
                    ui.checkbox(&mut self.auto_refresh, i18n::tr("Auto"));
                });
            });
            if self.loading {
                ui.spinner();
            }
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .show(ui, |ui| {
                let content = if self.text.is_empty() {
                    i18n::tr("No log output yet.")
                } else {
                    self.text.clone()
                };
                ui.add(
                    egui::Label::new(egui::RichText::new(content).monospace())
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
            });
        });
        if close {
            self.should_close = true;
        }
    }
}

