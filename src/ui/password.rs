//! Sudo password prompt. Mirrors `prompt_sudo_password`: compare against the
//! stored hash, verify via `sudo -S true`, then cache the password (and store a
//! fresh salt+hash if none exists). Reports success/failure over a channel.

use std::sync::mpsc::Sender;

use egui::Ui;

use crate::i18n;
use crate::sudo::{self};
use crate::ui::Shared;

pub struct PasswordApp {
    shared: Shared,
    tx: Option<Sender<bool>>,
    /// Child-process prompt id (controller-orchestrated password prompt).
    prompt_id: Option<u64>,
    /// Reply file for prompts spawned by a dialog child (IPC cannot reach it).
    reply: Option<std::path::PathBuf>,
    input: String,
    error: String,
    attempts: u32,
    sent: bool,
    /// Set when the prompt finishes (result sent); the host closes the
    /// viewport (the legacy `eframe::App` wrapper translates it into a close
    /// command).
    pub should_close: bool,
}

impl PasswordApp {
    pub(crate) fn new(
        shared: Shared,
        tx: Option<Sender<bool>>,
        prompt_id: Option<u64>,
        reply: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            shared,
            tx,
            prompt_id,
            reply,
            input: String::new(),
            error: String::new(),
            attempts: 0,
            sent: false,
            should_close: false,
        }
    }

    fn finish(&mut self, ok: bool) {
        if !self.sent {
            self.sent = true;
            if let Some(path) = &self.reply {
                crate::ui::prompt::mark_prompt_answered();
                let _ = crate::ui::prompt::write_reply_file(
                    path,
                    &crate::ui::PromptAnswer::Bool(ok),
                );
            } else if let Some(tx) = &self.tx {
                let _ = tx.send(ok);
            } else if let Some(id) = self.prompt_id {
                crate::ui::prompt::mark_prompt_answered();
                crate::ipc::send(&crate::ipc::Msg::PromptAnswer {
                    id,
                    answer: crate::ui::PromptAnswer::Bool(ok),
                });
            }
        }
        self.should_close = true;
    }

    /// Window closed by X / host abort: report cancel once.
    pub fn abort(&mut self) {
        if !self.sent {
            self.finish(false);
        } else {
            self.should_close = true;
        }
    }

    fn submit(&mut self) {
        let password = self.input.trim().to_string();
        if password.is_empty() {
            self.error = i18n::tr("Please enter the password.");
            return;
        }
        let (stored_hash, stored_salt) = self.shared.with_config(|c| {
            (c.sudo_pass_hash.clone(), c.sudo_pass_salt.clone())
        });

        // Compare against the stored hash if present.
        if !stored_hash.is_empty() && !stored_salt.is_empty() {
            let candidate = sudo::sudo_password_hash(&password, &stored_salt);
            if !constant_time_eq(candidate.as_bytes(), stored_hash.as_bytes()) {
                self.error = i18n::tr("Incorrect password! Exiting.");
                self.attempts += 1;
                if self.attempts >= 3 {
                    self.finish(false);
                }
                return;
            }
        }

        // Verify via sudo.
        if !sudo::verify_password(&password) {
            self.error = i18n::tr("Incorrect password! Exiting.");
            if !stored_hash.is_empty() {
                // Stored password is stale: clear it (hash pair + encrypted
                // entry) so the next prompt starts from scratch.
                let mut cfg = self.shared.cfg.lock().unwrap();
                cfg.sudo_pass_hash = String::new();
                cfg.sudo_pass_salt = String::new();
                cfg.sudo_pass_enc = String::new();
                drop(cfg);
                self.shared.save_config();
            }
            self.attempts += 1;
            if self.attempts >= 3 {
                self.finish(false);
            }
            return;
        }

        // Success: cache the password and store it encrypted (the next
        // start reuses it without a prompt) plus the legacy one-way hash
        // pair for the PyQt copy sharing the config.
        self.shared.sudo.set_password(&password);
        let salt = sudo::make_sudo_password_salt();
        let hash = sudo::sudo_password_hash(&password, &salt);
        let enc = sudo::encrypt_sudo_password(&password).unwrap_or_default();
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            cfg.sudo_pass_salt = salt;
            cfg.sudo_pass_hash = hash;
            cfg.sudo_pass_enc = enc;
        }
        self.shared.save_config();
        // Dialog child (no in-process channel): hand the password to the
        // parent daemon so it can retry its pending engine action. The hash
        // is one-way, so the password itself travels (socket is 0600).
        if self.tx.is_none() {
            crate::ipc::send(&crate::ipc::Msg::SudoSet(password));
        }
        self.finish(true);
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

impl PasswordApp {
    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape rejects the dialog (Qt QDialog reject parity); report cancel
        // so a waiting controller stops instead of blocking.
        if super::esc_pressed(ui) {
            self.finish(false);
            return;
        }

        let stored = self.shared.with_config(|c| c.sudo_password_stored());
        let prompt = if stored {
            i18n::tr("Enter the sudo password (the saved one):")
        } else {
            i18n::tr("Enter root password:")
        };
        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_space(12.0);
            ui.horizontal_top(|ui| {
                // Big accent key circle — the reference dialog standard
                // (user request 22.12.2026), accent read from the system.
                let light = crate::config::detect_system_theme_cached() == "light";
                let accent = super::resolve_accent(
                    crate::config::detect_accent_color_cached(),
                    light,
                );
                let rgba = crate::icon::make_key_circle_icon(
                    40,
                    (accent.r(), accent.g(), accent.b()),
                );
                let img = egui::ColorImage::from_rgba_unmultiplied([40, 40], &rgba);
                let tex = ui.ctx().load_texture(
                    "dlg_key_icon",
                    img,
                    egui::TextureOptions::LINEAR,
                );
                ui.add(egui::Image::from_texture(&tex).max_size(egui::vec2(40.0, 40.0)));
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.label(i18n::tr("Authentication"));
                    ui.label(prompt);
                    ui.add_space(4.0);
                    let resp = ui.add_sized(
                        [406.0, 0.0],
                        egui::TextEdit::singleline(&mut self.input).password(true),
                    );
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        self.submit();
                    }
                    if !self.error.is_empty() {
                        ui.colored_label(egui::Color32::RED, &self.error);
                    }
                    ui.add_space(6.0);
                    // Reference order: affirmative left, negative right; the
                    // focused (default) button carries the accent ring.
                    super::widgets::right_in_row(ui, |ui| {
                        let cancel =
                            super::prompt::dialog_button(ui, "prohibit", i18n::tr("Cancel"), false)
                                .clicked();
                        let ok = super::prompt::dialog_button(ui, "check", i18n::tr("OK"), true)
                            .clicked();
                        if ok || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.submit();
                        } else if cancel {
                            self.finish(false);
                        }
                    });
                });
            });
        });
    }
}

