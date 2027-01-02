//! Theme discovery and persistence: embedded Basalt schemes, user themes in
//! the application directory, and installed KDE schemes.

use std::path::{Path, PathBuf};

use super::kde::KdeScheme;
use super::{
    Rgb, THEME_BASALT_DARK, THEME_BASALT_LIGHT, THEME_SYSTEM, Theme, ThemeSource, ThemeTokens,
    kde_theme_id, themes_dir, user_theme_id,
};

const BUILTIN_DARK: &str = include_str!("../../assets/themes/basalt-dark.colors");
const BUILTIN_LIGHT: &str = include_str!("../../assets/themes/basalt-light.colors");

/// One selectable theme in the settings catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeEntry {
    pub id: String,
    pub name: String,
    pub source: ThemeSource,
    pub editable: bool,
    pub path: Option<PathBuf>,
}

fn fallback_accent(light: bool) -> Rgb {
    super::fallback_accent(light)
}

fn system_resolution() -> (bool, Option<[u8; 3]>) {
    let light = crate::config::detect_system_theme_cached() == "light";
    let accent = crate::config::detect_accent_color_cached();
    (light, accent)
}

/// Resolve an identifier from `config.theme` into a complete theme. A missing,
/// unreadable or malformed explicit theme never fails the UI: the returned
/// theme falls back to `System` and carries a human-readable `warning`.
pub fn load(id: &str) -> Theme {
    let mut theme = load_inner(id);
    apply_accent_mode(&mut theme);
    theme
}

/// Apply the configured accent source on top of a resolved theme (user
/// request 01.01.2027: the accent must be selectable, not only picked up
/// automatically): `custom` replaces the whole accent family with the chosen
/// color, `theme` keeps the scheme's own accent, and `auto` — the SYSTEM
/// accent currently in use (KDE `kdeglobals` / Windows DWM), applied on top
/// of ANY theme; without a discoverable system accent the theme keeps its own
/// (user decision 02.01.2027: «авто должно быть системным, браться из
/// системы, которое сейчас используется»).
fn apply_accent_mode(theme: &mut Theme) {
    let (mode, custom) = crate::config::theme_accent_mode();
    match mode.as_str() {
        "custom" => {
            if let Some(a) = custom {
                super::apply_accent_override(&mut theme.tokens, super::Rgb(a[0], a[1], a[2]));
            }
        }
        "theme" => {
            // The scheme's own accent (user report 02.01.2027: «выбираю
            // акцент из темы … акцент остаётся из системы»): the System
            // theme's tokens are built around the LIVE system accent, so the
            // mode must take the theme's designed accent from its scheme's
            // `Colors:Selection` instead of keeping the system one. For
            // user/KDE/builtin themes the tokens already carry that accent,
            // so the override is a no-op there.
            if let Some(scheme) = &theme.scheme {
                if let Some(a) = scheme.get_rgb("Colors:Selection", "BackgroundNormal") {
                    super::apply_accent_override(&mut theme.tokens, a);
                }
            }
        }
        _ => {
            if let Some(a) = crate::config::detect_accent_color() {
                super::apply_accent_override(&mut theme.tokens, super::Rgb(a[0], a[1], a[2]));
            }
        }
    }
}

fn load_inner(id: &str) -> Theme {
    match id {
        THEME_SYSTEM => system(None),
        THEME_BASALT_DARK | THEME_BASALT_LIGHT => builtin(id),
        _ => {
            if let Some(stem) = id.strip_prefix("user:") {
                match load_user(stem) {
                    Ok(theme) => theme,
                    Err(error) => fallback_warning(id, error),
                }
            } else if let Some(path) = id.strip_prefix("kde:") {
                match load_kde_file(Path::new(path)) {
                    Ok(theme) => theme,
                    Err(error) => fallback_warning(id, error),
                }
            } else {
                fallback_warning(id, format!("unknown theme id `{id}`"))
            }
        }
    }
}

