//! Tray/window icon generation, a faithful rasterisation of the Python
//! original's `build_svg_icon` SVG logo: seven pointy hexagons (the 64×64
//! viewBox coordinates copied verbatim from its `HEX_POLYGONS`), the exact
//! color/dark/light palettes, the ember gradient center, and the spinning
//! overlay (rotating ring palette + faint ring + bright 110° arc). Status
//! dots and the blue question-mark icon mirror `make_dot_icon` /
//! `make_question_icon`.

/// The six outer + center hexagon polygons in 64×64 SVG coordinates.
const LOGO_POLYGONS: [[(f64, f64); 6]; 7] = [
    // h1 (top)
    [
        (42.27, 3.70),
        (51.52, 9.04),
        (51.52, 19.72),
        (42.27, 25.06),
        (33.02, 19.72),
        (33.02, 9.04),
    ],
    // h2 (upper right)
    [
        (52.55, 21.50),
        (61.80, 26.84),
        (61.80, 37.52),
        (52.55, 42.86),
        (43.30, 37.52),
        (43.30, 26.84),
    ],
    // h3 (lower right)
    [
        (42.27, 39.30),
        (51.52, 44.64),
        (51.52, 55.32),
        (42.27, 60.66),
        (33.02, 55.32),
        (33.02, 44.64),
    ],
    // h4 (lower left)
    [
        (21.73, 39.30),
        (30.98, 44.64),
        (30.98, 55.32),
        (21.73, 60.66),
        (12.48, 55.32),
        (12.48, 44.64),
    ],
    // h5 (upper left)
    [
        (11.45, 21.50),
        (20.70, 26.84),
        (20.70, 37.52),
        (11.45, 42.86),
        (2.20, 37.52),
        (2.20, 26.84),
    ],
    // h6 (top left)
    [
        (21.73, 3.70),
        (30.98, 9.04),
        (30.98, 19.72),
        (21.73, 25.06),
        (12.48, 19.72),
        (12.48, 9.04),
    ],
    // center
    [
        (32.00, 21.50),
        (41.25, 26.84),
        (41.25, 37.52),
        (32.00, 42.86),
        (22.75, 37.52),
        (22.75, 26.84),
    ],
];

/// Center fill: solid colour or the ember linear gradient (color theme idle).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CenterColor {
    Solid(String),
    Ember,
}

/// The seven SVG polygons above, for the vector sidebar logo
/// (`ui::vector_icons`): same geometry, drawn as real polygons at any size.
pub(crate) fn logo_polygon_grid() -> &'static [[(f64, f64); 6]; 7] {
    &LOGO_POLYGONS
}

