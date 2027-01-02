//! Bridge between the pure theme catalog and egui.
//!
//! Every UI window stores its active [`Theme`] in the egui context data. The
//! tray host resolves that theme once per meaningful change; the Settings page
//! may install a local live-preview override without persisting it.

use std::sync::{Arc, Mutex};

use egui::{Color32, Context, Ui};

use crate::theme::{Rgb, Theme, ThemeSource};

thread_local! {
    static FALLBACK: Mutex<Option<Arc<Theme>>> = const { Mutex::new(None) };
}

fn to_color(color: Rgb) -> Color32 {
    Color32::from_rgb(color.0, color.1, color.2)
}

impl From<Rgb> for Color32 {
    fn from(color: Rgb) -> Self {
        to_color(color)
    }
}

/// Convert semantic tokens to egui visuals. Conservative field selection keeps
/// the approved Breeze-like layout while removing the former `if dark_mode`
/// color branches.
pub fn visuals(theme: &Theme) -> egui::Visuals {
    visuals_for_tokens(theme.light, &theme.tokens)
}

/// Convert semantic tokens to egui visuals without requiring a catalog
/// [`Theme`]; the legacy Breeze-compatible helpers use this too.
pub fn visuals_for_tokens(theme_light: bool, t: &crate::theme::ThemeTokens) -> egui::Visuals {
    let mut v = if theme_light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    v.override_text_color = Some(to_color(t.text));
    v.weak_text_color = Some(to_color(t.weak_text));
    v.hyperlink_color = to_color(t.link);
    v.selection.bg_fill = to_color(t.accent);
    // The selected-text colour lives in `selection.stroke` (egui paints the
    // selection background with `bg_fill` and the glyphs with `stroke.color`);
    // reusing the accent for both made the letters invisible on the accent
    // background (user report 01.01.2027: «при выделении не видно букв»).
    v.selection.stroke = egui::Stroke::new(1.0, to_color(t.on_accent));
    v.window_fill = to_color(t.page);
    v.panel_fill = to_color(t.pane);
    v.faint_bg_color = to_color(t.tab_strip);
    v.extreme_bg_color = to_color(t.field);
    v.warn_fg_color = to_color(t.warning);
    v.error_fg_color = to_color(t.error);
    v.window_stroke = egui::Stroke::new(1.0, to_color(t.window_frame));
    v.widgets.noninteractive.bg_fill = to_color(t.pane);
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, to_color(t.border));
    v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, to_color(t.weak_text));
    v.widgets.inactive.weak_bg_fill = to_color(t.pane);
    v.widgets.inactive.bg_fill = to_color(t.pane);
    v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, to_color(t.border));
    v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, to_color(t.text));
    v.widgets.hovered.weak_bg_fill = to_color(t.table_hover);
    v.widgets.hovered.bg_fill = to_color(t.table_hover);
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, to_color(t.accent_hover));
    v.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, to_color(t.text));
    v.widgets.active.weak_bg_fill = to_color(t.accent_pressed);
    v.widgets.active.bg_fill = to_color(t.accent_pressed);
    v.widgets.active.bg_stroke = egui::Stroke::new(1.0, to_color(t.accent));
    // `egui::Visuals::strong_text_color()` reads the active widget foreground.
    // Keep it on the theme's strong text; accent-filled primary buttons choose
    // `on_accent` explicitly in `main_window::vbutton`.
    v.widgets.active.fg_stroke = egui::Stroke::new(1.0, to_color(t.strong_text));
    v.widgets.open.weak_bg_fill = to_color(t.pane);
    v.widgets.open.bg_fill = to_color(t.pane);
    v.widgets.open.fg_stroke = egui::Stroke::new(1.0, to_color(t.text));
    v
}

/// Install a theme in one egui context. Safe to call repeatedly; the pointer
/// comparison in [`sync`] avoids needless `set_visuals` work.
pub fn install(ctx: &Context, theme: &Theme) {
    install_arc(ctx, &Arc::new(theme.clone()));
}

/// Install an already-shared theme [`Arc`] so [`sync`]'s pointer comparison
/// stays stable (a fresh `Arc` per call would re-install the visuals every
/// single frame).
pub fn install_arc(ctx: &Context, theme: &Arc<Theme>) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::NULL, theme.clone()));
    ctx.set_visuals(visuals(theme));
}

/// The active theme of a UI. If a host has not installed one yet (headless
/// measurement, unit tests, an early frame), fall back to the current system
/// theme instead of egui's unbranded palette.
pub fn current(ui: &Ui) -> Arc<Theme> {
    current_ctx(ui.ctx())
}

pub fn current_ctx(ctx: &Context) -> Arc<Theme> {
    if let Some(theme) = ctx.data(|d| d.get_temp::<Arc<Theme>>(egui::Id::NULL)) {
        return theme;
    }
    FALLBACK.with(|cell| {
        let mut guard = cell.lock().unwrap();
        if let Some(theme) = &*guard {
            return theme.clone();
        }
        let theme = Arc::new(resolve_configured(crate::theme::THEME_SYSTEM));
        *guard = Some(theme.clone());
        theme
    })
}

