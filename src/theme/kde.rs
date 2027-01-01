//! KDE Color Scheme (`.colors`) parser, resolver and writer.
//!
//! The parser is deliberately small: KDE scheme files are INI with `r,g,b`
//! color values. Localized keys such as `Name[ru]` are ignored. Only standard
//! KDE roles are read and written (user decision 01.01.2027: a theme is a real
//! KDE scheme with no invented parameters); every other application color is
//! derived from those roles. A legacy `[Basalt:Palette]` extension is ignored
//! on read and dropped on write.

use super::{Rgb, ThemeTokens, mix, on_accent_for};

/// One ordered section of a KDE scheme file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KdeSection {
    pub name: String,
    pub values: Vec<(String, String)>,
}

/// A parsed KDE color scheme.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KdeScheme {
    pub sections: Vec<KdeSection>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Error(String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl KdeScheme {
    pub fn parse(text: &str) -> Result<Self, String> {
        match Self::parse_inner(text) {
            Ok(scheme) => Ok(scheme),
            Err(error) => Err(error.0),
        }
    }

    fn parse_inner(text: &str) -> Result<Self, Error> {
        let mut sections: Vec<KdeSection> = Vec::new();
        for (number, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some(section) = line.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
                // KDE writes `[Colors:Header][Inactive]`; preserve the full
                // section name so an inactive-header value is not mistaken
                // for the active one.
                sections.push(KdeSection {
                    name: section.to_string(),
                    values: Vec::new(),
                });
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(Error(format!("line {}: expected `key=value`", number + 1)));
            };
            let key = key.trim();
            // `Name[ru]`, `Name[de]`, … are display translations. KDE's
            // canonical keys are unlocalized.
            if key.is_empty() || key.contains('[') {
                continue;
            }
            let value = value.trim().to_string();
            match sections.last_mut() {
                Some(section) => section.values.push((key.to_string(), value)),
                None => {
                    return Err(Error(format!(
                        "line {}: value outside a section",
                        number + 1
                    )));
                }
            }
        }
        Ok(Self { sections })
    }

    pub fn name(&self) -> Option<String> {
        self.get("General", "Name")
            .or_else(|| self.get("General", "ColorScheme"))
    }

    fn section(&self, name: &str) -> Option<&KdeSection> {
        self.sections.iter().find(|s| s.name == name)
    }

    pub fn get(&self, section: &str, key: &str) -> Option<String> {
        self.section(section)?.values.iter().find_map(
            |(k, v)| {
                if k == key { Some(v.clone()) } else { None }
            },
        )
    }

    pub fn get_rgb(&self, section: &str, key: &str) -> Option<Rgb> {
        parse_rgb(&self.get(section, key)?)
    }

    pub fn set(&mut self, section: &str, key: &str, value: impl AsRef<str>) {
        let value = value.as_ref().to_string();
        if let Some(index) = self.sections.iter().position(|s| s.name == section) {
            let values = &mut self.sections[index].values;
            if let Some(slot) = values.iter_mut().find(|(k, _)| k == key) {
                slot.1 = value;
                return;
            }
            values.push((key.to_string(), value));
            return;
        }
        self.sections.push(KdeSection {
            name: section.to_string(),
            values: vec![(key.to_string(), value)],
        });
    }

    /// Drop a section by exact name. Used to clean the legacy
    /// `[Basalt:Palette]` extension out of older files on save.
    pub fn remove_section(&mut self, name: &str) {
        self.sections.retain(|s| s.name != name);
    }

    /// Drop a single `key` from a section (used when a role is reset to a
    /// state where the saved file did not define it).
    pub fn remove_value(&mut self, section: &str, key: &str) {
        if let Some(index) = self.sections.iter().position(|s| s.name == section) {
            self.sections[index].values.retain(|(k, _)| k != key);
        }
    }

    /// Write a deterministic scheme. Existing unknown sections and keys are
    /// preserved; the standard KDE roles are rewritten from `tokens` and the
    /// legacy `[Basalt:Palette]` extension is dropped.
    pub fn write(&mut self, name: &str, scheme_id: &str, tokens: &ThemeTokens) -> String {
        self.remove_section("Basalt:Palette");
        self.set("General", "ColorScheme", scheme_id);
        self.set("General", "Name", name);

        // Core KDE roles. Basalt surfaces use darker/lighter alternates than
        // stock Breeze because the UI intentionally has distinct page, pane,
        // tab and header tones.
        let window = (tokens.page, tokens.pane, tokens.text, tokens.weak_text);
        let view = (tokens.pane, tokens.tab_pane, tokens.text, tokens.weak_text);
        let button = (
            tokens.header,
            tokens.tab_pane,
            tokens.text,
            tokens.weak_text,
            tokens.link,
            tokens.success,
            tokens.error,
            tokens.warning,
        );
        let selection = (tokens.accent, tokens.on_accent);
        let header = (
            tokens.header,
            tokens.tab_pane,
            tokens.text,
            tokens.weak_text,
        );
        let tooltip = (tokens.tooltip, tokens.text, tokens.weak_text);
        let wm = (tokens.page, tokens.text, tokens.window_frame);
        self.set_window("Colors:Window", window);
        self.set_view("Colors:View", view);
        self.set_button("Colors:Button", button);
        // Roles the resolver reads but `set_button` does not cover: the active
        // foreground drives info/JSON literals. Writing it keeps a save/load
        // round-trip faithful.
        self.set("Colors:Button", "ForegroundActive", tokens.info.to_string());
        self.set_header("Colors:Header", header);
        self.set_selection("Colors:Selection", selection);
        self.set_tooltip("Colors:Tooltip", tooltip);
        self.set_wm("WM", wm);

        self.render()
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        for section in &self.sections {
            out.push('[');
            out.push_str(&section.name);
            out.push_str("]\n");
            for (key, value) in &section.values {
                out.push_str(key);
                out.push('=');
                out.push_str(value);
                out.push('\n');
            }
            out.push('\n');
        }
        out
    }

    fn set_window(&mut self, section: &str, v: (Rgb, Rgb, Rgb, Rgb)) {
        self.set(section, "BackgroundNormal", v.0.to_string());
        self.set(section, "BackgroundAlternate", v.1.to_string());
        self.set(section, "ForegroundNormal", v.2.to_string());
        self.set(section, "ForegroundInactive", v.3.to_string());
    }

    fn set_view(&mut self, section: &str, v: (Rgb, Rgb, Rgb, Rgb)) {
        self.set_window(section, v);
    }

    fn set_button(&mut self, section: &str, v: (Rgb, Rgb, Rgb, Rgb, Rgb, Rgb, Rgb, Rgb)) {
        self.set(section, "BackgroundNormal", v.0.to_string());
        self.set(section, "BackgroundAlternate", v.1.to_string());
        self.set(section, "ForegroundNormal", v.2.to_string());
        self.set(section, "ForegroundInactive", v.3.to_string());
        self.set(section, "ForegroundLink", v.4.to_string());
        self.set(section, "ForegroundPositive", v.5.to_string());
        self.set(section, "ForegroundNegative", v.6.to_string());
        self.set(section, "ForegroundNeutral", v.7.to_string());
    }

    fn set_header(&mut self, section: &str, v: (Rgb, Rgb, Rgb, Rgb)) {
        self.set_window(section, v);
    }

    fn set_selection(&mut self, section: &str, v: (Rgb, Rgb)) {
        self.set(section, "BackgroundNormal", v.0.to_string());
        self.set(section, "ForegroundNormal", v.1.to_string());
    }

    fn set_tooltip(&mut self, section: &str, v: (Rgb, Rgb, Rgb)) {
        self.set(section, "BackgroundNormal", v.0.to_string());
        self.set(section, "ForegroundNormal", v.1.to_string());
        self.set(section, "ForegroundInactive", v.2.to_string());
    }

    fn set_wm(&mut self, section: &str, v: (Rgb, Rgb, Rgb)) {
        self.set(section, "activeBackground", v.0.to_string());
        self.set(section, "activeForeground", v.1.to_string());
        self.set(section, "activeBlend", v.2.to_string());
        self.set(section, "inactiveBackground", v.0.to_string());
        self.set(section, "inactiveForeground", v.2.to_string());
        self.set(section, "inactiveBlend", v.2.to_string());
    }
}