/// `_ring_colors`: (ring[6], idle_h2, center).
pub(crate) fn ring_colors(
    theme: &str,
    active: bool,
) -> ([&'static str; 6], &'static str, CenterColor) {
    match (theme.trim().to_lowercase().as_str(), active) {
        ("dark", true) => (
            [
                "#F8FAFC", "#CBD5E1", "#94A3B8", "#64748B", "#475569", "#94A3B8",
            ],
            "#94A3B8",
            CenterColor::Solid("#22C55E".into()),
        ),
        ("dark", false) => (
            [
                "#F8FAFC", "#CBD5E1", "#94A3B8", "#64748B", "#475569", "#94A3B8",
            ],
            "#94A3B8",
            CenterColor::Solid("#F59E0B".into()),
        ),
        ("light", true) => (
            [
                "#0F172A", "#334155", "#475569", "#64748B", "#94A3B8", "#334155",
            ],
            "#1E293B",
            CenterColor::Solid("#22C55E".into()),
        ),
        ("light", false) => (
            [
                "#0F172A", "#334155", "#475569", "#64748B", "#94A3B8", "#334155",
            ],
            "#1E293B",
            CenterColor::Solid("#EA580C".into()),
        ),
        (_, true) => (
            [
                "#FFC566", "#F59E0B", "#F2662B", "#C9461C", "#475569", "#2C353E",
            ],
            "#222A31",
            CenterColor::Solid("#22C55E".into()),
        ),
        _ => (
            [
                "#FFC566", "#F59E0B", "#F2662B", "#C9461C", "#475569", "#2C353E",
            ],
            "#222A31",
            CenterColor::Ember,
        ),
    }
}

/// Polygon fill colours h1..h6 + center (static/spinning palette rules from
/// `build_svg_icon`). Exposed for unit tests.
pub(crate) fn logo_palette(
    theme: &str,
    active: bool,
    spinning: bool,
    spin_step: u32,
) -> ([String; 6], CenterColor) {
    let (ring, idle_h2, center) = ring_colors(theme, active);
    let mode_color = matches!(theme.trim().to_lowercase().as_str(), "" | "color");
    if spinning {
        let shift = (spin_step % 6) as usize;
        let mut rotated: [String; 6] = std::array::from_fn(|i| ring[(i + shift) % 6].to_string());
        // rotated is ring[shift:] + ring[:shift] (already offset by shift).
        if shift == 0 {
            rotated = std::array::from_fn(|i| ring[i].to_string());
        }
        return (rotated, center);
    }
    let cols: [String; 6] = std::array::from_fn(|i| {
        let c = match i {
            // h1
            0 => {
                if mode_color {
                    ring[4]
                } else {
                    ring[1]
                }
            }
            // h2 = idle_h2
            1 => idle_h2,
            // h3
            2 => {
                if mode_color {
                    ring[4]
                } else {
                    ring[1]
                }
            }
            // h4
            3 => {
                if mode_color {
                    ring[5]
                } else {
                    ring[2]
                }
            }
            // h5
            4 => {
                if mode_color {
                    ring[3]
                } else {
                    ring[0]
                }
            }
            // h6
            _ => {
                if mode_color {
                    ring[4]
                } else {
                    ring[1]
                }
            }
        }
        .to_string();
        c
    });
    (cols, center)
}

fn parse_hex(color: &str) -> (u8, u8, u8) {
    let c = color.trim().trim_start_matches('#');
    u32::from_str_radix(c, 16)
        .map(|v| {
            (
                ((v >> 16) & 0xFF) as u8,
                ((v >> 8) & 0xFF) as u8,
                (v & 0xFF) as u8,
            )
        })
        .unwrap_or((128, 128, 128))
}

fn point_in_poly(x: f64, y: f64, poly: &[(f64, f64)]) -> bool {
    let n = poly.len();
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Straight-alpha source-over of an opaque/premultiplied colour with coverage
/// and opacity into the straight-alpha RGBA buffer at (ix, iy).
fn blend_over(buf: &mut [u8], size: u32, ix: u32, iy: u32, rgb: (f32, f32, f32), a: f32) {
    if a <= 0.0 {
        return;
    }
    let a = a.clamp(0.0, 1.0);
    let idx = ((iy * size + ix) * 4) as usize;
    let da = buf[idx + 3] as f32 / 255.0;
    let out_a = a + da * (1.0 - a);
    if out_a <= 1e-6 {
        return;
    }
    let inv = 1.0 / out_a;
    for (c, f) in [(0, rgb.0), (1, rgb.1), (2, rgb.2)] {
        let dc = buf[idx + c] as f32 / 255.0;
        let out = f * a + dc * da * (1.0 - a);
        buf[idx + c] = (out * inv).clamp(0.0, 1.0).mul_add(255.0, 0.5) as u8;
    }
    buf[idx + 3] = (out_a * 255.0 + 0.5) as u8;
}

/// Ember gradient colour at pixel (px, py) in SVG viewBox coordinates.
/// Mirrors `<linearGradient x1="0" y1="0" x2="1" y2="1">` in objectBoundingBox:
/// the gradient vector runs from the bbox top-left to bottom-right with stops
/// #FFC566 (0), #F2662B (0.55), #C9461C (1).
fn ember_color(px: f64, py: f64) -> (f32, f32, f32) {
    // Bounding box of the center polygon (22.75..41.25, 21.50..42.86).
    let (minx, maxx, miny, maxy) = (22.75, 41.25, 21.50, 42.86);
    let w = maxx - minx;
    let h = maxy - miny;
    let t = (((px - minx) * w + (py - miny) * h) / (w * w + h * h)).clamp(0.0, 1.0);
    let stops: [f64; 3] = [0.0, 0.55, 1.0];
    let cols = [
        hex_to_f32("#FFC566"),
        hex_to_f32("#F2662B"),
        hex_to_f32("#C9461C"),
    ];
    let (lo, hi) = if t <= stops[1] {
        (0usize, 1usize)
    } else {
        (1usize, 2usize)
    };
    let local = ((t - stops[lo]) / (stops[hi] - stops[lo])).clamp(0.0, 1.0) as f32;
    let lerp = |a: f32, b: f32| a + (b - a) * local;
    (
        lerp(cols[lo].0, cols[hi].0),
        lerp(cols[lo].1, cols[hi].1),
        lerp(cols[lo].2, cols[hi].2),
    )
}

fn hex_to_f32(hex: &str) -> (f32, f32, f32) {
    let (r, g, b) = parse_hex(hex);
    (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
}

/// Rasterise the logo. `viewbox` coordinates are scaled by `size / 64`.
pub(crate) fn render_logo(
    size: u32,
    active: bool,
    theme: &str,
    spinning: bool,
    spin_step: u32,
) -> Vec<u8> {
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let scale = size as f64 / 64.0;
    let (palette, center) = logo_palette(theme, active, spinning, spin_step);
    let mode = theme.trim().to_lowercase();
    for (poly_idx, poly) in LOGO_POLYGONS.iter().enumerate() {
        let solid = if poly_idx == 6 {
            match &center {
                CenterColor::Solid(c) => hex_to_f32(c),
                CenterColor::Ember => (0.0, 0.0, 0.0),
            }
        } else {
            hex_to_f32(&palette[poly_idx])
        };
        let (minx, maxx, miny, maxy) = bounds(poly);
        let x0 = (minx * scale).floor().max(0.0) as u32;
        let x1 = ((maxx * scale).ceil().max(0.0) as u32).min(size);
        let y0 = (miny * scale).floor().max(0.0) as u32;
        let y1 = ((maxy * scale).ceil().max(0.0) as u32).min(size);
        for iy in y0..y1 {
            for ix in x0..x1 {
                // 4×4 supersampling inside the pixel's viewBox footprint for
                // smooth polygon edges (the SVG renderer antialiases them).
                let mut hit = 0u32;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let vx = (ix as f64 + (sx as f64 + 0.5) / 4.0) / scale;
                        let vy = (iy as f64 + (sy as f64 + 0.5) / 4.0) / scale;
                        if point_in_poly(vx, vy, poly) {
                            hit += 1;
                        }
                    }
                }
                let cov = hit as f32 / 16.0;
                if cov > 0.0 {
                    let rgb = if poly_idx == 6 && matches!(center, CenterColor::Ember) {
                        ember_color((ix as f64 + 0.5) / scale, (iy as f64 + 0.5) / scale)
                    } else {
                        solid
                    };
                    blend_over(&mut buf, size, ix, iy, rgb, cov);
                }
            }
        }
    }

    if spinning {
        let ring_stroke = if active {
            "#22C55E"
        } else if mode == "dark" {
            "#F8FAFC"
        } else if mode == "light" {
            "#0F172A"
        } else {
            "#F59E0B"
        };
        let stroke = hex_to_f32(ring_stroke);
        let scale = size as f64 / 64.0;
        // Overlay circle: cx=cy=32, r=14.5, stroke-width 2, opacity 0.28.
        paint_circle_stroke(&mut buf, size, scale, 32.0, 32.0, 14.5, 2.0, 0.28, stroke);
        // Arc: from step*60 - 55 sweeping 110°, r=14.5, stroke 2.6, round caps, opacity 0.95.
        let a1 = ((spin_step % 6) as f64) * 60.0 - 55.0;
        paint_arc_stroke(
            &mut buf, size, scale, 32.0, 32.0, 14.5, a1, 110.0, 2.6, 0.95, stroke,
        );
    }
    buf
}

fn bounds(poly: &[(f64, f64)]) -> (f64, f64, f64, f64) {
    let mut b = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for &(x, y) in poly {
        b.0 = b.0.min(x);
        b.1 = b.1.max(x);
        b.2 = b.2.min(y);
        b.3 = b.3.max(y);
    }
    b
}

fn paint_circle_stroke(
    buf: &mut [u8],
    size: u32,
    scale: f64,
    cx: f64,
    cy: f64,
    r: f64,
    width: f64,
    opacity: f32,
    rgb: (f32, f32, f32),
) {
    let half = width / 2.0;
    let cx_s = cx * scale;
    let cy_s = cy * scale;
    let r_s = r * scale;
    let half_s = half * scale;
    let pad = (r_s + half_s + 1.0).ceil() as u32;
    let x0 = (cx_s as u32).saturating_sub(pad);
    let x1 = ((cx_s as u32) + pad).min(size);
    let y0 = (cy_s as u32).saturating_sub(pad);
    let y1 = ((cy_s as u32) + pad).min(size);
    for iy in y0..y1 {
        for ix in x0..x1 {
            let px = ix as f64 + 0.5 - cx_s;
            let py = iy as f64 + 0.5 - cy_s;
            let d = (px * px + py * py).sqrt();
            let edge = (half_s + 0.5 - (d - r_s).abs()).clamp(0.0, 1.0) as f32;
            blend_over(buf, size, ix, iy, rgb, edge * opacity);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_arc_stroke(
    buf: &mut [u8],
    size: u32,
    scale: f64,
    cx: f64,
    cy: f64,
    r: f64,
    start_deg: f64,
    sweep_deg: f64,
    width: f64,
    opacity: f32,
    rgb: (f32, f32, f32),
) {
    let half = width / 2.0;
    let cx_s = cx * scale;
    let cy_s = cy * scale;
    let r_s = r * scale;
    let half_s = half * scale;
    let a1 = start_deg.to_radians();
    let sweep = sweep_deg.to_radians();
    let p1 = (cx_s + r_s * a1.cos(), cy_s + r_s * a1.sin());
    let p2 = (
        cx_s + r_s * (a1 + sweep).cos(),
        cy_s + r_s * (a1 + sweep).sin(),
    );
    let pad = (r_s + half_s + 2.0).ceil() as u32;
    let x0 = (cx_s as u32).saturating_sub(pad);
    let x1 = ((cx_s as u32) + pad).min(size);
    let y0 = (cy_s as u32).saturating_sub(pad);
    let y1 = ((cy_s as u32) + pad).min(size);
    for iy in y0..y1 {
        for ix in x0..x1 {
            let px = ix as f64 + 0.5;
            let py = iy as f64 + 0.5;
            let vx = px - cx_s;
            let vy = py - cy_s;
            let mut ang = vy.atan2(vx) - a1;
            // Normalize into [0, 2π).
            while ang < 0.0 {
                ang += std::f64::consts::TAU;
            }
            while ang >= std::f64::consts::TAU {
                ang -= std::f64::consts::TAU;
            }
            let d: f64 = if ang <= sweep {
                let dist = (vx * vx + vy * vy).sqrt();
                (dist - r_s).abs()
            } else {
                let d1 = ((px - p1.0).powi(2) + (py - p1.1).powi(2)).sqrt();
                let d2 = ((px - p2.0).powi(2) + (py - p2.1).powi(2)).sqrt();
                d1.min(d2)
            };
            let edge = (half_s + 0.5 - d).clamp(0.0, 1.0) as f32;
            blend_over(buf, size, ix, iy, rgb, edge * opacity);
        }
    }
}

/// `make_tray_badge_icon`: app/tray round badge. `spinning` rotates the ring
/// palette (6 steps) and overlays the faint circle + bright arc.
pub fn make_tray_badge_icon(
    active: bool,
    theme: &str,
    spinning: bool,
    spin_step: u32,
    size: u32,
) -> Vec<u8> {
    render_logo(size, active, theme, spinning, spin_step)
}

/// Static app logo (48-px About icon, dialogs, tray idle state).
pub fn make_logo_icon(size: u32, active: bool, theme: &str) -> Vec<u8> {
    render_logo(size, active, theme, false, 0)
}

/// Fixed standard COLORED app logo PNG used by native KDE dialogs and other
/// places that must show our brand rather than a system placeholder. Unlike
/// `ensure_app_icon_entry`, this file never follows the mono `icon_theme`
/// setting (user request 31.12.2026: Windows/native dialog icons use the
/// standard coloured logo).
pub fn app_icon_color_png() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| crate::paths::home_dir().join(".local/share"));
    let png = base.join("basalt-manager").join("app-icon-color.png");
    if png.is_file() {
        return Some(png);
    }
    let rgba = make_logo_icon(128, false, "color");
    std::fs::create_dir_all(png.parent()?).ok()?;
    let file = std::fs::File::create(&png).ok()?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 128, 128);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&rgba).ok()?;
    Some(png)
}

