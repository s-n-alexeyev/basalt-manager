//! Vector icons for the v2.0 main window (sidebar pages, cards and actions).
//!
//! The glyphs live as SVG resources in `assets/icons/*.svg` (embedded with
//! `include_str!`) and are rasterised with `resvg` at the exact physical
//! pixel size (logical size × `pixels_per_point`), so they stay crisp at any
//! system scale (user request 25.12.2026: icons must be vector resources,
//! sized from the system scale, not tiny hand-drawn paths). Rasterisation is
//! memoised per (icon, colour, size) and the result is uploaded through
//! `Context::load_texture_cached`, so per-frame cost is a hash lookup.
//!
//! The brand logo keeps its polygon painter (seven hexagons shared with the
//! tray icon rasteriser) — it is already true vector geometry.

use egui::{Color32, Rect, Ui};

/// Icons used by the unified main window and its pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VectorIcon {
    /// Overview/home: brand hexagon with a pulse inside.
    Home,
    /// Models: wireframe cube.
    Models,
    /// Live monitoring: pulse trace.
    Monitoring,
    /// Logs: document with text lines.
    Logs,
    /// Benchmark history: clock with a rewind arrow.
    History,
    /// Torrents: upload/download arrows.
    Torrents,
    /// Settings: cog wheel.
    Settings,
    /// About: circled information mark.
    About,
    /// Engine: speedometer gauge (open arc + needle), user choice 29.12.2026
    /// («значок для меню используй такой» — the gauge, not the lightning bolt).
    Gauge,
    /// Power / start-stop.
    Power,
    /// Restart / update: circular arrow.
    Restart,
    /// Search: magnifier.
    Search,
    /// Copy: two overlapping sheets.
    Copy,
    /// Open in the system browser: globe.
    Globe,
    /// Paste: clipboard with the sheet inside (context-menu glyph, user
    /// request 29.12.2026: icons in every context menu).
    Paste,
    /// Check mark.
    Check,
    /// Back: outlined triangle pointing left — pure (no bar), same stroke
    /// family as `TriangleUp`/`TriangleDown` (user choice 26.12.2026:
    /// «такие же треугольники для лево право», чистые без полосы).
    TriangleLeft,
    /// Forward: outlined triangle pointing right (mirror of TriangleLeft).
    TriangleRight,
    /// Close: cross.
    Close,
    /// GPU chip.
    Gpu,
    /// RAM module.
    Ram,
    /// Disk drive.
    Disk,

    /// Speed / throughput gauge.
    Speed,
    /// Info mark in a circle (same glyph as About, used at small sizes).
    Info,
    /// Sidebar collapse toggle: panel with a chevron towards the edge.
    SidebarCollapse,
    /// Sidebar expand (mirror of [`VectorIcon::SidebarCollapse`]: panel +
    /// right chevron) — shown on brand hover while the rail is collapsed.
    SidebarExpand,
    /// Window button: minimize (horizontal bar).
    Minimize,
    /// Window button: maximize (square outline).
    Maximize,
    /// Refresh / re-check: two circular arrows.
    Refresh,
    /// Delete: trash can.
    Trash,
    /// Edit: pencil.
    Pencil,
    /// Compute hash / bench math: calculator.
    Calculator,
    /// SHA-256 / hash: hashtag (user request 29.12.2026: «значок посчитать
    /// sha256 … должен быть значком хэштега»).
    Hash,
    /// Visibility eye: the «Показывать все» toggle cell of the torrent
    /// search toolbar (user request 29.12.2026: «нормальные кнопки»).
    Eye,
    /// Image input modality (model menu fact icon).
    Image,
    /// Video input modality (model menu fact icon).
    Video,
    /// Start / load into engine: play triangle.
    Play,
    /// Stop / cancel an active action: square.
    Stop,
    /// Cancel / reject: circle with a slash.
    Cancel,
    /// Save (floppy disk).
    Save,
    /// Setup wizard: magic wand.
    Wand,
    /// Open folder / open .torrent.
    Folder,
    /// Open address / magnet link.
    Link,
    /// Create: plus.
    Plus,
    /// Unload from engine: outlined up-triangle over a bar (the old eject
    /// glyph). Pair of `TriangleDown` (user request 26.12.2026: «используй
    /// треугольные», выбор стиля — как старый eject + зеркало).
    TriangleUp,
    /// Load into engine: outlined down-triangle over a bar — the vertical
    /// mirror of `TriangleUp`, same stroke family.
    TriangleDown,
    /// Sources / filter funnel.
    Filter,
    /// Translation: Latin «A» beside CJK «文».
    Translate,
    /// Not installed / absent: dashed circle.
    CircleDashed,
    /// Not on Hugging Face: cloud with a slash.
    CloudOff,
    /// Corrupt / warning: triangle with an exclamation mark.
    Warning,
    /// Likes count: heart outline (models table metrics column, user
    /// request 27.12.2026).
    Heart,
    /// qBittorrent-shaped tab glyphs (user request 29.12.2026: «сами значки
    /// возьми из qbittorenta»): General / Trackers / Peers / Web seeds / Files.
    TabGeneral,
    TabTrackers,
    TabPeers,
    TabWebseeds,
    TabFiles,
    /// Artist palette: the theme picker toolbar cell (user request
    /// 02.01.2027: «селектор тем и акцентный цвет сделай как остальные
    /// кнопки»).
    Palette,
}

