//! About dialog — parity with the Python original's `AboutDialog`:
//! 48-px colorful logo + bold app name + muted version, three rich paragraphs
//! (description / license + source / author) with 12-px bottom margins and
//! 1.45 line height, link color `#CBD5E1` dark / `#1E293B` light with
//! underline only on hover, content-fit fixed window (width derived from the
//! unwrapped ideal body width clamped `[240, half screen]`), and the original's
//! close behavior: X, Escape, Ctrl+Q, or losing focus. No Close button.

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, RichText, Ui};

use crate::i18n;
use crate::icon;
use crate::paths;
use crate::ui::Shared;

/// Original `root_layout.setContentsMargins(24, 22, 24, 20)`.
const MARGIN_LEFT: f32 = 24.0;
const MARGIN_RIGHT: f32 = 24.0;
const MARGIN_TOP: f32 = 22.0;
const MARGIN_BOTTOM: f32 = 20.0;
/// Original root QVBox spacing / header QHBox spacing.
const ROOT_SPACING: f32 = 14.0;
const HEADER_SPACING: f32 = 14.0;
/// Original title_box.setSpacing(3).
const TITLE_SPACING: f32 = 3.0;
/// Body font and CSS line-height `1.45`; paragraph margin-bottom 12 px.
const BODY_FONT_SIZE: f32 = 14.0;
const BODY_LINE_HEIGHT: f32 = 20.3;
const PARA_MARGIN_BOTTOM: f32 = 12.0;
/// Original screen available width * 0.5 fallback 640 and lower clamp 240.
const MAX_BODY_WIDTH: f32 = 960.0;
const MIN_BODY_WIDTH: f32 = 240.0;
const ICON_SIZE: f32 = 48.0;

/// Focus-loss debounce transition (see `AboutApp::focus_lost_at`): returns
/// true when the window HELD focus for at least `hold_min` (a map flicker or
/// a dialog opened behind another one never reaches that) and then lost it
/// for at least `grace`. A real deactivation (alt-tab) closes after the
/// grace; a window that never held focus never closes.
fn focus_lost_close(
    focused_since: &mut Option<std::time::Instant>,
    lost_at: &mut Option<std::time::Instant>,
    focused: Option<bool>,
    hold_min: std::time::Duration,
    grace: std::time::Duration,
) -> bool {
    match focused {
        Some(true) => {
            focused_since.get_or_insert_with(std::time::Instant::now);
            *lost_at = None;
        }
        Some(false) => {
            let held = match focused_since {
                Some(s) => s.elapsed(),
                // Never held focus (or a flicker already ignored): no close.
                None => return false,
            };
            if held < hold_min {
                // Map flicker: the "hold" was a single frame — forget it.
                *focused_since = None;
                *lost_at = None;
                return false;
            }
            let lost = lost_at.get_or_insert_with(std::time::Instant::now);
            if lost.elapsed() >= grace {
                return true;
            }
        }
        _ => {}
    }
    false
}

pub struct AboutApp {
    /// Shared app context: the logo follows the configured icon theme live.
    shared: Shared,
    /// Set by Escape / Ctrl+Q / lost focus; the host closes the viewport.
    pub should_close: bool,
    /// Hosted as a main-window subpage: Esc/Ctrl+Q/focus-loss do NOT close
    /// it (Back returns to the previous page).
    pub page_mode: bool,
    /// Last observed `ViewportInfo::focused` (lost-focus close transitions).
    was_focused: bool,
    /// When the focus was last lost while held (debounce: the Wayland
    /// `focused` flag flickers on map and a dialog opened behind another
    /// window never gains focus at all — closing immediately would kill
    /// About the moment it opens).
    focus_lost_at: Option<std::time::Instant>,
    /// When the window first held focus (hold-min guard against map flicker).
    focus_since: Option<std::time::Instant>,
    /// Content-fit fixed window size (original `adjustSize` + `setFixedSize`).
    desired_w: f32,
    desired_h: f32,
    /// Height already communicated to the viewport (refit throttle).
    last_h: f32,
    /// Body wrap width from the last measurement pass.
    body_w: f32,
    /// Language the size was measured for: the measurement (and the paragraph
    /// parse) re-runs only when the interface language changes, not every
    /// frame (user request 22.12.2026: memory/CPU efficiency).
    measured_lang: String,
}