/// Resolve the default system theme with an optional raw system accent.
pub fn system(accent_override: Option<[u8; 3]>) -> Theme {
    let (light, system_accent) = system_resolution();
    let accent = accent_override.or(system_accent).unwrap_or([139, 92, 246]);
    let accent = if system_accent.is_some() || accent_override.is_some() {
        Rgb(accent[0], accent[1], accent[2])
    } else {
        fallback_accent(light)
    };
    let scheme = if light {
        KdeScheme::parse(BUILTIN_LIGHT).ok()
    } else {
        KdeScheme::parse(BUILTIN_DARK).ok()
    };
    let tokens = if light {
        ThemeTokens::basalt_light(accent)
    } else {
        ThemeTokens::basalt_dark(accent)
    };
    // The System theme uses the live system accent without changing Basalt's
    // surfaces. The UI applies its existing readability correction before
    // installing the visuals.
    Theme {
        id: THEME_SYSTEM.to_string(),
        name: if light {
            "System — Light"
        } else {
            "System — Dark"
        }
        .to_string(),
        source: ThemeSource::System,
        light,
        tokens,
        scheme,
        warning: None,
        path: None,
    }
}

fn builtin(id: &str) -> Theme {
    let dark = id == THEME_BASALT_DARK;
    let source = if dark { BUILTIN_DARK } else { BUILTIN_LIGHT };
    match KdeScheme::parse(source) {
        Ok(scheme) => {
            // The embedded Basalt schemes carry their canonical look in the
            // `basalt_dark`/`basalt_light` recipe (the same one the System
            // theme uses); only the accent is read from the scheme's
            // `Colors:Selection` role. Deriving the built-in surfaces from the
            // generic KDE resolver instead would shift approved tones (tab /
            // hover / info / row colors) away from the System theme.
            let accent = scheme
                .get_rgb("Colors:Selection", "BackgroundNormal")
                .unwrap_or_else(|| fallback_accent(!dark));
            let tokens = if dark {
                ThemeTokens::basalt_dark(accent)
            } else {
                ThemeTokens::basalt_light(accent)
            };
            Theme {
                id: id.to_string(),
                name: scheme.name().unwrap_or_else(|| {
                    if dark {
                        "Basalt Dark".to_string()
                    } else {
                        "Basalt Light".to_string()
                    }
                }),
                source: ThemeSource::Builtin,
                light: tokens.page.is_light(),
                tokens,
                scheme: Some(scheme),
                warning: None,
                path: None,
            }
        }
        Err(error) => fallback_warning(id, format!("embedded theme is invalid: {error}")),
    }
}

fn fallback_warning(id: &str, error: String) -> Theme {
    let mut theme = system(None);
    theme.id = id.to_string();
    theme.name = super::theme_label(id);
    theme.warning = Some(error);
    theme
}

fn load_user(stem: &str) -> Result<Theme, String> {
    let path = themes_dir().join(format!("{stem}.colors"));
    let scheme = load_scheme_file(&path)?;
    let tokens = super::kde::resolve(&scheme);
    let name = scheme
        .name()
        .filter(|x| !x.trim().is_empty())
        .unwrap_or_else(|| stem.to_string());
    Ok(Theme {
        id: user_theme_id(stem),
        name,
        source: ThemeSource::User,
        light: tokens.page.is_light(),
        tokens,
        scheme: Some(scheme),
        warning: None,
        path: Some(path),
    })
}

fn load_kde_file(path: &Path) -> Result<Theme, String> {
    let scheme = load_scheme_file(path)?;
    // The scheme's own accent; the configured accent source (auto/theme/custom)
    // is applied by [`Self::load`] on top of every source.
    let tokens = super::kde::resolve(&scheme);
    let name = scheme.name().unwrap_or_else(|| {
        path.file_stem()
            .map(|x| x.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string())
    });
    Ok(Theme {
        id: kde_theme_id(path),
        name,
        source: ThemeSource::Kde,
        light: tokens.page.is_light(),
        tokens,
        scheme: Some(scheme),
        warning: None,
        path: Some(path.to_path_buf()),
    })
}