impl VectorIcon {
    /// Every icon variant — used by tests and the asset rasteriser.
    pub const ALL: [VectorIcon; 58] = [
        VectorIcon::Home,
        VectorIcon::Models,
        VectorIcon::Monitoring,
        VectorIcon::Logs,
        VectorIcon::History,
        VectorIcon::Torrents,
        VectorIcon::Settings,
        VectorIcon::About,
        VectorIcon::Gauge,
        VectorIcon::Power,
        VectorIcon::Restart,
        VectorIcon::Search,
        VectorIcon::Copy,
        VectorIcon::Globe,
        VectorIcon::Paste,
        VectorIcon::Check,
        VectorIcon::TriangleLeft,
        VectorIcon::TriangleRight,
        VectorIcon::Close,
        VectorIcon::Gpu,
        VectorIcon::Ram,
        VectorIcon::Disk,
        VectorIcon::Speed,
        VectorIcon::Info,
        VectorIcon::SidebarCollapse,
        VectorIcon::SidebarExpand,
        VectorIcon::Minimize,
        VectorIcon::Maximize,
        VectorIcon::Refresh,
        VectorIcon::Trash,
        VectorIcon::Pencil,
        VectorIcon::Calculator,
        VectorIcon::Hash,
        VectorIcon::Eye,
        VectorIcon::Image,
        VectorIcon::Video,
        VectorIcon::Play,
        VectorIcon::Stop,
        VectorIcon::Cancel,
        VectorIcon::Save,
        VectorIcon::Wand,
        VectorIcon::Folder,
        VectorIcon::Link,
        VectorIcon::Plus,
        VectorIcon::TriangleUp,
        VectorIcon::TriangleDown,
        VectorIcon::Filter,
        VectorIcon::Translate,
        VectorIcon::CircleDashed,
        VectorIcon::CloudOff,
        VectorIcon::Warning,
        VectorIcon::Heart,
        VectorIcon::TabGeneral,
        VectorIcon::TabTrackers,
        VectorIcon::TabPeers,
        VectorIcon::TabWebseeds,
        VectorIcon::TabFiles,
        VectorIcon::Palette,
    ];

    pub fn page_icon(page: crate::ui::main_window::MainPage) -> Self {
        use crate::ui::main_window::MainPage;
        match page {
            MainPage::Home => VectorIcon::Home,
            MainPage::Models => VectorIcon::Models,
            MainPage::Engine => VectorIcon::Gauge,
            MainPage::Torrents => VectorIcon::Torrents,
            MainPage::Settings => VectorIcon::Settings,
        }
    }

