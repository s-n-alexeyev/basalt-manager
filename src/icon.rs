//! Tray/window icon generation. The original builds an SVG hexagon-ring logo
//! and simple status dots; here we rasterise equivalent icons straight into
//! RGBA buffers for `tray_icon::Icon`.

/// A hexagon vertex ring (flat-top) around (cx, cy) with circumradius r.
fn hexagon_vertices(cx: f64, cy: f64, r: f64) -> Vec<(f64, f64)> {
    let mut pts = Vec::with_capacity(6);
    for i in 0..6 {
        // Flat-top hexagon: vertices at 0°, 60°, … (pointy left/right).
        let angle = std::f64::consts::PI / 180.0 * (60.0 * i as f64);
        pts.push((cx + r * angle.cos(), cy + r * angle.sin()));
    }
    pts
}

/// Convex-polygon inside test (all cross products share a sign).
fn point_in_convex(x: f64, y: f64, poly: &[(f64, f64)]) -> bool {
    let n = poly.len();
    let mut sign = 0.0f64;
    for i in 0..n {
        let (x1, y1) = poly[i];
        let (x2, y2) = poly[(i + 1) % n];
        let cross = (x2 - x1) * (y - y1) - (y2 - y1) * (x - x1);
        if cross != 0.0 {
            let s = cross.signum();
            if sign == 0.0 {
                sign = s;
            } else if s != sign {
                return false;
            }
        }
    }
    true
}

fn parse_hex(color: &str) -> (u8, u8, u8) {
    let c = color.trim().trim_start_matches('#');
    u32::from_str_radix(c, 16)
        .map(|v| (((v >> 16) & 0xFF) as u8, ((v >> 8) & 0xFF) as u8, (v & 0xFF) as u8))
        .unwrap_or((128, 128, 128))
}

/// A filled hexagon ("dot"-like status glyph) of the given CSS hex colour.
pub fn make_hex_icon(size: u32, color: &str) -> Vec<u8> {
    let cx = size as f64 / 2.0;
    let cy = size as f64 / 2.0;
    let r = size as f64 / 2.0 - 1.0;
    let outer = hexagon_vertices(cx, cy, r);
    let (cr, cg, cb) = parse_hex(color);
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            if point_in_convex(x as f64 + 0.5, y as f64 + 0.5, &outer) {
                let idx = ((y * size + x) * 4) as usize;
                rgba[idx] = cr;
                rgba[idx + 1] = cg;
                rgba[idx + 2] = cb;
                rgba[idx + 3] = 255;
            }
        }
    }
    rgba
}

/// A hexagon ring (outline) — the app logo. `active` tints it green.
pub fn make_logo_icon(size: u32, active: bool) -> Vec<u8> {
    let cx = size as f64 / 2.0;
    let cy = size as f64 / 2.0;
    let r_out = size as f64 / 2.0 - 1.0;
    let r_in = r_out * 0.62;
    let outer = hexagon_vertices(cx, cy, r_out);
    let inner = hexagon_vertices(cx, cy, r_in);
    let (cr, cg, cb) = if active { (0x22, 0xC5, 0x5E) } else { (0x71, 0x71, 0x7A) };
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let px = x as f64 + 0.5;
            let py = y as f64 + 0.5;
            if point_in_convex(px, py, &outer) && !point_in_convex(px, py, &inner) {
                let idx = ((y * size + x) * 4) as usize;
                rgba[idx] = cr;
                rgba[idx + 1] = cg;
                rgba[idx + 2] = cb;
                rgba[idx + 3] = 255;
            }
        }
    }
    rgba
}

/// Ring colours for the logo by theme (mirrors `_ring_colors`).
pub fn ring_color(theme: &str, active: bool) -> String {
    match theme {
        "light" => if active { "#16A34A" } else { "#52525B" }.to_string(),
        "dark" => if active { "#22C55E" } else { "#A1A1AA" }.to_string(),
        _ => if active { "#22C55E" } else { "#71717A" }.to_string(),
    }
}

/// The logo with a busy indicator: a bright dot orbiting the ring, its angle
/// driven by `spin_step` (one revolution per 12 steps). Used for the animated
/// tray icon while transfers / engine installs are running.
pub fn make_logo_icon_busy(size: u32, active: bool, spin_step: u32) -> Vec<u8> {
    let mut rgba = make_logo_icon(size, active);
    let cx = size as f64 / 2.0;
    let cy = size as f64 / 2.0;
    let r_out = size as f64 / 2.0 - 1.0;
    let r_in = r_out * 0.62;
    let r_orbit = (r_out + r_in) / 2.0;
    let angle = std::f64::consts::TAU * ((spin_step % 12) as f64 / 12.0);
    let dx = cx + r_orbit * angle.cos();
    let dy = cy + r_orbit * angle.sin();
    // Fit the dot inside the ring band so it stays within the icon.
    let dot_r = (r_out - r_in) / 2.5;
    // Bright accent so the dot reads against the ring (green or grey).
    let (cr, cg, cb) = if active { (0xBB, 0xF7, 0xD0) } else { (0xFA, 0xFA, 0xFA) };
    for y in 0..size {
        for x in 0..size {
            let px = x as f64 + 0.5;
            let py = y as f64 + 0.5;
            let d = ((px - dx).powi(2) + (py - dy).powi(2)).sqrt();
            if d <= dot_r {
                let idx = ((y * size + x) * 4) as usize;
                rgba[idx] = cr;
                rgba[idx + 1] = cg;
                rgba[idx + 2] = cb;
                rgba[idx + 3] = 255;
            }
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_icon_has_correct_size() {
        let rgba = make_logo_icon_busy(64, true, 0);
        assert_eq!(rgba.len(), 64 * 64 * 4);
    }

    #[test]
    fn busy_icon_differs_by_spin_step() {
        let a = make_logo_icon_busy(64, false, 0);
        let b = make_logo_icon_busy(64, false, 3);
        assert_ne!(a, b, "different spin steps should move the dot");
    }

    #[test]
    fn busy_icon_differs_from_static() {
        let static_icon = make_logo_icon(64, true);
        let busy = make_logo_icon_busy(64, true, 0);
        assert_ne!(static_icon, busy, "busy icon adds the orbiting dot");
    }
}
