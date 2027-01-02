//! Application color theme: semantic tokens, KDE Color Scheme compatibility
//! and the theme catalog.
//!
//! The on-disk format is KDE's `.colors` INI format and a theme is a real KDE
//! scheme: only standard KDE roles are stored (user decision 01.01.2027, «в теме
//! KDE нет таких параметров — не надо изобретать новые цвета параметров»). Every
//! other application color (tab surfaces, Overview tiers, heat ramp, JSON
//! syntax, …) is derived from those roles plus the accent — see
//! [`kde::resolve`]. A legacy `[Basalt:Palette]` extension is ignored on read
//! and dropped on write.

pub mod catalog;
pub mod kde;

use std::fmt;

use crate::paths;

/// Theme identifiers selected by `config.theme`.
pub const THEME_SYSTEM: &str = "system";
pub const THEME_BASALT_DARK: &str = "basalt-dark";
pub const THEME_BASALT_LIGHT: &str = "basalt-light";

/// An opaque application color, stored in themes as `r,g,b`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self(r, g, b)
    }

    pub const fn to_array(self) -> [u8; 3] {
        [self.0, self.1, self.2]
    }

    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }

    pub fn from_hex(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_prefix('#').unwrap_or(text);
        if text.len() != 6 {
            return None;
        }
        let value = u32::from_str_radix(text, 16).ok()?;
        Some(Self(
            (value >> 16) as u8,
            (value >> 8) as u8,
            value as u8,
        ))
    }

    /// Perceived lightness on the usual 0..255 integer scale.
    pub fn luminance(self) -> u8 {
        (0.2126 * self.0 as f32 + 0.7152 * self.1 as f32 + 0.0722 * self.2 as f32).round() as u8
    }

    pub fn is_light(self) -> bool {
        self.luminance() >= 128
    }
}

/// WCAG 2.1 contrast ratio between two sRGB colors (1.0..=21.0). Unlike the
/// simple perceptual `luminance()` above, this linearizes the sRGB channels
/// first, as the WCAG formula requires.
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f32 {
    fn lin(c: u8) -> f32 {
        let c = c as f32 / 255.0;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    let lum = |c: Rgb| 0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2);
    let (la, lb) = (lum(a), lum(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{},{}", self.0, self.1, self.2)
    }
}

/// Basalt accent used when neither the system nor an explicit theme supplies
/// one. These are the pre-theme violet fallbacks, kept in one place.
pub const fn fallback_accent(light: bool) -> Rgb {
    if light {
        Rgb(0x6D, 0x28, 0xD9)
    } else {
        Rgb(0x8B, 0x5C, 0xF6)
    }
}

/// Linear RGB mix (`t = 0.0` returns `a`, `t = 1.0` returns `b`).
pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let one = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgb(one(a.0, b.0), one(a.1, b.1), one(a.2, b.2))
}

/// The whole accent family of the visualizations is computed from the accent
/// color (user request 01.01.2027: «цвета визуализации должны рассчитываться
/// из акцентного цвета»). One recipe shared by the built-in themes and the
/// KDE schemes so every theme's accent drives the Overview tiers and heat
/// ramp consistently.
pub fn derive_tiers(pane: Rgb, accent: Rgb) -> [Rgb; 3] {
    [
        mix(pane, accent, 0.30),
        mix(pane, accent, 0.55),
        mix(pane, accent, 0.80),
    ]
}

pub fn derive_heat(pane: Rgb, accent: Rgb) -> [Rgb; 6] {
    [
        mix(pane, accent, 0.12),
        mix(pane, accent, 0.55),
        mix(pane, accent, 0.82),
        accent,
        mix(accent, Rgb::new(255, 255, 255), 0.42),
        mix(accent, Rgb::new(255, 255, 255), 0.80),
    ]
}

/// Readable text color on top of an accent (black on light, white on dark).
pub fn on_accent_for(accent: Rgb) -> Rgb {
    if accent.is_light() {
        Rgb(0, 0, 0)
    } else {
        Rgb(255, 255, 255)
    }
}