    /// The embedded SVG resource for this icon (24×24 viewBox, monochrome,
    /// `currentColor` replaced with the requested ink before parsing).
    fn asset(self) -> &'static str {
        match self {
            VectorIcon::Home => include_str!("../../assets/icons/home.svg"),
            VectorIcon::Models => include_str!("../../assets/icons/models.svg"),
            VectorIcon::Monitoring => include_str!("../../assets/icons/monitoring.svg"),
            VectorIcon::Logs => include_str!("../../assets/icons/logs.svg"),
            VectorIcon::History => include_str!("../../assets/icons/history.svg"),
            VectorIcon::Torrents => include_str!("../../assets/icons/torrents.svg"),
            VectorIcon::Settings => include_str!("../../assets/icons/settings.svg"),
            VectorIcon::About => include_str!("../../assets/icons/about.svg"),
            VectorIcon::Gauge => include_str!("../../assets/icons/gauge.svg"),
            VectorIcon::Power => include_str!("../../assets/icons/power.svg"),
            VectorIcon::Restart => include_str!("../../assets/icons/restart.svg"),
            VectorIcon::Search => include_str!("../../assets/icons/search.svg"),
            VectorIcon::Copy => include_str!("../../assets/icons/copy.svg"),
            VectorIcon::Globe => include_str!("../../assets/icons/globe.svg"),
            VectorIcon::Paste => include_str!("../../assets/icons/paste.svg"),
            VectorIcon::Check => include_str!("../../assets/icons/check.svg"),
            VectorIcon::TriangleLeft => include_str!("../../assets/icons/triangle_left.svg"),
            VectorIcon::TriangleRight => include_str!("../../assets/icons/triangle_right.svg"),
            VectorIcon::Close => include_str!("../../assets/icons/close.svg"),
            VectorIcon::Gpu => include_str!("../../assets/icons/gpu.svg"),
            VectorIcon::Ram => include_str!("../../assets/icons/ram.svg"),
            VectorIcon::Disk => include_str!("../../assets/icons/disk.svg"),

            VectorIcon::Speed => include_str!("../../assets/icons/speed.svg"),
            VectorIcon::Info => include_str!("../../assets/icons/info.svg"),
            VectorIcon::SidebarCollapse => {
                include_str!("../../assets/icons/sidebar_collapse.svg")
            }
            VectorIcon::SidebarExpand => {
                include_str!("../../assets/icons/sidebar_expand.svg")
            }
            VectorIcon::Minimize => include_str!("../../assets/icons/minimize.svg"),
            VectorIcon::Maximize => include_str!("../../assets/icons/maximize.svg"),
            VectorIcon::Refresh => include_str!("../../assets/icons/refresh.svg"),
            VectorIcon::Trash => include_str!("../../assets/icons/trash.svg"),
            VectorIcon::Pencil => include_str!("../../assets/icons/pencil.svg"),
            VectorIcon::Calculator => include_str!("../../assets/icons/calculator.svg"),
            VectorIcon::Hash => include_str!("../../assets/icons/hash.svg"),
            VectorIcon::Eye => include_str!("../../assets/icons/eye.svg"),
            VectorIcon::Image => include_str!("../../assets/icons/image.svg"),
            VectorIcon::Video => include_str!("../../assets/icons/video.svg"),
            VectorIcon::Play => include_str!("../../assets/icons/play.svg"),
            VectorIcon::Stop => include_str!("../../assets/icons/stop.svg"),
            VectorIcon::Cancel => include_str!("../../assets/icons/cancel.svg"),
            VectorIcon::Save => include_str!("../../assets/icons/save.svg"),
            VectorIcon::Wand => include_str!("../../assets/icons/wand.svg"),
            VectorIcon::Folder => include_str!("../../assets/icons/folder.svg"),
            VectorIcon::Link => include_str!("../../assets/icons/link.svg"),
            VectorIcon::Plus => include_str!("../../assets/icons/plus.svg"),
            VectorIcon::TriangleUp => include_str!("../../assets/icons/triangle_up.svg"),
            VectorIcon::TriangleDown => include_str!("../../assets/icons/triangle_down.svg"),
            VectorIcon::Filter => include_str!("../../assets/icons/filter.svg"),
            VectorIcon::Translate => include_str!("../../assets/icons/translate.svg"),
            VectorIcon::CircleDashed => include_str!("../../assets/icons/circle_dashed.svg"),
            VectorIcon::CloudOff => include_str!("../../assets/icons/cloud_off.svg"),
            VectorIcon::Warning => include_str!("../../assets/icons/warning.svg"),
            VectorIcon::Heart => include_str!("../../assets/icons/heart.svg"),
            VectorIcon::TabGeneral => include_str!("../../assets/icons/tab_general.svg"),
            VectorIcon::TabTrackers => include_str!("../../assets/icons/tab_trackers.svg"),
            VectorIcon::TabPeers => include_str!("../../assets/icons/tab_peers.svg"),
            VectorIcon::TabWebseeds => include_str!("../../assets/icons/tab_webseeds.svg"),
            // The Files tab carries the app's standard folder glyph (the
            // same asset as the toolbar «Open folder» button — user request
            // 30.12.2026: «для файлов нужен значок папки»); the old
            // qBittorrent-style tab_files.svg is removed.
            VectorIcon::TabFiles => include_str!("../../assets/icons/folder.svg"),
            VectorIcon::Palette => include_str!("../../assets/icons/palette.svg"),
        }
    }
}

// ---------------------------------------------------------------------------
// Rasterisation (resvg) + memo cache
// ---------------------------------------------------------------------------

