//! Vector icons for the v2.0 main window (sidebar pages, cards and actions).
//! Unlike the raster glyphs in `icon.rs` (tray/menu bitmaps), these are real
//! vector paths painted with `egui::Painter` at any size/DPI: crisp lines,
//! rounded joins, fill for solid marks, colours taken from the active theme.

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2};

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
    /// Torrents: upload/download arrows.
    Torrents,
    /// Settings: cog wheel.
    Settings,
    /// About: circled information mark.
    About,
    /// Engine: lightning bolt.
    Engine,
    /// Power / start-stop.
    Power,
    /// Restart / update: circular arrow.
    Restart,
    /// Search: magnifier.
    Search,
    /// Copy: two overlapping sheets.
    Copy,
    /// Check mark.
    Check,
    /// Back: chevron left.
    Back,
    /// Close: cross.
    Close,
    /// GPU chip.
    Gpu,
    /// RAM module.
    Ram,
    /// Disk drive.
    Disk,
    /// Download: arrow down into a tray.
    Download,
    /// Speed / throughput gauge.
    Speed,
    /// Info mark in a circle (same glyph as About, used at small sizes).
    Info,
    /// Sidebar collapse toggle: panel with a chevron towards the edge.
    SidebarCollapse,
    /// Window button: minimize (horizontal bar).
    Minimize,
    /// Window button: maximize (square outline).
    Maximize,
}

impl VectorIcon {
    pub fn page_icon(page: crate::ui::main_window::MainPage) -> Self {
        use crate::ui::main_window::MainPage;
        match page {
            MainPage::Home => VectorIcon::Home,
            MainPage::Models => VectorIcon::Models,
            MainPage::Monitoring => VectorIcon::Monitoring,
            MainPage::Logs => VectorIcon::Logs,
            MainPage::Torrents => VectorIcon::Torrents,
            MainPage::Settings => VectorIcon::Settings,
        }
    }
}

fn p(rect: Rect, x: f32, y: f32) -> Pos2 {
    Pos2::new(
        rect.left() + x / 24.0 * rect.width(),
        rect.top() + y / 24.0 * rect.height(),
    )
}

fn pts(rect: Rect, coords: &[(f32, f32)]) -> Vec<Pos2> {
    coords.iter().map(|&(x, y)| p(rect, x, y)).collect()
}

fn line(painter: &Painter, rect: Rect, coords: &[(f32, f32)], color: Color32, w: f32) {
    painter.add(Shape::line(pts(rect, coords), Stroke::new(w, color)));
}

fn closed(painter: &Painter, rect: Rect, coords: &[(f32, f32)], color: Color32, w: f32) {
    painter.add(Shape::closed_line(pts(rect, coords), Stroke::new(w, color)));
}

fn filled(painter: &Painter, rect: Rect, coords: &[(f32, f32)], color: Color32) {
    painter.add(Shape::Path(egui::epaint::PathShape::convex_polygon(
        pts(rect, coords),
        color,
        Stroke::NONE,
    )));
}

fn circle(painter: &Painter, rect: Rect, cx: f32, cy: f32, r: f32, color: Color32, w: f32) {
    painter.circle_stroke(
        p(rect, cx, cy),
        r / 24.0 * rect.width().min(rect.height()),
        Stroke::new(w, color),
    );
}

fn dot(painter: &Painter, rect: Rect, cx: f32, cy: f32, r: f32, color: Color32) {
    painter.circle_filled(
        p(rect, cx, cy),
        r / 24.0 * rect.width().min(rect.height()),
        color,
    );
}

fn arc_points(
    cx: f32,
    cy: f32,
    r: f32,
    start_deg: f32,
    end_deg: f32,
    steps: usize,
) -> Vec<(f32, f32)> {
    let mut out = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let a = (start_deg + (end_deg - start_deg) * t).to_radians();
        out.push((cx + r * a.cos(), cy + r * a.sin()));
    }
    out
}

