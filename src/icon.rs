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

/// A hexagon ring (outline) — the app logo. `active` tints it green; `theme`
/// selects the palette (mirrors the original's `icon_theme`: color/dark/light).
pub fn make_logo_icon(size: u32, active: bool, theme: &str) -> Vec<u8> {
    let cx = size as f64 / 2.0;
    let cy = size as f64 / 2.0;
    let r_out = size as f64 / 2.0 - 1.0;
    let r_in = r_out * 0.62;
    let outer = hexagon_vertices(cx, cy, r_out);
    let inner = hexagon_vertices(cx, cy, r_in);
    let (cr, cg, cb) = parse_hex(&ring_color(theme, active));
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
pub fn make_logo_icon_busy(size: u32, active: bool, spin_step: u32, theme: &str) -> Vec<u8> {
    let mut rgba = make_logo_icon(size, active, theme);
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
        let color = if dark_bg { (0xF1, 0xF5, 0xF9) } else { (0x0F, 0x17, 0x2A) };
        Self { size, rgba: vec![0u8; (size * size * 4) as usize], color }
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
            let mixed = (col[c] as u32 * a + dc * da * (255 - a) / 255) * 255 / na;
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
                            if (yi > py) != (yj > py)
                                && px < (xj - xi) * (py - yi) / (yj - yi) + xi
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

/// Monochrome tray-menu glyph (parity with the original's `make_mono_menu_icon`):
/// `kind` ∈ start/stop/logs/monitor/models/engine/settings/about/bolt/torrent/quit.
pub fn make_mono_menu_icon(kind: &str, size: u32, dark_bg: bool) -> Vec<u8> {
    let s = size as f64;
    let lw = (s * 0.08).max(1.4);
    let m = s * 0.18;
    let mut g = Glyph::new(size, dark_bg);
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
                &[(s * 0.28, s * 0.40), (s * 0.40, s * 0.50), (s * 0.28, s * 0.60)],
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
                &[(s * 0.36, s * 0.36), (s * 0.50, s * 0.52), (s * 0.64, s * 0.36)],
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
                &[(s * 0.64, s * 0.36), (s * 0.78, s * 0.50), (s * 0.64, s * 0.64)],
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
                &[(s * 0.32, s * 0.44), (s * 0.50, s * 0.62), (s * 0.68, s * 0.44)],
                lw,
            );
            g.line(s * 0.26, s * 0.80, s * 0.74, s * 0.80, lw);
        }
        "trash" => {
            g.line(s * 0.20, s * 0.26, s * 0.80, s * 0.26, lw);
            g.polyline(
                &[(s * 0.40, s * 0.26), (s * 0.40, s * 0.18), (s * 0.60, s * 0.18), (s * 0.60, s * 0.26)],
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
            g.round_rect(s * 0.34, s * 0.14, s * 0.42, s * 0.48, 1.5, lw);
            g.round_rect(s * 0.22, s * 0.38, s * 0.42, s * 0.48, 1.5, lw);
        }
        _ => {}
    }
    g.rgba
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "torrent", "quit",
        ] {
            let rgba = make_mono_menu_icon(kind, 20, false);
            assert_eq!(rgba.len(), 20 * 20 * 4);
            let painted = rgba.chunks(4).any(|p| p[3] > 0);
            assert!(painted, "glyph {kind} should paint something");
        }
    }
}