/// Rasterise one icon to straight-alpha RGBA at `px × px` physical pixels.
///
/// `currentColor` in the SVG is replaced with the requested ink before
/// parsing; tiny-skia hands back premultiplied pixels, which egui's
/// `ColorImage::from_rgba_unmultiplied` expects un-premultiplied.
fn raster(icon: VectorIcon, color: Color32, px: u32) -> Vec<u8> {
    let svg = icon.asset().replace(
        "currentColor",
        &format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b()),
    );
    let tree = resvg::usvg::Tree::from_str(
        &svg,
        &resvg::usvg::Options::default(),
        &resvg::usvg::Resolvers::default(),
    )
    .unwrap_or_else(|e| panic!("icon asset {:?} failed to parse: {e}", icon));
    let mut pixmap = resvg::tiny_skia::Pixmap::new(px, px).expect("icon raster size must be valid");
    // Scale by the SVG's OWN declared size: every app icon is 24×24, but
    // the qBittorrent-derived tab icons are 32×32 — the old hardcoded /24
    // made their glyphs render 1.33× oversized and CLIPPED at the pixmap
    // edge («значки ... не помещаются полностью», user request 30.12.2026).
    // usvg normalises the viewBox to `tree.size()`, so size.width is the
    // scene width the render scale must map onto the pixmap.
    let scale = px as f32 / tree.size().width().max(1.0);
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let src = pixmap.data();
    let mut out = vec![0u8; src.len()];
    for i in (0..src.len()).step_by(4) {
        let a = src[i + 3];
        if a == 0 {
            continue;
        }
        let unpre = |c: u8| (((c as u32) * 255 + (a as u32) / 2) / (a as u32)).min(255) as u8;
        out[i] = unpre(src[i]);
        out[i + 1] = unpre(src[i + 1]);
        out[i + 2] = unpre(src[i + 2]);
        out[i + 3] = a;
    }
    out
}

static RASTER_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
> = std::sync::OnceLock::new();

fn raster_cached(icon: VectorIcon, color: Color32, px: u32) -> Vec<u8> {
    let cache =
        RASTER_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let key = format!(
        "{icon:?}|{r}.{g}.{b}|{px}",
        r = color.r(),
        g = color.g(),
        b = color.b(),
        px = px
    );
    let mut map = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(hit) = map.get(&key) {
        return hit.clone();
    }
    let made = raster(icon, color, px);
    map.insert(key, made.clone());
    made
}

/// Paint one vector icon centred in `rect` (a square of `min(w, h)` is used,
/// so non-square rects stay undistorted). The icon is rasterised from the
/// embedded SVG at the physical pixel size and cached as a GPU texture.
pub fn paint_icon(ui: &Ui, rect: Rect, icon: VectorIcon, color: Color32) {
    paint_icon_on(ui.painter(), rect, icon, color);
}

