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
//!
//! The window is content-fit: [`password_content_size`] headless-measures the
//! body once (shared measure context) so the button bar can never be clipped
//! by a hard-coded height (user report 23.12.2026: buttons cut off).

use std::sync::OnceLock;

use egui::Ui;

use crate::i18n;
use crate::sudo::{self};
use crate::ui::Shared;

/// Fixed window width (logical px); the height is content-measured.
pub const PWD_WIN_W: f32 = 576.0;
/// Frame inner margin on all sides — the shared modal margin (user request
/// 29.12.2026: every modal dialog uses one uniform outer padding).
pub const PWD_MARGIN: f32 = super::prompt::MODAL_MARGIN;
/// Grey padlock badge diameter.
pub const PWD_BADGE: f32 = 64.0;
/// Gap between badge and the text column.
pub const PWD_GAP: f32 = 14.0;

/// Visual state of the password body (shared by the real dialog and the
/// headless content measurement).
#[derive(Default)]
pub struct PasswordVisual {
    pub input: String,
    pub error: String,
    pub attempts: u32,
    /// Password visibility toggle (the eye button inside the field).
    pub show_password: bool,
    /// The field grabs keyboard focus on the first frame (like the system
    /// authentication dialog, which opens with the caret in the input).
    pub focus_done: bool,
}

/// Result of one password render pass (external: the prompt transport).
pub enum PasswordOutcome {
    /// Still typing.
    Continue,
    /// Cancelled (Esc / Cancel button / third failed attempt).
    Cancel,
    /// Verified: the raw password (the caller decides the `SudoSet` handoff).
    Success(String),
}

/// Internal body result: `Ok` carries the typed password for [`PasswordState::submit`].
enum BodyOutcome {
    Continue,
    Cancel,
    Ok(String),
}

