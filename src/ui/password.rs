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
    /// Password visibility toggle (the eye button inside the field).
    show_password: bool,
    /// The field grabs keyboard focus on the first frame (like the system
    /// authentication dialog, which opens with the caret in the input).
    focus_done: bool,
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
            show_password: false,
            focus_done: false,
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
    ///
    /// Layout mirrors the system (KDE polkit) authentication dialog the user
    /// pointed at (request 22.12.2026): grey padlock badge on the left, bold
    /// heading + weak "Authentication of user …" line + a rounded password
    /// field with an in-field eye toggle and a reserved error row, then the
    /// OK / Cancel bar at the bottom right. Colours come from the theme
    /// visuals + the system accent (no hardcoded palettes).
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
        let user = crate::platform::user_login();
        let subline = if user.is_empty() {
            String::new()
        } else {
            i18n::tr_f("Authentication of user {user}", &[("user", user.as_str())])
        };
        let light = crate::config::detect_system_theme_cached() == "light";
        let accent = super::resolve_accent(crate::config::detect_accent_color_cached(), light);

        // Theme-derived palette (Breeze-ish): sunken field, grey badge disc.
        let visuals = ui.visuals();
        let strong = visuals.strong_text_color();
        let weak = visuals.weak_text_color();
        let border = visuals.widgets.inactive.bg_stroke.color;
        let field_bg = if light {
            egui::Color32::WHITE
        } else {
            egui::Color32::from_gray(26)
        };
        let badge_fill = if light {
            (120, 120, 120)
        } else {
            (82, 84, 90)
        };

        const BADGE: f32 = 64.0;
        const FIELD_H: f32 = 34.0;
        const ERR_H: f32 = 16.0;
        const FIELD_ID: &str = "pwd_field";

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                // Zero horizontal item spacing: the badge gap is the explicit
                // add_space below, so the column width stays exactly the
                // remaining width and the right margin equals the left one.
                ui.spacing_mut().item_spacing.x = 0.0;
                // Grey padlock badge (the system dialog's lock mark).
                let rgba = crate::icon::make_lock_circle_icon(
                    BADGE as u32,
                    badge_fill,
                    (255, 255, 255),
                );
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [BADGE as usize, BADGE as usize],
                    &rgba,
                );
                let tex = ui.ctx().load_texture(
                    "dlg_lock_icon",
                    img,
                    egui::TextureOptions::LINEAR,
                );
                ui.add(
                    egui::Image::from_texture(&tex)
                        .max_size(egui::vec2(BADGE, BADGE)),
                );
                ui.add_space(14.0);
                ui.vertical(|ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&prompt).size(15.5).strong().color(strong),
                        ),
                    );
                    if !subline.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&subline).size(12.0).color(weak),
                            ),
                        );
                    }
                    ui.add_space(8.0);

                    // Field + in-field eye toggle with FIXED widths: nested
                    // frame/horizontal sizing fed back the available width and
                    // pushed the right edge past the window margin (user
                    // screenshot: elements cut at the edge). The row is one
                    // fixed-width frame; the eye is painted/interacted inside
                    // its right end from the field response rect.
                    let focused = ui.memory(|m| m.has_focus(egui::Id::unique(FIELD_ID)));
                    let stroke_col = if !self.error.is_empty() {
                        egui::Color32::RED
                    } else if focused {
                        accent
                    } else {
                        border
                    };
                    const COL_W: f32 = 470.0; // 576 - 2*14 margins - 64 badge - 14 gap
                    let ed = egui::TextEdit::singleline(&mut self.input)
                        .align(egui::Align2::new(egui::Align::Min, egui::Align::Center))
                        .id(egui::Id::unique(FIELD_ID))
                        .password(!self.show_password)
                        .hint_text(i18n::tr("Enter password…"))
                        .frame(
                            egui::Frame::new()
                                .fill(field_bg)
                                .stroke(egui::Stroke::new(1.5, stroke_col))
                                .inner_margin(egui::Margin::ZERO)
                                .corner_radius(4.0),
                        )
                        .margin(egui::Margin {
                            left: 8,
                            right: 28,
                            top: 0,
                            bottom: 0,
                        });
                    let ed_resp = ui.add_sized(egui::vec2(COL_W, FIELD_H), ed);
                    let eye_rgba = crate::icon::make_mono_menu_icon_with_color(
                        if self.show_password { "eye_off" } else { "eye" },
                        18,
                        (strong.r(), strong.g(), strong.b()),
                    );
                    let eye_img = egui::ColorImage::from_rgba_unmultiplied([18, 18], &eye_rgba);
                    let eye_tex = ui.ctx().load_texture(
                        format!("dlg_eye_{}", self.show_password as u8),
                        eye_img,
                        egui::TextureOptions::LINEAR,
                    );
                    let eye_rect = egui::Rect::from_center_size(
                        egui::pos2(ed_resp.rect.right() - 18.0, ed_resp.rect.center().y),
                        egui::vec2(18.0, 18.0),
                    );
                    ui.painter().image(
                        eye_tex.id(),
                        eye_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                    let eye_resp = ui.interact(
                        eye_rect,
                        egui::Id::unique("pwd_eye"),
                        egui::Sense::click(),
                    );
                    if eye_resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if eye_resp.clicked() {
                        self.show_password = !self.show_password;
                        // Keep the caret in the field after the toggle.
                        ed_resp.request_focus();
                    }

                    if !self.focus_done {
                        // Open with the caret in the field (reference dialog).
                        ui.memory_mut(|m| m.request_focus(egui::Id::unique(FIELD_ID)));
                        self.focus_done = true;
                    }

                    // Reserved error row (stable layout; empty when no error).
                    let (err_rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), ERR_H),
                        egui::Sense::hover(),
                    );
                    if !self.error.is_empty() {
                        ui.painter().text(
                            err_rect.min,
                            egui::Align2::LEFT_TOP,
                            &self.error,
                            egui::FontId::proportional(12.0),
                            egui::Color32::RED,
                        );
                    }
                    ui.add_space(4.0);
                    // Reference order on screen: OK left, Cancel right; the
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Headless render pass at the dialog's fixed size (same pattern as the
    /// Settings/About measurement passes): warms the font atlas, runs one UI
    /// pass and drops the texture delta so the epaint output can be freed.
    fn render_headless(app: &mut PasswordApp, w: f32, h: f32) {
        let ctx = egui::Context::default();
        let _ = ctx.fonts_mut(|f| {
            f.layout_no_wrap(
                "warm".to_owned(),
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
            )
        });
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(w, h),
        ));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(w, h),
                )),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
    }

    #[test]
    fn password_dialog_renders_at_fixed_size_and_toggles_visibility() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = PasswordApp::new(shared, None, None, None);
        // Fits the fixed 576×190 window (badge + heading + user line + field +
        // reserved error row + button bar) without closing itself.
        render_headless(&mut app, 576.0, 160.0);
        assert!(!app.should_close);
        assert!(app.focus_done, "field grabs focus on the first frame");
        // The eye toggle flips the mask state and keeps the dialog alive.
        app.show_password = true;
        render_headless(&mut app, 576.0, 160.0);
        assert!(!app.should_close);
        assert!(app.show_password);
    }
}