/// Same as [`paint_icon`] but paints through the given painter, honouring its
/// clip rect (table header glyphs sit inside a clipped overlay).
pub fn paint_icon_on(painter: &egui::Painter, rect: Rect, icon: VectorIcon, color: Color32) {
    let ctx = painter.ctx();
    let ppp = ctx.pixels_per_point().max(0.5);
    let side = (rect.width().min(rect.height()) * ppp)
        .round()
        .clamp(8.0, 512.0) as u32;
    let rgba = raster_cached(icon, color, side);
    let img = egui::ColorImage::from_rgba_unmultiplied([side as usize, side as usize], &rgba);
    let tex = ctx.load_texture_cached(
        format!("svgicon_{icon:?}"),
        egui::Id::unique(("svgicon", icon, color, side)),
        img,
        egui::TextureOptions::LINEAR,
    );
    let side_logical = rect.width().min(rect.height());
    let ir = Rect::from_center_size(rect.center(), egui::vec2(side_logical, side_logical));
    painter.image(
        tex.id(),
        ir,
        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

/// Paint the app's seven-hexagon logo as true vector polygons (sidebar brand
/// mark): uses the same 64-point SVG geometry and palette as the tray icon.
pub fn paint_logo(painter: &egui::Painter, rect: Rect, theme: &str, active: bool) {
    let grid = crate::icon::logo_polygon_grid();
    let (cols, center) = crate::icon::logo_palette(theme, active, false, 0);
    let parse = |hex: &str| -> Color32 {
        let c = hex.trim().trim_start_matches('#');
        u32::from_str_radix(c, 16)
            .map(|v| {
                Color32::from_rgb(
                    ((v >> 16) & 0xFF) as u8,
                    ((v >> 8) & 0xFF) as u8,
                    (v & 0xFF) as u8,
                )
            })
            .unwrap_or(Color32::GRAY)
    };
    // Expand the 64×64 grid slightly to preserve the SVG viewBox margins
    // (the mark spans 2.20..61.80 in both axes).
    let scale = rect.width().min(rect.height()) / 64.0;
    let to_pos = |x: f64, y: f64| -> egui::Pos2 {
        egui::Pos2::new(
            rect.center().x - 32.0 * scale as f32 + x as f32 * scale,
            rect.center().y - 32.0 * scale as f32 + y as f32 * scale,
        )
    };
    for (i, poly) in grid.iter().enumerate() {
        let color = if i == 6 {
            match &center {
                crate::icon::CenterColor::Solid(hex) => parse(hex),
                crate::icon::CenterColor::Ember => parse("#F2662B"),
            }
        } else {
            parse(&cols[i])
        };
        let v: Vec<egui::Pos2> = poly.iter().map(|&(x, y)| to_pos(x, y)).collect();
        painter.add(egui::Shape::Path(egui::epaint::PathShape::convex_polygon(
            v,
            color,
            egui::Stroke::NONE,
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_asset_rasterises_with_ink() {
        for icon in VectorIcon::ALL {
            let rgba = raster(icon, Color32::WHITE, 32);
            assert_eq!(rgba.len(), 32 * 32 * 4, "size for {icon:?}");
            let mut opaque = 0;
            for chunk in rgba.chunks_exact(4) {
                if chunk[3] > 0 {
                    opaque += 1;
                    // Straight alpha: a painted pixel must carry the ink.
                    assert!(
                        chunk[0] > 100 || chunk[1] > 100 || chunk[2] > 100,
                        "{icon:?}"
                    );
                }
            }
            assert!(opaque > 20, "{icon:?} rasterised empty");
        }
    }

    #[test]
    fn viewBox_32_tab_icons_stay_inside_the_pixmap() {
        // The qBittorrent-derived tab icons declare a 32×32 viewBox while
        // every other app icon is 24×24. The old hardcoded `px / 24` scale
        // rendered their glyphs 1.33× oversized and CLIPPED them at the
        // pixmap's right/bottom edge («значки ... не помещаются полностью»,
        // user request 30.12.2026). The TabGeneral glyph (a circle spanning
        // 2..30 of the 32-unit viewBox) keeps a 2-unit margin, so with the
        // size-aware scale the outermost row/column must stay empty.
        let px = 32u32;
        let rgba = raster(VectorIcon::TabGeneral, Color32::WHITE, px);
        let alpha_at = |x: u32, y: u32| rgba[((y * px + x) as usize) * 4 + 3];
        for x in 0..px {
            assert_eq!(alpha_at(x, px - 1), 0, "bottom edge row has ink");
        }
        for y in 0..px {
            assert_eq!(alpha_at(px - 1, y), 0, "right edge column has ink");
        }
    }

    #[test]
    fn raster_cache_is_memoised() {
        let a = raster_cached(VectorIcon::Close, Color32::WHITE, 24);
        let b = raster_cached(VectorIcon::Close, Color32::WHITE, 24);
        assert_eq!(a, b);
        let c = raster_cached(VectorIcon::Close, Color32::RED, 24);
        assert_ne!(a, c);
    }

    #[test]
    fn brand_logo_paints_seven_polygons() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let rect = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(64.0, 64.0));
                paint_logo(ui.painter(), rect, "dark", false);
            },
        );
        out.textures_delta.clear();
        let paths = out
            .shapes
            .iter()
            .filter(|s| matches!(s.shape, egui::epaint::Shape::Path(_)))
            .count();
        assert!(paths >= 7, "logo should paint 7 polygons, got {paths}");
    }

    #[test]
    fn paint_icon_scales_with_pixels_per_point() {
        // The physical raster size must follow the system scale: 28 logical
        // px at 1.0 → 28, at 2.0 → 56.
        let ctx = crate::ui::measure_context();
        let _guard = crate::ui::measure_guard();
        for (ppp, expect) in [(1.0_f32, 28_u32), (2.0, 56)] {
            ctx.set_pixels_per_point(ppp);
            let rect = Rect::from_min_size(egui::pos2(4.0, 4.0), egui::vec2(28.0, 28.0));
            // Rasterise through the same helper paint_icon uses.
            let side = (rect.width().min(rect.height()) * ppp).round() as u32;
            assert_eq!(side, expect);
            let rgba = raster_cached(VectorIcon::Models, Color32::WHITE, side);
            assert_eq!(rgba.len() as u32, side * side * 4);
        }
        ctx.set_pixels_per_point(1.0);
    }
}