/// Hidden desktop entry + canonical app logo PNG (`NoDisplay=true`, never
/// visible in the application menu). KDE associates every manager window by
/// `app_id = basalt-manager` with this entry, so the taskbar shows one and the
/// same application icon for every window (modal dialog windows carry a
/// transparent custom toplevel icon to hide the title-bar glyph, yet the
/// panel icon still comes from this entry). Rewritten when the icon theme
/// changes or either file goes missing.
pub fn ensure_app_icon_entry(theme: &str) -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| crate::paths::home_dir().join(".local/share"));
    ensure_app_icon_entry_at(theme, &base)
}

fn ensure_app_icon_entry_at(theme: &str, base: &std::path::Path) -> Option<std::path::PathBuf> {
    let desktop = base.join("applications").join("basalt-manager.desktop");
    let png = base.join("basalt-manager").join("app-icon.png");
    let marker = format!("# theme={theme}");
    let entry_stale = std::fs::read_to_string(&desktop)
        .map(|txt| !txt.contains(&marker) || !txt.contains("Icon="))
        .unwrap_or(true);
    if !entry_stale && png.is_file() {
        return Some(png);
    }
    let size = 128u32;
    let rgba = make_logo_icon(size, false, theme);
    std::fs::create_dir_all(desktop.parent()?).ok()?;
    std::fs::create_dir_all(png.parent()?).ok()?;
    let file = std::fs::File::create(&png).ok()?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), size, size);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&rgba).ok()?;
    drop(writer);
    let desktop_txt = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         NoDisplay=true\n\
         Name=basalt-manager\n\
         Comment=Basalt manager (application icon source)\n\
         Exec=/bin/true\n\
         Terminal=false\n\
         StartupWMClass=basalt-manager\n\
         Icon={}\n\
         {marker}\n",
        png.display()
    );
    std::fs::write(&desktop, desktop_txt).ok()?;
    Some(png)
}

/// Spinning logo for the busy tray animation (120 ms ticks, step % 6).
pub fn make_logo_icon_busy(size: u32, active: bool, spin_step: u32, theme: &str) -> Vec<u8> {
    render_logo(size, active, theme, true, spin_step)
}

/// `make_dot_icon`: the menu status dot (circle radius 0.34×size).
pub fn make_dot_icon(size: u32, color: &str) -> Vec<u8> {
    let mut g = Glyph::with_color(size, parse_hex(color));
    let c = size as f64 / 2.0;
    g.fill_circle(c, c, size as f64 * 0.34);
    g.rgba
}

/// Tray-menu status toggle switch: rounded pill track with a knob on the
/// right when active and on the left when inactive. The colours come from
/// the caller (theme palette / system accent — no hardcoded status palette
/// inside): `track` paints the pill, `knob` the dot.
pub fn make_toggle_icon(
    size: u32,
    active: bool,
    track: (u8, u8, u8),
    knob: (u8, u8, u8),
) -> Vec<u8> {
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let s = size as f64;
    let norm = |c: (u8, u8, u8)| (c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0);
    let (tr, tg, tb) = norm(track);
    let (wr, wg, wb) = norm(knob);
    // Track: horizontally centered pill, 0.84×width, height 0.46×width.
    let tw = s * 0.84;
    let th = s * 0.46;
    let tx = (s - tw) / 2.0;
    let track_r = th / 2.0;
    let tcx = s / 2.0;
    let tcy = s / 2.0;
    // Knob: 0.36×track height, centred vertically; right side when active.
    let kr = th * 0.36;
    let kcy = tcy;
    let kcx = if active {
        tx + tw - track_r
    } else {
        tx + track_r
    };
    for iy in 0..size {
        for ix in 0..size {
            let px = ix as f64;
            let py = iy as f64;
            // Track coverage (rounded-rect SDF, 3×3 subsamples).
            let mut track_hit = 0u32;
            let mut knob_hit = 0u32;
            for sy in 0..3 {
                for sx in 0..3 {
                    let x = px + (sx as f64 + 0.5) / 3.0;
                    let y = py + (sy as f64 + 0.5) / 3.0;
                    let qx = (x - tcx).abs() - (tw / 2.0 - track_r);
                    let qy = (y - tcy).abs() - (th / 2.0 - track_r);
                    let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.min(0.0).max(qy.min(0.0)) - track_r;
                    if d <= 0.0 {
                        track_hit += 1;
                    }
                    if (x - kcx).powi(2) + (y - kcy).powi(2) <= kr * kr {
                        knob_hit += 1;
                    }
                }
            }
            if track_hit > 0 {
                blend_over(&mut buf, size, ix, iy, (tr, tg, tb), track_hit as f32 / 9.0);
            }
            if knob_hit > 0 {
                blend_over(&mut buf, size, ix, iy, (wr, wg, wb), knob_hit as f32 / 9.0);
            }
        }
    }
    buf
}

/// `make_question_icon`: blue rounded square (#3B82F6) with a bold white `?`.
/// Used for question dialogs (update prompt) so Wayland never shows a default
/// application icon.
pub fn make_question_icon(size: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let s = size as f64;
    let margin = s * 0.06;
    let radius = s * 0.2;
    let (br, bg, bb) = hex_to_f32("#3B82F6");
    let rect = (margin, margin, s - 2.0 * margin, s - 2.0 * margin);
    for iy in 0..size {
        for ix in 0..size {
            let px = ix as f64 + 0.5;
            let py = iy as f64 + 0.5;
            // Rounded-rect SDF coverage via 3×3 subsamples.
            let mut hit = 0u32;
            for sy in 0..3 {
                for sx in 0..3 {
                    let x = px + (sx as f64 - 1.0) / 3.0 * 0.5;
                    let y = py + (sy as f64 - 1.0) / 3.0 * 0.5;
                    let cx = rect.0 + rect.2 / 2.0;
                    let cy = rect.1 + rect.3 / 2.0;
                    let qx = (x - cx).abs() - (rect.2 / 2.0 - radius);
                    let qy = (y - cy).abs() - (rect.3 / 2.0 - radius);
                    let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.min(0.0).max(qy.min(0.0)) - radius;
                    if d <= 0.0 {
                        hit += 1;
                    }
                }
            }
            if hit > 0 {
                blend_over(&mut buf, size, ix, iy, (br, bg, bb), hit as f32 / 9.0);
            }
        }
    }
    // Bold white question mark: top arc -> stem -> dot.
    let mut g = Glyph {
        size,
        rgba: buf,
        color: (255, 255, 255),
    };
    question_mark(&mut g, s);
    g.rgba
}

/// Filled circle in `color` with a bold white question mark on top — the
/// dialog reference icon (user request 22.12.2026: a big accent question
/// circle instead of the small blue square).
pub fn make_question_circle_icon(size: u32, color: (u8, u8, u8)) -> Vec<u8> {
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let s = size as f64;
    let (cr, cg, cb) = (
        color.0 as f32 / 255.0,
        color.1 as f32 / 255.0,
        color.2 as f32 / 255.0,
    );
    let r = s * 0.5;
    let cx = s / 2.0;
    let cy = s / 2.0;
    for iy in 0..size {
        for ix in 0..size {
            let mut hit = 0u32;
            for sy in 0..3 {
                for sx in 0..3 {
                    let x = ix as f64 + (sx as f64 + 0.5) / 3.0;
                    let y = iy as f64 + (sy as f64 + 0.5) / 3.0;
                    if (x - cx).powi(2) + (y - cy).powi(2) <= r * r {
                        hit += 1;
                    }
                }
            }
            if hit > 0 {
                blend_over(&mut buf, size, ix, iy, (cr, cg, cb), hit as f32 / 9.0);
            }
        }
    }
    let mut g = Glyph {
        size,
        rgba: buf,
        color: (255, 255, 255),
    };
    question_mark(&mut g, s);
    g.rgba
}