/// Paint one vector icon centred in `rect`, at the natural resolution of the
/// rectangle. `color` is the icon ink; `stroke` is the line width in logical
/// pixels (usually 1.6–2.0).
pub fn paint_icon(painter: &Painter, rect: Rect, icon: VectorIcon, color: Color32, stroke: f32) {
    let w = stroke;
    match icon {
        VectorIcon::Home => {
            // Brand hexagon outline + heartbeat trace inside.
            closed(
                painter,
                rect,
                &[
                    (12.0, 2.2),
                    (20.7, 6.6),
                    (20.7, 17.4),
                    (12.0, 21.8),
                    (3.3, 17.4),
                    (3.3, 6.6),
                ],
                color,
                w,
            );
            line(
                painter,
                rect,
                &[
                    (7.0, 12.6),
                    (9.4, 12.6),
                    (11.0, 8.6),
                    (13.0, 15.4),
                    (14.6, 12.6),
                    (17.0, 12.6),
                ],
                color,
                w,
            );
        }
        VectorIcon::Models => {
            // Wireframe cube.
            closed(
                painter,
                rect,
                &[(12.0, 2.5), (21.0, 7.2), (12.0, 11.9), (3.0, 7.2)],
                color,
                w,
            );
            line(painter, rect, &[(3.0, 7.2), (3.0, 16.8)], color, w);
            line(painter, rect, &[(21.0, 7.2), (21.0, 16.8)], color, w);
            line(painter, rect, &[(12.0, 11.9), (12.0, 21.5)], color, w);
            closed(
                painter,
                rect,
                &[(3.0, 16.8), (12.0, 21.5), (21.0, 16.8)],
                color,
                w,
            );
        }
        VectorIcon::Monitoring => {
            line(
                painter,
                rect,
                &[
                    (2.0, 12.5),
                    (6.0, 12.5),
                    (8.2, 6.0),
                    (11.5, 18.0),
                    (14.0, 9.5),
                    (16.2, 12.5),
                    (22.0, 12.5),
                ],
                color,
                w,
            );
        }
        VectorIcon::Logs => {
            closed(
                painter,
                rect,
                &[
                    (6.0, 2.8),
                    (15.0, 2.8),
                    (19.5, 7.3),
                    (19.5, 21.2),
                    (6.0, 21.2),
                ],
                color,
                w,
            );
            line(
                painter,
                rect,
                &[(15.0, 2.8), (15.0, 7.3), (19.5, 7.3)],
                color,
                w,
            );
            line(painter, rect, &[(9.0, 11.2), (16.4, 11.2)], color, w);
            line(painter, rect, &[(9.0, 14.6), (16.4, 14.6)], color, w);
            line(painter, rect, &[(9.0, 18.0), (13.6, 18.0)], color, w);
        }
        VectorIcon::Torrents => {
            // Transfer arrows: upload on the left, download on the right.
            line(painter, rect, &[(8.2, 20.0), (8.2, 4.0)], color, w);
            closed(
                painter,
                rect,
                &[(4.6, 7.6), (8.2, 3.5), (11.8, 7.6)],
                color,
                w,
            );
            line(painter, rect, &[(15.8, 4.0), (15.8, 20.0)], color, w);
            closed(
                painter,
                rect,
                &[(12.2, 16.4), (15.8, 20.5), (19.4, 16.4)],
                color,
                w,
            );
        }
        VectorIcon::Settings => {
            // Cog wheel: 8 teeth polygon + centre hole.
            let cx = 12.0;
            let cy = 12.0;
            let mut poly: Vec<(f32, f32)> = Vec::new();
            for tooth in 0..8 {
                let base = tooth as f32 * 45.0 - 90.0;
                for (off, r) in [(-11.5, 7.4), (-6.5, 9.6), (6.5, 9.6), (11.5, 7.4)] {
                    let a = (base + off).to_radians();
                    poly.push((cx + r * a.cos(), cy + r * a.sin()));
                }
            }
            closed(painter, rect, &poly, color, w);
            circle(painter, rect, 12.0, 12.0, 2.9, color, w);
        }
        VectorIcon::About | VectorIcon::Info => {
            circle(painter, rect, 12.0, 12.0, 9.2, color, w);
            line(painter, rect, &[(12.0, 11.0), (12.0, 17.0)], color, w);
            dot(painter, rect, 12.0, 7.4, 1.15, color);
        }
        VectorIcon::Engine => {
            filled(
                painter,
                rect,
                &[
                    (13.5, 1.8),
                    (4.8, 13.2),
                    (10.2, 13.2),
                    (9.6, 22.2),
                    (19.2, 10.0),
                    (13.4, 10.0),
                ],
                color,
            );
        }
        VectorIcon::Power => {
            let arc = arc_points(12.0, 12.5, 7.6, -60.0, 240.0, 34);
            line(painter, rect, &arc, color, w);
            line(painter, rect, &[(12.0, 3.0), (12.0, 11.5)], color, w);
        }
        VectorIcon::Restart => {
            // Circular arrow: open ring with an arrowhead at the end.
            let arc = arc_points(12.0, 12.0, 8.2, 35.0, 325.0, 40);
            line(painter, rect, &arc, color, w);
            closed(
                painter,
                rect,
                &[(15.0, 4.0), (18.6, 8.0), (13.4, 9.0)],
                color,
                w,
            );
        }
        VectorIcon::Search => {
            circle(painter, rect, 10.2, 10.2, 6.4, color, w);
            line(painter, rect, &[(15.2, 15.2), (20.4, 20.4)], color, w);
        }
        VectorIcon::Copy => {
            // Back sheet (L shape) and front rounded rectangle.
            poly_stroke(
                painter,
                rect,
                &[(9.0, 5.0), (19.2, 5.0), (19.2, 15.2), (16.6, 15.2)],
                color,
                w,
            );
            poly_stroke(
                painter,
                rect,
                &[(19.2, 19.2), (9.0, 19.2), (9.0, 9.0), (11.6, 9.0)],
                color,
                w,
            );
            // Fill the L-shaped sheets in outline form via an extra stroke rect.
            painter.rect_stroke(
                Rect::from_min_max(p(rect, 9.0, 9.0), p(rect, 19.2, 19.2)),
                egui::CornerRadius::same(1),
                Stroke::new(w, color),
                egui::StrokeKind::Inside,
            );
            // Back sheet's hidden corner is implied; draw the visible top-right
            // frame segment to make the copy glyph read as two sheets.
            painter.line_segment(
                [p(rect, 9.0, 5.0), p(rect, 19.2, 5.0)],
                Stroke::new(w, color),
            );
        }
        VectorIcon::Check => {
            line(
                painter,
                rect,
                &[(4.5, 12.5), (9.8, 17.8), (19.5, 6.6)],
                color,
                w,
            );
        }
        VectorIcon::Back => {
            line(
                painter,
                rect,
                &[(15.0, 4.0), (7.0, 12.0), (15.0, 20.0)],
                color,
                w,
            );
        }
        VectorIcon::Close => {
            line(painter, rect, &[(5.0, 5.0), (19.0, 19.0)], color, w);
            line(painter, rect, &[(19.0, 5.0), (5.0, 19.0)], color, w);
        }
        VectorIcon::SidebarCollapse => {
            // Sidebar panel: outline + divider, chevron pointing towards the
            // sidebar edge (collapse).
            painter.rect_stroke(
                Rect::from_min_max(p(rect, 3.0, 3.5), p(rect, 21.0, 20.5)),
                egui::CornerRadius::same(2),
                Stroke::new(w, color),
                egui::StrokeKind::Inside,
            );
            line(painter, rect, &[(9.5, 3.5), (9.5, 20.5)], color, w);
            line(
                painter,
                rect,
                &[(17.5, 9.0), (13.5, 12.0), (17.5, 15.0)],
                color,
                w,
            );
        }
        VectorIcon::Minimize => {
            line(painter, rect, &[(5.5, 12.0), (18.5, 12.0)], color, w);
        }
        VectorIcon::Maximize => {
            painter.rect_stroke(
                Rect::from_min_max(p(rect, 4.5, 4.5), p(rect, 19.5, 19.5)),
                egui::CornerRadius::same(2),
                Stroke::new(w, color),
                egui::StrokeKind::Inside,
            );
        }
        VectorIcon::Gpu => {
            painter.rect_stroke(
                Rect::from_min_max(p(rect, 6.0, 6.0), p(rect, 18.0, 18.0)),
                egui::CornerRadius::same(1),
                Stroke::new(w, color),
                egui::StrokeKind::Inside,
            );
            painter.rect_stroke(
                Rect::from_min_max(p(rect, 9.2, 9.2), p(rect, 14.8, 14.8)),
                egui::CornerRadius::same(1),
                Stroke::new(w, color),
                egui::StrokeKind::Inside,
            );
            for x in [9.5, 12.0, 14.5] {
                line(painter, rect, &[(x, 2.5), (x, 6.0)], color, w);
                line(painter, rect, &[(x, 18.0), (x, 21.5)], color, w);
            }
            for y in [9.5, 12.0, 14.5] {
                line(painter, rect, &[(2.5, y), (6.0, y)], color, w);
                line(painter, rect, &[(18.0, y), (21.5, y)], color, w);
            }
        }
        VectorIcon::Ram => {
            painter.rect_stroke(
                Rect::from_min_max(p(rect, 3.0, 6.5), p(rect, 21.0, 17.5)),
                egui::CornerRadius::same(1),
                Stroke::new(w, color),
                egui::StrokeKind::Inside,
            );
            painter.rect_stroke(
                Rect::from_min_max(p(rect, 7.0, 9.2), p(rect, 17.0, 14.8)),
                egui::CornerRadius::same(1),
                Stroke::new(w, color),
                egui::StrokeKind::Inside,
            );
            for x in [6.0, 9.5, 12.0, 14.5, 18.0] {
                line(painter, rect, &[(x, 17.5), (x, 21.5)], color, w);
            }
        }
        VectorIcon::Disk => {
            painter.rect_stroke(
                Rect::from_min_max(p(rect, 3.0, 5.0), p(rect, 21.0, 19.0)),
                egui::CornerRadius::same(2),
                Stroke::new(w, color),
                egui::StrokeKind::Inside,
            );
            line(painter, rect, &[(3.5, 13.0), (20.5, 13.0)], color, w);
            circle(painter, rect, 16.5, 16.0, 1.3, color, w);
            line(painter, rect, &[(6.0, 16.0), (12.0, 16.0)], color, w);
        }
        VectorIcon::Download => {
            line(painter, rect, &[(12.0, 3.0), (12.0, 16.0)], color, w);
            closed(
                painter,
                rect,
                &[(7.4, 11.6), (12.0, 16.4), (16.6, 11.6)],
                color,
                w,
            );
            line(painter, rect, &[(4.0, 20.5), (20.0, 20.5)], color, w);
        }
        VectorIcon::Speed => {
            let arc = arc_points(12.0, 14.5, 8.6, -200.0, 20.0, 30);
            line(painter, rect, &arc, color, w);
            line(painter, rect, &[(12.0, 14.5), (16.2, 8.5)], color, w);
            dot(painter, rect, 12.0, 14.5, 1.4, color);
        }
    }
}

