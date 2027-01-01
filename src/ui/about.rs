//! About dialog — parity with the Python original's `AboutDialog`:
//! 48-px colorful logo + bold app name + muted version, three rich paragraphs
//! (description / license + source / author) with 12-px bottom margins and
//! 1.45 line height, link color `#CBD5E1` dark / `#1E293B` light with
//! underline only on hover, content-fit fixed window (width derived from the
//! unwrapped ideal body width clamped `[240, half screen]`), and the original's
//! close behavior: X, Escape, Ctrl+Q, or losing focus. No Close button.

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::i18n;
use crate::icon;
use crate::paths;
use crate::ui::{Shared, vector_icons, widgets};
use vector_icons::VectorIcon;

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
/// Donation card moved from Overview to About (user request 31.12.2026).
const DONATION_CARD_H: f32 = 72.0;
const DONATION_GAP: f32 = 14.0;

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
    /// Height of the information card alone (header + paragraphs), without
    /// the donation strip pinned at the page bottom.
    info_h: f32,
    /// Height already communicated to the viewport (refit throttle).
    last_h: f32,
    /// Body wrap width from the last measurement pass.
    body_w: f32,
    /// Language the size was measured for: the measurement (and the paragraph
    /// parse) re-runs only when the interface language changes, not every
    /// frame (user request 22.12.2026: memory/CPU efficiency).
    measured_lang: String,
    /// Headless measure pass flag: capture the REAL rendered body height
    /// (header + paragraphs) instead of the analytic ICON_SIZE guess — in
    /// some languages/fonts the header column is taller (user report
    /// 31.12.2026: the About plaque didn't scale on all languages).
    measure_capture: bool,
    /// Donation tile whose address was copied, with the feedback deadline.
    donation_copied: Option<(usize, std::time::Instant)>,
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