/// Field background recipe (user report 01.01.2027: «поля сливаются с
/// фоном»): the field must stand out from EVERY surface it is placed on (the
/// page backdrop and the `pane`/`tab_pane` cards). Dark themes get a tone
/// LIGHTER than all card tones, light themes a tone DARKER than all of them —
/// never a tone equal to one of the surfaces.
pub fn derive_field(light: bool, page: Rgb, tab_pane: Rgb, text: Rgb) -> Rgb {
    if light {
        mix(page, text, 0.07)
    } else {
        mix(tab_pane, text, 0.10)
    }
}

/// Apply an accent color on top of already-resolved tokens: the whole accent
/// family (link, readable `on_accent`, hover/pressed, Overview tiers and the
/// heat ramp) is recomputed from it. Single recipe shared by the KDE global
/// accent and the user-chosen accent.
pub fn apply_accent_override(tokens: &mut ThemeTokens, accent: Rgb) {
    let shade = if tokens.page.is_light() {
        Rgb(0, 0, 0)
    } else {
        Rgb::new(255, 255, 255)
    };
    tokens.accent = accent;
    tokens.link = accent;
    tokens.on_accent = on_accent_for(accent);
    tokens.accent_hover = mix(accent, shade, 0.10);
    tokens.accent_pressed = mix(accent, shade, 0.16);
    let [tier_vram, tier_peer, tier_cpu] = derive_tiers(tokens.pane, accent);
    tokens.tier_vram = tier_vram;
    tokens.tier_peer = tier_peer;
    tokens.tier_cpu = tier_cpu;
    let heat = derive_heat(tokens.pane, accent);
    tokens.heat_0 = heat[0];
    tokens.heat_1 = heat[1];
    tokens.heat_2 = heat[2];
    tokens.heat_3 = heat[3];
    tokens.heat_4 = heat[4];
    tokens.heat_5 = heat[5];
}

/// All application colors that the UI reads directly. The field names are the
/// canonical semantic token keys; the theme editor lists them by group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    // Surfaces and separators.
    pub page: Rgb,
    pub pane: Rgb,
    pub tab_pane: Rgb,
    pub tab_strip: Rgb,
    pub tab_inactive: Rgb,
    pub tab_hover: Rgb,
    pub tab_disabled: Rgb,
    pub legacy_tab_inactive: Rgb,
    pub legacy_tab_hover: Rgb,
    pub legacy_tab_disabled: Rgb,
    pub header: Rgb,
    pub field: Rgb,
    pub table_hover: Rgb,
    pub tooltip: Rgb,
    pub border: Rgb,
    pub pane_border: Rgb,
    pub window_frame: Rgb,
    // Text.
    pub text: Rgb,
    pub strong_text: Rgb,
    pub weak_text: Rgb,
    pub disabled_text: Rgb,
    pub on_accent: Rgb,
    pub link: Rgb,
    // Accent and semantic state colors.
    pub accent: Rgb,
    pub accent_hover: Rgb,
    pub accent_pressed: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub info: Rgb,
    pub danger_hover: Rgb,
    pub danger_hover_text: Rgb,
    pub toggle_track_off: Rgb,
    // Model/transfer row status accents.
    pub row_update: Rgb,
    pub row_dup_hash: Rgb,
    pub row_downloading: Rgb,
    pub row_partial: Rgb,
    // Overview hex map.
    pub tier_vram: Rgb,
    pub tier_peer: Rgb,
    pub tier_cpu: Rgb,
    pub ssd_fill: Rgb,
    pub ssd_outline: Rgb,
    pub heat_0: Rgb,
    pub heat_1: Rgb,
    pub heat_2: Rgb,
    pub heat_3: Rgb,
    pub heat_4: Rgb,
    pub heat_5: Rgb,
    // JSON syntax highlighting.
    pub json_key: Rgb,
    pub json_string: Rgb,
    pub json_number: Rgb,
    pub json_literal: Rgb,
    pub json_punctuation: Rgb,
    pub json_text: Rgb,
}