/// One rendered chunk of the original's rich-text body.
#[derive(Debug, Clone)]
struct Seg {
    text: String,
    strong: bool,
    link: Option<String>,
}

/// Minimal renderer of the catalog strings' markup (`<b>`, `<a href>`, `<br>`)
/// — enough for the original's three About paragraphs. Char-based (the
/// translated strings are multi-byte UTF-8).
fn parse_segs(html: &str) -> Vec<Seg> {
    let chars: Vec<char> = html.chars().collect();
    let mut segs: Vec<Seg> = Vec::new();
    let mut text = String::new();
    let mut strong = false;
    let mut link: Option<String> = None;
    let mut i = 0;
    let starts = |i: usize, pat: &str| -> Option<usize> {
        let sc: Vec<char> = pat.chars().collect();
        if chars.len() >= i + sc.len() && chars[i..i + sc.len()] == sc[..] {
            Some(sc.len())
        } else {
            None
        }
    };
    macro_rules! flush {
        () => {
            if !text.is_empty() {
                segs.push(Seg {
                    text: std::mem::take(&mut text),
                    strong,
                    link: link.take(),
                });
            }
        };
    }
    while i < chars.len() {
        if chars[i] == '<' {
            if let Some(n) = starts(i, "<b>") {
                flush!();
                strong = true;
                i += n;
            } else if let Some(n) = starts(i, "</b>") {
                flush!();
                strong = false;
                i += n;
            } else if let Some(n) = starts(i, "<br>") {
                flush!();
                segs.push(Seg {
                    text: "\n".into(),
                    strong: false,
                    link: None,
                });
                i += n;
            } else if let Some(n) = starts(i, "<a href=\"") {
                flush!();
                let after = i + n;
                let rest: String = chars[after..].iter().collect();
                match rest.find("\">") {
                    Some(end) => {
                        link = Some(rest[..end].to_string());
                        i = after + end + 2;
                    }
                    None => break,
                }
            } else if let Some(n) = starts(i, "</a>") {
                flush!();
                link = None;
                i += n;
            } else {
                match chars[i..].iter().position(|&c| c == '>') {
                    Some(p) => i += p + 1,
                    None => break,
                }
            }
        } else if chars[i] == '&' {
            if let Some(n) = starts(i, "&amp;") {
                text.push('&');
                i += n;
            } else if let Some(n) = starts(i, "&lt;") {
                text.push('<');
                i += n;
            } else if let Some(n) = starts(i, "&gt;") {
                text.push('>');
                i += n;
            } else {
                text.push('&');
                i += 1;
            }
        } else {
            let start = i;
            while i < chars.len() && chars[i] != '<' && chars[i] != '&' {
                i += 1;
            }
            text.extend(chars[start..i].iter());
        }
    }
    flush!();
    segs
}

/// Build the three rich paragraphs for the current interface language.
fn build_about_paragraphs() -> Vec<Vec<Seg>> {
    let texts = [
        i18n::tr("System tray controller and model manager for the <b>basalt</b> engine."),
        i18n::tr_f(
            "Licensed under <a href=\"{license_url}\">{license_name}</a>. <br>Source code: <a href=\"{repo_url}\">{repo_url}</a>.",
            &[
                ("license_url", paths::LICENSE_URL),
                ("license_name", paths::LICENSE_NAME),
                ("repo_url", paths::REPO_URL),
            ],
        ),
        i18n::tr_f(
            "Author: {author} (<a href=\"mailto:{email}\">{email}</a>) · <a href=\"{docs_url}\">Documentation</a>",
            &[
                ("author", paths::AUTHOR_NAME),
                ("email", paths::AUTHOR_EMAIL),
                ("docs_url", paths::DOCS_URL),
            ],
        ),
    ];
    texts.into_iter().map(|t| parse_segs(&t)).collect()
}

/// [`build_about_paragraphs`] memoised per interface language: the HTML parse
/// and the String allocations ran on EVERY frame before; the paragraphs only
/// change when the language does (user request 22.12.2026: efficiency).
fn about_paragraphs() -> std::sync::Arc<Vec<Vec<Seg>>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<(Option<String>, std::sync::Arc<Vec<Vec<Seg>>>)>,
    > = std::sync::OnceLock::new();
    let cache =
        CACHE.get_or_init(|| std::sync::Mutex::new((None, std::sync::Arc::new(Vec::new()))));
    let lang = i18n::current_lang();
    let mut guard = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.0.as_deref() != Some(lang.as_str()) {
        guard.0 = Some(lang);
        guard.1 = std::sync::Arc::new(build_about_paragraphs());
    }
    guard.1.clone()
}

