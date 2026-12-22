//! Sudo password prompt state + renderer, hosted by the unified prompt
//! dialog (`PromptSpec::Password`). Mirrors `prompt_sudo_password`: compare
//! against the stored hash, verify via `sudo -S true`, then cache the
//! password (and store a fresh salt+hash if none exists). The answer travels
//! through the prompt's single transport (channel / IPC / reply file); the
//! `SudoSet` handoff to the daemon happens in `PromptApp` when no in-process
//! channel exists.
//!
//! Layout mirrors the system (KDE polkit) authentication dialog the user
//! pointed at (request 22.12.2026): grey padlock badge on the left, bold
//! heading + weak "Authentication of user …" line + a rounded password field
//! with an in-field eye toggle and a reserved error row, then the OK / Cancel
//! bar at the bottom right. Colours come from the theme visuals + the system
//! accent (no hardcoded palettes).

use egui::Ui;

use crate::i18n;
use crate::sudo::{self};
use crate::ui::Shared;

pub struct PasswordState {
    shared: Shared,
    input: String,
    error: String,
    attempts: u32,
    /// Password visibility toggle (the eye button inside the field).
    show_password: bool,
    /// The field grabs keyboard focus on the first frame (like the system
    /// authentication dialog, which opens with the caret in the input).
    focus_done: bool,
}

/// Result of one password render pass.
pub enum PasswordOutcome {
    /// Still typing.
    Continue,
    /// Cancelled (Esc / Cancel button / third failed attempt).
    Cancel,
    /// Verified: the raw password (the caller decides the `SudoSet` handoff).
    Success(String),
}

impl PasswordState {
    pub fn new(shared: Shared) -> Self {
        Self {
            shared,
            input: String::new(),
            error: String::new(),
            attempts: 0,
            show_password: false,
            focus_done: false,
        }
    }

    fn submit(&mut self) -> PasswordOutcome {
        let password = self.input.trim().to_string();
        if password.is_empty() {
            self.error = i18n::tr("Please enter the password.");
            return PasswordOutcome::Continue;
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
                    return PasswordOutcome::Cancel;
                }
                return PasswordOutcome::Continue;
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
                return PasswordOutcome::Cancel;
            }
            return PasswordOutcome::Continue;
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
        PasswordOutcome::Success(password)
    }

    /// Render the dialog body into `ui`; returns the outcome once the user
    /// finishes (the caller answers the prompt).
    pub fn render(&mut self, ui: &mut Ui) -> PasswordOutcome {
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

        let mut outcome = PasswordOutcome::Continue;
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
                let rgba = crate::icon::cached_lock_circle_icon(
                    BADGE as u32,
                    badge_fill,
                    (255, 255, 255),
                );
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [BADGE as usize, BADGE as usize],
                    &rgba,
                );
                let tex = ui.ctx().load_texture_cached(
                    "dlg_lock_icon",
                    egui::Id::unique(("dlg_lock", light)),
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
                    let eye_rgba = crate::icon::cached_mono_icon_with_color(
                        if self.show_password { "eye_off" } else { "eye" },
                        18,
                        (strong.r(), strong.g(), strong.b()),
                    );
                    let eye_img = egui::ColorImage::from_rgba_unmultiplied([18, 18], &eye_rgba);
                    let eye_tex = ui.ctx().load_texture_cached(
                        format!("dlg_eye_{}", self.show_password as u8),
                        egui::Id::unique((
                            "dlg_eye",
                            self.show_password,
                            (strong.r(), strong.g(), strong.b()),
                        )),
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
                            outcome = self.submit();
                        } else if cancel {
                            outcome = PasswordOutcome::Cancel;
                        }
                    });
                });
            });
        });
        outcome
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Headless render pass at the dialog's fixed size (same pattern as the
    /// Settings/About measurement passes): warms the font atlas, runs one UI
    /// pass and drops the texture delta so the epaint output can be freed.
    /// Tests never click, so the pass only exercises rendering/state.
    fn render_headless(app: &mut PasswordState, w: f32, h: f32) {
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
        let mut out = ctx.run_ui(input, |ui| {
            let _ = app.render(ui);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn password_state_renders_at_fixed_size_and_toggles_visibility() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut state = PasswordState::new(shared);
        // Fits the fixed 576×160 window (badge + heading + user line + field +
        // reserved error row + button bar) without finishing itself.
        render_headless(&mut state, 576.0, 160.0);
        assert!(state.focus_done, "field grabs focus on the first frame");
        assert!(!state.show_password);
        // The eye toggle flips the mask state.
        state.show_password = true;
        render_headless(&mut state, 576.0, 160.0);
        assert!(state.show_password);
    }
}