fn load_scheme_file(path: &Path) -> Result<KdeScheme, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
    KdeScheme::parse(&text)
}

/// All themes offered by Settings, in stable display order.
pub fn list() -> Vec<ThemeEntry> {
    let mut entries = vec![
        ThemeEntry {
            id: THEME_SYSTEM.to_string(),
            name: "System".to_string(),
            source: ThemeSource::System,
            editable: false,
            path: None,
        },
        ThemeEntry {
            id: THEME_BASALT_DARK.to_string(),
            name: "Basalt Dark".to_string(),
            source: ThemeSource::Builtin,
            editable: false,
            path: None,
        },
        ThemeEntry {
            id: THEME_BASALT_LIGHT.to_string(),
            name: "Basalt Light".to_string(),
            source: ThemeSource::Builtin,
            editable: false,
            path: None,
        },
    ];
    entries.extend(user_entries());
    entries.extend(kde_entries());
    entries
}

fn user_entries() -> Vec<ThemeEntry> {
    let Ok(read) = std::fs::read_dir(themes_dir()) else {
        return Vec::new();
    };
    let mut entries: Vec<_> = read
        .filter_map(|x| x.ok())
        .filter(|x| x.path().extension().and_then(|x| x.to_str()) == Some("colors"))
        .filter_map(|x| {
            let stem = x.path().file_stem()?.to_string_lossy().to_string();
            if stem.is_empty() || !valid_stem(&stem) {
                return None;
            }
            let name = std::fs::read_to_string(x.path())
                .ok()
                .and_then(|text| KdeScheme::parse(&text).ok())
                .and_then(|scheme| scheme.name())
                .unwrap_or(stem.clone());
            Some(ThemeEntry {
                id: user_theme_id(&stem),
                name,
                source: ThemeSource::User,
                editable: true,
                path: Some(x.path()),
            })
        })
        .collect();
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    entries
}

fn kde_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let home = super::paths::home_dir();
    if let Ok(data) = std::env::var("XDG_DATA_HOME") {
        let path = PathBuf::from(data);
        if path.is_absolute() {
            dirs.push(path.join("color-schemes"));
        }
    }
    dirs.push(home.join(".local/share/color-schemes"));
    if let Ok(extra) = std::env::var("XDG_DATA_DIRS") {
        for dir in std::env::split_paths(&extra) {
            dirs.push(dir.join("color-schemes"));
        }
    }
    dirs.push(PathBuf::from("/usr/share/color-schemes"));
    dirs
}

fn kde_entries() -> Vec<ThemeEntry> {
    let mut entries = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for dir in kde_dirs() {
        let Ok(read) = std::fs::read_dir(dir) else {
            continue;
        };
        for file in read.filter_map(|x| x.ok()) {
            let path = file.path();
            if path.extension().and_then(|x| x.to_str()) != Some("colors") {
                continue;
            }
            let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
            if !seen.insert(canonical.clone()) {
                continue;
            }
            let id = kde_theme_id(&canonical);
            let name = std::fs::read_to_string(&canonical)
                .ok()
                .and_then(|text| KdeScheme::parse(&text).ok())
                .and_then(|scheme| scheme.name())
                .or_else(|| path.file_stem().map(|x| x.to_string_lossy().to_string()))
                .unwrap_or_else(|| id.clone());
            entries.push(ThemeEntry {
                id,
                name,
                source: ThemeSource::Kde,
                editable: false,
                path: Some(canonical),
            });
        }
    }
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    entries
}

fn valid_stem(stem: &str) -> bool {
    !stem.is_empty()
        && stem.len() <= 80
        && stem
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.')
        && !stem.starts_with('.')
}