fn link_color(ui: &egui::Ui) -> Color32 {
    crate::ui::theme::current(ui).tokens.link.into()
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
            info_h: 0.0,
            last_h: 0.0,
            body_w: 0.0,
            measured_lang: String::new(),
            measure_capture: false,
            donation_copied: None,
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
        app.measure_capture = true;
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        app.measure_capture = false;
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
        let body_text = ui.visuals().text_color();
        let lcolor = link_color(ui);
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
            self.info_h = MARGIN_TOP + ICON_SIZE + ROOT_SPACING + body_h + MARGIN_BOTTOM;
            // Dialog mode is still one fixed window: the donation strip
            // remains part of its content height. Page mode separates the
            // information card from the strip pinned at the page bottom.
            self.desired_h = self.info_h + DONATION_GAP + DONATION_CARD_H;
            self.body_w = body_w;
            self.measured_lang = lang;
        }
        // Page mode: pane-tone backdrop with a visibly distinct information
        // card (user request 27.12.2026: «сделай так чтобы форма отличалась от
        // подложки»). The donation strip is NOT part of that card any more:
        // it is pinned to the bottom of the page itself (user request
        // 31.12.2026: «не надо толкать в карточку! помести вниз самой страницы»).
        if self.page_mode {
            let avail = ui.available_rect_before_wrap();
            ui.painter().rect_filled(
                avail,
                egui::CornerRadius::same(crate::ui::widgets::CORNER_R as u8),
                crate::ui::widgets::pane_fill(ui),
            );
            let pad = 12.0;
            let strip_h = DONATION_CARD_H;
            let strip_gap = DONATION_GAP;
            let strip_bottom = avail.bottom() - pad;
            let strip_top = (strip_bottom - strip_h).max(avail.top() + pad);
            let strip = egui::Rect::from_min_size(
                egui::pos2(avail.left() + pad, strip_top),
                egui::vec2((avail.width() - 2.0 * pad).max(120.0), strip_h),
            );
            let body_bottom = (strip_top - strip_gap).max(avail.top() + pad);
            let body_rect = egui::Rect::from_min_size(
                egui::pos2(avail.left() + pad, avail.top() + pad),
                egui::vec2(
                    (avail.width() - 2.0 * pad).max(120.0),
                    (body_bottom - avail.top() - pad).max(40.0),
                ),
            );
            let card_w = (self.desired_w + 2.0 * pad).min(body_rect.width());
            let card_h = (self.info_h + 2.0 * pad).min(body_rect.height());
            let card = egui::Rect::from_center_size(body_rect.center(), egui::vec2(card_w, card_h));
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
            self.render_body(&mut child, false);
            self.render_donations(ui, strip);
            return;
        }
        self.render_body(ui, true);
    }

    fn render_body(&mut self, ui: &mut Ui, donations: bool) {
        let paras = about_paragraphs();
        let dark = ui.visuals().dark_mode;
        let body_text = ui.visuals().text_color();
        let lcolor = link_color(ui);
        let strong_color = ui.visuals().strong_text_color();
        let body_w = self.body_w;

        let frame = egui::Frame::new().inner_margin(egui::Margin {
            left: MARGIN_LEFT as i8,
            right: MARGIN_RIGHT as i8,
            top: MARGIN_TOP as i8,
            bottom: MARGIN_BOTTOM as i8,
        });
        let mut link_clicked: Option<String> = None;
        let mut content_bottom = 0.0f32;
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
                        let rgba = icon::cached_logo_icon(ICON_SIZE as u32, false, &logo_theme);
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
            // Text wrap width never exceeds the card's real inner width, so a
            // narrower page card scales the plaque's text instead of letting
            // it spill past the card edge (user request 31.12.2026: «масшта-
            // бировать плашку по ширине, чтобы текст помещался»).
            let wrap_w = body_w.min(ui.available_width().max(120.0));
            for segs in paras.iter() {
                let (mut galley, links) = layout_para(
                    ui.ctx(),
                    segs,
                    wrap_w,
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
                        wrap_w,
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
            // Real bottom of header + paragraphs (before the donation strip)
            // for the content-fit measurement pass.
            content_bottom = ui.cursor().min.y;
            if donations {
                ui.add_space(DONATION_GAP);
                let card_w = ui.available_width().max(120.0);
                let (card_rect, _) =
                    ui.allocate_exact_size(vec2(card_w, DONATION_CARD_H), egui::Sense::hover());
                self.render_donations(ui, card_rect);
            }
        });
        if self.measure_capture {
            // Use the real rendered body height: the analytic header guess
            // (ICON_SIZE) under-measured languages/fonts whose title column
            // is taller (user report 31.12.2026).
            self.info_h = content_bottom + MARGIN_BOTTOM;
            self.desired_h = self.info_h + DONATION_GAP + DONATION_CARD_H;
        }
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

    /// Donation card inside About: PayPal link, Bitcoin and Ethereum
    /// (ETH/USDT ERC-20) addresses. Click PayPal to open the page; click any
    /// crypto address (or any copy icon) to copy.
    fn render_donations(&mut self, ui: &mut Ui, card: Rect) {
        if let Some((_, at)) = self.donation_copied {
            if at.elapsed() >= std::time::Duration::from_millis(1500) {
                self.donation_copied = None;
            }
        }
        let visuals = ui.visuals().clone();
        let p = ui.painter().with_clip_rect(card);
        p.rect_filled(
            card,
            CornerRadius::same(widgets::CORNER_R as u8),
            widgets::tab_pane_fill(ui),
        );
        let heart = Rect::from_min_size(
            pos2(card.left() + 14.0, card.center().y - 7.0),
            vec2(14.0, 14.0),
        );
        vector_icons::paint_icon_on(&p, heart, VectorIcon::Heart, visuals.selection.bg_fill);
        let title = i18n::tr("Support the project");
        let tg = ui
            .ctx()
            .fonts_mut(|f| f.layout_no_wrap(title, FontId::proportional(13.0), Color32::WHITE));
        let title_x = heart.right() + 7.0;
        let title_y = card.center().y - tg.size().y * 0.5;
        p.galley(
            pos2(title_x, title_y),
            tg.clone(),
            visuals.strong_text_color(),
        );
        let tiles_x = title_x + tg.size().x + 16.0;
        let tiles_w = (card.right() - 14.0 - tiles_x).max(120.0);
        let gap = 8.0_f32;
        let tile_w = ((tiles_w - gap * 2.0) / 3.0).max(70.0);
        let tile_top = card.top() + 12.0;
        let tile_h = (card.height() - 24.0).max(24.0);
        let items: [(&str, &str, &str, bool); 3] = [
            (
                "PayPal",
                paths::DONATE_PAYPAL_TEXT,
                paths::DONATE_PAYPAL_URL,
                true,
            ),
            ("Bitcoin", paths::DONATE_BTC, paths::DONATE_BTC, false),
            (
                "Ethereum · ETH/USDT (ERC-20)",
                paths::DONATE_ETH,
                paths::DONATE_ETH,
                false,
            ),
        ];
        for (idx, (label, display, full, is_link)) in items.iter().enumerate() {
            let x = tiles_x + idx as f32 * (tile_w + gap);
            let t = Rect::from_min_size(pos2(x, tile_top), vec2(tile_w, tile_h));
            let tile_resp = ui.interact(
                t,
                ui.scope_id().with(("donation_tile", idx)),
                Sense::click(),
            );
            let copy_rect =
                Rect::from_center_size(pos2(t.right() - 17.0, t.center().y), vec2(24.0, 24.0));
            let copy_resp = ui.interact(
                copy_rect,
                ui.scope_id().with(("donation_copy", idx)),
                Sense::click(),
            );
            let hovered = tile_resp.hovered() || copy_resp.hovered();
            let base = widgets::pane_fill(ui);
            let fill = if hovered {
                widgets::mix_color(base, visuals.selection.bg_fill, 0.20)
            } else {
                base
            };
            p.rect(
                t,
                CornerRadius::same(8),
                fill,
                Stroke::NONE,
                egui::StrokeKind::Inside,
            );
            if copy_resp.hovered() {
                p.rect_filled(
                    copy_rect,
                    CornerRadius::same(6),
                    visuals.widgets.hovered.bg_fill,
                );
            }
            let copied_here = self.donation_copied.is_some_and(|(i, at)| {
                i == idx && at.elapsed() < std::time::Duration::from_millis(1500)
            });
            let text_max = (tile_w - 8.0 - 30.0).max(20.0);
            let label_txt = if copied_here {
                i18n::tr("Copied")
            } else {
                (*label).to_string()
            };
            let label_fit = super::main_window::fit_text_to_width(
                ui,
                &label_txt,
                FontId::proportional(10.5),
                text_max,
            );
            let lg = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(label_fit, FontId::proportional(10.5), Color32::WHITE)
            });
            let label_col = if copied_here {
                super::main_window::success_color(ui)
            } else {
                visuals.selection.bg_fill
            };
            p.galley(pos2(t.left() + 8.0, t.top() + 6.0), lg, label_col);
            let addr_fit = super::main_window::fit_text_to_width(
                ui,
                display,
                FontId::monospace(10.5),
                text_max,
            );
            let ag = ui
                .ctx()
                .fonts_mut(|f| f.layout_no_wrap(addr_fit, FontId::monospace(10.5), Color32::WHITE));
            p.galley(
                pos2(t.left() + 8.0, t.top() + 24.0),
                ag,
                visuals.text_color(),
            );
            let copy_icon = if copied_here {
                VectorIcon::Check
            } else {
                VectorIcon::Copy
            };
            let icon_col = if copied_here {
                super::main_window::success_color(ui)
            } else {
                visuals.weak_text_color()
            };
            vector_icons::paint_icon_on(
                &p,
                Rect::from_center_size(copy_rect.center(), vec2(14.0, 14.0)),
                copy_icon,
                icon_col,
            );
            let tile_clicked = tile_resp.clicked();
            let copy_clicked = copy_resp.clicked();
            let _ = tile_resp.on_hover_text(format!("{} — {}", label, full));
            let _ = copy_resp.on_hover_text(i18n::tr("Copy"));
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if copy_clicked {
                ui.ctx().copy_text(full.to_string());
                self.donation_copied = Some((idx, std::time::Instant::now()));
            } else if tile_clicked {
                if *is_link {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(full.to_string()));
                } else {
                    ui.ctx().copy_text(full.to_string());
                    self.donation_copied = Some((idx, std::time::Instant::now()));
                }
            }
        }
        if self.donation_copied.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(150));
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
    fn link_colors_follow_active_theme() {
        // «auto» accent mode would repaint the theme with the host's system
        // accent; this test checks the theme's own colors.
        let _sys = crate::config::set_test_system_accent(None);
        let ctx = egui::Context::default();
        let mut color = Color32::TRANSPARENT;
        let mut _out = ctx.run_ui(Default::default(), |ui| {
            crate::ui::theme::install(
                ui.ctx(),
                &crate::theme::catalog::load(crate::theme::THEME_BASALT_DARK),
            );
            color = link_color(ui);
        });
        _out.textures_delta.clear();
        let dark = crate::theme::ThemeTokens::basalt_dark(crate::theme::Rgb(139, 92, 246));
        assert_eq!(color, dark.link.into());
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

    /// The About plaque must scale per language (user report 31.12.2026:
    /// the card was mis-measured on some languages — Korean was clipped):
    /// every bundled language renders inside its measured window, nothing
    /// past the right/bottom edge.
    #[test]
    fn about_plaque_fits_every_language() {
        let _lang = crate::ui::lang_test_guard();
        let prev_lang = i18n::current_lang();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        for code in [
            "en", "ru", "de", "fr", "es", "it", "pl", "pt", "tr", "be", "uk", "kk", "ar", "zh",
            "ja", "ko",
        ] {
            i18n::set_language(code, None);
            let mut app = AboutApp::new(shared.clone());
            let [w, h] = app.auto_size();
            let ctx = egui::Context::default();
            let size = egui::vec2(w, h);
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
            let mut over = Vec::new();
            for sh in &out.shapes {
                if let egui::epaint::Shape::Text(t) = &sh.shape {
                    let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                    if r.right() > w + 0.5 || r.bottom() > h + 0.5 || r.left() < -0.5 {
                        over.push((t.galley.text().to_string(), r));
                    }
                }
            }
            assert!(
                over.is_empty(),
                "{code}: text outside the {w}x{h} plaque: {over:?}"
            );
        }
        // Never leak the last audited language into later tests.
        i18n::set_language(&prev_lang, None);
    }

    #[test]
    fn about_donation_card_renders_and_copies_btc() {
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = AboutApp::new(shared);
        app.page_mode = true;
        // The headless measure pass leaves `body_w` at 0 when the test
        // process uses the empty default language sentinel. Give the page a
        // realistic body width instead of testing the degenerate 240 px case.
        app.body_w = 700.0;
        app.desired_w = 700.0 + MARGIN_LEFT + MARGIN_RIGHT;
        app.info_h = 260.0;
        app.desired_h = app.info_h + DONATION_GAP + DONATION_CARD_H;
        let ctx = egui::Context::default();
        let size = egui::vec2(1280.0, 900.0);
        let raw = |events: Vec<egui::Event>| {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            input.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            input.events = events;
            input
        };
        let mut out = ctx.run_ui(raw(vec![]), |ui| app.render(ui));
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        let joined = texts.join(" | ");
        assert!(
            joined.contains(&i18n::tr("Support the project")),
            "{joined}"
        );
        // The narrow About card ellipsises long addresses visually; the full
        // value remains in the tooltip and is what the copy control copies.
        assert!(joined.contains("bc1q"), "{joined}");
        assert!(joined.contains("0x73"), "{joined}");
        let mut tiles: Vec<Rect> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if r.corner_radius == CornerRadius::same(8)
                        && (r.rect.height() - (DONATION_CARD_H - 24.0)).abs() < 1.5
                        && r.rect.width() > 80.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        tiles.sort_by(|a, b| a.left().partial_cmp(&b.left()).unwrap());
        assert_eq!(tiles.len(), 3, "PayPal/BTC/ETH tiles: {tiles:?}");
        // The information card and the donation strip are separate: the strip
        // lives at the page bottom, below the card.
        let info_card: Option<Rect> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if r.corner_radius
                        == CornerRadius::same(crate::ui::widgets::CORNER_R as u8)
                        && r.rect.height() > 200.0
                        && r.rect.width() > 600.0
                        && r.rect.width() < size.x - 2.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .max_by(|a, b| a.area().partial_cmp(&b.area()).unwrap());
        let info_card = info_card.expect("About information card rendered");
        assert!(
            info_card.bottom() < tiles[0].top(),
            "donation strip must be outside/below the info card: card {info_card:?}, tiles {tiles:?}"
        );
        let strip_bottom = tiles[1].bottom() + 12.0;
        assert!(
            size.y - strip_bottom <= 14.0,
            "donation strip must sit at the page bottom: tiles {tiles:?}, page height {}",
            size.y
        );
        let at = pos2(tiles[1].right() - 17.0, tiles[1].center().y);
        let mut out = ctx.run_ui(
            raw(vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ]),
            |ui| app.render(ui),
        );
        out.textures_delta.clear();
        let mut out = ctx.run_ui(
            raw(vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ]),
            |ui| app.render(ui),
        );
        out.textures_delta.clear();
        assert!(
            app.donation_copied.is_some_and(|(i, _)| i == 1),
            "BTC copy click: {:?}",
            app.donation_copied
        );
        let mut out = ctx.run_ui(raw(vec![]), |ui| app.render(ui));
        out.textures_delta.clear();
        let copied = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Text(t) => t.galley.text() == i18n::tr("Copied"),
            _ => false,
        });
        assert!(copied, "copy feedback must be visible");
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