impl ThemeTokens {
    /// Current Basalt dark theme. These are the pre-theme UI colors, kept in
    /// one place so the visual result does not depend on the system theme.
    pub fn basalt_dark(accent: Rgb) -> Self {
        let page = Rgb(0x0F, 0x10, 0x12);
        let pane = Rgb(0x1B, 0x1E, 0x20);
        let header = Rgb(0x31, 0x36, 0x3B);
        let border = header;
        let pane_border = Rgb(0x68, 0x6D, 0x77);
        let [tier_vram, tier_peer, tier_cpu] = derive_tiers(pane, accent);
        let [heat_0, heat_1, heat_2, heat_3, heat_4, heat_5] = derive_heat(pane, accent);
        let tab_pane = Rgb(0x22, 0x26, 0x2A);
        let text = Rgb(0xEF, 0xF0, 0xF1);
        Self {
            page,
            pane,
            tab_pane,
            tab_strip: Rgb(0x14, 0x16, 0x1A),
            tab_inactive: Rgb(30, 33, 37),
            tab_hover: Rgb(46, 50, 58),
            tab_disabled: Rgb(25, 27, 31),
            legacy_tab_inactive: Rgb(47, 50, 57),
            legacy_tab_hover: Rgb(61, 66, 77),
            legacy_tab_disabled: Rgb(38, 40, 45),
            header,
            field: derive_field(false, page, tab_pane, text),
            table_hover: Rgb(43, 46, 53),
            tooltip: pane,
            border,
            pane_border,
            window_frame: pane_border,
            text: Rgb(0xEF, 0xF0, 0xF1),
            strong_text: Rgb(0xEF, 0xF0, 0xF1),
            weak_text: Rgb(0x9A, 0xA0, 0xA8),
            disabled_text: mix(Rgb(0xEF, 0xF0, 0xF1), pane, 0.42),
            on_accent: Rgb::new(255, 255, 255),
            link: accent,
            accent,
            accent_hover: mix(accent, Rgb::new(255, 255, 255), 0.12),
            accent_pressed: mix(accent, Rgb::new(0, 0, 0), 0.16),
            success: Rgb(0x4A, 0xDE, 0x80),
            warning: Rgb(0xF5, 0x9E, 0x0B),
            error: Rgb(218, 68, 83),
            info: Rgb(0x56, 0x9C, 0xD6),
            danger_hover: Rgb(240, 138, 138),
            danger_hover_text: Rgb(27, 27, 27),
            toggle_track_off: Rgb(0x71, 0x71, 0x7A),
            row_update: Rgb(0xF5, 0x9E, 0x0B),
            row_dup_hash: Rgb(0xF8, 0x71, 0x71),
            row_downloading: Rgb(0xFB, 0xBF, 0x24),
            row_partial: Rgb(0xFB, 0x92, 0x3C),
            tier_vram,
            tier_peer,
            tier_cpu,
            ssd_fill: page,
            ssd_outline: pane_border,
            heat_0,
            heat_1,
            heat_2,
            heat_3,
            heat_4,
            heat_5,
            json_key: Rgb(0x9C, 0xDC, 0xFE),
            json_string: Rgb(0xCE, 0x91, 0x78),
            json_number: Rgb(0xB5, 0xCE, 0xA8),
            json_literal: Rgb(0x56, 0x9C, 0xD6),
            json_punctuation: Rgb(0x8B, 0x8B, 0x8B),
            json_text: Rgb(0xD4, 0xD4, 0xD4),
        }
    }