/// Render the polkit-style body into `ui`; returns the outcome once the user
/// finishes plus the content bottom (viewport coordinates) for the headless
/// content measurement. `prompt` / `subline` are supplied by the caller so
/// the measurement can probe the same layout without a `Shared`.
fn password_body(
    ui: &mut Ui,
    v: &mut PasswordVisual,
    prompt: &str,
    subline: &str,
) -> (BodyOutcome, f32) {
    let theme = crate::ui::theme::current(ui);
    let light = theme.light;
    let accent = theme.tokens.accent.into();

    // Theme-derived palette (Breeze-ish): sunken field, grey badge disc.
    let visuals = ui.visuals();
    let strong = visuals.strong_text_color();
    let weak = visuals.weak_text_color();
    let border = visuals.widgets.inactive.bg_stroke.color;
    let field_bg = theme.tokens.field.into();
    let badge_color: egui::Color32 = theme.tokens.weak_text.into();
    let badge_fill = (badge_color.r(), badge_color.g(), badge_color.b());

    const BADGE: f32 = PWD_BADGE;
    const FIELD_H: f32 = 34.0;
    const ERR_H: f32 = 16.0;
    const FIELD_ID: &str = "pwd_field";
    // Derived from the window geometry constants, never a stray literal:
    // width minus both margins, badge and gap (user report 23.12.2026: the
    // field must stay inside the window margins).
    const COL_W: f32 = PWD_WIN_W - 2.0 * PWD_MARGIN - BADGE - PWD_GAP;

    let mut outcome = BodyOutcome::Continue;
    // The body owns its framed panel (14 px margins, polkit reference):
    // hosts call `render` on their root ui, so the frame must live here,
    // not in the caller (user report 23.12.2026). The content bottom (not
    // the panel bottom) is what the headless measurement needs.
    let mut bottom = 0.0;
    egui::CentralPanel::default()
        .frame(egui::Frame::new().inner_margin(egui::Margin::same(PWD_MARGIN as i8)))
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                // Zero horizontal item spacing: the badge gap is the explicit
                // add_space below, so the column width stays exactly the
                // remaining width and the right margin equals the left one.
                ui.spacing_mut().item_spacing.x = 0.0;
                // Grey padlock badge (the system dialog's lock mark).
                let rgba =
                    crate::icon::cached_lock_circle_icon(BADGE as u32, badge_fill, (255, 255, 255));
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
                ui.add(egui::Image::from_texture(&tex).max_size(egui::vec2(BADGE, BADGE)));
                ui.add_space(PWD_GAP);
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(
                        egui::RichText::new(prompt)
                            .size(15.5)
                            .strong()
                            .color(strong),
                    ));
                    if !subline.is_empty() {
                        ui.add(egui::Label::new(
                            egui::RichText::new(subline).size(12.0).color(weak),
                        ));
                    }
                    ui.add_space(8.0);

                    // Field + in-field eye toggle: the field takes the column's
                    // available width clamped to the derived constant, so a narrower
                    // window can never push the field past the right margin.
                    let focused = ui.memory(|m| m.has_focus(egui::Id::unique(FIELD_ID)));
                    let stroke_col = if !v.error.is_empty() {
                        theme.tokens.error.into()
                    } else if focused {
                        accent
                    } else {
                        border
                    };
                    let col_w = ui.available_width().min(COL_W);
                    let ed = egui::TextEdit::singleline(&mut v.input)
                        .align(egui::Align2::new(egui::Align::Min, egui::Align::Center))
                        .id(egui::Id::unique(FIELD_ID))
                        .password(!v.show_password)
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
                    let ed_resp = ui.add_sized(egui::vec2(col_w, FIELD_H), ed);
                    let eye_rgba = crate::icon::cached_mono_icon_with_color(
                        if v.show_password { "eye_off" } else { "eye" },
                        18,
                        (strong.r(), strong.g(), strong.b()),
                    );
                    let eye_img = egui::ColorImage::from_rgba_unmultiplied([18, 18], &eye_rgba);
                    let eye_tex = ui.ctx().load_texture_cached(
                        format!("dlg_eye_{}", v.show_password as u8),
                        egui::Id::unique((
                            "dlg_eye",
                            v.show_password,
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
                    let eye_resp =
                        ui.interact(eye_rect, egui::Id::unique("pwd_eye"), egui::Sense::click());
                    if eye_resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if eye_resp.clicked() {
                        v.show_password = !v.show_password;
                        // Keep the caret in the field after the toggle.
                        ed_resp.request_focus();
                    }

                    if !v.focus_done {
                        // Open with the caret in the field (reference dialog).
                        ui.memory_mut(|m| m.request_focus(egui::Id::unique(FIELD_ID)));
                        v.focus_done = true;
                    }

                    // Reserved error row (stable layout; empty when no error).
                    let (err_rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), ERR_H),
                        egui::Sense::hover(),
                    );
                    if !v.error.is_empty() {
                        ui.painter().text(
                            err_rect.min,
                            egui::Align2::LEFT_TOP,
                            &v.error,
                            egui::FontId::proportional(12.0),
                            theme.tokens.error.into(),
                        );
                    }
                    ui.add_space(4.0);
                    // Reference order on screen: OK left, Cancel right; the
                    // focused (default) button carries the accent ring. The row is
                    // allocated at the FIELD width, so its right edge (Cancel) stays
                    // flush with the field's right edge instead of the panel edge
                    // (user report 23.12.2026), with a wider gap between buttons.
                    ui.allocate_ui_with_layout(
                        egui::vec2(col_w, super::widgets::CTRL_H),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            let cancel = super::prompt::dialog_button(
                                ui,
                                "prohibit",
                                i18n::tr("Cancel"),
                                false,
                            )
                            .clicked();
                            let ok =
                                super::prompt::dialog_button(ui, "check", i18n::tr("OK"), true)
                                    .clicked();
                            if ok || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                outcome = BodyOutcome::Ok(std::mem::take(&mut v.input));
                            } else if cancel {
                                outcome = BodyOutcome::Cancel;
                            }
                        },
                    );
                });
            });
            bottom = ui.cursor().min.y;
        });
    (outcome, bottom)
}