/// Bold white key (bow + shaft + teeth) centred at `s/2` — password dialog.
fn key_mark(g: &mut Glyph, s: f64) {
    let cy = s * 0.5;
    let lw = s * 0.09;
    g.circle(s * 0.36, cy, s * 0.15, lw);
    g.line(s * 0.51, cy, s * 0.76, cy, lw);
    g.line(s * 0.62, cy, s * 0.62, cy + s * 0.12, lw);
    g.line(s * 0.72, cy, s * 0.72, cy + s * 0.10, lw);
}

/// Accent-coloured circle with a white key — password dialog icon (the
/// reference dialog standard, user request 22.12.2026).
pub fn make_key_circle_icon(size: u32, color: (u8, u8, u8)) -> Vec<u8> {
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let s = size as f64;
    let (cr, cg, cb) = (
        color.0 as f32 / 255.0,
        color.1 as f32 / 255.0,
        color.2 as f32 / 255.0,
    );
    let r = s * 0.5;
    let cx = s / 2.0;
    let cy = s / 2.0;
    for iy in 0..size {
        for ix in 0..size {
            let mut hit = 0u32;
            for sy in 0..3 {
                for sx in 0..3 {
                    let x = ix as f64 + (sx as f64 + 0.5) / 3.0;
                    let y = iy as f64 + (sy as f64 + 0.5) / 3.0;
                    if (x - cx).powi(2) + (y - cy).powi(2) <= r * r {
                        hit += 1;
                    }
                }
            }
            if hit > 0 {
                blend_over(&mut buf, size, ix, iy, (cr, cg, cb), hit as f32 / 9.0);
            }
        }
    }
    let mut g = Glyph {
        size,
        rgba: buf,
        color: (255, 255, 255),
    };
    key_mark(&mut g, s);
    g.rgba
}

/// Bold padlock (shackle arc + filled body) centred at `s/2` — the KDE
/// polkit-style authentication mark (user request 22.12.2026: the password
/// dialog mirrors the system authentication dialog).
fn lock_mark(g: &mut Glyph, s: f64) {
    let lw = s * 0.085;
    // Shackle: half arc from the body's left shoulder over the top to the
    // right shoulder (points sampled like the question-mark loop).
    let cx = s * 0.5;
    let sh_cy = s * 0.42;
    let r = s * 0.16;
    let mut pts = Vec::new();
    for i in 0..=20 {
        let t = i as f64 / 20.0;
        let deg = 180.0 - 180.0 * t; // left (180°) over the top to right (0°)
        let rad = deg.to_radians();
        pts.push((cx + r * rad.cos(), sh_cy - r * rad.sin()));
    }
    g.polyline(&pts, lw);
    // Body: solid rounded rectangle under the shackle (outline stroke rounds
    // the corners, the inset fill keeps the interior solid).
    let bw = s * 0.44;
    let bh = s * 0.32;
    g.round_rect(cx - bw / 2.0, sh_cy, bw, bh, s * 0.07, lw);
    g.fill_rect(cx - bw / 2.0 + lw, sh_cy + lw, bw - 2.0 * lw, bh - 2.0 * lw);
}

/// Eye outline (almond: two shallow arcs) + filled pupil; `slashed` adds a
/// diagonal strike-through (the password-visible state of the toggle).
fn eye_mark(g: &mut Glyph, s: f64, lw: f64, slashed: bool) {
    let cx = s / 2.0;
    let cy = s / 2.0;
    let rx = s * 0.30;
    let ry = s * 0.18;
    let mut upper = Vec::new();
    let mut lower = Vec::new();
    for i in 0..=16 {
        let t = i as f64 / 16.0;
        let x = cx - rx + 2.0 * rx * t;
        let bulge = (t * std::f64::consts::PI).sin();
        upper.push((x, cy - ry * bulge));
        lower.push((x, cy + ry * bulge));
    }
    g.polyline(&upper, lw);
    g.polyline(&lower, lw);
    g.fill_circle(cx, cy, s * 0.085);
    if slashed {
        let d = s * 0.05;
        g.line(cx - rx - d, cy + ry + d, cx + rx + d, cy - ry - d, lw);
    }
}

/// Neutral circle with a bold white padlock — password dialog body badge
/// (colours come from the caller: theme grey disc + white mark).
pub fn make_lock_circle_icon(size: u32, fill: (u8, u8, u8), glyph: (u8, u8, u8)) -> Vec<u8> {
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let s = size as f64;
    let (cr, cg, cb) = (
        fill.0 as f32 / 255.0,
        fill.1 as f32 / 255.0,
        fill.2 as f32 / 255.0,
    );
    let r = s * 0.5;
    let cx = s / 2.0;
    let cy = s / 2.0;
    for iy in 0..size {
        for ix in 0..size {
            let mut hit = 0u32;
            for sy in 0..3 {
                for sx in 0..3 {
                    let x = ix as f64 + (sx as f64 + 0.5) / 3.0;
                    let y = iy as f64 + (sy as f64 + 0.5) / 3.0;
                    if (x - cx).powi(2) + (y - cy).powi(2) <= r * r {
                        hit += 1;
                    }
                }
            }
            if hit > 0 {
                blend_over(&mut buf, size, ix, iy, (cr, cg, cb), hit as f32 / 9.0);
            }
        }
    }
    let mut g = Glyph {
        size,
        rgba: buf,
        color: glyph,
    };
    lock_mark(&mut g, s);
    g.rgba
}

/// Bold white question mark (top arc -> hook -> stem -> dot) centred at `s/2`.
fn question_mark(g: &mut Glyph, s: f64) {
    let cx = s / 2.0;
    let cy = s / 2.0;
    let sw = s * 0.095;
    // Top loop arc (center slightly above middle, radius ~0.19s).
    let loop_cy = cy - s * 0.07;
    let r = s * 0.185;
    let mut pts = Vec::new();
    for i in 0..=28 {
        let t = i as f64 / 28.0;
        // from 200° (left) clockwise over the top to ~52° (lower right).
        let deg = 200.0 + (412.0 - 200.0) * t;
        let rad = deg.to_radians();
        pts.push((cx + r * rad.cos(), loop_cy + r * rad.sin()));
    }
    // Hook down to the stem.
    let start = *pts.last().unwrap_or(&(cx, cy));
    let stem_top = (cx, cy + s * 0.06);
    let ctrl = (cx + s * 0.02, cy - s * 0.01);
    for i in 1..=12 {
        let t = i as f64 / 12.0;
        let mt = 1.0 - t;
        let x = mt * mt * start.0 + 2.0 * mt * t * ctrl.0 + t * t * stem_top.0;
        let y = mt * mt * start.1 + 2.0 * mt * t * ctrl.1 + t * t * stem_top.1;
        pts.push((x, y));
    }
    g.polyline(&pts, sw);
    // Short stem.
    g.line(cx, cy + s * 0.05, cx, cy + s * 0.17, sw);
    // Dot.
    g.fill_circle(cx, cy + s * 0.30, s * 0.062);
}

/// Compatibility helper: filled hexagon ("dot"-like glyph) used in early ports.
pub fn make_hex_icon(size: u32, color: &str) -> Vec<u8> {
    let mut g = Glyph::with_color(size, parse_hex(color));
    let mut pts = Vec::new();
    let cx = size as f64 / 2.0;
    let cy = size as f64 / 2.0;
    let r = size as f64 / 2.0 - 1.0;
    for i in 0..6 {
        let angle = std::f64::consts::PI / 180.0 * (60.0 * i as f64);
        pts.push((cx + r * angle.cos(), cy + r * angle.sin()));
    }
    g.fill_poly(&pts);
    g.rgba
}

// --- monochrome menu glyphs (parity with `make_mono_menu_icon`) -------------

/// Tiny RGBA canvas with coverage-based (anti-aliased) drawing, mirroring the
/// original's QPainter strokes (round caps/joins, thin pen).
struct Glyph {
    size: u32,
    rgba: Vec<u8>,
    color: (u8, u8, u8),
}

impl Glyph {
    fn new(size: u32, dark_bg: bool) -> Self {
        // Original: dark glyph on a light palette, light glyph on a dark one.
        let color = if dark_bg {
            (0xF1, 0xF5, 0xF9)
        } else {
            (0x0F, 0x17, 0x2A)
        };
        Self {
            size,
            rgba: vec![0u8; (size * size * 4) as usize],
            color,
        }
    }

    fn with_color(size: u32, color: (u8, u8, u8)) -> Self {
        Self {
            size,
            rgba: vec![0u8; (size * size * 4) as usize],
            color,
        }
    }