fn parse_rgb(value: &str) -> Option<Rgb> {
    let mut parts = value.split(',').map(str::trim);
    let r = parts.next()?.parse::<u8>().ok()?;
    let g = parts.next()?.parse::<u8>().ok()?;
    let b = parts.next()?.parse::<u8>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(Rgb(r as u8, g as u8, b as u8))
}

fn default_rgb(scheme: &KdeScheme, section: &str, key: &str, fallback: Rgb) -> Rgb {
    scheme.get_rgb(section, key).unwrap_or(fallback)
}

/// Resolve a KDE scheme to application tokens. Only standard KDE roles are
/// read; every other application color is derived from them (user decision
/// 01.01.2027: a theme is a real KDE scheme, with no invented parameters).
pub fn resolve(scheme: &KdeScheme) -> ThemeTokens {
    resolve_with_accent(scheme, None)
}

/// [`resolve`] with an optional KDE *global* accent override. `accent_override`
/// is `~/.config/kdeglobals` `[General]/AccentColor` — the accent Plasma picked
/// from the wallpaper or by hand. When present it replaces the scheme's own
/// `Colors:Selection` accent (and the link color Plasma re-tints with it),
/// exactly like applying a scheme with a global accent; `None` keeps the
/// scheme's own accent.
pub fn resolve_with_accent(scheme: &KdeScheme, accent_override: Option<Rgb>) -> ThemeTokens {
    let page = default_rgb(
        scheme,
        "Colors:Window",
        "BackgroundNormal",
        Rgb(0x0F, 0x10, 0x12),
    );
    let pane = default_rgb(scheme, "Colors:View", "BackgroundNormal", page);
    let header = default_rgb(scheme, "Colors:Header", "BackgroundNormal", page);
    let text = default_rgb(
        scheme,
        "Colors:Window",
        "ForegroundNormal",
        if page.is_light() {
            Rgb(0x23, 0x26, 0x29)
        } else {
            Rgb(0xEF, 0xF0, 0xF1)
        },
    );
    let weak_text = default_rgb(
        scheme,
        "Colors:Button",
        "ForegroundInactive",
        mix(text, page, 0.35),
    );
    let scheme_accent = default_rgb(
        scheme,
        "Colors:Selection",
        "BackgroundNormal",
        if page.is_light() {
            Rgb(0x6D, 0x28, 0xD9)
        } else {
            Rgb(0x8B, 0x5C, 0xF6)
        },
    );
    let accent = accent_override.unwrap_or(scheme_accent);
    // The scheme's Selection foreground belongs to its OWN accent; with a
    // global override the readable color is recomputed from the override.
    let on_accent = match accent_override {
        Some(_) => on_accent_for(accent),
        None => default_rgb(
            scheme,
            "Colors:Selection",
            "ForegroundNormal",
            on_accent_for(scheme_accent),
        ),
    };
    // Plasma paints the global accent over the link role too.
    let link = match accent_override {
        Some(a) => a,
        None => default_rgb(scheme, "Colors:Button", "ForegroundLink", accent),
    };
    let success = default_rgb(
        scheme,
        "Colors:Button",
        "ForegroundPositive",
        if page.is_light() {
            Rgb(0x15, 0x80, 0x3D)
        } else {
            Rgb(0x4A, 0xDE, 0x80)
        },
    );
    let error = default_rgb(
        scheme,
        "Colors:Button",
        "ForegroundNegative",
        Rgb(218, 68, 83),
    );
    let warning = default_rgb(
        scheme,
        "Colors:Button",
        "ForegroundNeutral",
        if page.is_light() {
            Rgb(0xB4, 0x53, 0x09)
        } else {
            Rgb(0xF5, 0x9E, 0x0B)
        },
    );
    let border = default_rgb(scheme, "Colors:Button", "BackgroundNormal", header);
    // Global borders/separators are a computed neutral tone: KDE's
    // `DecorationFocus`/`DecorationHover` roles belong to control focus/hover
    // frames, not to the application frame (user decision 01.01.2027: «WM +
    // Decoration по назначению»). The window frame itself comes from the WM
    // section below.
    let pane_border = mix(pane, text, 0.35);
    let light = page.is_light();
    let mut tokens = if light {
        ThemeTokens::basalt_light(accent)
    } else {
        ThemeTokens::basalt_dark(accent)
    };

    tokens.page = page;
    tokens.pane = pane;
    tokens.header = header;
    tokens.tab_pane = default_rgb(
        scheme,
        "Colors:View",
        "BackgroundAlternate",
        if light {
            mix(pane, text, 0.045)
        } else {
            mix(pane, text, 0.055)
        },
    );
    tokens.tab_strip = if light {
        mix(page, pane, 0.55)
    } else {
        mix(page, pane, 0.45)
    };
    tokens.tab_inactive = if light {
        mix(page, text, 0.08)
    } else {
        mix(pane, text, 0.09)
    };
    tokens.tab_hover = if light {
        mix(tokens.tab_inactive, text, 0.06)
    } else {
        mix(tokens.tab_inactive, text, 0.10)
    };
    tokens.tab_disabled = if light {
        mix(page, text, 0.055)
    } else {
        mix(page, pane, 0.55)
    };
    tokens.legacy_tab_inactive = tokens.tab_inactive;
    tokens.legacy_tab_hover = tokens.tab_hover;
    tokens.legacy_tab_disabled = tokens.tab_disabled;
    // The field must stand out from every surface it sits on (page backdrop
    // and the pane/tab_pane cards) — never a tone equal to one of them
    // (user report 01.01.2027: «проблемы фоном и полями», поля сливались).
    tokens.field = crate::theme::derive_field(light, tokens.page, tokens.tab_pane, text);
    tokens.table_hover = if light {
        mix(pane, accent, 0.055)
    } else {
        mix(pane, text, 0.09)
    };
    tokens.tooltip = default_rgb(scheme, "Colors:Tooltip", "BackgroundNormal", tokens.pane);
    tokens.border = border;
    tokens.pane_border = pane_border;
    // The application window frame is the WM section's blend color (the KDE
    // titlebar/frame role), not a control-decoration role.
    tokens.window_frame = default_rgb(scheme, "WM", "activeBlend", pane_border);
    tokens.text = text;
    tokens.strong_text = text;
    tokens.weak_text = weak_text;
    tokens.disabled_text = mix(text, pane, 0.42);
    tokens.on_accent = on_accent;
    tokens.link = link;
    tokens.accent = accent;
    tokens.accent_hover = mix(
        accent,
        if light {
            Rgb(0, 0, 0)
        } else {
            Rgb::new(255, 255, 255)
        },
        0.10,
    );
    tokens.accent_pressed = mix(
        accent,
        if light {
            Rgb(0, 0, 0)
        } else {
            Rgb::new(255, 255, 255)
        },
        0.16,
    );
    tokens.success = success;
    tokens.warning = warning;
    tokens.error = error;
    tokens.info = default_rgb(
        scheme,
        "Colors:Button",
        "ForegroundActive",
        tokens.json_literal,
    );
    tokens.danger_hover = if light { error } else { mix(error, text, 0.22) };
    tokens.danger_hover_text = if light { on_accent } else { text };
    tokens.toggle_track_off = mix(weak_text, text, 0.35);
    tokens.row_update = warning;
    tokens.row_dup_hash = error;
    tokens.row_downloading = if light { warning } else { tokens.info };
    tokens.row_partial = mix(warning, error, 0.35);
    // The whole accent family (tiers + heat ramp) is derived from the accent
    // color via the shared recipe (user request 01.01.2027).
    let [tier_vram, tier_peer, tier_cpu] = crate::theme::derive_tiers(pane, accent);
    let [heat_0, heat_1, heat_2, heat_3, heat_4, heat_5] = crate::theme::derive_heat(pane, accent);
    tokens.tier_vram = tier_vram;
    tokens.tier_peer = tier_peer;
    tokens.tier_cpu = tier_cpu;
    // The SSD cell sits on the page tone (the base constructor's value tracks
    // the hard-coded Basalt page, not this scheme's).
    tokens.ssd_fill = page;
    tokens.ssd_outline = pane_border;
    tokens.heat_0 = heat_0;
    tokens.heat_1 = heat_1;
    tokens.heat_2 = heat_2;
    tokens.heat_3 = heat_3;
    tokens.heat_4 = heat_4;
    tokens.heat_5 = heat_5;
    tokens.json_key = if light {
        link
    } else {
        default_rgb(scheme, "Colors:Button", "ForegroundActive", tokens.json_key)
    };
    tokens.json_string = if light {
        error
    } else {
        default_rgb(
            scheme,
            "Colors:Button",
            "ForegroundPositive",
            tokens.json_string,
        )
    };
    tokens.json_number = if light {
        success
    } else {
        default_rgb(
            scheme,
            "Colors:Button",
            "ForegroundPositive",
            tokens.json_number,
        )
    };
    tokens.json_literal = if light {
        accent
    } else {
        default_rgb(
            scheme,
            "Colors:Button",
            "ForegroundActive",
            tokens.json_literal,
        )
    };
    tokens.json_punctuation = weak_text;
    tokens.json_text = text;
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    const BREEZE_DARK: &str = r#"
[General]
ColorScheme=BreezeDark
Name=Breeze Dark
Name[ru]=Breeze Dark

[Colors:Window]
BackgroundNormal=32,35,38
BackgroundAlternate=41,44,48
ForegroundNormal=252,252,252
ForegroundInactive=161,169,177

[Colors:View]
BackgroundNormal=20,22,24
BackgroundAlternate=29,31,34
ForegroundNormal=252,252,252

[Colors:Button]
BackgroundNormal=41,44,48
BackgroundAlternate=30,87,116
ForegroundNormal=252,252,252
ForegroundInactive=161,169,177
ForegroundLink=29,153,243
ForegroundPositive=39,174,96
ForegroundNegative=218,68,83
ForegroundNeutral=246,116,0
DecorationHover=61,174,233

[Colors:Selection]
BackgroundNormal=61,174,233
ForegroundNormal=252,252,252

[Colors:Header][Inactive]
BackgroundNormal=32,35,38
ForegroundNormal=161,169,177
"#;

    #[test]
    fn parses_rgb_and_ignores_localized_keys() {
        let scheme = KdeScheme::parse(BREEZE_DARK).unwrap();
        assert_eq!(scheme.name().as_deref(), Some("Breeze Dark"));
        assert_eq!(
            scheme.get_rgb("Colors:Window", "BackgroundNormal"),
            Some(Rgb(32, 35, 38))
        );
        assert_eq!(scheme.get("General", "Name[ru]"), None);
        assert!(scheme.get("Colors:Header", "BackgroundNormal").is_none());
        assert_eq!(
            scheme.get("Colors:Header][Inactive", "BackgroundNormal"),
            Some("32,35,38".to_string())
        );
    }

    #[test]
    fn external_scheme_derives_app_tokens() {
        let scheme = KdeScheme::parse(BREEZE_DARK).unwrap();
        let t = resolve(&scheme);
        assert_eq!(t.page, Rgb(32, 35, 38));
        assert_eq!(t.pane, Rgb(20, 22, 24));
        assert_eq!(t.accent, Rgb(61, 174, 233));
        assert_eq!(t.success, Rgb(39, 174, 96));
        assert!(t.tab_strip != t.tab_pane);
        assert!(t.heat_5 != t.heat_3);
    }

    #[test]
    fn writes_standard_kde_sections_without_basalt_extension() {
        let mut scheme = KdeScheme::parse(BREEZE_DARK).unwrap();
        let tokens = resolve(&scheme);
        let text = scheme.write("Test", "Test", &tokens);
        // A theme is a real KDE scheme: no invented `[Basalt:Palette]` section.
        assert!(
            !text.contains("[Basalt:Palette]"),
            "the writer must not emit the legacy extension: {text}"
        );
        let parsed = KdeScheme::parse(&text).unwrap();
        assert_eq!(
            parsed.get_rgb("Colors:Window", "BackgroundNormal"),
            Some(tokens.page)
        );
        assert_eq!(
            parsed.get_rgb("Colors:Selection", "BackgroundNormal"),
            Some(tokens.accent)
        );
        assert_eq!(
            parsed.get_rgb("WM", "activeBlend"),
            Some(tokens.window_frame)
        );
        assert_eq!(
            parsed.get_rgb("Colors:Button", "ForegroundActive"),
            Some(tokens.info)
        );
        // Round-trip: re-resolving the written scheme reproduces the roles.
        let resolved = resolve(&parsed);
        assert_eq!(resolved.page, tokens.page);
        assert_eq!(resolved.accent, tokens.accent);
        assert_eq!(resolved.pane_border, tokens.pane_border);
        assert_eq!(resolved.info, tokens.info);
    }

    #[test]
    fn legacy_palette_section_is_dropped_on_write() {
        let mut scheme = KdeScheme::parse(BREEZE_DARK).unwrap();
        scheme.set("Basalt:Palette", "tier_peer", "1,2,3");
        let tokens = resolve(&scheme);
        let text = scheme.write("Test", "Test", &tokens);
        assert!(
            !text.contains("Basalt:Palette"),
            "the legacy section must be cleaned on save: {text}"
        );
        assert!(!text.contains("tier_peer"));
    }

    #[test]
    fn global_accent_override_replaces_scheme_accent() {
        let scheme = KdeScheme::parse(BREEZE_DARK).unwrap();
        // BreezeDark's own accent is Selection.BackgroundNormal = 61,174,233.
        let override_accent = Rgb(200, 30, 90);
        let t = resolve_with_accent(&scheme, Some(override_accent));
        assert_eq!(t.accent, override_accent);
        // Plasma paints the global accent over the link role too.
        assert_eq!(t.link, override_accent);
        // The readable on-accent colour is recomputed from the override
        // (a dark accent gets white text), not taken from the scheme.
        assert_eq!(t.on_accent, Rgb(255, 255, 255));
        // The whole accent family (heat ramp midpoint, tiers) follows it.
        assert_eq!(t.heat_3, override_accent);
        // Without an override the scheme keeps its own accent.
        let plain = resolve(&scheme);
        assert_eq!(plain.accent, Rgb(61, 174, 233));
    }

    #[test]
    fn malformed_syntax_is_rejected_and_bad_rgb_is_ignored_as_absent() {
        assert!(KdeScheme::parse("[General]\nName\n").is_err());
        let scheme = KdeScheme::parse("[Colors:Window]\nBackgroundNormal=1,2\n").unwrap();
        assert_eq!(scheme.get_rgb("Colors:Window", "BackgroundNormal"), None);
        let scheme = KdeScheme::parse("[Colors:Window]\nBackgroundNormal=300,0,0\n").unwrap();
        assert_eq!(scheme.get_rgb("Colors:Window", "BackgroundNormal"), None);
    }
}