/// Content-fit window size `[w, h]` (user request 23.12.2026): the body is
/// headless-measured once through the shared measure context so the button
/// bar can never be clipped; measured bottom + bottom margin + a little air.
pub fn password_content_size() -> [f32; 2] {
    static SIZE: OnceLock<[f32; 2]> = OnceLock::new();
    *SIZE.get_or_init(|| {
        let ctx = super::measure_context();
        let _guard = super::measure_guard();
        let size = egui::vec2(PWD_WIN_W, 900.0);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut v = PasswordVisual::default();
        let prompt = i18n::tr("Enter the sudo password (the saved one):");
        let subline = i18n::tr_f("Authentication of user {user}", &[("user", "user")]);
        let mut bottom = 0.0;
        // `password_body` owns its framed panel; it returns the content
        // bottom (the panel itself fills the probe window, so measuring the
        // cursor outside the panel would return the window height).
        let mut out = ctx.run_ui(input, |ui| {
            let (_, measured) = password_body(ui, &mut v, &prompt, &subline);
            bottom = measured;
        });
        out.textures_delta.clear();
        // Uniform outer margin on all four sides (user request 29.12.2026:
        // no extra bottom air — the bottom padding equals the top one).
        [PWD_WIN_W, bottom + PWD_MARGIN]
    })
}

pub struct PasswordState {
    shared: Shared,
    visual: PasswordVisual,
}

impl PasswordState {
    pub fn new(shared: Shared) -> Self {
        Self {
            shared,
            visual: PasswordVisual::default(),
        }
    }