/// Create a user theme from resolved tokens. If `name` is empty, the stem is
/// used. Existing files are never overwritten; `-2`, `-3`, … is chosen instead.
pub fn create_user_theme(stem: &str, name: &str, tokens: &ThemeTokens) -> Result<Theme, String> {
    if !valid_stem(stem) {
        return Err("theme name may contain letters, digits, `-`, `_` and `.` only".to_string());
    }
    std::fs::create_dir_all(themes_dir())
        .map_err(|error| format!("cannot create theme directory: {error}"))?;
    let mut scheme = KdeScheme::parse(BUILTIN_DARK).map_err(|e| e.to_string())?;
    let final_stem = unique_stem(stem)?;
    let display_name = if name.trim().is_empty() {
        final_stem.clone()
    } else {
        name.trim().to_string()
    };
    let text = scheme.write(&display_name, &final_stem, tokens);
    let path = themes_dir().join(format!("{final_stem}.colors"));
    atomic_write(&path, &text)?;
    load_user(&final_stem)
}

/// Save an existing user theme by writing its (edited) KDE scheme. The scheme
/// is stored as-is — every standard KDE role and any unknown key round-trips —
/// with the legacy `[Basalt:Palette]` extension dropped and `General` names
/// refreshed. The source of truth is the scheme, not a token list.
pub fn save_user_scheme(theme: &Theme, scheme: &KdeScheme) -> Result<PathBuf, String> {
    let path = theme
        .path
        .clone()
        .ok_or_else(|| "theme has no file path".to_string())?;
    if !path.starts_with(themes_dir()) {
        return Err("refusing to write outside the application theme directory".to_string());
    }
    let stem = path
        .file_stem()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    let name = if theme.name.trim().is_empty() {
        stem.clone()
    } else {
        theme.name.clone()
    };
    let mut out = scheme.clone();
    out.remove_section("Basalt:Palette");
    out.set("General", "ColorScheme", &stem);
    out.set("General", "Name", &name);
    let text = out.render();
    atomic_write(&path, &text)?;
    Ok(path)
}

/// Import an external KDE scheme into the application catalog as an editable
/// user theme. The source file is not modified. The scheme is copied as-is
/// (only the legacy `[Basalt:Palette]` extension is dropped and `General`
/// names refreshed), so every KDE role of the source survives the import.
pub fn import_kde_scheme(source: &Path) -> Result<Theme, String> {
    let scheme = load_scheme_file(source)?;
    let stem = source
        .file_stem()
        .and_then(|x| x.to_str())
        .filter(|x| valid_stem(x))
        .ok_or_else(|| "source file has no usable name".to_string())?;
    let name = scheme.name().unwrap_or_else(|| stem.to_string());
    std::fs::create_dir_all(themes_dir())
        .map_err(|error| format!("cannot create theme directory: {error}"))?;
    let final_stem = unique_stem(stem)?;
    let mut target = scheme;
    target.remove_section("Basalt:Palette");
    target.set("General", "ColorScheme", &final_stem);
    target.set("General", "Name", &name);
    let path = themes_dir().join(format!("{final_stem}.colors"));
    atomic_write(&path, &target.render())?;
    load_user(&final_stem)
}

/// Delete a user theme. KDE and embedded themes are never removable.
pub fn delete_user_theme(theme: &Theme) -> Result<(), String> {
    if theme.source != ThemeSource::User {
        return Err("only user themes can be deleted".to_string());
    }
    let path = theme
        .path
        .clone()
        .ok_or_else(|| "theme has no file path".to_string())?;
    if !path.starts_with(themes_dir()) {
        return Err("refusing to delete outside the application theme directory".to_string());
    }
    std::fs::remove_file(&path).map_err(|error| format!("cannot delete theme: {error}"))?;
    Ok(())
}

fn unique_stem(stem: &str) -> Result<String, String> {
    if !themes_dir().join(format!("{stem}.colors")).exists() {
        return Ok(stem.to_string());
    }
    for index in 2..1000 {
        let candidate = format!("{stem}-{index}");
        if !themes_dir().join(format!("{candidate}.colors")).exists() {
            return Ok(candidate);
        }
    }
    Err("could not find a free theme name".to_string())
}