    /// Alpha-blend `cov` (0..1) of the glyph colour into pixel (ix, iy).
    fn blend_pix(&mut self, ix: i64, iy: i64, cov: f64) {
        if cov <= 0.0 {
            return;
        }
        let cov = cov.min(1.0);
        if ix < 0 || iy < 0 || ix as u32 >= self.size || iy as u32 >= self.size {
            return;
        }
        let idx = ((iy as u32 * self.size + ix as u32) * 4) as usize;
        let a = (cov * 255.0).round() as u32;
        let da = self.rgba[idx + 3] as u32;
        let na = a + da * (255 - a) / 255;
        if na == 0 {
            return;
        }
        let col = [self.color.0, self.color.1, self.color.2];
        for c in 0..3 {
            let dc = self.rgba[idx + c] as u32;
            // Source-over un-premultiply: num is colour×alpha (×255 scale),
            // na is the combined alpha on the same scale — dividing num by na
            // (WITHOUT an extra ×255) yields the composited un-premultiplied
            // colour. The old `* 255 / na` clamped every covered pixel to 255,
            // i.e. painted all glyphs white — invisible on light themes.
            let mixed = (col[c] as u32 * a + dc * da * (255 - a) / 255) / na;
            self.rgba[idx + c] = mixed.min(255) as u8;
        }
        self.rgba[idx + 3] = na.min(255) as u8;
    }