/// Resolve the active theme for a host, honoring a Settings live preview.
/// The result is cached by theme id, source file mtime, config generation and
/// (for `system`) the detected system mode/accent.
pub fn active(shared: &super::Shared) -> Arc<Theme> {
    if let Some(theme) = shared.theme_preview.lock().unwrap().as_ref() {
        return theme.clone();
    }
    let id = shared.with_config(|c| c.theme.clone());
    let generation = shared
        .cfg_generation
        .load(std::sync::atomic::Ordering::SeqCst);
    let system_key = if id == crate::theme::THEME_SYSTEM {
        Some((
            crate::config::detect_system_theme_cached(),
            crate::config::detect_accent_color_cached(),
        ))
    } else {
        None
    };
    let file_key = source_file_mtime(&id);
    let key = (id.clone(), generation, system_key, file_key);
    if let Some(cache) = CACHE.lock().unwrap().as_ref() {
        if cache.0 == key {
            return cache.1.clone();
        }
    }
    let theme = Arc::new(resolve_configured(&id));
    *CACHE.lock().unwrap() = Some((key, theme.clone()));
    theme
}

fn source_file_mtime(id: &str) -> Option<u64> {
    let path = if let Some(stem) = id.strip_prefix("user:") {
        crate::theme::themes_dir().join(format!("{stem}.colors"))
    } else if let Some(path) = id.strip_prefix("kde:") {
        std::path::PathBuf::from(path)
    } else {
        return None;
    };
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

pub(crate) fn resolve_configured(id: &str) -> Theme {
    let mut theme = crate::theme::catalog::load(id);
    if theme.source == ThemeSource::System {
        // Preserve the pre-theme System behavior: a system accent that would
        // disappear into the page is nudged towards white/black. Explicit
        // themes keep exactly the colors stored in their file.
        let accent = crate::ui::adjusted_accent(to_color(theme.tokens.accent), theme.light);
        let accent = Rgb(accent.r(), accent.g(), accent.b());
        theme.tokens.accent = accent;
        theme.tokens.link = accent;
        theme.tokens.accent_hover = crate::theme::mix(
            accent,
            if theme.light {
                Rgb::new(0, 0, 0)
            } else {
                Rgb::new(255, 255, 255)
            },
            0.10,
        );
        theme.tokens.accent_pressed = crate::theme::mix(
            accent,
            if theme.light {
                Rgb::new(0, 0, 0)
            } else {
                Rgb::new(255, 255, 255)
            },
            0.16,
        );
    }
    theme
}

/// Apply the active theme to a host context when it changed. Called before
/// any dialog early-return so tray dialog children also receive the palette.
pub fn sync(ctx: &Context, shared: &super::Shared) {
    let theme = active(shared);
    let unchanged = ctx
        .data(|d| d.get_temp::<Arc<Theme>>(egui::Id::NULL))
        .is_some_and(|current| Arc::ptr_eq(&current, &theme));
    if !unchanged {
        // Share the very Arc `active` returned so the pointer comparison
        // above is stable on the following frames.
        install_arc(ctx, &theme);
    }
}

/// Set or clear the Settings live preview. This affects only the process's
/// shared UI state; the committed configuration changes on Save.
pub fn set_preview(shared: &super::Shared, theme: Option<Theme>) {
    *shared.theme_preview.lock().unwrap() = theme.map(Arc::new);
}

/// Force re-resolution after the user saves/reloads a theme file.
pub fn invalidate() {
    *CACHE.lock().unwrap() = None;
}

/// Test helper: drop the thread-local fallback theme cache. The cache lives
/// on the runner thread and is shared by every test of a single-threaded run,
/// so a test that asserts against the resolved theme (accent strokes, …)
/// must reset it first and resolve under its own accent-mode guard.
#[cfg(test)]
pub fn reset_fallback_for_test() {
    FALLBACK.with(|cell| {
        *cell.lock().unwrap() = None;
    });
}

type CacheKey = (String, u64, Option<(String, Option<[u8; 3]>)>, Option<u64>);
static CACHE: Mutex<Option<(CacheKey, Arc<Theme>)>> = Mutex::new(None);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visuals_carry_semantic_colors() {
        for id in [crate::theme::THEME_BASALT_DARK, crate::theme::THEME_BASALT_LIGHT] {
            let theme = Arc::new(crate::theme::catalog::load(id));
            let v = visuals(&theme);
            assert_eq!(v.window_fill, to_color(theme.tokens.page));
            assert_eq!(v.panel_fill, to_color(theme.tokens.pane));
            // Selected text: accent background, but the glyphs must take the
            // on-accent colour so they stay readable (user report 01.01.2027).
            assert_eq!(v.selection.bg_fill, to_color(theme.tokens.accent));
            assert_eq!(v.selection.stroke.color, to_color(theme.tokens.on_accent));
            assert_ne!(v.selection.stroke.color, v.selection.bg_fill);
            assert_eq!(v.hyperlink_color, to_color(theme.tokens.link));
            assert_eq!(
                v.widgets.hovered.bg_fill,
                to_color(theme.tokens.table_hover)
            );
        }
    }
}