    /// Current Basalt light theme.
    pub fn basalt_light(accent: Rgb) -> Self {
        let page = Rgb(0xEF, 0xF0, 0xF1);
        let pane = Rgb(0xFC, 0xFC, 0xFC);
        let header = page;
        let border = Rgb(0xB8, 0xBA, 0xBC);
        let pane_border = Rgb(0xA5, 0xAA, 0xB4);
        let [tier_vram, tier_peer, tier_cpu] = derive_tiers(pane, accent);
        let [heat_0, heat_1, heat_2, heat_3, heat_4, heat_5] = derive_heat(pane, accent);
        let tab_pane = Rgb(0xF4, 0xF5, 0xF7);
        let text = Rgb(0x23, 0x26, 0x29);
        Self {
            page,
            pane,
            tab_pane,
            tab_strip: Rgb(0xDC, 0xDE, 0xE5),
            tab_inactive: Rgb(230, 233, 239),
            tab_hover: Rgb(237, 240, 245),
            tab_disabled: Rgb(222, 224, 230),
            legacy_tab_inactive: Rgb(230, 233, 239),
            legacy_tab_hover: Rgb(217, 222, 233),
            legacy_tab_disabled: Rgb(240, 242, 246),
            header,
            field: derive_field(true, page, tab_pane, text),
            table_hover: Rgb(237, 241, 247),
            tooltip: pane,
            border,
            pane_border,
            window_frame: border,
            text: Rgb(0x23, 0x26, 0x29),
            strong_text: Rgb(0x23, 0x26, 0x29),
            weak_text: Rgb(0x6B, 0x72, 0x80),
            disabled_text: mix(Rgb(0x23, 0x26, 0x29), pane, 0.42),
            on_accent: Rgb::new(255, 255, 255),
            link: accent,
            accent,
            accent_hover: mix(accent, Rgb::new(255, 255, 255), 0.12),
            accent_pressed: mix(accent, Rgb::new(0, 0, 0), 0.16),
            success: Rgb(0x15, 0x80, 0x3D),
            warning: Rgb(0xB4, 0x53, 0x09),
            error: Rgb(218, 68, 83),
            info: Rgb(0x04, 0x51, 0xA5),
            danger_hover: Rgb(218, 68, 83),
            danger_hover_text: Rgb::new(255, 255, 255),
            toggle_track_off: Rgb(0x71, 0x71, 0x7A),
            row_update: Rgb(0xB4, 0x53, 0x09),
            row_dup_hash: Rgb(0xB9, 0x1C, 0x1C),
            row_downloading: Rgb(0xB4, 0x53, 0x09),
            row_partial: Rgb(0xC2, 0x41, 0x0C),
            tier_vram,
            tier_peer,
            tier_cpu,
            ssd_fill: page,
            ssd_outline: pane_border,
            heat_0,
            heat_1,
            heat_2,
            heat_3,
            heat_4,
            heat_5,
            json_key: Rgb(0x04, 0x51, 0xA5),
            json_string: Rgb(0xA3, 0x15, 0x15),
            json_number: Rgb(0x09, 0x86, 0x58),
            json_literal: Rgb(0x00, 0x00, 0xFF),
            json_punctuation: Rgb(0x7F, 0x7F, 0x7F),
            json_text: Rgb::new(0, 0, 0),
        }
    }

    pub fn heat(&self, index: usize) -> Rgb {
        match index {
            0 => self.heat_0,
            1 => self.heat_1,
            2 => self.heat_2,
            3 => self.heat_3,
            4 => self.heat_4,
            _ => self.heat_5,
        }
    }

    /// Access a token by its canonical editor key.
    pub fn get(&self, key: &str) -> Option<Rgb> {
        Some(match key {
            "page" => self.page,
            "pane" => self.pane,
            "tab_pane" => self.tab_pane,
            "tab_strip" => self.tab_strip,
            "tab_inactive" => self.tab_inactive,
            "tab_hover" => self.tab_hover,
            "tab_disabled" => self.tab_disabled,
            "legacy_tab_inactive" => self.legacy_tab_inactive,
            "legacy_tab_hover" => self.legacy_tab_hover,
            "legacy_tab_disabled" => self.legacy_tab_disabled,
            "header" => self.header,
            "field" => self.field,
            "table_hover" => self.table_hover,
            "tooltip" => self.tooltip,
            "border" => self.border,
            "pane_border" => self.pane_border,
            "window_frame" => self.window_frame,
            "text" => self.text,
            "strong_text" => self.strong_text,
            "weak_text" => self.weak_text,
            "disabled_text" => self.disabled_text,
            "on_accent" => self.on_accent,
            "link" => self.link,
            "accent" => self.accent,
            "accent_hover" => self.accent_hover,
            "accent_pressed" => self.accent_pressed,
            "success" => self.success,
            "warning" => self.warning,
            "error" => self.error,
            "info" => self.info,
            "danger_hover" => self.danger_hover,
            "danger_hover_text" => self.danger_hover_text,
            "toggle_track_off" => self.toggle_track_off,
            "row_update" => self.row_update,
            "row_dup_hash" => self.row_dup_hash,
            "row_downloading" => self.row_downloading,
            "row_partial" => self.row_partial,
            "tier_vram" => self.tier_vram,
            "tier_peer" => self.tier_peer,
            "tier_cpu" => self.tier_cpu,
            "ssd_fill" => self.ssd_fill,
            "ssd_outline" => self.ssd_outline,
            "heat_0" => self.heat_0,
            "heat_1" => self.heat_1,
            "heat_2" => self.heat_2,
            "heat_3" => self.heat_3,
            "heat_4" => self.heat_4,
            "heat_5" => self.heat_5,
            "json_key" => self.json_key,
            "json_string" => self.json_string,
            "json_number" => self.json_number,
            "json_literal" => self.json_literal,
            "json_punctuation" => self.json_punctuation,
            "json_text" => self.json_text,
            _ => return None,
        })
    }