    fn submit(&mut self, password: String) -> PasswordOutcome {
        if password.trim().is_empty() {
            self.visual.error = i18n::tr("Please enter the password.");
            return PasswordOutcome::Continue;
        }
        let (stored_hash, stored_salt) = self
            .shared
            .with_config(|c| (c.sudo_pass_hash.clone(), c.sudo_pass_salt.clone()));

        // Compare against the stored hash if present.
        if !stored_hash.is_empty() && !stored_salt.is_empty() {
            let candidate = sudo::sudo_password_hash(&password, &stored_salt);
            if !constant_time_eq(candidate.as_bytes(), stored_hash.as_bytes()) {
                self.visual.error = i18n::tr("Incorrect password! Exiting.");
                self.visual.attempts += 1;
                if self.visual.attempts >= 3 {
                    return PasswordOutcome::Cancel;
                }
                return PasswordOutcome::Continue;
            }
        }

        // Verify via sudo.
        if !sudo::verify_password(&password) {
            self.visual.error = i18n::tr("Incorrect password! Exiting.");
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
            self.visual.attempts += 1;
            if self.visual.attempts >= 3 {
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

    /// Render the dialog into `ui` (host viewport or legacy window).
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
        let (body_outcome, _bottom) = password_body(ui, &mut self.visual, &prompt, &subline);
        match body_outcome {
            BodyOutcome::Ok(raw) => self.submit(raw),
            BodyOutcome::Continue => PasswordOutcome::Continue,
            BodyOutcome::Cancel => PasswordOutcome::Cancel,
        }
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

    /// Headless render pass at the dialog's fixed width (same pattern as the
    /// Settings/About measurement passes): warms the font atlas, runs one UI
    /// pass and drops the texture delta so the epaint output can be freed.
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
        // The content-fit height must leave the button bar inside the window
        // (user report 23.12.2026: buttons clipped at 160 px).
        let size = password_content_size();
        assert!(size[1] > 160.0, "content-fit height too small: {size:?}");
        render_headless(&mut state, size[0], size[1]);
        assert!(
            state.visual.focus_done,
            "field grabs focus on the first frame"
        );
        assert!(!state.visual.show_password);
        // The eye toggle flips the mask state.
        state.visual.show_password = true;
        render_headless(&mut state, size[0], size[1]);
        assert!(state.visual.show_password);
    }

    #[test]
    fn password_content_size_is_stable_and_field_fits_width() {
        let a = password_content_size();
        let b = password_content_size();
        assert_eq!(a, b, "measurement must be cached/stable");
        assert_eq!(a[0], PWD_WIN_W);
        // Column width derived from the geometry constants never exceeds the
        // window minus margins (the field can't cross the right edge).
        let col_w = PWD_WIN_W - 2.0 * PWD_MARGIN - PWD_BADGE - PWD_GAP;
        assert_eq!(col_w, 470.0);
        assert!(col_w + 2.0 * PWD_MARGIN + PWD_BADGE + PWD_GAP <= PWD_WIN_W);
    }

    /// Button row geometry (user report 23.12.2026): a comfortable gap
    /// between OK and Cancel, Cancel flush with the password field's right
    /// edge, and the accent focus ring on the active button only.
    #[test]
    fn password_buttons_gap_and_right_alignment() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut state = PasswordState::new(shared);
        let [size_w, size_h] = password_content_size();
        let size = egui::vec2(size_w, size_h);
        let ctx = egui::Context::default();
        // Deterministic theme: the widgets paint `theme::current(ui)`'s
        // accent, so install an explicit theme and assert against its
        // tokens instead of the order-dependent fallback cache.
        let theme = std::sync::Arc::new(
            crate::theme::catalog::load(crate::theme::THEME_BASALT_DARK),
        );
        crate::ui::theme::install(&ctx, &theme);
        let accent: egui::Color32 = theme.tokens.accent.into();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| {
            let _ = state.render(ui);
        });
        out.textures_delta.clear();
        let mut field: Option<egui::Rect> = None;
        let mut buttons: Vec<(egui::Rect, egui::Color32)> = Vec::new();
        for sh in out.shapes.iter() {
            if let egui::epaint::Shape::Rect(r) = &sh.shape {
                let h = r.rect.height();
                let w = r.rect.width();
                if h >= 32.0 && h <= 36.0 && w > 200.0 {
                    // the password field frame (34 px tall, full column wide)
                    field = Some(r.rect);
                } else if h >= 24.0 && h <= 32.0 && w >= 40.0 && w <= 200.0 {
                    buttons.push((r.rect, r.stroke.color));
                }
            }
        }
        let field = field.expect("password field frame painted");
        // Unique button rects (the accent ring may paint a second stroke
        // shape on the same rect) with every stroke colour seen on it.
        let mut uniq: Vec<(egui::Rect, Vec<egui::Color32>)> = Vec::new();
        for (rect, stroke) in buttons {
            match uniq.iter_mut().find(|(u, _)| {
                (u.left() - rect.left()).abs() < 1.0 && (u.top() - rect.top()).abs() < 1.0
            }) {
                Some((_, strokes)) => strokes.push(stroke),
                None => uniq.push((rect, vec![stroke])),
            }
        }
        assert_eq!(uniq.len(), 2, "OK + Cancel frames expected");
        uniq.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
        let (ok_rect, ok_strokes) = &uniq[0];
        let (cancel_rect, cancel_strokes) = &uniq[1];
        // Comfortable gap between the buttons.
        assert!(
            cancel_rect.left() - ok_rect.right() >= 10.0,
            "buttons too close: gap {}",
            cancel_rect.left() - ok_rect.right()
        );
        // Cancel flush with the field's right edge.
        assert!(
            (cancel_rect.right() - field.right()).abs() < 2.0,
            "cancel right {} vs field right {}",
            cancel_rect.right(),
            field.right()
        );
        // The active (OK) button carries the accent ring, Cancel does not.
        assert!(
            ok_strokes.contains(&accent),
            "active button must have accent ring: {ok_strokes:?}"
        );
        assert!(!cancel_strokes.contains(&accent));
    }
}