fn link_color(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(0xCB, 0xD5, 0xE1)
    } else {
        Color32::from_rgb(0x1E, 0x29, 0x3B)
    }
}

/// Logo palette for the About header: the configured tray-icon style with the
/// sidebar's light-theme flip applied. `brand_logo_theme` takes the *light*
/// flag, so a dark system theme passes `false` (the style shows through
/// unchanged) — passing `dark` here instead would flip `dark` -> `light` and
/// make the Dark/Light settings look identical (user report 27.12.2026).
fn about_logo_theme(cfg_theme: &str, dark: bool) -> String {
    super::main_window::brand_logo_theme(cfg_theme, !dark)
}

/// Build one rich paragraph's layout job and its link char-index ranges.
fn layout_para(
    ctx: &egui::Context,
    segs: &[Seg],
    wrap_width: f32,
    text_color: Color32,
    strong_color: Color32,
    link_color: Color32,
    underline_url: Option<&str>,
) -> (std::sync::Arc<egui::Galley>, Vec<(usize, usize, String)>) {
    let body_font = FontId::proportional(BODY_FONT_SIZE);
    let normal = TextFormat {
        font_id: body_font.clone(),
        color: text_color,
        line_height: Some(BODY_LINE_HEIGHT),
        ..Default::default()
    };
    let strong = TextFormat {
        font_id: body_font.clone(),
        color: strong_color,
        line_height: Some(BODY_LINE_HEIGHT),
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    job.keep_trailing_whitespace = true;
    let mut links = Vec::new();
    let mut offset = 0usize;
    for seg in segs {
        let mut fmt = if seg.strong {
            strong.clone()
        } else {
            normal.clone()
        };
        if let Some(url) = &seg.link {
            fmt.color = link_color;
            if underline_url == Some(url.as_str()) {
                fmt.underline = egui::Stroke::new(1.0, link_color);
            }
        }
        let len = seg.text.chars().count();
        if let Some(url) = &seg.link {
            links.push((offset, offset + len, url.clone()));
        }
        job.append(&seg.text, 0.0, fmt);
        offset += len;
    }
    let galley = ctx.fonts_mut(|f| f.layout_job(job));
    (galley, links)
}

fn hovered_link(
    galley: &egui::Galley,
    links: &[(usize, usize, String)],
    pos: egui::Vec2,
) -> Option<String> {
    let cursor = galley.cursor_from_pos(pos);
    let idx = cursor.index.0;
    links
        .iter()
        .find(|(start, end, _)| idx >= *start && idx < *end)
        .map(|(_, _, url)| url.clone())
}

impl AboutApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let mut app = Self {
            shared,
            should_close: false,
            page_mode: false,
            was_focused: false,
            focus_lost_at: None,
            focus_since: None,
            desired_w: 0.0,
            desired_h: 0.0,
            last_h: 0.0,
            body_w: 0.0,
            measured_lang: String::new(),
        };
        // Headless measure pass: derive content-fit fixed window size like the
        // original `adjustSize` + `setFixedSize`. The width is the unwrapped
        // ideal body width clamped to `[240, half screen]` and the height is
        // header + paragraphs + margins; no viewport command is emitted. The
        // shared measure context builds the font atlas once per process.
        let ctx = super::measure_context();
        let _guard = super::measure_guard();
        let mut input = egui::RawInput::default();
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(4000.0, 3000.0),
                )),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
        app
    }

    /// Fixed-size content-fit window (original `setFixedSize`).
    pub fn auto_size(&self) -> [f32; 2] {
        [self.desired_w.max(288.0), self.desired_h.max(150.0)]
    }

    /// Render the dialog into `ui` (host viewport).
    pub fn render(&mut self, ui: &mut Ui) {
        let keys = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Q) && i.modifiers.ctrl,
            )
        });
        if !self.page_mode && (keys.0 || keys.1) {
            self.should_close = true;
            return;
        }
        // Close on losing focus (original WindowDeactivate after activation).
        // Debounced: only a focus that was actually HELD and then lost for
        // >= 400 ms counts as a deactivation; a window that never gained
        // focus (opened behind another one) or a map flicker stays open.
        let focused = ui.input(|i| {
            i.raw
                .viewports
                .get(&i.raw.viewport_id)
                .and_then(|vi| vi.focused)
        });
        if !self.page_mode
            && focus_lost_close(
                &mut self.focus_since,
                &mut self.focus_lost_at,
                focused,
                std::time::Duration::from_millis(250),
                std::time::Duration::from_millis(400),
            )
        {
            self.should_close = true;
            return;
        }

        let paras = about_paragraphs();
        let dark = ui.visuals().dark_mode;
        let body_text = ui.visuals().text_color();
        let lcolor = link_color(dark);
        let strong_color = ui.visuals().strong_text_color();

        // Measure the natural unwrapped body width and the height wrapped at
        // that constrained width — only when the interface language changes
        // (the window is fixed at registration; per-frame re-measurement was
        // wasted work, user request 22.12.2026: efficiency).
        let lang = i18n::current_lang();
        if self.measured_lang != lang {
            let mut natural_w = 0.0f32;
            for segs in paras.iter() {
                let (g, _) = layout_para(
                    ui.ctx(),
                    segs,
                    f32::INFINITY,
                    body_text,
                    strong_color,
                    lcolor,
                    None,
                );
                natural_w = natural_w.max(g.size().x);
            }
            let body_w = natural_w.clamp(MIN_BODY_WIDTH, MAX_BODY_WIDTH).ceil();
            let mut body_h = 0.0f32;
            for segs in paras.iter() {
                let (g, _) = layout_para(
                    ui.ctx(),
                    segs,
                    body_w,
                    body_text,
                    strong_color,
                    lcolor,
                    None,
                );
                body_h += g.size().y + PARA_MARGIN_BOTTOM;
            }
            self.desired_w = body_w + MARGIN_LEFT + MARGIN_RIGHT;
            self.desired_h = MARGIN_TOP + ICON_SIZE + ROOT_SPACING + body_h + MARGIN_BOTTOM;
            self.body_w = body_w;
            self.measured_lang = lang;
        }
        // Page mode: pane-tone backdrop with a visibly distinct content card
        // (user request 27.12.2026: «сделай так чтобы форма отличалась от
        // подложки»). Both stay borderless; the card uses the inner tab-card
        // tone (`tab_pane_fill`), which sits away from the backdrop in both
        // themes (lighter in dark, darker in light).
        if self.page_mode {
            let avail = ui.available_rect_before_wrap();
            ui.painter().rect_filled(
                avail,
                egui::CornerRadius::same(crate::ui::widgets::CORNER_R as u8),
                crate::ui::widgets::pane_fill(ui),
            );
            let pad = 12.0;
            let card_w = (self.desired_w + 2.0 * pad).min(avail.width() - 2.0 * pad);
            let card_h = (self.desired_h + 2.0 * pad).min(avail.height() - 2.0 * pad);
            let card = egui::Rect::from_center_size(avail.center(), egui::vec2(card_w, card_h));
            ui.painter().rect(
                card,
                egui::CornerRadius::same(crate::ui::widgets::CORNER_R as u8),
                crate::ui::widgets::tab_pane_fill(ui),
                egui::Stroke::NONE,
                egui::StrokeKind::Inside,
            );
            let inner = egui::Rect::from_center_size(
                card.center(),
                egui::vec2(card_w - 2.0 * pad, card_h - 2.0 * pad),
            );
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("about_page_card")
                    .max_rect(inner),
            );
            self.render_body(&mut child);
            return;
        }
        self.render_body(ui);
    }

    fn render_body(&mut self, ui: &mut Ui) {
        let paras = about_paragraphs();
        let dark = ui.visuals().dark_mode;
        let body_text = ui.visuals().text_color();
        let lcolor = link_color(dark);
        let strong_color = ui.visuals().strong_text_color();
        let body_w = self.body_w;

        let frame = egui::Frame::new().inner_margin(egui::Margin {
            left: MARGIN_LEFT as i8,
            right: MARGIN_RIGHT as i8,
            top: MARGIN_TOP as i8,
            bottom: MARGIN_BOTTOM as i8,
        });
        let mut link_clicked: Option<String> = None;
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            let header_h = ICON_SIZE;
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), header_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = HEADER_SPACING;
                        // The logo follows the configured tray-icon style
                        // live (user request 27.12.2026). `brand_logo_theme`
                        // keeps the sidebar rule: a dark logo on a light
                        // system theme flips to the light palette — so the
                        // second argument is the *light* flag (`!dark`), the
                        // same as the sidebar passes. Raster and GPU texture
                        // are cached per theme.
                        let cfg_theme = self.shared.with_config(|c| c.icon_theme.clone());
                        let logo_theme = about_logo_theme(&cfg_theme, dark);
                        let rgba =
                            icon::cached_logo_icon(ICON_SIZE as u32, false, &logo_theme);
                        let img = egui::ColorImage::from_rgba_unmultiplied(
                            [ICON_SIZE as usize, ICON_SIZE as usize],
                            &rgba,
                        );
                        let tex_key = format!("about_icon_{logo_theme}");
                        let tex = ui.ctx().load_texture_cached(
                            tex_key.clone(),
                            egui::Id::unique(tex_key),
                            img,
                            egui::TextureOptions::LINEAR,
                        );
                        ui.add(
                            egui::Image::from_texture(&tex)
                                .max_size(egui::Vec2::splat(ICON_SIZE))
                                .fit_to_exact_size(egui::Vec2::splat(ICON_SIZE)),
                        );
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = TITLE_SPACING;
                            ui.label(RichText::new(paths::APP_NAME).strong().size(20.0));
                            ui.label(
                                RichText::new(i18n::tr_f(
                                    "Version {version}",
                                    &[("version", paths::APP_VERSION)],
                                ))
                                .weak()
                                .size(12.0),
                            );
                            // Build stamp (commit + date): a stale running
                            // instance self-identifies here (user report:
                            // repeated confusion between old and new binaries).
                            ui.label(
                                RichText::new(i18n::tr_f(
                                    "Build: {commit} {date}",
                                    &[
                                        ("commit", crate::buildinfo::BUILD_COMMIT),
                                        ("date", crate::buildinfo::BUILD_DATE),
                                    ],
                                ))
                                .weak()
                                .size(11.0),
                            );
                        });
                    });
                },
            );
            ui.add_space(ROOT_SPACING);
            for segs in paras.iter() {
                let (mut galley, links) = layout_para(
                    ui.ctx(),
                    segs,
                    body_w,
                    body_text,
                    strong_color,
                    lcolor,
                    None,
                );
                let size = galley.size();
                let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
                let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
                let mut hovered = None;
                if let Some(p) = pointer {
                    if rect.contains(p) {
                        hovered = hovered_link(&galley, &links, p - rect.min);
                    }
                }
                if hovered.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    let (underlined, _) = layout_para(
                        ui.ctx(),
                        segs,
                        body_w,
                        body_text,
                        strong_color,
                        lcolor,
                        hovered.as_deref(),
                    );
                    galley = underlined;
                }
                if resp.clicked() {
                    if let Some(url) = hovered {
                        link_clicked = Some(url);
                    }
                }
                ui.painter().galley(rect.min, galley, body_text);
                ui.add_space(PARA_MARGIN_BOTTOM);
            }
        });
        if let Some(url) = link_clicked {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }

        // Fixed-size dialog: re-assert the content-fit size against stale
        // sizes restored by the compositor (KWin remember-window-position).
        // As a page of the unified main window the window keeps its own size.
        if !self.page_mode {
            let actual = ui.ctx().input(|i| i.viewport_rect().size());
            if self.last_h == 0.0 {
                self.last_h = self.desired_h;
            } else if crate::ui::fixed_size_refit_needed(
                self.desired_w,
                self.desired_h,
                self.last_h,
                actual.x,
                actual.y,
            ) {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                        self.desired_w,
                        self.desired_h,
                    )));
                self.last_h = self.desired_h;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_close_debounce_never_closes_unfocused_and_flickering_windows() {
        let hold_min = std::time::Duration::from_millis(60);
        let grace = std::time::Duration::from_millis(60);
        let mut since: Option<std::time::Instant> = None;
        let mut lost: Option<std::time::Instant> = None;
        // Never focused (opened behind another dialog): stays open.
        for _ in 0..5 {
            assert!(!focus_lost_close(
                &mut since,
                &mut lost,
                Some(false),
                hold_min,
                grace
            ));
        }
        assert!(since.is_none());
        // Map flicker: focused for one frame then lost — the hold is
        // forgotten (below hold-min) and later frames never close.
        assert!(!focus_lost_close(
            &mut since,
            &mut lost,
            Some(true),
            hold_min,
            grace
        ));
        assert!(!focus_lost_close(
            &mut since,
            &mut lost,
            Some(false),
            hold_min,
            grace
        ));
        assert!(lost.is_none());
        assert!(since.is_none());
        for _ in 0..5 {
            assert!(!focus_lost_close(
                &mut since,
                &mut lost,
                Some(false),
                hold_min,
                grace
            ));
        }
        // Real deactivation: held past the hold-min, lost past the grace.
        assert!(!focus_lost_close(
            &mut since,
            &mut lost,
            Some(true),
            hold_min,
            grace
        ));
        std::thread::sleep(hold_min + std::time::Duration::from_millis(20));
        assert!(!focus_lost_close(
            &mut since,
            &mut lost,
            Some(false),
            hold_min,
            grace
        ));
        std::thread::sleep(grace + std::time::Duration::from_millis(20));
        assert!(focus_lost_close(
            &mut since,
            &mut lost,
            Some(false),
            hold_min,
            grace
        ));
    }

    #[test]
    fn parse_segs_handles_multibyte_text() {
        let segs = parse_segs(
            "Утилита системного трея для <b>basalt</b> движка. <br>Исходный код: <a href=\"https://x.ru\">репо</a>.",
        );
        let plain: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert!(plain.contains("Утилита"));
        assert!(plain.contains("репо"));
        assert!(segs.iter().any(|s| s.strong && s.text == "basalt"));
        assert!(
            segs.iter()
                .any(|s| s.link.as_deref() == Some("https://x.ru"))
        );
        assert!(segs.iter().any(|s| s.text == "\n"));
    }

    #[test]
    fn original_link_colors_match_palette() {
        assert_eq!(link_color(true), Color32::from_rgb(0xCB, 0xD5, 0xE1));
        assert_eq!(link_color(false), Color32::from_rgb(0x1E, 0x29, 0x3B));
    }

    #[test]
    fn link_ranges_and_hover_detection() {
        let segs =
            parse_segs("Licensed <a href=\"https://a\">A</a> and <a href=\"https://b\">B</a>.");
        let ctx = egui::Context::default();
        let (galley, links) = layout_para(
            &ctx,
            &segs,
            f32::INFINITY,
            Color32::WHITE,
            Color32::WHITE,
            Color32::WHITE,
            None,
        );
        assert_eq!(&segs[1].text, "A");
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].2, "https://a");
        assert_eq!(links[1].2, "https://b");
        // char range of the first link starts after "Licensed " and spans "A".
        assert_eq!(links[0].0, "Licensed ".len());
        assert_eq!(links[0].1, "Licensed ".len() + 1);
        // A cursor over the link character resolves to that link.
        let pos = galley
            .pos_from_cursor(egui::text::CCursor::new(links[0].0))
            .center();
        assert_eq!(
            hovered_link(&galley, &links, pos.to_vec2()).as_deref(),
            Some("https://a")
        );
    }

    #[test]
    fn about_paragraphs_cache_is_stable_per_language() {
        // The paragraphs are memoised per interface language: repeated calls
        // in the same language hit the cache (same Arc), so the per-frame
        // HTML parse is gone (user request 22.12.2026: efficiency).
        let a = about_paragraphs();
        let b = about_paragraphs();
        assert!(
            std::sync::Arc::ptr_eq(&a, &b),
            "cache miss on same language"
        );
        assert_eq!(a.len(), 3, "three rich paragraphs");
        assert!(a.iter().all(|p| !p.is_empty()));
    }

    #[test]
    fn about_logo_theme_tracks_the_icon_style_on_both_system_themes() {
        // Dark system theme: the configured style shows through unchanged, so
        // switching Dark <-> Light in Settings actually changes the logo (the
        // old code passed `dark` as the light flag and flipped dark -> light,
        // making both settings render identically).
        assert_eq!(about_logo_theme("dark", true), "dark");
        assert_eq!(about_logo_theme("light", true), "light");
        assert_eq!(about_logo_theme("color", true), "color");
        assert_ne!(
            about_logo_theme("dark", true),
            about_logo_theme("light", true),
            "Dark and Light settings must render different logos"
        );
        // Light system theme: the sidebar rule still flips the dark palette.
        assert_eq!(about_logo_theme("dark", false), "light");
        assert_eq!(about_logo_theme("light", false), "light");
        assert_eq!(about_logo_theme("color", false), "color");
    }
}