    /// Replace one token. Unknown keys are ignored rather than corrupting a
    /// user theme.
    pub fn set(&mut self, key: &str, value: Rgb) {
        match key {
            "page" => self.page = value,
            "pane" => self.pane = value,
            "tab_pane" => self.tab_pane = value,
            "tab_strip" => self.tab_strip = value,
            "tab_inactive" => self.tab_inactive = value,
            "tab_hover" => self.tab_hover = value,
            "tab_disabled" => self.tab_disabled = value,
            "legacy_tab_inactive" => self.legacy_tab_inactive = value,
            "legacy_tab_hover" => self.legacy_tab_hover = value,
            "legacy_tab_disabled" => self.legacy_tab_disabled = value,
            "header" => self.header = value,
            "field" => self.field = value,
            "table_hover" => self.table_hover = value,
            "tooltip" => self.tooltip = value,
            "border" => self.border = value,
            "pane_border" => self.pane_border = value,
            "window_frame" => self.window_frame = value,
            "text" => self.text = value,
            "strong_text" => self.strong_text = value,
            "weak_text" => self.weak_text = value,
            "disabled_text" => self.disabled_text = value,
            "on_accent" => self.on_accent = value,
            "link" => self.link = value,
            "accent" => self.accent = value,
            "accent_hover" => self.accent_hover = value,
            "accent_pressed" => self.accent_pressed = value,
            "success" => self.success = value,
            "warning" => self.warning = value,
            "error" => self.error = value,
            "info" => self.info = value,
            "danger_hover" => self.danger_hover = value,
            "danger_hover_text" => self.danger_hover_text = value,
            "toggle_track_off" => self.toggle_track_off = value,
            "row_update" => self.row_update = value,
            "row_dup_hash" => self.row_dup_hash = value,
            "row_downloading" => self.row_downloading = value,
            "row_partial" => self.row_partial = value,
            "tier_vram" => self.tier_vram = value,
            "tier_peer" => self.tier_peer = value,
            "tier_cpu" => self.tier_cpu = value,
            "ssd_fill" => self.ssd_fill = value,
            "ssd_outline" => self.ssd_outline = value,
            "heat_0" => self.heat_0 = value,
            "heat_1" => self.heat_1 = value,
            "heat_2" => self.heat_2 = value,
            "heat_3" => self.heat_3 = value,
            "heat_4" => self.heat_4 = value,
            "heat_5" => self.heat_5 = value,
            "json_key" => self.json_key = value,
            "json_string" => self.json_string = value,
            "json_number" => self.json_number = value,
            "json_literal" => self.json_literal = value,
            "json_punctuation" => self.json_punctuation = value,
            "json_text" => self.json_text = value,
            _ => {}
        }
    }
}

/// Where a resolved theme came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeSource {
    System,
    Builtin,
    User,
    Kde,
}

/// A fully resolved application theme. `warning` is non-empty when the
/// requested theme could not be loaded and a fallback was used.
#[derive(Debug, Clone)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub source: ThemeSource,
    pub light: bool,
    pub tokens: ThemeTokens,
    /// Original KDE scheme used as the serialization base, when available.
    pub scheme: Option<kde::KdeScheme>,
    pub warning: Option<String>,
    pub path: Option<std::path::PathBuf>,
}

impl Theme {
    pub fn editable(&self) -> bool {
        self.source == ThemeSource::User
    }

    pub fn fallback_id() -> &'static str {
        THEME_SYSTEM
    }
}

/// `~/.config/basalt-manager/themes` (Unix) / `%APPDATA%/basalt-manager/themes`
/// (Windows). Unit tests may redirect this directory; the override is process
/// global and restored by the guard returned from [`set_test_themes_dir`].
pub fn themes_dir() -> std::path::PathBuf {
    #[cfg(test)]
    if let Some(dir) = TEST_THEMES_DIR.lock().unwrap().as_ref() {
        return dir.clone();
    }
    paths::config_dir().join("themes")
}