fn atomic_write(path: &Path, text: &str) -> Result<(), String> {
    let temp = path.with_extension("colors.tmp");
    std::fs::write(&temp, text).map_err(|error| format!("cannot write theme: {error}"))?;
    std::fs::rename(&temp, path).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("cannot replace theme: {error}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_themes_resolve_without_system_access() {
        let dark = builtin(THEME_BASALT_DARK);
        let light = builtin(THEME_BASALT_LIGHT);
        assert_eq!(dark.name, "Basalt Dark");
        assert_eq!(light.name, "Basalt Light");
        assert_eq!(dark.source, ThemeSource::Builtin);
        assert!(!dark.light);
        assert!(light.light);
        assert!(!dark.editable());
        assert!(dark.tokens.tier_vram != light.tokens.tier_vram);
    }

    #[test]
    fn unknown_theme_falls_back_with_warning() {
        let theme = load("user:missing");
        assert_eq!(theme.id, "user:missing");
        assert_eq!(theme.source, ThemeSource::System);
        assert!(theme.warning.is_some());
    }

    #[test]
    fn stem_validation_and_unique_names() {
        assert!(valid_stem("my-theme_1.0"));
        assert!(!valid_stem("../escape"));
        assert!(!valid_stem(""));
        assert!(!valid_stem(&"x".repeat(81)));
    }

    fn temp_root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "basalt-manager-theme-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn user_theme_create_save_reload_delete() {
        let root = temp_root("roundtrip");
        let dir = root.join("themes");
        let _guard = crate::theme::set_test_themes_dir(Some(dir.clone()));
        let tokens = super::ThemeTokens::basalt_dark(Rgb(139, 92, 246));
        let theme = create_user_theme("demo", "Demo", &tokens).unwrap();
        assert_eq!(theme.id, super::user_theme_id("demo"));
        assert_eq!(
            theme.path.as_deref(),
            Some(dir.join("demo.colors").as_path())
        );
        assert!(dir.join("demo.colors").is_file());

        // «auto» accent mode would repaint the theme with the host's system
        // accent; this test checks the stored colors, so pin «no system
        // accent».
        let _sys = crate::config::set_test_system_accent(None);
        let reloaded = load(&theme.id);
        // Primary KDE roles round-trip exactly; the derived colors (tabs, heat,
        // JSON, …) are recomputed from the scheme, not stored.
        assert_eq!(reloaded.tokens.page, tokens.page);
        assert_eq!(reloaded.tokens.pane, tokens.pane);
        assert_eq!(reloaded.tokens.accent, tokens.accent);
        assert_eq!(reloaded.tokens.text, tokens.text);

        // Edit a role through the scheme and save it back.
        let mut scheme = reloaded.scheme.clone().unwrap();
        scheme.set("Colors:Window", "BackgroundNormal", "12,34,56");
        save_user_scheme(&reloaded, &scheme).unwrap();
        let reloaded = load(&theme.id);
        assert_eq!(reloaded.tokens.page, Rgb(12, 34, 56));
        assert_eq!(reloaded.tokens.pane, tokens.pane);

        delete_user_theme(&reloaded).unwrap();
        assert!(!dir.join("demo.colors").exists());
        drop(_guard);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn external_kde_scheme_is_readable_without_copying() {
        // Force «no system accent» so the assertion does not depend on the
        // host's kdeglobals; the scheme keeps its own accent.
        let _accent = crate::config::set_test_system_accent(None);
        let root = temp_root("external");
        let path = root.join("External.colors");
        std::fs::write(
            &path,
            "[General]\nName=External\nColorScheme=External\n\n[Colors:Window]\nBackgroundNormal=10,20,30\nForegroundNormal=240,240,240\n\n[Colors:View]\nBackgroundNormal=20,30,40\n\n[Colors:Selection]\nBackgroundNormal=80,120,200\nForegroundNormal=255,255,255\n",
        )
        .unwrap();
        let theme = load(&super::kde_theme_id(&path));
        assert_eq!(theme.source, super::ThemeSource::Kde);
        assert_eq!(theme.name, "External");
        assert_eq!(theme.tokens.page, Rgb(10, 20, 30));
        assert_eq!(theme.tokens.pane, Rgb(20, 30, 40));
        assert_eq!(theme.tokens.accent, Rgb(80, 120, 200));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// User report 02.01.2027: on the System theme «From theme» must give the
    /// scheme's own accent (the built-in Basalt scheme), not the live system
    /// accent — otherwise the mode looks like «the system accent stays» after
    /// Save.
    #[test]
    fn system_theme_theme_mode_takes_scheme_accent() {
        let _s = crate::config::set_test_system_accent(Some([200, 30, 90]));
        let _m = crate::config::set_test_theme_accent(Some(("theme".to_string(), None)));
        let theme = load(super::THEME_SYSTEM);
        let expected = if theme.light {
            Rgb(109, 40, 217)
        } else {
            Rgb(139, 92, 246)
        };
        assert_eq!(theme.tokens.accent, expected);
        // «auto» still takes the live system accent.
        let _m2 = crate::config::set_test_theme_accent(Some(("auto".to_string(), None)));
        assert_eq!(load(super::THEME_SYSTEM).tokens.accent, Rgb(200, 30, 90));
        drop(_m2);
        drop(_m);
        drop(_s);
    }

    /// The accent source config (user request 01.01.2027: «акцентный цвет
    /// нужно иметь возможность выбирать, а не только задавать автоматом»):
    /// `custom` replaces the accent family on any theme; `theme` keeps the
    /// scheme's own accent even when kdeglobals carries one; `auto` lets a
    /// ready-made KDE scheme honor kdeglobals.
    #[test]
    fn accent_source_modes() {
        let root = temp_root("accent-modes");
        let path = root.join("Scheme.colors");
        std::fs::write(
            &path,
            "[General]\nName=Scheme\n\n[Colors:Window]\nBackgroundNormal=10,20,30\nForegroundNormal=240,240,240\n\n[Colors:Selection]\nBackgroundNormal=80,120,200\nForegroundNormal=255,255,255\n",
        )
        .unwrap();
        let id = super::kde_theme_id(&path);

        // auto/system: the system accent in use wins over the scheme's own
        // AND over a builtin theme's own accent (user decision 02.01.2027).
        let _s = crate::config::set_test_system_accent(Some([200, 30, 90]));
        let _m = crate::config::set_test_theme_accent(Some(("auto".to_string(), None)));
        assert_eq!(load(&id).tokens.accent, Rgb(200, 30, 90));
        assert_eq!(
            load(super::THEME_BASALT_DARK).tokens.accent,
            Rgb(200, 30, 90)
        );

        // theme: the scheme keeps its own accent despite the system one.
        let _m2 = crate::config::set_test_theme_accent(Some(("theme".to_string(), None)));
        assert_eq!(load(&id).tokens.accent, Rgb(80, 120, 200));

        // custom: the chosen color wins over both, and the whole accent
        // family follows it.
        let _m3 = crate::config::set_test_theme_accent(Some((
            "custom".to_string(),
            Some([10, 200, 60]),
        )));
        let theme = load(&id);
        assert_eq!(theme.tokens.accent, Rgb(10, 200, 60));
        assert_eq!(theme.tokens.link, Rgb(10, 200, 60));
        assert_eq!(theme.tokens.heat_3, Rgb(10, 200, 60));

        // Without a system accent `auto` leaves the theme's own color.
        let _s2 = crate::config::set_test_system_accent(None);
        let _m4 = crate::config::set_test_theme_accent(Some(("auto".to_string(), None)));
        assert_eq!(load(&id).tokens.accent, Rgb(80, 120, 200));

        drop(_m4);
        drop(_s2);
        drop(_m3);
        drop(_m2);
        drop(_m);
        drop(_s);
        let _ = std::fs::remove_dir_all(&root);
    }

}