    /// Distance from point to segment.
    fn seg_dist(px: f64, py: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
        let dx = x2 - x1;
        let dy = y2 - y1;
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 {
            (((px - x1) * dx + (py - y1) * dy) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let qx = x1 + dx * t - px;
        let qy = y1 + dy * t - py;
        (qx * qx + qy * qy).sqrt()
    }

    /// Stroked segment with round caps/joins (pen width `w`).
    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, w: f64) {
        let half = w / 2.0;
        let y0 = (y1.min(y2) - half - 1.0).floor() as i64;
        let y1i = (y1.max(y2) + half + 1.0).ceil() as i64;
        let x0 = (x1.min(x2) - half - 1.0).floor() as i64;
        let x1i = (x1.max(x2) + half + 1.0).ceil() as i64;
        for iy in y0..=y1i {
            for ix in x0..=x1i {
                let d = Self::seg_dist(ix as f64 + 0.5, iy as f64 + 0.5, x1, y1, x2, y2);
                self.blend_pix(ix, iy, (half + 0.5 - d).clamp(0.0, 1.0));
            }
        }
    }

    fn polyline(&mut self, pts: &[(f64, f64)], w: f64) {
        for i in 0..pts.len().saturating_sub(1) {
            self.line(pts[i].0, pts[i].1, pts[i + 1].0, pts[i + 1].1, w);
        }
    }

    /// Stroked circle of radius `r` (pen width `w`).
    fn circle(&mut self, cx: f64, cy: f64, r: f64, w: f64) {
        let half = w / 2.0;
        let y0 = (cy - r - half - 1.0).floor() as i64;
        let y1 = (cy + r + half + 1.0).ceil() as i64;
        let x0 = (cx - r - half - 1.0).floor() as i64;
        let x1 = (cx + r + half + 1.0).ceil() as i64;
        for iy in y0..=y1 {
            for ix in x0..=x1 {
                let px = ix as f64 + 0.5;
                let py = iy as f64 + 0.5;
                let d = (((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r).abs();
                self.blend_pix(ix, iy, (half + 0.5 - d).clamp(0.0, 1.0));
            }
        }
    }

    fn fill_circle(&mut self, cx: f64, cy: f64, r: f64) {
        let y0 = (cy - r - 1.0).floor() as i64;
        let y1 = (cy + r + 1.0).ceil() as i64;
        let x0 = (cx - r - 1.0).floor() as i64;
        let x1 = (cx + r + 1.0).ceil() as i64;
        for iy in y0..=y1 {
            for ix in x0..=x1 {
                let mut cov = 0.0f64;
                for sy in 0..3 {
                    for sx in 0..3 {
                        let px = ix as f64 + (sx as f64 + 0.5) / 3.0;
                        let py = iy as f64 + (sy as f64 + 0.5) / 3.0;
                        if (px - cx).powi(2) + (py - cy).powi(2) <= r * r {
                            cov += 1.0 / 9.0;
                        }
                    }
                }
                self.blend_pix(ix, iy, cov);
            }
        }
    }

    fn round_rect(&mut self, x: f64, y: f64, w: f64, h: f64, r: f64, lw: f64) {
        let half = lw / 2.0;
        let cx = x + w / 2.0;
        let cy = y + h / 2.0;
        let y0 = (y - half - 1.0).floor() as i64;
        let y1 = (y + h + half + 1.0).ceil() as i64;
        let x0 = (x - half - 1.0).floor() as i64;
        let x1 = (x + w + half + 1.0).ceil() as i64;
        for iy in y0..=y1 {
            for ix in x0..=x1 {
                let px = (ix as f64 + 0.5 - cx).abs() - (w / 2.0 - r);
                let py = (iy as f64 + 0.5 - cy).abs() - (h / 2.0 - r);
                let qx = px.max(0.0);
                let qy = py.max(0.0);
                let d = (qx * qx + qy * qy).sqrt() + px.min(0.0).max(qy.min(0.0)) - r;
                self.blend_pix(ix, iy, (half + 0.5 - d.abs()).clamp(0.0, 1.0));
            }
        }
    }

    fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        let y0 = y.floor() as i64;
        let y1 = (y + h).ceil() as i64;
        let x0 = x.floor() as i64;
        let x1 = (x + w).ceil() as i64;
        for iy in y0..=y1 {
            for ix in x0..=x1 {
                let mut cov = 0.0f64;
                for sy in 0..3 {
                    for sx in 0..3 {
                        let px = ix as f64 + (sx as f64 + 0.5) / 3.0;
                        let py = iy as f64 + (sy as f64 + 0.5) / 3.0;
                        if px >= x && px <= x + w && py >= y && py <= y + h {
                            cov += 1.0 / 9.0;
                        }
                    }
                }
                self.blend_pix(ix, iy, cov);
            }
        }
    }

    /// Filled polygon (even-odd, 3x3 subsampled for AA).
    fn fill_poly(&mut self, pts: &[(f64, f64)]) {
        let (min_x, max_x, min_y, max_y) = pts.iter().fold(
            (f64::MAX, f64::MIN, f64::MAX, f64::MIN),
            |(a, b, c, d), (x, y)| (a.min(*x), b.max(*x), c.min(*y), d.max(*y)),
        );
        for iy in (min_y.floor() as i64)..=(max_y.ceil() as i64) {
            for ix in (min_x.floor() as i64)..=(max_x.ceil() as i64) {
                let mut cov = 0.0f64;
                for sy in 0..3 {
                    for sx in 0..3 {
                        let px = ix as f64 + (sx as f64 + 0.5) / 3.0;
                        let py = iy as f64 + (sy as f64 + 0.5) / 3.0;
                        let mut inside = false;
                        let n = pts.len();
                        let mut j = n - 1;
                        for i in 0..n {
                            let (xi, yi) = pts[i];
                            let (xj, yj) = pts[j];
                            if (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi
                            {
                                inside = !inside;
                            }
                            j = i;
                        }
                        if inside {
                            cov += 1.0 / 9.0;
                        }
                    }
                }
                self.blend_pix(ix, iy, cov);
            }
        }
    }
}

// --- rasterisation cache -----------------------------------------------------
//
// Dialog renderers rasterise glyphs/badges/logos EVERY frame (button paints,
// prompt icons, the About logo). The rasterisers are pure functions of a small
// key (kind/size/colour/theme), so a process-wide memo turns the per-frame
// per-pixel loops into a hash lookup — less CPU and less heap churn (user
// request 22.12.2026: memory efficiency). Keys stay bounded: a few dozen
// glyphs × a couple of themes/sizes; entries are 1–16 KB each.

static RGBA_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
> = std::sync::OnceLock::new();

fn rgba_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>> {
    RGBA_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn cached(key: String, make: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    let mut map = rgba_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(hit) = map.get(&key) {
        return hit.clone();
    }
    let made = make();
    map.insert(key, made.clone());
    made
}

/// Cached [`make_mono_menu_icon`].
pub fn cached_mono_menu_icon(kind: &str, size: u32, dark_bg: bool) -> Vec<u8> {
    cached(format!("mono|{kind}|{size}|{dark_bg}"), || {
        make_mono_menu_icon(kind, size, dark_bg)
    })
}

/// Cached [`make_mono_menu_icon_with_color`].
pub fn cached_mono_icon_with_color(kind: &str, size: u32, color: (u8, u8, u8)) -> Vec<u8> {
    cached(
        format!("monoc|{kind}|{size}|{}.{}.{})", color.0, color.1, color.2),
        || make_mono_menu_icon_with_color(kind, size, color),
    )
}

/// Cached [`make_lock_circle_icon`].
pub fn cached_lock_circle_icon(size: u32, fill: (u8, u8, u8), glyph: (u8, u8, u8)) -> Vec<u8> {
    cached(
        format!(
            "lock|{size}|{}.{}.{}`{}.{}.{})",
            fill.0, fill.1, fill.2, glyph.0, glyph.1, glyph.2
        ),
        || make_lock_circle_icon(size, fill, glyph),
    )
}

/// Cached [`make_logo_icon`].
pub fn cached_logo_icon(size: u32, active: bool, theme: &str) -> Vec<u8> {
    cached(format!("logo|{size}|{active}|{theme}"), || {
        make_logo_icon(size, active, theme)
    })
}

/// Monochrome tray-menu glyph (parity with the original's `make_mono_menu_icon`):
/// `kind` ∈ start/stop/logs/monitor/models/engine/settings/about/bolt/torrent/quit.
pub fn make_mono_menu_icon(kind: &str, size: u32, dark_bg: bool) -> Vec<u8> {
    // Legacy palette kept for the tray/menu glyphs (original Qt palette).
    let color = if dark_bg {
        (0xF1, 0xF5, 0xF9)
    } else {
        (0x0F, 0x17, 0x2A)
    };
    make_mono_menu_icon_with_color(kind, size, color)
}

/// Same glyph rasterisation with an explicit RGB colour: callers that derive
/// the colour from the theme's visuals (no hardcoded palette) use this.
pub fn make_mono_menu_icon_with_color(kind: &str, size: u32, color: (u8, u8, u8)) -> Vec<u8> {
    let s = size as f64;
    let lw = (s * 0.08).max(1.4);
    let m = s * 0.18;
    let mut g = Glyph::with_color(size, color);
    match kind {
        "stop" => {
            g.circle(s / 2.0, s / 2.0, s / 2.0 - m, lw);
            let sq = s * 0.24;
            g.fill_rect((s - sq) / 2.0, (s - sq) / 2.0, sq, sq);
        }
        "start" => {
            g.fill_poly(&[
                (s * 0.34, s * 0.26),
                (s * 0.74, s * 0.50),
                (s * 0.34, s * 0.74),
            ]);
        }
        "eject" => {
            // Breeze media-eject (original `icon_eject`): up-pointing triangle
            // above a bar.
            g.fill_poly(&[
                (s * 0.34, s * 0.52),
                (s * 0.66, s * 0.52),
                (s * 0.50, s * 0.26),
            ]);
            let bw = s * 0.32;
            g.fill_rect((s - bw) / 2.0, s * 0.62, bw, s * 0.12);
        }
        "logs" => {
            g.round_rect(s * 0.24, s * 0.16, s * 0.52, s * 0.68, 2.0, lw);
            for y_frac in [0.38, 0.54, 0.70] {
                g.line(s * 0.34, s * y_frac, s * 0.66, s * y_frac, lw);
            }
        }
        "monitor" => {
            g.round_rect(m, m, s - 2.0 * m, s - 2.0 * m, 2.0, lw);
            g.polyline(
                &[
                    (s * 0.24, s * 0.54),
                    (s * 0.38, s * 0.54),
                    (s * 0.46, s * 0.34),
                    (s * 0.56, s * 0.68),
                    (s * 0.64, s * 0.50),
                    (s * 0.76, s * 0.50),
                ],
                lw,
            );
        }
        "models" => {
            for dy in [-s * 0.11, s * 0.11] {
                let w = s * 0.58;
                let h = s * 0.24;
                g.round_rect(s / 2.0 - w / 2.0, s / 2.0 + dy - h / 2.0, w, h, 2.0, lw);
            }
        }
        "engine" => {
            g.round_rect(s * 0.14, s * 0.22, s * 0.72, s * 0.56, 2.5, lw);
            g.polyline(
                &[
                    (s * 0.28, s * 0.40),
                    (s * 0.40, s * 0.50),
                    (s * 0.28, s * 0.60),
                ],
                lw,
            );
            g.line(s * 0.48, s * 0.60, s * 0.66, s * 0.60, lw);
        }
        "settings" => {
            let c = s / 2.0;
            let r_outer = s * 0.26;
            g.circle(c, c, r_outer, lw);
            g.circle(c, c, s * 0.10, lw);
            for deg in (0..360).step_by(60) {
                let rad = (deg as f64).to_radians();
                g.line(
                    c + r_outer * rad.cos(),
                    c + r_outer * rad.sin(),
                    c + (r_outer + s * 0.09) * rad.cos(),
                    c + (r_outer + s * 0.09) * rad.sin(),
                    lw,
                );
            }
        }
        "about" => {
            g.circle(s / 2.0, s / 2.0, s / 2.0 - m, lw);
            g.fill_rect(s * 0.46, s * 0.30, s * 0.08, s * 0.08);
            g.line(s * 0.50, s * 0.45, s * 0.50, s * 0.70, lw);
        }
        "bolt" => {
            g.fill_poly(&[
                (s * 0.55, s * 0.12),
                (s * 0.28, s * 0.56),
                (s * 0.46, s * 0.56),
                (s * 0.40, s * 0.88),
                (s * 0.72, s * 0.44),
                (s * 0.54, s * 0.44),
            ]);
        }
        "torrent" => {
            g.line(s * 0.50, s * 0.12, s * 0.50, s * 0.50, lw);
            g.polyline(
                &[
                    (s * 0.36, s * 0.36),
                    (s * 0.50, s * 0.52),
                    (s * 0.64, s * 0.36),
                ],
                lw,
            );
            for y_frac in [0.70, 0.85] {
                // Cubic wave approximated by a polyline.
                let mut pts = Vec::new();
                for i in 0..=12 {
                    let t = i as f64 / 12.0;
                    let x = s * (0.24 + 0.52 * t);
                    let y = s * y_frac - s * 0.09 * (1.0 - t) * (t - 1.0) * 4.0 * 0.5;
                    pts.push((x, y));
                }
                g.polyline(&pts, lw);
            }
        }
        "quit" => {
            g.round_rect(s * 0.22, s * 0.20, s * 0.42, s * 0.60, 2.0, lw);
            g.line(s * 0.44, s * 0.50, s * 0.78, s * 0.50, lw);
            g.polyline(
                &[
                    (s * 0.64, s * 0.36),
                    (s * 0.78, s * 0.50),
                    (s * 0.64, s * 0.64),
                ],
                lw,
            );
        }
        "refresh" => {
            // Circular arc with a gap + arrowhead at the open end.
            let c = s / 2.0;
            let r = s * 0.30;
            let mut pts = Vec::new();
            let a0 = 40f64;
            let a1 = 320f64;
            for i in 0..=24 {
                let a = (a0 + (a1 - a0) * i as f64 / 24.0).to_radians();
                pts.push((c + r * a.cos(), c + r * a.sin()));
            }
            g.polyline(&pts, lw);
            let tip = pts.last().copied().unwrap_or((c, c - r));
            g.line(tip.0 - s * 0.08, tip.1 - s * 0.06, tip.0, tip.1, lw);
            g.line(tip.0 + s * 0.06, tip.1 - s * 0.08, tip.0, tip.1, lw);
        }
        "download" => {
            g.line(s * 0.50, s * 0.16, s * 0.50, s * 0.60, lw);
            g.polyline(
                &[
                    (s * 0.32, s * 0.44),
                    (s * 0.50, s * 0.62),
                    (s * 0.68, s * 0.44),
                ],
                lw,
            );
            g.line(s * 0.26, s * 0.80, s * 0.74, s * 0.80, lw);
        }
        "trash" => {
            g.line(s * 0.20, s * 0.26, s * 0.80, s * 0.26, lw);
            g.polyline(
                &[
                    (s * 0.40, s * 0.26),
                    (s * 0.40, s * 0.18),
                    (s * 0.60, s * 0.18),
                    (s * 0.60, s * 0.26),
                ],
                lw,
            );
            g.round_rect(s * 0.30, s * 0.26, s * 0.40, s * 0.56, 1.5, lw);
            g.line(s * 0.42, s * 0.36, s * 0.42, s * 0.72, lw);
            g.line(s * 0.58, s * 0.36, s * 0.58, s * 0.72, lw);
        }
        "search" => {
            g.circle(s * 0.44, s * 0.44, s * 0.22, lw);
            g.line(s * 0.60, s * 0.60, s * 0.80, s * 0.80, lw);
        }
        "pencil" => {
            g.line(s * 0.30, s * 0.70, s * 0.68, s * 0.32, lw);
            g.fill_poly(&[
                (s * 0.22, s * 0.78),
                (s * 0.32, s * 0.74),
                (s * 0.26, s * 0.68),
            ]);
        }
        "calculator" => {
            g.round_rect(s * 0.26, s * 0.14, s * 0.48, s * 0.72, 1.5, lw);
            g.line(s * 0.34, s * 0.34, s * 0.66, s * 0.34, lw);
            g.line(s * 0.34, s * 0.52, s * 0.66, s * 0.52, lw);
            g.line(s * 0.34, s * 0.70, s * 0.66, s * 0.70, lw);
        }
        "gauge" => {
            g.circle(s * 0.50, s * 0.50, s * 0.30, lw);
            g.line(s * 0.50, s * 0.50, s * 0.68, s * 0.32, lw);
            g.fill_circle(s * 0.50, s * 0.50, s * 0.05);
        }
        "wand" => {
            g.line(s * 0.24, s * 0.78, s * 0.60, s * 0.40, lw);
            let sc = (s * 0.70, s * 0.28);
            let r = s * 0.12;
            for deg in [0f64, 45.0, 90.0, 135.0] {
                let rad = deg.to_radians();
                g.line(
                    sc.0 - r * rad.cos(),
                    sc.1 - r * rad.sin(),
                    sc.0 + r * rad.cos(),
                    sc.1 + r * rad.sin(),
                    lw,
                );
            }
        }
        "save" => {
            g.round_rect(s * 0.20, s * 0.20, s * 0.60, s * 0.60, 1.0, lw);
            g.round_rect(s * 0.34, s * 0.20, s * 0.32, s * 0.20, 0.5, lw);
            g.round_rect(s * 0.34, s * 0.50, s * 0.32, s * 0.20, 0.5, lw);
        }
        "cancel" => {
            g.line(s * 0.30, s * 0.30, s * 0.70, s * 0.70, lw);
            g.line(s * 0.70, s * 0.30, s * 0.30, s * 0.70, lw);
        }
        "copy" => {
            // Two overlapping rounded rectangles (copy / duplicate icon).
            // The +0.01·s x-shift centres the bbox (0.176…0.804 → 0.186…0.814
            // before/after stroke) on the canvas centre; user report: the HF
            // badge glyph looked crooked.
            g.round_rect(s * 0.35, s * 0.14, s * 0.42, s * 0.48, 1.5, lw);
            g.round_rect(s * 0.23, s * 0.38, s * 0.42, s * 0.48, 1.5, lw);
        }
        "check" => {
            // Dialog button checkmark (Breeze-style affirmative icon).
            g.polyline(
                &[
                    (s * 0.28, s * 0.54),
                    (s * 0.44, s * 0.70),
                    (s * 0.74, s * 0.32),
                ],
                lw,
            );
        }
        "prohibit" => {
            // Circle with a diagonal slash — negative/cancel dialog button.
            let c = s / 2.0;
            g.circle(c, c, s * 0.30, lw);
            let d = s * 0.21;
            g.line(c - d, c - d, c + d, c + d, lw);
        }
        "key" => {
            // Password dialog icon: bow + shaft + teeth.
            let cy = s * 0.5;
            g.circle(s * 0.34, cy, s * 0.16, lw);
            g.line(s * 0.50, cy, s * 0.78, cy, lw);
            g.line(s * 0.62, cy, s * 0.62, cy + s * 0.12, lw);
            g.line(s * 0.72, cy, s * 0.72, cy + s * 0.10, lw);
        }
        "lock" => {
            // Padlock silhouette (title-bar / body badge mark).
            lock_mark(&mut g, s);
        }
        "eye" => {
            // Eye outline + pupil (password visibility toggle).
            eye_mark(&mut g, s, lw, false);
        }
        "eye_off" => {
            // Eye with a slash (password visible state).
            eye_mark(&mut g, s, lw, true);
        }
        "folder" => {
            // Breeze-style folder silhouette (open dialogs / open-folder btn).
            g.polyline(
                &[
                    (s * 0.14, s * 0.30),
                    (s * 0.38, s * 0.30),
                    (s * 0.45, s * 0.22),
                    (s * 0.82, s * 0.22),
                    (s * 0.86, s * 0.30),
                    (s * 0.86, s * 0.74),
                    (s * 0.14, s * 0.74),
                    (s * 0.14, s * 0.30),
                ],
                lw,
            );
        }
        "link" => {
            // Chain link (open-address btn): two interlocking rings joined by
            // a short bar.
            g.circle(s * 0.34, s * 0.50, s * 0.13, lw);
            g.circle(s * 0.66, s * 0.50, s * 0.13, lw);
            g.line(s * 0.42, s * 0.50, s * 0.58, s * 0.50, lw);
        }
        "files" => {
            // Two overlapping documents (Peers/Files tabs).
            g.round_rect(s * 0.22, s * 0.18, s * 0.40, s * 0.60, 1.0, lw);
            g.round_rect(s * 0.40, s * 0.28, s * 0.36, s * 0.54, 1.0, lw);
            g.line(s * 0.22, s * 0.20, s * 0.76, s * 0.20, lw);
        }
        "info" => {
            // Circled information mark (General tab).
            g.circle(s * 0.50, s * 0.50, s * 0.30, lw);
            g.line(s * 0.50, s * 0.44, s * 0.50, s * 0.68, lw);
            g.fill_circle(s * 0.50, s * 0.30, s * 0.05);
        }
        _ => {}
    }
    g.rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_icon_switch_colour_and_knob_side() {
        let px = |rgba: &[u8], x: u32, y: u32| {
            let i = ((y * 24 + x) * 4) as usize;
            (rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3])
        };
        // Colours come from the caller (theme track + accent knob).
        let on = make_toggle_icon(24, true, (34, 197, 94), (76, 80, 137));
        let off = make_toggle_icon(24, false, (113, 113, 122), (255, 255, 255));
        // Active: track exposed on the left, knob on the right.
        let l = px(&on, 5, 12);
        assert!(l.1 > 150 && l.0 < 90, "active track colour: {l:?}");
        let r = px(&on, 18, 12);
        assert!(
            (r.0 as i32 - 76).abs() <= 12 && (r.2 as i32 - 137).abs() <= 12,
            "active knob right with the accent colour: {r:?}"
        );
        // Inactive: knob on the left, track on the right.
        let l = px(&off, 5, 12);
        assert!(
            l.0 > 240 && l.1 > 240 && l.2 > 240,
            "inactive knob left: {l:?}"
        );
        let r = px(&off, 18, 12);
        assert!(
            (r.0 as i32 - 0x71).abs() <= 12 && (r.2 as i32 - 0x7A).abs() <= 12,
            "inactive track gray: {r:?}"
        );
        // Corners stay transparent.
        assert_eq!(px(&on, 0, 0).3, 0);
    }

    #[test]
    fn dialog_glyphs_and_circle_icon() {
        // check / prohibit / key / lock / eye / eye_off rasterise opaque pixels
        // in the requested colour.
        for kind in ["check", "prohibit", "key", "lock", "eye", "eye_off"] {
            let rgba = make_mono_menu_icon_with_color(kind, 24, (35, 38, 41));
            let opaque: Vec<&[u8]> = rgba.chunks(4).filter(|p| p[3] > 128).collect();
            assert!(opaque.len() > 10, "{kind} too faint: {}", opaque.len());
            assert!(
                opaque
                    .iter()
                    .any(|p| p[0] == 35 && p[1] == 38 && p[2] == 41),
                "{kind} missing the requested colour"
            );
        }
        // The slash state must draw more ink than the plain eye.
        let plain = make_mono_menu_icon_with_color("eye", 24, (255, 255, 255));
        let slashed = make_mono_menu_icon_with_color("eye_off", 24, (255, 255, 255));
        let ink = |v: &[u8]| v.chunks(4).filter(|p| p[3] > 128).count();
        assert!(ink(&slashed) > ink(&plain), "eye_off carries the slash");
        // Accent question circle: the disc carries the colour, corners stay clear.
        let rgba = make_question_circle_icon(40, (111, 68, 126));
        let i = ((20 * 40 + 8) * 4) as usize;
        assert_eq!(
            (rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]),
            (111, 68, 126, 255)
        );
        let c = ((2 * 40 + 2) * 4) as usize;
        assert_eq!(rgba[c], 0);
        // Lock badge: grey disc + white mark, corners clear.
        let rgba = make_lock_circle_icon(64, (82, 84, 90), (255, 255, 255));
        let disc = ((32 * 64 + 10) * 4) as usize;
        assert_eq!(rgba[disc], 82, "disc fill colour");
        let corner = ((2 * 64 + 2) * 4) as usize;
        assert_eq!(rgba[corner], 0);
        let white: Vec<&[u8]> = rgba
            .chunks(4)
            .filter(|p| p[3] > 128 && p[0] == 255 && p[1] == 255 && p[2] == 255)
            .collect();
        assert!(white.len() > 20, "white lock mark present: {}", white.len());
    }

    #[test]
    fn mono_glyph_with_color_rasterizes_opaque_dark_pixels() {
        let rgba = make_mono_menu_icon_with_color("copy", 16, (35, 38, 41));
        let opaque: Vec<&[u8]> = rgba.chunks(4).filter(|p| p[3] > 128).collect();
        assert!(opaque.len() > 20, "glyph too faint: {}", opaque.len());
        // Covered pixels must carry the requested colour (the old composite
        // math clamped them to white — the light-theme invisibility bug).
        assert!(
            opaque
                .iter()
                .any(|p| p[0] == 35 && p[1] == 38 && p[2] == 41)
        );
    }

    #[test]
    fn busy_logo_has_spin_arc_pixels_idle_does_not() {
        // Original `_current_tray_icon` spinning overlay: background ring +
        // arc stroke (ring_stroke colour per theme/active). The idle logo has
        // none of those pixels.
        let idle = make_logo_icon(64, false, "color");
        let busy = make_logo_icon_busy(64, false, 0, "color");
        let arc = [0xF5, 0x9E, 0x0B]; // ring_stroke for the "color" theme
        let count = |rgba: &Vec<u8>| {
            rgba.chunks(4)
                .filter(|p| {
                    p[3] > 200
                        && (p[0] as i32 - arc[0]).abs() <= 6
                        && (p[1] as i32 - arc[1]).abs() <= 6
                        && (p[2] as i32 - arc[2]).abs() <= 6
                })
                .count()
        };
        let idle_n = count(&idle);
        let busy_n = count(&busy);
        assert!(busy_n > 50, "busy logo missing spin arc: {busy_n}");
        assert_eq!(idle_n, 0, "idle logo must not paint the arc");
    }

    #[test]
    fn mono_glyph_copy_is_centered_in_canvas() {
        for size in [16u32, 32] {
            let rgba = make_mono_menu_icon_with_color("copy", size, (35, 38, 41));
            let mut minx = i32::MAX;
            let mut maxx = i32::MIN;
            let mut miny = i32::MAX;
            let mut maxy = i32::MIN;
            for (i, p) in rgba.chunks(4).enumerate() {
                if p[3] > 8 {
                    let x = (i as u32 / size) as i32;
                    let y = (i as u32 % size) as i32;
                    minx = minx.min(x);
                    maxx = maxx.max(x);
                    miny = miny.min(y);
                    maxy = maxy.max(y);
                }
            }
            let c = (size as f64 - 1.0) / 2.0;
            let cx = (minx + maxx) as f64 / 2.0;
            let cy = (miny + maxy) as f64 / 2.0;
            assert!(
                (cx - c).abs() <= 1.0,
                "copy glyph off-centre x: {cx} vs {c} (size {size})"
            );
            assert!(
                (cy - c).abs() <= 1.0,
                "copy glyph off-centre y: {cy} vs {c} (size {size})"
            );
        }
    }

    #[test]
    fn busy_icon_has_correct_size() {
        let rgba = make_logo_icon_busy(64, true, 0, "color");
        assert_eq!(rgba.len(), 64 * 64 * 4);
    }

    #[test]
    fn busy_icon_differs_by_spin_step() {
        let a = make_logo_icon_busy(64, false, 0, "color");
        let b = make_logo_icon_busy(64, false, 3, "color");
        assert_ne!(a, b, "different spin steps should move the dot");
    }

    #[test]
    fn busy_icon_differs_from_static() {
        let static_icon = make_logo_icon(64, true, "color");
        let busy = make_logo_icon_busy(64, true, 0, "color");
        assert_ne!(static_icon, busy, "busy icon adds the orbiting dot");
    }

    #[test]
    fn logo_theme_changes_palette() {
        let dark = make_logo_icon(64, false, "dark");
        let light = make_logo_icon(64, false, "light");
        assert_ne!(dark, light, "themes use different ring palettes");
    }

    #[test]
    fn mono_menu_glyphs_have_content() {
        for kind in [
            "start", "stop", "logs", "monitor", "models", "engine", "settings", "about", "bolt",
            "torrent", "quit", "eject",
        ] {
            let rgba = make_mono_menu_icon(kind, 20, false);
            assert_eq!(rgba.len(), 20 * 20 * 4);
            let painted = rgba.chunks(4).any(|p| p[3] > 0);
            assert!(painted, "glyph {kind} should paint something");
        }
    }

    #[test]
    fn rgba_cache_matches_fresh_rasterisation() {
        // The cache must return identical pixels for identical keys (a wrong
        // cache key would mix palettes/glyphs between dialogs).
        assert_eq!(
            cached_mono_menu_icon("check", 16, true),
            make_mono_menu_icon("check", 16, true)
        );
        assert_eq!(
            cached_mono_menu_icon("check", 16, true),
            cached_mono_menu_icon("check", 16, true)
        );
        assert_ne!(
            cached_mono_icon_with_color("eye", 18, (10, 20, 30)),
            cached_mono_icon_with_color("eye_off", 18, (10, 20, 30))
        );
        assert_eq!(
            cached_lock_circle_icon(64, (82, 84, 90), (255, 255, 255)),
            make_lock_circle_icon(64, (82, 84, 90), (255, 255, 255))
        );
        assert_eq!(
            cached_logo_icon(48, false, "color"),
            make_logo_icon(48, false, "color")
        );
    }

    #[test]
    fn canonical_app_icon_entry_is_shared_by_all_windows() {
        // Every window uses `active=false` (counter-clockwise/steady brand
        // palette); no window icon is recoloured by engine status. The hidden
        // desktop entry carries exactly that PNG so KWin's taskbar icon is the
        // same for every window (including modal dialogs whose title-bar
        // custom icon is transparent).
        let base = std::env::temp_dir().join(format!("bm-app-icon-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let png = ensure_app_icon_entry_at("dark", &base).expect("icon entry");
        assert!(png.ends_with("basalt-manager/app-icon.png"));
        assert!(png.is_file());
        let desktop =
            std::fs::read_to_string(base.join("applications/basalt-manager.desktop")).unwrap();
        assert!(desktop.contains("NoDisplay=true"));
        assert!(desktop.contains("StartupWMClass=basalt-manager"));
        assert!(desktop.contains(&format!("Icon={}", png.display())));
        assert!(desktop.contains("# theme=dark"));
        // Second call hits the cache (same path, no rewrite required).
        assert_eq!(ensure_app_icon_entry_at("dark", &base), Some(png.clone()));
        // Changing the theme rewrites the canonical PNG.
        let png_light = ensure_app_icon_entry_at("light", &base).expect("light icon");
        assert_eq!(png_light, png);
        let desktop_light =
            std::fs::read_to_string(base.join("applications/basalt-manager.desktop")).unwrap();
        assert!(desktop_light.contains("# theme=light"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