fn poly_stroke(painter: &Painter, rect: Rect, coords: &[(f32, f32)], color: Color32, w: f32) {
    line(painter, rect, coords, color, w);
}

/// Paint the app's seven-hexagon logo as true vector polygons (sidebar brand
/// mark): uses the same 64-point SVG geometry and palette as the tray icon.
pub fn paint_logo(painter: &Painter, rect: Rect, theme: &str, active: bool) {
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
    let to_pos = |x: f64, y: f64| -> Pos2 {
        Pos2::new(
            rect.center().x - 32.0 * scale + x as f32 * scale,
            rect.center().y - 32.0 * scale + y as f32 * scale,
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
        let v: Vec<Pos2> = poly.iter().map(|&(x, y)| to_pos(x, y)).collect();
        painter.add(Shape::Path(egui::epaint::PathShape::convex_polygon(
            v,
            color,
            Stroke::NONE,
        )));
    }
}

/// Size helpers for sidebar labels and page headers.
pub fn icon_size_square(size: f32) -> Vec2 {
    Vec2::splat(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_icons() -> [VectorIcon; 24] {
        [
            VectorIcon::Home,
            VectorIcon::Models,
            VectorIcon::Monitoring,
            VectorIcon::Logs,
            VectorIcon::Torrents,
            VectorIcon::Settings,
            VectorIcon::About,
            VectorIcon::Engine,
            VectorIcon::Power,
            VectorIcon::Restart,
            VectorIcon::Search,
            VectorIcon::Copy,
            VectorIcon::Check,
            VectorIcon::Back,
            VectorIcon::Close,
            VectorIcon::Gpu,
            VectorIcon::Ram,
            VectorIcon::Disk,
            VectorIcon::Download,
            VectorIcon::Speed,
            VectorIcon::Info,
            VectorIcon::SidebarCollapse,
            VectorIcon::Minimize,
            VectorIcon::Maximize,
        ]
    }

    #[test]
    fn vector_icons_paint_shapes_for_every_kind() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        for icon in all_icons() {
            let mut count = 0usize;
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 200.0))),
                    ..Default::default()
                },
                |ui| {
                    let rect = Rect::from_min_size(Pos2::new(20.0, 20.0), Vec2::splat(48.0));
                    let before = ui.painter().clone();
                    let _ = before;
                    paint_icon(ui.painter(), rect, icon, Color32::WHITE, 2.0);
                    count += 1;
                },
            );
            let has_shapes = out.shapes.iter().any(|s| {
                matches!(
                    s.shape,
                    egui::epaint::Shape::Path(_)
                        | egui::epaint::Shape::Circle(_)
                        | egui::epaint::Shape::Rect(_)
                        | egui::epaint::Shape::LineSegment { .. }
                )
            });
            assert!(has_shapes, "vector icon {icon:?} painted no shapes");
            assert!(count > 0);
        }
    }

    #[test]
    fn brand_logo_paints_seven_polygons() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                let rect = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::splat(64.0));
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
}