#[cfg(test)]
static TEST_THEMES_DIR: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// Test-only catalog-directory override guard.
#[cfg(test)]
pub struct TestThemesDirGuard(Option<std::path::PathBuf>);

#[cfg(test)]
impl Drop for TestThemesDirGuard {
    fn drop(&mut self) {
        *TEST_THEMES_DIR.lock().unwrap() = self.0.take();
    }
}

#[cfg(test)]
pub fn set_test_themes_dir(dir: Option<std::path::PathBuf>) -> TestThemesDirGuard {
    let previous = std::mem::replace(&mut *TEST_THEMES_DIR.lock().unwrap(), dir);
    TestThemesDirGuard(previous)
}

/// Stable catalog id for a user theme file.
pub fn user_theme_id(stem: &str) -> String {
    format!("user:{stem}")
}

/// Stable catalog id for an installed KDE scheme.
pub fn kde_theme_id(path: &std::path::Path) -> String {
    format!("kde:{}", path.display())
}

/// Best-effort user-facing label for a theme id.
pub fn theme_label(id: &str) -> String {
    if id == THEME_SYSTEM {
        return "System".to_string();
    }
    if id == THEME_BASALT_DARK {
        return "Basalt Dark".to_string();
    }
    if id == THEME_BASALT_LIGHT {
        return "Basalt Light".to_string();
    }
    if let Some(stem) = id.strip_prefix("user:") {
        return stem.to_string();
    }
    if let Some(path) = id.strip_prefix("kde:") {
        return std::path::Path::new(path)
            .file_stem()
            .map(|x| x.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string());
    }
    id.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_hex_roundtrip_and_luminance() {
        let c = Rgb::new(0x12, 0x34, 0x56);
        assert_eq!(c.to_hex(), "#123456");
        assert_eq!(Rgb::from_hex("#123456"), Some(c));
        assert_eq!(Rgb::from_hex("123456"), Some(c));
        assert!(Rgb::new(255, 255, 255).is_light());
        assert!(!Rgb::new(0, 0, 0).is_light());
    }

    /// WCAG contrast ratio helper (preview's honest «Контрастность» line):
    /// black on white is 21:1, order-independent, equal colors are 1:1, and
    /// the default dark Window pair clears AA.
    #[test]
    fn contrast_ratio_matches_wcag() {
        assert!(
            (contrast_ratio(Rgb(0, 0, 0), Rgb(255, 255, 255)) - 21.0).abs() < 0.01
        );
        assert!(
            (contrast_ratio(Rgb(255, 255, 255), Rgb(0, 0, 0)) - 21.0).abs() < 0.01
        );
        assert!(
            (contrast_ratio(Rgb(120, 120, 120), Rgb(120, 120, 120)) - 1.0).abs() < 0.001
        );
        assert!(contrast_ratio(Rgb(0xEF, 0xF0, 0xF1), Rgb(0x0F, 0x10, 0x12)) > 4.5);
    }

    /// The field background must stand out from every surface it is placed
    /// on (page backdrop and the pane/tab_pane cards) — user report
    /// 01.01.2027: «везде наблюдаются проблемы фоном и полями» (поля
    /// сливались с фоном, потому что `field` равнялся `tab_pane`).
    #[test]
    fn field_stands_out_from_every_surface() {
        for tokens in [
            ThemeTokens::basalt_dark(Rgb(139, 92, 246)),
            ThemeTokens::basalt_light(Rgb(109, 40, 217)),
        ] {
            for surface in [tokens.page, tokens.pane, tokens.tab_pane] {
                assert!(
                    (tokens.field.luminance() as i32 - surface.luminance() as i32).abs() >= 8,
                    "field {:?} must contrast with surface {:?}",
                    tokens.field,
                    surface
                );
            }
        }
    }

    #[test]
    fn token_accessors_cover_every_field_key() {
        let mut t = ThemeTokens::basalt_dark(Rgb::new(1, 2, 3));
        assert!(t.get("nope").is_none());
        for key in [
            "page",
            "pane",
            "accent",
            "success",
            "tier_vram",
            "heat_3",
            "json_key",
        ] {
            let before = t.get(key).unwrap();
            let next = mix(before, Rgb::new(255, 255, 255), 0.5);
            t.set(key, next);
            assert_eq!(t.get(key), Some(next));
        }
    }
}
