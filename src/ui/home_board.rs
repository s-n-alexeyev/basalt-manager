//! Overview dashboard in the spirit of basalt's web Console (`serve/web/app.js`):
//! the hero (Decode / Prefill / Experts-hex-map) above a framed tab pane with
//! Requests, Slots and Hardware panes (no Logs here — the Journal page owns
//! the log). Data comes from the full SSE snapshot in
//! [`crate::engine_dashboard::EngineDashboard`].

use std::time::{Duration, Instant};

use egui::epaint::PathShape;
use egui::text::LayoutJob;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, RichText, Sense, Stroke, Ui,
    pos2, vec2,
};

use crate::engine_dashboard::{DashSlot, EngineDashboard, centered_hex_count, centered_hex_radius};
use crate::i18n;
use crate::ui::widgets;

const HERO_GAP: f32 = 24.0;
/// Chart / hero vertical rhythm (logical px): the charts and the expert map
/// all start on this row (web Console shared grid row). Lowered from 132 with
/// the compact hero figure (user request 27.12.2026: the live values were too
/// huge, the hexagon should use the freed top/bottom space).
const CHART_TOP: f32 = 104.0;
/// Hero figure font range (user request 28.12.2026: «поправь масштабирование
/// цифр чтобы они увеличивались или уменьшались от уровня tok/s и VRAM,
/// иначе цифры скачут вверх вниз»): the size follows the VALUE's level, not
/// the active/idle state — faster tok/s and higher VRAM share grow the figure
/// continuously, smaller values shrink it. Active highlighting only changes
/// the colour now, so a figure never jumps size between requests.
const HERO_VALUE_MIN_PX: f32 = 28.0;
const HERO_VALUE_MAX_PX: f32 = 56.0;
/// Fixed glyph baseline (offset from the column top) every hero value sits
/// on: the figure grows/shrinks upward from it, so the unit (`tok/s`), the
/// swatch and the tier label — and the sub-line, legend, charts and expert
/// map — always stay on one level (user request 29.12.2026: «цифры и tok/s
/// на одно уровне»). The value is the typographic baseline, not the galley's
/// descent box; the largest figure (56 px, ascent 52, descent 13) fits
/// caption→baseline with 6 px air, and its descent box reaches y≈84.
const HERO_VALUE_BASE: f32 = 71.0;
/// Constant offset of the sub-line / legend row under the fixed baseline
/// (was `num.bottom() + 2` when the descent box bottom was pinned at 84).
const HERO_SUB_TOP: f32 = 86.0;
/// Heat position of the highlight for a figure that has no rate of its own
/// (Experts): palette-derived, never a hard-coded colour.
const HERO_BUSY_HEAT: f64 = 0.78;
/// Vertical splitter between the hero and the tab pane (user request
/// 27.12.2026: a drag handle like the Models page splitter): the band height,
/// the minimum side and the default hero share of the available height.
const HOME_SPLIT_HANDLE_H: f32 = 12.0;
const HOME_SPLIT_MIN_SIDE: f32 = 200.0;
pub const HOME_HERO_DEFAULT_FRAC: f32 = 0.56;
/// Web Console sparkline window: the newest sample sits at the right edge,
/// missing leading samples stay empty (no line stretched over partial data).
const HIST_SAMPLES: usize = 60;
/// Right column reserved for the axis tick of a hero chart.
const CHART_TICK_W: f32 = 34.0;
/// Height of the band reserved INSIDE a hero chart at its TOP: the axis-tick
/// row plus one row below it for the hover readout (user request
/// 27.12.2026: «временная информация перекрывает данные» + «под цифрами 400,
/// на этом уровне»). The readout never leaves the chart and never lands on
/// the hero's static rows nor over the speed line.
const HOVER_READOUT_H: f32 = 30.0;
/// Vertical offset of the hover readout inside that band: one row below the
/// axis-tick digits (the tick glyph row is ~13 px tall).
const HOVER_READOUT_ROW: f32 = 15.0;

fn mix(a: Color32, b: Color32, t: f64) -> Color32 {
    let f = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * f).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

fn tr_args(key: &str, args: &[(&str, String)]) -> String {
    let refs: Vec<(&str, &str)> = args.iter().map(|(k, v)| (*k, v.as_str())).collect();
    i18n::tr_f(key, &refs)
}

/// Theme-aware data palette: expert tiers follow basalt's web console palette
/// (`--t-vram` gray, `--t-peer` violet, `--t-cpu` slate) with darker
/// light-theme variants so they stay visible on the light pane. SSD uses the
/// console's neutral outlined cell instead of an invented fill colour. Heat is
/// drawn in the app accent, never a hard-coded theme colour.
struct BoardPalette {
    accent: Color32,
    weak: Color32,
    text: Color32,
    strong: Color32,
    bg: Color32,
    /// Recessed tone behind the hex map (dark `page_fill` / light window tone).
    page_bg: Color32,
    outline: Color32,
    tiers: [Color32; 4],
    heat: [Color32; 6],
}

fn palette(ui: &Ui) -> BoardPalette {
    let t = &crate::ui::theme::current(ui).tokens;
    let bg = t.pane.into();
    let page_bg = t.ssd_fill.into();
    BoardPalette {
        accent: t.accent.into(),
        weak: t.weak_text.into(),
        text: t.text.into(),
        strong: t.strong_text.into(),
        bg,
        page_bg,
        outline: t.ssd_outline.into(),
        tiers: [
            t.tier_vram.into(),
            t.tier_peer.into(),
            t.tier_cpu.into(),
            t.ssd_fill.into(),
        ],
        heat: [
            t.heat_0.into(),
            t.heat_1.into(),
            t.heat_2.into(),
            t.heat_3.into(),
            t.heat_4.into(),
            t.heat_5.into(),
        ],
    }
}

/// Ember heat ramp of the web Console (`heatAt`), built from the app accent
/// instead of a hard-coded brand colour: dark slate → accent → bright gold-ish
/// light, so the routing glow follows the system accent like every other
/// surface while keeping the Console's colour progression.
fn heat_color(t: f64, pal: &BoardPalette) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let positions = [0.0, 0.30, 0.48, 0.64, 0.82, 1.0];
    for pair in positions.windows(2) {
        let (a0, c0) = (pair[0], pair[1]);
        if t <= c0 {
            let f = if c0 == a0 { 0.0 } else { (t - a0) / (c0 - a0) };
            let index = positions
                .iter()
                .position(|x| *x == a0)
                .unwrap_or(0)
                .min(pal.heat.len() - 2);
            return mix(pal.heat[index], pal.heat[index + 1], f);
        }
    }
    pal.heat[5]
}

/// Console `heatTop` + clamped ratio: live decode/prefill figures take the
/// heat colour (minimum 0.56 keeps the live number clearly warmer than idle).
fn rate_heat_t(rate: f64, best: Option<f64>) -> f64 {
    let top = ((rate.max(best.unwrap_or(0.0)) * 1.1 / 100.0).ceil() * 100.0).max(400.0);
    (rate / top).clamp(0.0, 1.0).max(0.56)
}

/// True while the engine is actually working (generating / reading / a busy
/// slot): the hero figures are big and highlighted in this state, small and
/// plain otherwise (user request 27.12.2026).
pub fn board_busy(d: &EngineDashboard) -> bool {
    let s = d.live.state.to_ascii_lowercase();
    s == "generating" || s == "reading" || d.slots.iter().any(|s| s.is_processing)
}

/// True while the engine is actively serving a request that touches experts
/// (decoding, or a busy non-prefill slot). Prefill and idle are NOT serving:
/// there the matrix has no live lookups, so a placeholder animation runs
/// (user complaint 29.12.2026: «опять нет анимации при простое» — the engine
/// keeps the previous request's rates in the map after it finishes, so the
/// placeholder must key off current serving + decayed heat, not the raw
/// stale rates). Which placeholder runs: the rotating spiral during prefill
/// (see [`board_prefill`]), the hourglass when idle.
fn board_serving(d: &EngineDashboard) -> bool {
    d.live.state.eq_ignore_ascii_case("generating")
        || d.slots
            .iter()
            .any(|s| s.is_processing && !s.state.eq_ignore_ascii_case("prefill"))
}

/// True while the engine is reading the prompt (the prefill phase): the live
/// state is `reading`, or a busy slot reports `prefill`. During prefill the
/// expert map has no lookups yet, so instead of the hourglass (which stays
/// reserved for the idle matrix) the rotating spiral placeholder runs across
/// the cells (user task 31.12.2026: «при префиле — спиральная анимация»).
fn board_prefill(d: &EngineDashboard) -> bool {
    d.live.state.eq_ignore_ascii_case("reading")
        || d.slots
            .iter()
            .any(|s| s.is_processing && s.state.eq_ignore_ascii_case("prefill"))
}

/// Speed (tok/s) → hero figure size: continuous log scale, 1 → min, 1k →
/// max (10 tok/s ≈ 37 px, 100 ≈ 47 px, 1000 ≈ 56 px). Missing/zero stays at
/// the minimum size.
/// Offset of a galley's first glyph baseline from its top-left corner.
fn galley_baseline(g: &egui::Galley) -> f32 {
    g.rows
        .first()
        .and_then(|r| r.glyphs.first().map(|gl| r.pos.y + gl.pos.y))
        .unwrap_or(g.size().y)
}

/// Draw a hero figure with its glyph baseline exactly at `baseline_y`.
/// Returns the galley rect (its bottom includes font descent).
fn paint_hero_figure(
    p: &Painter,
    left_x: f32,
    baseline_y: f32,
    text: &str,
    font: FontId,
    color: Color32,
) -> Rect {
    let g = p.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font, color));
    let top = baseline_y - galley_baseline(&g);
    let rect = Rect::from_min_size(pos2(left_x, top), g.size());
    p.galley(rect.left_top(), g, color);
    rect
}

/// Draw a galley whose glyph baseline sits at `baseline_y`, left edge `x`.
/// Returns the drawn rect.
fn paint_galley_on_baseline(
    p: &Painter,
    x: f32,
    baseline_y: f32,
    g: &std::sync::Arc<egui::Galley>,
    color: Color32,
) -> Rect {
    let top = baseline_y - galley_baseline(g);
    let rect = Rect::from_min_size(pos2(x, top), g.size());
    p.galley(rect.left_top(), g.clone(), color);
    rect
}

fn hero_speed_font_px(rate: Option<f64>) -> f32 {
    let Some(r) = rate.filter(|v| v.is_finite() && *v > 0.0) else {
        return HERO_VALUE_MIN_PX;
    };
    let t = (r.log10() / 3.0).clamp(0.0, 1.0) as f32;
    HERO_VALUE_MIN_PX + (HERO_VALUE_MAX_PX - HERO_VALUE_MIN_PX) * t
}

/// Share 0..1 (VRAM % / weights fraction) → hero figure size, linear from
/// min to max (62% ≈ 45 px).
fn hero_share_font_px(share: Option<f64>) -> f32 {
    let Some(s) = share.filter(|v| v.is_finite()) else {
        return HERO_VALUE_MIN_PX;
    };
    HERO_VALUE_MIN_PX + (HERO_VALUE_MAX_PX - HERO_VALUE_MIN_PX) * s.clamp(0.0, 1.0) as f32
}

/// Hero value font for the value-driven size, shrunk only when the figure
/// plus its trailing unit would overflow the column (a long translated value
/// must never be clipped).
fn hero_value_font(ui: &Ui, text: &str, want: f32, trail_w: f32, col_w: f32) -> FontId {
    let avail = (col_w - trail_w - 10.0).max(24.0);
    let g = ui
        .fonts_mut(|f| f.layout_no_wrap(text.to_owned(), FontId::monospace(want), Color32::WHITE));
    let w = g.size().x;
    let px = if w <= avail {
        want
    } else {
        (want * avail / w).max(14.0)
    };
    FontId::monospace(px)
}

// ---------------------------------------------------------------------------
// Number / text formatters
// ---------------------------------------------------------------------------

pub(crate) fn group_digits(v: i64) -> String {
    let sign = if v < 0 { "-" } else { "" };
    let digits = v.unsigned_abs().to_string();
    let mut out = String::new();
    let n = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (n - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    format!("{sign}{out}")
}

fn fmt_i(v: i64) -> String {
    group_digits(v)
}

fn fmt_opt_i(v: Option<i64>) -> String {
    v.map(fmt_i).unwrap_or_else(|| "—".into())
}

fn fmt_opt_f1(v: Option<f64>) -> String {
    v.map(|x| format!("{:.1}", x)).unwrap_or_else(|| "—".into())
}

fn fmt_gib(bytes: f64) -> String {
    format!("{:.1}", bytes.max(0.0) / (1024.0 * 1024.0 * 1024.0))
}

fn compact_tick(v: f64) -> String {
    if v >= 1_000_000.0 {
        let t = (v / 1_000_000.0 * 10.0).round() / 10.0;
        format!("{}M", t)
    } else if v >= 100_000.0 {
        format!("{:.0}k", v / 1000.0)
    } else if v >= 1000.0 {
        let t = (v / 1000.0 * 10.0).round() / 10.0;
        format!("{}k", t)
    } else if v >= 100.0 {
        format!("{:.0}", v)
    } else {
        format!("{:.0}", v)
    }
}

/// Web Console `nice`: the next step of its fixed ladder above `v * 1.15`
/// (40 → 50, 142 → 200, 210 → 250 — exactly the axes of the reference).
const WEB_NICE_STEPS: [f64; 27] = [
    10.0, 20.0, 50.0, 100.0, 120.0, 150.0, 160.0, 200.0, 250.0, 300.0, 400.0, 500.0, 600.0, 800.0,
    1000.0, 1200.0, 1500.0, 2000.0, 3000.0, 4000.0, 5000.0, 8000.0, 10000.0, 16000.0, 20000.0,
    32000.0, 50000.0,
];

fn web_nice(v: f64) -> f64 {
    let need = v * 1.15;
    if let Some(step) = WEB_NICE_STEPS.iter().copied().find(|s| *s >= need) {
        step
    } else {
        (need / 10000.0).ceil() * 10000.0
    }
}

fn web_tick(v: f64) -> String {
    let trim = |x: f64| {
        let s = format!("{:.1}", x);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    if v >= 1_000_000.0 {
        format!("{}M", trim(v / 1_000_000.0))
    } else if v >= 1000.0 {
        format!("{}k", trim(v / 1000.0))
    } else if v >= 100.0 {
        format!("{:.0}", v.round())
    } else {
        format!("{:.0}", v.round())
    }
}

fn nice_max(v: f64) -> f64 {
    let v = v.max(1.0);
    let exp = v.log10().floor() as i32;
    let base = 10f64.powi(exp);
    let f = v / base;
    let m = if f <= 1.0 {
        1.0
    } else if f <= 1.5 {
        1.5
    } else if f <= 2.0 {
        2.0
    } else if f <= 3.0 {
        3.0
    } else if f <= 4.0 {
        4.0
    } else if f <= 5.0 {
        5.0
    } else if f <= 6.0 {
        6.0
    } else if f <= 8.0 {
        8.0
    } else {
        10.0
    };
    m * base
}

fn fmt_dur_ms(ms: f64) -> String {
    let ms = ms.max(0.0);
    let s = ms / 1000.0;
    if ms < 1000.0 {
        format!("{:.0} ms", ms)
    } else if s < 60.0 {
        format!("{:.1} s", s)
    } else if s < 3600.0 {
        format!("{:.0} min", s / 60.0)
    } else {
        format!("{:.1} h", s / 3600.0)
    }
}

fn fmt_uptime(seconds: f64) -> String {
    let s = seconds.max(0.0);
    if s < 60.0 {
        format!("{:.1} s", s)
    } else if s < 3600.0 {
        format!("{:.1} min", s / 60.0)
    } else {
        format!("{:.1} h", s / 3600.0)
    }
}

fn fmt_clock(secs: f64) -> String {
    let whole = secs.max(0.0) as i64;
    let frac = secs - whole as f64;
    let dt = chrono::DateTime::from_timestamp(
        whole,
        (frac * 1e9).round().clamp(0.0, 999_999_999.0) as u32,
    );
    dt.map(|d| {
        d.with_timezone(&chrono::Local)
            .format("%H:%M:%S")
            .to_string()
    })
    .unwrap_or_default()
}

fn fmt_datetime(secs: f64) -> String {
    let whole = secs as i64;
    chrono::DateTime::from_timestamp(whole, 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}

fn short_endpoint(path: &str) -> String {
    let p = path.trim();
    if p.ends_with("/chat/completions") {
        "chat".into()
    } else if p.ends_with("/completions") {
        "completions".into()
    } else if p.ends_with("/generate") {
        "generate".into()
    } else if p.ends_with("/responses") {
        "responses".into()
    } else {
        p.rsplit('/').next().unwrap_or(p).to_string()
    }
}

// ---------------------------------------------------------------------------
// Galley helpers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Charts (60-sample sparkline / area; request bars)
// ---------------------------------------------------------------------------

fn paint_area_chart(
    p: &Painter,
    rect: Rect,
    values: &[f64],
    line: Color32,
    fill_alpha: u8,
    tick_color: Color32,
    fixed_max: Option<f64>,
) -> f64 {
    let raw_max = values.iter().copied().fold(0.0_f64, f64::max);
    let max = fixed_max
        .unwrap_or_else(|| nice_max(raw_max.max(40.0)))
        .max(1.0);
    let base = rect.bottom() - 1.0;
    let plot_h = (rect.height() - 12.0).max(1.0);
    let x_of = |i: usize| -> f32 {
        if values.len() <= 1 {
            rect.left()
        } else {
            rect.left() + i as f32 / (values.len() - 1) as f32 * rect.width()
        }
    };
    let y_of = |v: f64| -> f32 { base - (v / max).clamp(0.0, 1.0) as f32 * plot_h };
    if values.is_empty() {
        p.line_segment(
            [pos2(rect.left(), base), pos2(rect.right(), base)],
            Stroke::new(1.0, with_alpha(tick_color, 70)),
        );
        return max;
    }
    let pts: Vec<Pos2> = (0..values.len())
        .map(|i| pos2(x_of(i), y_of(values[i])))
        .collect();
    if pts.len() == 1 {
        p.line_segment(
            [pos2(rect.left(), pts[0].y), pos2(rect.right(), pts[0].y)],
            Stroke::new(1.6, line),
        );
    } else {
        let fill = with_alpha(line, fill_alpha);
        for i in 0..pts.len() - 1 {
            let quad = vec![
                pos2(pts[i].x, base),
                pts[i],
                pts[i + 1],
                pos2(pts[i + 1].x, base),
            ];
            p.add(egui::Shape::Path(PathShape::convex_polygon(
                quad,
                fill,
                Stroke::NONE,
            )));
        }
        p.add(egui::Shape::line(pts, Stroke::new(1.6, line)));
    }
    p.line_segment(
        [pos2(rect.left(), base), pos2(rect.right(), base)],
        Stroke::new(1.0, with_alpha(tick_color, 70)),
    );
    p.text(
        pos2(rect.right() - 2.0, rect.top()),
        Align2::RIGHT_TOP,
        compact_tick(max),
        FontId::proportional(10.0),
        tick_color,
    );
    max
}

// ---------------------------------------------------------------------------
// Board state + render
// ---------------------------------------------------------------------------

// The expert map is a centred-hexagonal arrangement (see `centered_hex_profile`
// and `crate::engine_dashboard::fit_experts_map_to_hex`): the engine's slice
// count is fitted to the nearest centred hexagonal number below it so the
// silhouette is a clean hexagon, standing on a vertex (rotated 90°).
/// Fallback split cell count when the engine has no per-cell map yet (e.g.
/// right after a model switch): a centred hexagonal number (631 = k=14),
/// so the fallback keeps the hexagon silhouette instead of a shapeless
/// 36-column block (user report 28.12.2026). The old 640 was not a centred
/// hexagonal number and fell through to the column-block layout.
const SPLIT_CELLS: usize = 631;
const MAP_GAP: f32 = 2.0;
const MIN_READ: i64 = 512;

/// Equal thirds of the hero row (web Console columns, but the user asked for
/// three equal sections): each column gets exactly one third of the usable
/// width, separated by `HERO_GAP`.
fn hero_column_rects(hero_rect: Rect) -> [Rect; 3] {
    let usable = (hero_rect.width() - HERO_GAP * 2.0).max(60.0);
    let col_w = usable / 3.0;
    let top = hero_rect.top();
    let h = hero_rect.height();
    let r0 = Rect::from_min_size(hero_rect.left_top(), vec2(col_w, h));
    let r1 = Rect::from_min_size(pos2(r0.right() + HERO_GAP, top), vec2(col_w, h));
    let r2 = Rect::from_min_size(pos2(r1.right() + HERO_GAP, top), vec2(col_w, h));
    [r0, r1, r2]
}

/// Split the board area into hero / splitter band / tab pane (user request
/// 27.12.2026: «добавить изменения этих секций как в [Image 3]» — a Models-style
/// drag handle). `frac` is the hero share of the usable height (area minus the
/// handle band); both sides keep at least [`HOME_SPLIT_MIN_SIDE`] px. Pure so
/// the render and the tests share the geometry.
fn home_split_rects(area: Rect, frac: f32) -> (Rect, Rect, Rect) {
    let total = (area.height() - HOME_SPLIT_HANDLE_H).max(1.0);
    let min_frac = (HOME_SPLIT_MIN_SIDE / total).min(0.45);
    let frac = frac.clamp(min_frac, 1.0 - min_frac);
    let hero_h = (total * frac).round().max(1.0);
    let tabs_h = (total - hero_h).max(1.0);
    let hero = Rect::from_min_size(area.left_top(), vec2(area.width(), hero_h));
    let handle = Rect::from_min_size(
        pos2(area.left(), hero.bottom()),
        vec2(area.width(), HOME_SPLIT_HANDLE_H),
    );
    let tabs = Rect::from_min_size(
        pos2(area.left(), handle.bottom()),
        vec2(area.width(), tabs_h),
    );
    (hero, handle, tabs)
}

/// Visible grip handle for the hero/tab splitter: the horizontal mirror of the
/// Models page grip — a rounded pill with three grip dots centred in the
/// divider, accent-coloured while hovered/dragged, theme border tone at rest.
fn paint_home_split_grip(ui: &Ui, rect: Rect, active: bool) {
    let center = rect.center();
    let pill = Rect::from_center_size(center, vec2(34.0, 6.0));
    let fill = if active {
        crate::ui::theme::current(ui).tokens.accent.into()
    } else {
        widgets::pane_border_color(ui)
    };
    ui.painter().rect_filled(pill, 3.0, fill);
    let dot_color = widgets::page_fill(ui);
    for dx in [-6.0, 0.0, 6.0] {
        ui.painter()
            .circle_filled(pos2(center.x + dx, center.y), 1.2, dot_color);
    }
}

pub struct BoardView {
    /// Selected lower pane: 0 Requests, 1 Slots, 2 Hardware.
    pub tab: usize,
    heat: Vec<f32>,
    spark: Vec<f32>,
    ripples: Vec<(usize, f32)>,
    last_frame: Option<Instant>,
    sweep_pos: f32,
    rng: u64,
    animating: bool,
    /// Hero share of the board height (splitter state, persisted in
    /// `split_sizes["home_main"]` as pixel heights).
    hero_frac: f32,
    /// Set while the splitter handle is dragged; the page persists it.
    split_dirty: bool,
    /// Last dragged split in pixels `[hero, tabs]`.
    last_split_px: [u32; 2],
    /// Hourglass placeholder phase (seconds) while the matrix has no data.
    hg_clock: f32,
    /// Wall-clock of the last hourglass tick (for dt clamping).
    hg_last: Option<Instant>,
    /// True while the hourglass placeholder is being drawn (drives repaint).
    hg_active: bool,
    /// Pre-fill spiral phase (seconds) while the engine reads the prompt.
    spiral_clock: f32,
    /// Wall-clock of the last spiral tick (for dt clamping).
    spiral_last: Option<Instant>,
    /// True while the pre-fill spiral is being drawn (drives repaint).
    spiral_active: bool,
    /// Heartbeat phase (seconds) while no model is loaded (user task
    /// 31.12.2026: heart on the hex grid in accent shades).
    heart_clock: f32,
    /// Wall-clock of the last heartbeat tick (for dt clamping).
    heart_last: Option<Instant>,
    /// True while the heartbeat placeholder is being drawn (drives repaint).
    heart_active: bool,
}

impl Default for BoardView {
    fn default() -> Self {
        Self {
            tab: 0,
            heat: Vec::new(),
            spark: Vec::new(),
            ripples: Vec::new(),
            last_frame: None,
            sweep_pos: 0.0,
            rng: 0x9E37_79B9_7F4A_7C15,
            animating: false,
            hero_frac: HOME_HERO_DEFAULT_FRAC,
            split_dirty: false,
            last_split_px: [0, 0],
            hg_clock: 0.0,
            hg_last: None,
            hg_active: false,
            spiral_clock: 0.0,
            spiral_last: None,
            spiral_active: false,
            heart_clock: 0.0,
            heart_last: None,
            heart_active: false,
        }
    }
}

impl BoardView {
    /// True while the empty-matrix hourglass placeholder is animating; the
    /// page repaints at a higher rate so the falling sand stays smooth.
    pub fn hourglass_active(&self) -> bool {
        self.hg_active
    }

    /// Advance the hourglass phase by the real elapsed time (clamped so a
    /// hidden window does not make the sand jump on return).
    fn hg_tick(&mut self) {
        let now = Instant::now();
        let dt = self
            .hg_last
            .map(|l| now.duration_since(l).as_secs_f32().clamp(0.0, 0.1))
            .unwrap_or(0.0);
        self.hg_last = Some(now);
        self.hg_clock += dt;
        self.hg_active = true;
    }

    /// Stop the hourglass and reset its phase (called when real data arrives).
    fn hg_reset(&mut self) {
        self.hg_active = false;
        self.hg_clock = 0.0;
        self.hg_last = None;
    }

    /// True while the pre-fill spiral placeholder is animating (the hourglass
    /// and the spiral are mutually exclusive: prefill runs the spiral, idle
    /// runs the hourglass).
    pub fn spiral_active(&self) -> bool {
        self.spiral_active
    }

    /// Advance the spiral phase by the real elapsed time (clamped like the
    /// hourglass tick so a hidden window does not make the pattern jump on
    /// return) and mark the spiral active so the page keeps repainting.
    fn spiral_tick(&mut self) {
        let now = Instant::now();
        let dt = self
            .spiral_last
            .map(|l| now.duration_since(l).as_secs_f32().clamp(0.0, 0.1))
            .unwrap_or(0.0);
        self.spiral_last = Some(now);
        self.spiral_clock += dt;
        self.spiral_active = true;
    }

    /// Stop the spiral and reset its phase (called when the matrix leaves the
    /// pre-fill placeholder: idle hourglass, live map or weights sweep).
    fn spiral_reset(&mut self) {
        self.spiral_active = false;
        self.spiral_clock = 0.0;
        self.spiral_last = None;
    }

    /// True while the no-model heartbeat placeholder is animating.
    pub fn heartbeat_active(&self) -> bool {
        self.heart_active
    }

    /// Advance the heartbeat phase by real elapsed time (clamped like the
    /// spiral tick so a hidden window does not jump on return) and mark the
    /// heartbeat active so the page keeps repainting.
    fn heart_tick(&mut self) {
        let now = Instant::now();
        let dt = self
            .heart_last
            .map(|l| now.duration_since(l).as_secs_f32().clamp(0.0, 0.1))
            .unwrap_or(0.0);
        if self.heart_last.is_none() {
            // First tick after a reset: the cycle now STARTS at the beat
            // onset (phase 0), so the first «тук» lands immediately when the
            // placeholder is accepted (user request 31.12.2026: pauses
            // minimal BETWEEN accepting the animation).
            self.heart_clock = 0.0;
        }
        self.heart_last = Some(now);
        self.heart_clock += dt;
        self.heart_active = true;
    }

    /// Stop the heartbeat and reset its phase (a model got loaded).
    fn heart_reset(&mut self) {
        self.heart_active = false;
        self.heart_clock = 0.0;
        self.heart_last = None;
    }

    /// Restore the persisted splitter ratio (`split_sizes["home_main"]`).
    pub fn restore_split(&mut self, saved: &[u32]) {
        if saved.len() >= 2 && saved[0] > 0 && saved[1] > 0 {
            self.hero_frac = saved[0] as f32 / (saved[0] as f32 + saved[1] as f32);
        }
    }

    /// Take the dirty splitter state once (the page persists it on drag stop).
    pub fn take_split(&mut self) -> Option<[u32; 2]> {
        if self.split_dirty {
            self.split_dirty = false;
            Some(self.last_split_px)
        } else {
            None
        }
    }
}

fn next_rand(state: &mut u64) -> f32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    ((x >> 40) as u32) as f32 / 16_777_216.0
}

fn tail_series(values: &[f64], prefill_zero_ok: bool) -> Vec<Option<f64>> {
    let take = values.len().min(HIST_SAMPLES);
    let mut out = vec![None; HIST_SAMPLES - take];
    for &v in &values[values.len() - take..] {
        let ok = if prefill_zero_ok {
            v.is_finite() && v >= 0.0
        } else {
            v.is_finite()
        };
        out.push(if ok { Some(v) } else { None });
    }
    out
}

fn chart_max_of(series: &[Option<f64>], shown: Option<f64>) -> f64 {
    let mut m = 40.0_f64.max(shown.unwrap_or(0.0).max(0.0));
    for v in series.iter().flatten() {
        m = m.max(*v);
    }
    web_nice(m).max(1.0)
}

fn series_y(v: f64, max: f64, plot: Rect) -> f32 {
    let ratio = (v.min(max) / max).clamp(0.0, 1.0) as f32;
    plot.bottom() - (0.03 + ratio * 0.90) * plot.height()
}

/// Web-Console hero chart: newest sample at the right edge, missing leading
/// samples stay empty, fixed stepped axis, tick in the top-right column,
/// area + polyline + baseline, and the hover guide / dot / rate label.
#[allow(clippy::too_many_arguments)]
fn paint_web_chart(
    ui: &Ui,
    p: &Painter,
    chart_rect: Rect,
    series: &[Option<f64>],
    shown: Option<f64>,
    line: Color32,
    fill: Color32,
    tick_color: Color32,
    text_color: Color32,
    dot_color: Color32,
) {
    if chart_rect.width() <= CHART_TICK_W || chart_rect.height() <= 4.0 {
        return;
    }
    let max = chart_max_of(series, shown);
    // The plot leaves the reserved TOP band free (axis tick + the hover
    // readout row below it), so transient info never overlaps the hero's
    // static rows nor the speed line.
    let plot = Rect::from_min_max(
        pos2(chart_rect.left(), chart_rect.top() + HOVER_READOUT_H),
        pos2(chart_rect.right() - CHART_TICK_W, chart_rect.bottom()),
    );
    let n = series.len();
    let base = plot.bottom();
    let x_of = |i: usize| -> f32 {
        if n <= 1 {
            plot.left()
        } else {
            plot.left() + i as f32 / (n - 1) as f32 * plot.width()
        }
    };
    // Baseline (the chart floor, like web `.baseLine`).
    p.line_segment(
        [pos2(plot.left(), base), pos2(plot.right(), base)],
        Stroke::new(1.0, with_alpha(tick_color, 70)),
    );
    // Segmented polyline + area: `None` samples break the line.
    let mut run: Vec<(usize, Pos2)> = Vec::new();
    let flush = |run: &mut Vec<(usize, Pos2)>| {
        if run.is_empty() {
            return;
        }
        if run.len() == 1 {
            let (_, q) = run[0];
            p.line_segment(
                [q, pos2((q.x + 0.5).min(plot.right()), q.y)],
                Stroke::new(1.6, line),
            );
        } else {
            for pair in run.windows(2) {
                let (_, a) = pair[0];
                let (_, b) = pair[1];
                let quad = vec![pos2(a.x, base), a, b, pos2(b.x, base)];
                p.add(egui::Shape::Path(PathShape::convex_polygon(
                    quad,
                    fill,
                    Stroke::NONE,
                )));
            }
            let pts: Vec<Pos2> = run.iter().map(|(_, q)| *q).collect();
            p.add(egui::Shape::line(pts, Stroke::new(1.6, line)));
        }
        run.clear();
    };
    for i in 0..n {
        match series[i] {
            Some(v) => {
                let y = series_y(v, max, plot);
                run.push((i, pos2(x_of(i), y)));
            }
            None => flush(&mut run),
        }
    }
    flush(&mut run);

    // Top-of-axis tick in the right column.
    p.text(
        pos2(chart_rect.right() - 2.0, chart_rect.top()),
        Align2::RIGHT_TOP,
        web_tick(max),
        FontId::monospace(10.0),
        tick_color,
    );

    // Hover: guide, dot and the number at the sample under the pointer.
    if ui.rect_contains_pointer(plot) {
        if let Some(pointer) = ui.ctx().pointer_hover_pos() {
            let frac = ((pointer.x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0);
            let i = (frac * (n.saturating_sub(1)) as f32).round() as usize;
            let i = i.min(n - 1);
            let x = x_of(i);
            p.line_segment(
                [pos2(x, plot.top()), pos2(x, plot.bottom())],
                Stroke::new(1.0, with_alpha(tick_color, 150)),
            );
            if let Some(v) = series[i] {
                let y = series_y(v, max, plot);
                p.circle_filled(pos2(x, y), 3.5, dot_color);
            }
            let ago = n - 1 - i;
            let label = match series[i] {
                None => tr_args("idle · {ago} s ago", &[("ago", ago.to_string())]),
                Some(v) => {
                    let rate = format!("{:.0}", v);
                    if ago == 0 {
                        tr_args("{rate} tok/s · now", &[("rate", rate)])
                    } else {
                        tr_args(
                            "{rate} tok/s · {ago} s ago",
                            &[("rate", rate), ("ago", ago.to_string())],
                        )
                    }
                }
            };
            let g = p.fonts_mut(|f| f.layout_no_wrap(label, FontId::monospace(11.0), text_color));
            let flip = frac > 0.60;
            // One row below the axis-tick digits, inside the reserved top
            // band (see HOVER_READOUT_H): never on the hero's static rows.
            let top = chart_rect.top() + HOVER_READOUT_ROW;
            if flip {
                p.galley(pos2(x - 8.0 - g.size().x, top), g, text_color);
            } else {
                p.galley(pos2(x + 8.0, top), g, text_color);
            }
        }
    }
}

fn paint_caption(p: &Painter, pos: Pos2, title: &str, quals: &[String], weak: Color32) -> f32 {
    let tg = p.fonts_mut(|f| f.layout_no_wrap(title.to_owned(), FontId::monospace(11.0), weak));
    let mut right = pos.x + tg.size().x;
    p.galley(pos, tg, weak);
    for q in quals {
        let qg = p.fonts_mut(|f| f.layout_no_wrap(q.clone(), FontId::proportional(11.0), weak));
        let qx = right + 10.0;
        p.galley(pos2(qx, pos.y), qg.clone(), weak);
        right = qx + qg.size().x;
    }
    right
}

fn add_hover_tip(ui: &Ui, rect: Rect, salt: (&str, i32), text: &str, width: usize) {
    if text.is_empty() || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let resp = ui.interact(rect, ui.scope_id().with(salt), Sense::hover());
    if resp.hovered() {
        let _ = resp.on_hover_text(i18n::wrap_tip(text, width));
    }
}

fn read_of(r: &crate::engine_dashboard::DashRequest) -> i64 {
    r.prompt_tokens.unwrap_or(0) - r.reused.unwrap_or(0)
}

fn real_read(r: &crate::engine_dashboard::DashRequest) -> bool {
    r.prompt_ms.unwrap_or(0.0) > 0.0 && read_of(r) >= MIN_READ
}

fn read_rate(r: &crate::engine_dashboard::DashRequest) -> f64 {
    let ms = r.prompt_ms.unwrap_or(0.0);
    read_of(r) as f64 / (ms / 1000.0)
}

/// Server's best prefill; without one, the fastest real read among the listed
/// requests (web Console `bestRead`).
fn best_prefill_entry(d: &EngineDashboard) -> Option<(f64, String, i64)> {
    if let Some(bp) = d.best.prefill.as_ref() {
        if let Some(tok) = bp.tok_s.filter(|v| v.is_finite()) {
            return Some((tok, bp.id.clone(), bp.read_tokens.unwrap_or(0)));
        }
    }
    d.requests
        .iter()
        .filter(|r| real_read(r))
        .map(|r| (read_rate(r), r.id.clone(), read_of(r)))
        .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
}

fn spill_present(d: &EngineDashboard) -> bool {
    d.engine.spill_experts.is_some() || d.engine.spill_bytes.is_some()
}

fn held_line(d: &EngineDashboard) -> Option<String> {
    let total = d.engine.expert_total;
    if total > 0 {
        let slots = d.engine.expert_slots.min(total).max(0);
        Some(tr_args(
            "{slots} of {total} experts held in VRAM slots",
            &[("slots", fmt_i(slots)), ("total", fmt_i(total))],
        ))
    } else {
        None
    }
}

impl BoardView {
    /// True while the expert map still has heat, sparks, ripples or a running
    /// forward-pass sweep to draw; the page repaints faster while it is set.
    pub fn animating(&self) -> bool {
        self.animating
    }

    /// Draw the hero + the borderless tab pane filling the rest of the page,
    /// with a draggable splitter band between them (user request 27.12.2026:
    /// both blocks grow with the window and the split is user-adjustable).
    pub fn render(
        &mut self,
        ui: &mut Ui,
        d: &EngineDashboard,
        model_loaded: bool,
        model_loading: bool,
    ) {
        self.render_impl(ui, d, model_loaded, model_loading);
    }

    fn render_impl(
        &mut self,
        ui: &mut Ui,
        d: &EngineDashboard,
        model_loaded: bool,
        model_loading: bool,
    ) {
        self.animating = false;
        self.update_heat(d);
        let area = ui.available_rect_before_wrap();
        let (hero_area, handle_rect, _tabs_rect) = home_split_rects(area, self.hero_frac);
        let (hero_rect, _) =
            ui.allocate_exact_size(vec2(area.width(), hero_area.height()), Sense::hover());
        let [dec_rect, pre_rect, exp_rect] = hero_column_rects(hero_rect);
        self.paint_decode(ui, dec_rect, d);
        self.paint_prefill(ui, pre_rect, d);
        self.paint_experts(ui, exp_rect, d, model_loaded, model_loading);
        // The splitter band: reserved space between the hero and the tab pane.
        // The cursor jumps to the computed band rect (no item spacing between
        // the blocks), so the painted grip and the drag math agree exactly.
        let _ = ui.advance_cursor_after_rect(handle_rect);
        self.render_tabs(ui, d);
        // Handle interaction LAST: egui hit-tests the latest overlapping widget
        // first, so the band never loses the drag to the charts, the map or
        // the tabs (same ordering as the Models page splitter).
        let handle_id = ui.scope_id().with("home_split_handle");
        let resp = ui.interact(handle_rect, handle_id, Sense::click_and_drag());
        if resp.dragged() {
            if let Some(py) = ui.input(|i| i.pointer.interact_pos().map(|p| p.y)) {
                let total = (area.height() - HOME_SPLIT_HANDLE_H).max(1.0);
                let min_frac = (HOME_SPLIT_MIN_SIDE / total).min(0.45);
                let wanted = (py - area.min.y - HOME_SPLIT_HANDLE_H / 2.0)
                    .clamp(total * min_frac, total * (1.0 - min_frac));
                self.hero_frac = wanted / total;
                let hero_h = (total * self.hero_frac).round();
                self.last_split_px = [hero_h.max(1.0) as u32, (total - hero_h).max(1.0) as u32];
                self.split_dirty = true;
                ui.ctx().request_repaint();
            }
        }
        let hovered = resp.hovered() || resp.dragged();
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        paint_home_split_grip(ui, handle_rect, hovered);
    }

    fn update_heat(&mut self, d: &EngineDashboard) {
        let map = &d.experts_map;
        let n = map.tier.len();
        if n == 0 {
            self.heat.clear();
            self.spark.clear();
            self.ripples.clear();
            self.last_frame = None;
            self.animating = false;
            return;
        }
        if self.heat.len() != n {
            self.heat = vec![0.0; n];
            self.spark = vec![0.0; n];
            self.ripples.clear();
            self.last_frame = None;
        }
        self.spark.resize(n, 0.0);
        if map.kind == "weights" {
            // Dense weights use the row-sweep pass, driven in paint_experts
            // once the map layout (row membership) is known.
            return;
        }
        let now = Instant::now();
        let first = self.last_frame.is_none();
        let dt = self
            .last_frame
            .map(|l| now.duration_since(l).as_secs_f32().clamp(0.0, 0.1))
            .unwrap_or(0.0);
        self.last_frame = Some(now);
        if map.routed.len() != n {
            self.heat.fill(0.0);
            self.spark.fill(0.0);
            self.ripples.clear();
            self.animating = false;
            return;
        }
        // Routing scale: from the quieter cells (30th percentile) to the busy
        // end (97th) — a cell glows for being busier than most, not for being
        // looked up at all (web Console `actFeed`).
        // When the engine is not serving (idle / prefill) the previous
        // request's rates may still sit in the map; treat them as zero so the
        // glow fades and the hourglass placeholder can take over.
        let serving = board_serving(d);
        let rates: Vec<f32> = if serving {
            map.routed
                .iter()
                .map(|v| {
                    if v.is_finite() && *v > 0.0 {
                        *v as f32
                    } else {
                        0.0
                    }
                })
                .collect()
        } else {
            vec![0.0; n]
        };
        let mut sorted = rates.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let base = sorted
            .get((n as f32 * 0.3) as usize)
            .copied()
            .unwrap_or(0.0);
        let top_idx = ((n as f32 * 0.97) as usize).min(n.saturating_sub(1));
        let top = sorted.get(top_idx).copied().unwrap_or(base);
        let scale = (top - base).max(1.0);
        let sum_pos: f32 = rates.iter().filter(|v| **v > 0.0).sum();
        let k = if sum_pos > 0.0 {
            (70.0 / sum_pos).min(1.0)
        } else {
            0.0
        };
        let targets: Vec<f32> = rates
            .iter()
            .map(|r| ((*r - base) / scale).clamp(0.0, 1.0))
            .collect();
        let up = 1.0 - (-dt / 0.25).exp();
        let down = 1.0 - (-dt / 1.4).exp();
        let fade = (-dt / 0.28).exp();
        if first {
            for i in 0..n {
                self.heat[i] = targets[i];
                self.spark[i] = 0.0;
            }
            self.ripples.clear();
        } else {
            for i in 0..n {
                let t = targets[i];
                let h = &mut self.heat[i];
                *h += (t - *h) * if t > *h { up } else { down };
                *h = h.clamp(0.0, 1.0);
                let mut s = self.spark[i] * fade;
                if dt > 0.0 && k > 0.0 && rates[i] > 0.0 {
                    let rnd = next_rand(&mut self.rng);
                    if rnd < rates[i] * k * dt {
                        s = 1.0;
                        if t > 0.6 && self.ripples.len() < 10 && next_rand(&mut self.rng) < 0.12 {
                            self.ripples.push((i, 0.0));
                        }
                    }
                }
                self.spark[i] = s.clamp(0.0, 1.0);
            }
            if dt > 0.0 {
                for (_, a) in &mut self.ripples {
                    *a += dt / 0.9;
                }
                self.ripples.retain(|(_, a)| *a < 1.0);
            }
        }
        let busy = self
            .heat
            .iter()
            .enumerate()
            .any(|(i, h)| h.max(self.spark.get(i).copied().unwrap_or(0.0) * 0.9) > 0.01)
            || !self.ripples.is_empty()
            || sum_pos > 0.0;
        self.animating = busy;
    }

    fn paint_decode(&self, ui: &Ui, rect: Rect, d: &EngineDashboard) {
        let pal = palette(ui);
        let p = ui.painter().with_clip_rect(rect);
        let state_lc = d.live.state.to_ascii_lowercase();
        let live = state_lc == "generating" && d.live.tok_s.is_finite() && d.live.tok_s > 0.0;
        let last_dec = d
            .requests
            .iter()
            .find_map(|r| r.decode_tok_s.filter(|v| v.is_finite() && *v > 0.0));
        let val = if live { Some(d.live.tok_s) } else { last_dec };
        let best_dec = d
            .best
            .decode
            .as_ref()
            .and_then(|b| b.tok_s.filter(|v| v.is_finite()));
        let val_color = if live {
            heat_color(rate_heat_t(d.live.tok_s, best_dec), &pal)
        } else {
            pal.text
        };
        let total = d.live.slots_total.max(d.slots.len() as i64).max(1);
        let active = d.slots.iter().filter(|s| s.is_processing).count() as i64;
        let mut quals: Vec<String> = Vec::new();
        if live {
            if total > 1 {
                quals.push(i18n::tr("all slots"));
            }
            quals.push(i18n::tr("last 2 s"));
        } else if last_dec.is_some() {
            quals.push(i18n::tr("last request"));
        }
        paint_caption(
            &p,
            rect.left_top(),
            &i18n::tr("Decode").to_uppercase(),
            &quals,
            pal.weak,
        );
        let val_str = val
            .map(|v| format!("{:.1}", v))
            .unwrap_or_else(|| "—".into());
        let unit_font = FontId::monospace(12.0);
        let unit_g =
            ui.fonts_mut(|f| f.layout_no_wrap("tok/s".to_string(), unit_font.clone(), pal.weak));
        let font = hero_value_font(
            ui,
            &val_str,
            hero_speed_font_px(val),
            unit_g.size().x + 8.0,
            rect.width(),
        );
        let baseline_y = rect.top() + HERO_VALUE_BASE;
        let num = paint_hero_figure(&p, rect.left(), baseline_y, &val_str, font, val_color);
        let unit = paint_galley_on_baseline(&p, num.right() + 8.0, baseline_y, &unit_g, pal.weak);
        let sub = if total > 1 {
            if active > 0 {
                tr_args(
                    "{total} slots · {active} busy",
                    &[("total", total.to_string()), ("active", active.to_string())],
                )
            } else {
                tr_args("{total} slots · idle", &[("total", total.to_string())])
            }
        } else if active > 0 {
            i18n::tr("1 slot · busy")
        } else {
            i18n::tr("1 slot · idle")
        };
        p.text(
            pos2(rect.left(), rect.top() + HERO_SUB_TOP),
            Align2::LEFT_TOP,
            sub,
            FontId::proportional(11.0),
            pal.weak,
        );
        // Value tooltip: best decode + conversation cache line.
        let mut tip_lines: Vec<String> = Vec::new();
        if let Some(b) = d.best.decode.as_ref() {
            if let Some(tok) = b.tok_s.filter(|v| v.is_finite()) {
                let tokens = b.output_tokens.map(fmt_i).unwrap_or_else(|| "-".into());
                let time = b.time.map(fmt_clock).unwrap_or_else(|| "-".into());
                tip_lines.push(tr_args(
                    "Best {rate} tok/s ({id}, {tokens} tokens, {time})",
                    &[
                        ("rate", format!("{:.1}", tok)),
                        ("id", b.id.clone()),
                        ("tokens", tokens),
                        ("time", time),
                    ],
                ));
            }
        }
        let conv = &d.conversation;
        if !matches!(state_lc.as_str(), "unloaded" | "asleep" | "loading") && conv.parked > 0 {
            if let Some(bytes) = conv.bytes.filter(|b| b.is_finite()) {
                tip_lines.push(tr_args(
                    "{n} chat cached · {gib} GiB",
                    &[("n", conv.parked.to_string()), ("gib", fmt_gib(bytes))],
                ));
            }
        }
        let hint_rect = Rect::from_min_max(
            num.min,
            pos2(
                unit.right().max(num.right()),
                unit.bottom().max(num.bottom()),
            ),
        );
        add_hover_tip(
            ui,
            hint_rect,
            ("dec_tip", rect.left() as i32),
            &tip_lines.join("\n"),
            70,
        );

        let chart_rect = Rect::from_min_max(
            pos2(rect.left(), rect.top() + CHART_TOP),
            pos2(rect.right(), rect.bottom() - 2.0),
        );
        let series = tail_series(&d.history.tok_s, false);
        let (line, fill) = if live {
            (pal.accent, with_alpha(pal.accent, 36))
        } else {
            (pal.weak, with_alpha(pal.weak, 20))
        };
        paint_web_chart(
            ui, &p, chart_rect, &series, val, line, fill, pal.weak, pal.text, pal.accent,
        );
    }

    fn paint_prefill(&self, ui: &Ui, rect: Rect, d: &EngineDashboard) {
        let pal = palette(ui);
        let p = ui.painter().with_clip_rect(rect);
        let state_lc = d.live.state.to_ascii_lowercase();
        let live = state_lc == "reading"
            && d.live.prefill_tok_s_mean.is_finite()
            && d.live.prefill_tok_s_mean > 0.0;
        let rp_idx = d.requests.iter().position(|r| real_read(r));
        let last_pre = rp_idx.map(|i| read_rate(&d.requests[i]));
        let val = if live {
            Some(d.live.prefill_tok_s_mean)
        } else {
            last_pre
        };
        let mut quals: Vec<String> = Vec::new();
        if !live && last_pre.is_some() {
            if rp_idx == Some(0) {
                quals.push(i18n::tr("last request"));
            } else {
                quals.push(i18n::tr("last read"));
            }
        }
        paint_caption(
            &p,
            rect.left_top(),
            &i18n::tr("Prefill").to_uppercase(),
            &quals,
            pal.weak,
        );
        let val_color = if live {
            let best_pre = best_prefill_entry(d).map(|x| x.0);
            heat_color(rate_heat_t(d.live.prefill_tok_s_mean, best_pre), &pal)
        } else {
            pal.text
        };
        let val_str = val
            .map(|v| fmt_i(v.round() as i64))
            .unwrap_or_else(|| "—".into());
        let unit_font = FontId::monospace(12.0);
        let unit_g =
            ui.fonts_mut(|f| f.layout_no_wrap("tok/s".to_string(), unit_font.clone(), pal.weak));
        let font = hero_value_font(
            ui,
            &val_str,
            hero_speed_font_px(val),
            unit_g.size().x + 8.0,
            rect.width(),
        );
        let baseline_y = rect.top() + HERO_VALUE_BASE;
        let num = paint_hero_figure(&p, rect.left(), baseline_y, &val_str, font, val_color);
        let unit = paint_galley_on_baseline(&p, num.right() + 8.0, baseline_y, &unit_g, pal.weak);
        // Sub line: the newest request's prompt (plain / timed, cached hitch).
        let req0 = d.requests.first();
        let sub_line = req0.and_then(|r| {
            let tokens = r.prompt_tokens?;
            let seconds = r.prompt_ms.map(|ms| format!("{:.2}", ms / 1000.0));
            let hit = if tokens > 0 {
                r.reused
                    .map(|re| (re as f64 / tokens as f64 * 100.0).round() as i64)
            } else {
                None
            };
            Some(match (seconds, hit) {
                (Some(s), Some(p)) => tr_args(
                    "last prompt {tokens} tok in {seconds} s · {pct}% cached",
                    &[
                        ("tokens", fmt_i(tokens)),
                        ("seconds", s),
                        ("pct", p.to_string()),
                    ],
                ),
                (Some(s), None) => tr_args(
                    "last prompt {tokens} tok in {seconds} s",
                    &[("tokens", fmt_i(tokens)), ("seconds", s)],
                ),
                (None, Some(p)) => tr_args(
                    "last prompt {tokens} tok · {pct}% cached",
                    &[("tokens", fmt_i(tokens)), ("pct", p.to_string())],
                ),
                (None, None) => tr_args("last prompt {tokens} tok", &[("tokens", fmt_i(tokens))]),
            })
        });
        if let Some(line) = sub_line {
            let g = fitted_text(
                ui,
                &line,
                FontId::proportional(11.0),
                pal.weak,
                rect.width(),
            );
            p.galley(pos2(rect.left(), rect.top() + HERO_SUB_TOP), g, pal.weak);
        }
        // Value tooltip: last prompt, prefix cache hit, best prefill.
        let mut tip_lines: Vec<String> = Vec::new();
        if let Some(r) = req0 {
            if let Some(tokens) = r.prompt_tokens {
                let title = match r.prompt_ms {
                    Some(ms) => tr_args(
                        "Last prompt {tokens} tok in {seconds} s",
                        &[
                            ("tokens", fmt_i(tokens)),
                            ("seconds", format!("{:.2}", ms / 1000.0)),
                        ],
                    ),
                    None => tr_args("Last prompt {tokens} tok", &[("tokens", fmt_i(tokens))]),
                };
                tip_lines.push(title);
                if tokens > 0 {
                    if let Some(re) = r.reused {
                        let pct = (re as f64 / tokens as f64 * 100.0).round() as i64;
                        tip_lines.push(tr_args(
                            "Prefix cache hit {pct}%",
                            &[("pct", pct.to_string())],
                        ));
                    }
                }
            }
        }
        if let Some((rate, id, tokens)) = best_prefill_entry(d) {
            tip_lines.push(tr_args(
                "Best {rate} tok/s ({id}, {tokens} tokens read)",
                &[
                    ("rate", fmt_i(rate.round() as i64)),
                    ("id", id),
                    ("tokens", fmt_i(tokens)),
                ],
            ));
        }
        let hint_rect = Rect::from_min_max(
            num.min,
            pos2(
                unit.right().max(num.right()),
                unit.bottom().max(num.bottom()),
            ),
        );
        add_hover_tip(
            ui,
            hint_rect,
            ("pre_tip", rect.left() as i32),
            &tip_lines.join("\n"),
            70,
        );

        let chart_rect = Rect::from_min_max(
            pos2(rect.left(), rect.top() + CHART_TOP),
            pos2(rect.right(), rect.bottom() - 2.0),
        );
        let series = tail_series(&d.history.prefill_tok_s_mean, true);
        let line = if live { pal.accent } else { pal.weak };
        paint_web_chart(
            ui,
            &p,
            chart_rect,
            &series,
            val,
            line,
            with_alpha(pal.weak, 20),
            pal.weak,
            pal.text,
            pal.accent,
        );
    }

    fn update_weights_sweep(
        &mut self,
        d: &EngineDashboard,
        layout: &MapLayout,
        on: bool,
        prefill: bool,
        tps: f32,
    ) {
        let now = Instant::now();
        let dt = self
            .last_frame
            .map(|l| now.duration_since(l).as_secs_f32().clamp(0.0, 0.1))
            .unwrap_or(0.0);
        self.last_frame = Some(now);
        let n = layout.centers.len().min(d.experts_map.tier.len());
        if self.heat.len() != layout.centers.len() {
            self.heat.resize(layout.centers.len(), 0.0);
        }
        let rows = layout.row_cells.len().max(1);
        let rows_f = rows as f32;
        let period = (3.4 - 0.5 * (tps.max(1.0) / 25.0).log2()).clamp(1.6, 3.4) as f32;
        let slow: Vec<bool> = layout
            .row_cells
            .iter()
            .map(|cells| {
                let cnt = cells
                    .iter()
                    .filter(|&&i| d.experts_map.tier.get(i).copied().unwrap_or(2) >= 2)
                    .count();
                cnt * 2 > cells.len().max(1)
            })
            .collect();
        if on && dt > 0.0 {
            let row0 = (self.sweep_pos.floor() as usize) % rows;
            let factor = if *slow.get(row0).unwrap_or(&false) {
                0.3
            } else {
                1.0
            };
            self.sweep_pos += dt * rows_f / period * factor;
            if self.sweep_pos >= rows_f {
                self.sweep_pos -= rows_f;
            }
        }
        let row = (self.sweep_pos.floor() as usize) % rows;
        let band = if prefill { 3 } else { 1 } as i32;
        let down = if dt > 0.0 {
            1.0 - (-dt / (period / rows_f * 3.2)).exp()
        } else {
            0.0
        };
        for i in 0..n {
            let ri = layout.row_of[i];
            let mut drow = row as i32 - ri as i32;
            if drow < 0 {
                drow += rows as i32;
            }
            let target = if on && drow < band { 1.0 } else { 0.0 };
            let h = &mut self.heat[i];
            if target > *h {
                *h = target;
            } else {
                *h += (target - *h) * down;
            }
            *h = h.clamp(0.0, 1.0);
        }
        self.animating = on || self.heat.iter().any(|h| *h > 0.01);
    }

    fn paint_experts(
        &mut self,
        ui: &Ui,
        rect: Rect,
        d: &EngineDashboard,
        model_loaded: bool,
        model_loading: bool,
    ) {
        let pal = palette(ui);
        let p = ui.painter().with_clip_rect(rect);
        let map = &d.experts_map;
        let is_wmap = map.kind == "weights";
        let dense = is_wmap || d.engine.host_weight_bytes.is_some();
        let title_key = if dense { "Weights" } else { "Experts" };
        let mut quals: Vec<String> = Vec::new();
        if !dense && d.requests.first().is_some() {
            quals.push(i18n::tr("last request"));
        }
        paint_caption(
            &p,
            rect.left_top(),
            &i18n::tr(title_key).to_uppercase(),
            &quals,
            pal.weak,
        );

        let tiers = if dense {
            weights_tiers(d, &pal)
        } else {
            expert_tiers(d, &pal)
        };
        if tiers.is_empty() {
            return;
        }
        // The legend swatches come from the SAME tier→hexagon decision the
        // map painters apply to each cell (see [`legend_tier_visual`]) — not
        // from sampling whatever colour happens to be on the canvas right
        // now (user request 02.01.2027).
        let legend_visuals: Vec<CellVisual> = tiers
            .iter()
            .map(|spec| legend_tier_visual(spec.tier, &pal))
            .collect();
        let first = &tiers[0];
        let val_str = if first.missing || first.value.is_none() {
            "-".to_string()
        } else {
            match first.value {
                Some(v) if dense => fmt_gib(v),
                Some(v) => format!("{:.1}%", v * 100.0),
                None => "-".to_string(),
            }
        };
        // Suffix metrics first: the figure must leave room for the unit, the
        // hex swatch and the tier label sitting next to it.
        let label_g = p.fonts_mut(|f| {
            f.layout_no_wrap(first.label.clone(), FontId::proportional(11.0), pal.weak)
        });
        let unit_g = if dense {
            let unit_s = i18n::tr("GiB");
            Some(p.fonts_mut(|f| f.layout_no_wrap(unit_s, FontId::monospace(11.5), pal.weak)))
        } else {
            None
        };
        let mut trail = 10.0 + 9.0 + 5.0 + label_g.size().x;
        if let Some(ug) = &unit_g {
            trail += ug.size().x + 6.0;
        }
        let busy = board_busy(d);
        let val_color = if busy {
            heat_color(HERO_BUSY_HEAT, &pal)
        } else {
            pal.text
        };
        // Value-driven size: the VRAM share (or dense weights' share of the
        // whole weights) sets the figure height; busy only tints the colour.
        let share = if dense {
            let total: f64 = tiers
                .iter()
                .filter_map(|t| t.value)
                .filter(|v| *v > 0.0)
                .sum();
            first
                .value
                .map(|v| if total > 0.0 { v / total } else { 0.0 })
        } else {
            first.value
        };
        let font = hero_value_font(ui, &val_str, hero_share_font_px(share), trail, rect.width());
        let baseline_y = rect.top() + HERO_VALUE_BASE;
        let num = paint_hero_figure(&p, rect.left(), baseline_y, &val_str, font, val_color);
        // Small suffix next to the hero number: [unit] + hex swatch + label,
        // every piece sharing the figure's typographic baseline.
        let mut sx = num.right() + 10.0;
        if let Some(ug) = &unit_g {
            let ur = paint_galley_on_baseline(&p, sx, baseline_y, ug, pal.weak);
            sx = ur.right() + 6.0;
        }
        paint_tier_swatch(&p, pos2(sx, baseline_y - 10.0), legend_visuals[0]);
        sx += 9.0 + 5.0;
        paint_galley_on_baseline(&p, sx, baseline_y, &label_g, pal.weak);

        // Legend row under the figure: remaining tiers as swatch + name + value.
        let ly = rect.top() + HERO_SUB_TOP;
        let mut x = rect.left();
        for (slot, spec) in tiers.iter().enumerate().skip(1) {
            let val_txt = if spec.missing || spec.value.is_none() {
                "-".to_string()
            } else {
                let v = spec.value.unwrap();
                if dense {
                    format!("{} {}", fmt_gib(v), i18n::tr("GiB"))
                } else {
                    format!("{:.1}%", v * 100.0)
                }
            };
            let name_font = FontId::proportional(11.0);
            let val_font = FontId::monospace(11.0);
            let ng =
                p.fonts_mut(|f| f.layout_no_wrap(spec.label.clone(), name_font.clone(), pal.weak));
            let vg = p.fonts_mut(|f| f.layout_no_wrap(val_txt.clone(), val_font.clone(), pal.text));
            let need = 9.0 + 5.0 + ng.size().x + 4.0 + vg.size().x;
            if x + need > rect.right() {
                break;
            }
            paint_tier_swatch(&p, pos2(x, ly + 1.0), legend_visuals[slot]);
            let nx = x + 9.0 + 5.0;
            p.galley(pos2(nx, ly), ng.clone(), pal.weak);
            let vx = nx + ng.size().x + 4.0;
            p.galley(pos2(vx, ly), vg.clone(), pal.text);
            x += need + 18.0;
        }
        let legend_rect =
            Rect::from_min_max(pos2(rect.left(), ly), pos2(x.min(rect.right()), ly + 16.0));
        let legend_tip = if dense {
            weights_legend_tip(d)
        } else {
            experts_legend_tip(d, &tiers)
        };
        add_hover_tip(
            ui,
            legend_rect,
            ("exp_legend", rect.left() as i32),
            &legend_tip,
            60,
        );

        // Spill warnings live ONLY in the map tooltip (user request
        // 27.12.2026: «это помести в тултип»): the warning line under the
        // map is gone and the hexagon uses the freed bottom band. The text
        // is appended to the map's own hover tip below.
        let warning = map_warning_line(d, dense);
        let map_top = rect.top() + CHART_TOP;
        let map_bottom = (rect.bottom() - 2.0).max(map_top + 24.0);
        let map_rect =
            Rect::from_min_max(pos2(rect.left(), map_top), pos2(rect.right(), map_bottom));

        let map_open = if is_wmap && !map.tier.is_empty() {
            Some((map.tier.clone(), map.total, map.tier.len()))
        } else if !dense && !map.tier.is_empty() {
            Some((map.tier.clone(), map.total, map.tier.len()))
        } else {
            None
        };

        // «Plain» matrix (user decisions 29.12.2026: «простая/неактивная
        // матрица» + «когда делается префил, тоже должна быть анимации» +
        // «опять нет анимации при простое»): a placeholder runs while the
        // engine is NOT serving a request and the lookup glow has faded —
        // i.e. idle and prefill. Keying off the raw `recent`/`routed` arrays
        // is wrong: the engine keeps the previous request's rates in the map
        // after it finishes, which would block the placeholder at idle. The
        // moment a request is served (or a decaying glow is still present),
        // the live map/sweep takes over again. Which placeholder: while the
        // engine reads the prompt (prefill) the rotating spiral runs across
        // the cells (user task 31.12.2026); the hourglass stays reserved for
        // the idle matrix.
        let plain_matrix = !self.animating && !board_serving(d);
        let prefill_phase = plain_matrix && board_prefill(d);

        // Placeholder grids keep the SAME matrix size as the normal map: the
        // map's own cell count when the dashboard carries one, otherwise the
        // 631-cell fallback (user complaint 31.12.2026: «я не просил менять
        // размер матрицы!!!!!» — the placeholders had dropped to 169 cells).
        let placeholder_cells = map_open
            .as_ref()
            .map(|(_, _, cells)| *cells)
            .filter(|n| *n > 0)
            .unwrap_or(SPLIT_CELLS);

        // No model loaded: the heartbeat placeholder runs over a neutral hex
        // field (user task 31.12.2026: «использовать эту анимацию когда нет
        // загруженной модели», оттенки акцента).
        if model_loading {
            // While the model loads: the hourglass runs over the neutral hex
            // field (user choice 31.12.2026: часы во время загрузки модели);
            // map data may not exist yet, so the placeholder grid stands in.
            let cells = placeholder_cells;
            let layout = map_layout(cells, map_rect);
            if !layout.centers.is_empty() {
                let blank: Vec<Option<usize>> = vec![None; cells];
                paint_flat_cells(&p, &layout, &blank, 0.85, &pal);
                self.spiral_reset();
                self.heart_reset();
                self.hg_tick();
                paint_hourglass(&p, &layout, self.hg_clock, &pal);
                ui.ctx()
                    .request_repaint_after(Duration::from_millis(SPIRAL_REPAINT_MS));
                return;
            }
            self.hg_reset();
        }
        if !model_loaded && plain_matrix && !prefill_phase {
            let cells = placeholder_cells;
            let layout = map_layout(cells, map_rect);
            if !layout.centers.is_empty() {
                let blank: Vec<Option<usize>> = vec![None; cells];
                paint_flat_cells(&p, &layout, &blank, 0.85, &pal);
                self.hg_reset();
                self.spiral_reset();
                self.heart_tick();
                paint_experts_heartbeat(&p, &layout, self.heart_clock, &pal);
                ui.ctx()
                    .request_repaint_after(Duration::from_millis(SPIRAL_REPAINT_MS));
                return;
            }
            self.heart_reset();
        } else {
            self.heart_reset();
        }

        if let Some((_mt, _mtotal, cells)) = map_open {
            let layout = map_layout(cells, map_rect);
            if plain_matrix {
                let blank: Vec<Option<usize>> = vec![None; cells];
                paint_flat_cells(&p, &layout, &blank, 0.85, &pal);
                if prefill_phase {
                    // Prefill: the spiral replaces the hourglass entirely —
                    // the hourglass flag must stay clear, the spiral animates
                    // with dt and keeps the page repainting.
                    self.hg_reset();
                    self.spiral_tick();
                    paint_spiral(&p, &layout, self.spiral_clock, &pal);
                    ui.ctx()
                        .request_repaint_after(Duration::from_millis(SPIRAL_REPAINT_MS));
                } else {
                    self.spiral_reset();
                    self.hg_tick();
                    paint_hourglass(&p, &layout, self.hg_clock, &pal);
                }
                let title = with_warning_line(
                    i18n::tr("Waiting for data — the matrix fills in with the first request."),
                    warning.as_deref(),
                );
                add_hover_tip(ui, map_rect, ("exp_map", rect.left() as i32), &title, 50);
            } else if is_wmap {
                // Real per-cell data (or live activity): the hourglass stops.
                self.hg_reset();
                self.spiral_reset();
                let slots_on = d.slots.iter().any(|s| s.is_processing);
                let prefill = d
                    .slots
                    .iter()
                    .any(|s| s.is_processing && s.state.eq_ignore_ascii_case("prefill"));
                let tps = if d.live.tok_s > 0.0 {
                    d.live.tok_s as f32
                } else {
                    60.0
                };
                self.update_weights_sweep(d, &layout, slots_on, prefill, tps);
                let classes: Vec<Option<usize>> = map
                    .tier
                    .iter()
                    .map(|t| Some((*t).clamp(0, 3) as usize))
                    .collect();
                paint_flat_cells(&p, &layout, &classes, 0.16, &pal);
                paint_weights_sweep(&p, &layout, &self.heat, &pal);
                let title = with_warning_line(
                    i18n::tr(
                        "The weights in 576 slices, layer by layer from the top row down, each tinted by where it lives. While a request runs, the pass moves down a row at a time; it runs faster as decode does, and slows where the weights come from RAM.",
                    ),
                    warning.as_deref(),
                );
                add_hover_tip(ui, map_rect, ("exp_map", rect.left() as i32), &title, 50);
            } else {
                self.hg_reset();
                self.spiral_reset();
                paint_experts_stone(&p, &layout, &map.tier, &map.recent, &pal);
                paint_experts_glow(&p, &layout, &self.heat, &self.spark, &self.ripples, &pal);
                let total = if map.total > 0 {
                    map.total
                } else {
                    d.engine.expert_total
                };
                let per = ((total as f64) / cells as f64).round().max(1.0) as i64;
                let title = tr_args(
                    "Each cell is {per} experts in layer order ({cells} cells, {total} experts). Tint: the slowest place serving over a quarter of its lookups (violet: a peer card, slate: CPU, outline: SSD). Glow and sparks: busier than most cells right now.",
                    &[
                        ("per", fmt_i(per)),
                        ("cells", fmt_i(cells as i64)),
                        ("total", fmt_i(total)),
                    ],
                );
                let title = with_warning_line(title, warning.as_deref());
                add_hover_tip(ui, map_rect, ("exp_map", rect.left() as i32), &title, 50);
            }
        } else {
            // No per-cell map (e.g. right after a model switch): split the
            // last request's lookups / weights' bytes into the centred-hex
            // fallback count by tier (largest remainder) so the silhouette
            // stays a hexagon. When there is nothing to split (no request and
            // no weights bytes) the matrix is empty — draw the placeholder
            // (spiral while prefilling, hourglass when idle) over the outline
            // grid instead of blank cells.
            let classes = split_classes(&tiers, SPLIT_CELLS);
            let layout = map_layout(SPLIT_CELLS, map_rect);
            paint_flat_cells(&p, &layout, &classes, 0.85, &pal);
            let empty = classes.iter().all(|c| c.is_none());
            let title = if empty {
                if prefill_phase {
                    self.hg_reset();
                    self.spiral_tick();
                    paint_spiral(&p, &layout, self.spiral_clock, &pal);
                    ui.ctx()
                        .request_repaint_after(Duration::from_millis(SPIRAL_REPAINT_MS));
                } else {
                    self.spiral_reset();
                    self.hg_tick();
                    paint_hourglass(&p, &layout, self.hg_clock, &pal);
                }
                i18n::tr("Waiting for data — the matrix fills in with the first request.")
            } else {
                self.hg_reset();
                self.spiral_reset();
                if dense {
                    tr_args(
                        "Each cell is 1/{cells} of the weights' bytes, coloured by where they sit.",
                        &[("cells", fmt_i(SPLIT_CELLS as i64))],
                    )
                } else {
                    let hits = d.requests.first().and_then(|r| r.hit_rate);
                    let held = held_line(d);
                    if hits.is_none() {
                        String::new()
                    } else {
                        let mut lines = vec![tr_args(
                            "Each cell is 1/{cells} of the last request's expert lookups, coloured by where they were served.",
                            &[("cells", fmt_i(SPLIT_CELLS as i64))],
                        )];
                        if let Some(h) = held {
                            lines.push(h);
                        }
                        lines.join("\n")
                    }
                }
            };
            let title = with_warning_line(title, warning.as_deref());
            add_hover_tip(ui, map_rect, ("exp_map", rect.left() as i32), &title, 50);
        }
    }

    fn render_tabs(&mut self, ui: &mut Ui, d: &EngineDashboard) {
        let total_slots = d.live.slots_total.max(d.slots.len() as i64).max(1);
        let active_slots = d
            .live
            .slots_active
            .max(d.slots.iter().filter(|s| s.is_processing).count() as i64);
        let labels = [
            format!("{} {}", i18n::tr("Requests"), d.requests.len()),
            format!("{} {}/{}", i18n::tr("Slots"), active_slots, total_slots),
            format!("{} {} GPU", i18n::tr("Hardware"), d.hardware.gpus.len()),
        ];
        let tabs: Vec<widgets::TabSpec> = labels.into_iter().map(widgets::TabSpec::new).collect();
        // Overview keeps the pre-redesign chip row (user request 31.12.2026:
        // «верни как было» — the strip redesign never covered Overview).
        let bar = widgets::tab_bar_legacy(ui, "home_board_tabs", &tabs, self.tab.min(2));
        let tab = bar.clicked.unwrap_or(self.tab).min(2);
        self.tab = tab;

        widgets::tab_pane(ui, &bar, |ui| match tab {
            1 => render_slots_tab(ui, d),
            2 => render_hardware_tab(ui, d),
            _ => render_requests_tab(ui, d),
        });
    }
}

#[derive(Clone, Debug)]
struct TierSpec {
    label: String,
    value: Option<f64>,
    tier: usize,
    missing: bool,
}

fn expert_tiers(d: &EngineDashboard, _pal: &BoardPalette) -> Vec<TierSpec> {
    let spill_on = spill_present(d);
    let resident =
        !spill_on && d.engine.expert_total > 0 && d.engine.expert_slots >= d.engine.expert_total;
    let r = d.requests.first();
    let peer = r.and_then(|x| x.pcie_share);
    let hit = if resident {
        Some(1.0)
    } else {
        r.and_then(|x| x.hit_rate)
    };
    let ssd = if spill_on {
        r.and_then(|x| x.ssd_share).or_else(|| hit.map(|_| 0.0))
    } else {
        Some(0.0)
    };
    let mut tiers = Vec::new();
    tiers.push(TierSpec {
        label: "VRAM".into(),
        value: hit.map(|h| h * (1.0 - peer.unwrap_or(0.0))),
        tier: 0,
        missing: hit.is_none(),
    });
    if let Some(p) = peer {
        let peers = d.hardware.gpus.len().saturating_sub(1);
        let label = if peers > 1 {
            tr_args("Peer cards ×{n}", &[("n", peers.to_string())])
        } else if peers == 1 {
            i18n::tr("Peer card")
        } else {
            i18n::tr("PCIe")
        };
        tiers.push(TierSpec {
            label,
            value: Some(p),
            tier: 1,
            missing: false,
        });
    }
    tiers.push(TierSpec {
        label: "CPU".into(),
        value: hit.map(|h| ((1.0 - h) * (1.0 - peer.unwrap_or(0.0)) - ssd.unwrap_or(0.0)).max(0.0)),
        tier: 2,
        missing: hit.is_none(),
    });
    if spill_on {
        tiers.push(TierSpec {
            label: "SSD".into(),
            value: ssd,
            tier: 3,
            missing: ssd.is_none(),
        });
    }
    tiers
}

fn weights_spill_amounts(d: &EngineDashboard) -> (f64, f64) {
    let b = |o: Option<f64>| o.unwrap_or(0.0).max(0.0);
    let spill_ram = b(d.engine.host_weight_bytes);
    let ssd = if spill_present(d) {
        b(d.engine.spill_bytes)
    } else {
        0.0
    };
    (spill_ram, ssd)
}

/// The SSD/RAM spill warning of the experts/weights map, or None when the
/// plan fits. It is shown ONLY inside the map's hover tooltip (user request
/// 27.12.2026: «это помести в тултип»); the visible line under the map is
/// gone and the hexagon takes the freed bottom band.
fn map_warning_line(d: &EngineDashboard, dense: bool) -> Option<String> {
    if dense {
        let (spill_ram, ssd) = weights_spill_amounts(d);
        if spill_ram > 0.0 || ssd > 0.0 {
            let warn = if ssd > 0.0 {
                tr_args("{gib} GiB of weights on SSD", &[("gib", fmt_gib(ssd))])
            } else {
                tr_args(
                    "{gib} GiB of weights in RAM",
                    &[("gib", fmt_gib(spill_ram))],
                )
            };
            Some(format!("{} · {}", warn, i18n::tr("slower decode")))
        } else {
            None
        }
    } else if spill_present(d) {
        let gib = fmt_gib(d.engine.spill_bytes.unwrap_or(0.0));
        Some(tr_args(
            "{n} experts on SSD ({gib} GiB) · needs {gib} GiB more RAM",
            &[
                ("n", fmt_i(d.engine.spill_experts.unwrap_or(0))),
                ("gib", gib),
            ],
        ))
    } else {
        None
    }
}

/// Append the map's spill warning to its hover tooltip (`\n`-separated; the
/// tooltip wrapper wraps each paragraph). An empty title becomes the warning.
fn with_warning_line(title: String, warning: Option<&str>) -> String {
    match warning {
        Some(w) if !w.is_empty() => {
            if title.is_empty() {
                w.to_string()
            } else {
                format!("{title}\n{w}")
            }
        }
        _ => title,
    }
}

fn weights_tiers(d: &EngineDashboard, _pal: &BoardPalette) -> Vec<TierSpec> {
    let b = |o: Option<f64>| o.unwrap_or(0.0).max(0.0);
    let (spill_ram, ssd) = weights_spill_amounts(d);
    let ram = spill_ram + b(d.engine.host_embedding_bytes) + b(d.engine.host_vision_bytes);
    let gpu = d.engine.gpu_weight_bytes;
    let mut tiers = vec![
        TierSpec {
            label: "VRAM".into(),
            value: gpu,
            tier: 0,
            missing: gpu.is_none(),
        },
        TierSpec {
            label: "RAM".into(),
            value: Some(ram),
            tier: 2,
            missing: false,
        },
    ];
    if ssd > 0.0 {
        tiers.push(TierSpec {
            label: "SSD".into(),
            value: Some(ssd),
            tier: 3,
            missing: false,
        });
    }
    tiers
}

fn weights_legend_tip(d: &EngineDashboard) -> String {
    let (spill_ram, ssd) = weights_spill_amounts(d);
    if ssd > 0.0 {
        i18n::tr("SSD in use")
    } else if spill_ram > 0.0 {
        i18n::tr("RAM in use")
    } else {
        i18n::tr("On the GPU")
    }
}

fn experts_legend_tip(d: &EngineDashboard, _tiers: &[TierSpec]) -> String {
    let spill_on = spill_present(d);
    let resident =
        !spill_on && d.engine.expert_total > 0 && d.engine.expert_slots >= d.engine.expert_total;
    let mut lines = Vec::new();
    if spill_on {
        lines.push(i18n::tr("SSD in use"));
    } else if resident {
        lines.push(i18n::tr("All in VRAM"));
    } else {
        lines.push(i18n::tr(
            "Where the last request's expert lookups were served",
        ));
    }
    if let Some(h) = held_line(d) {
        lines.push(h);
    }
    lines.join("\n")
}

fn split_classes(tiers: &[TierSpec], n: usize) -> Vec<Option<usize>> {
    let tot: f64 = tiers.iter().map(|t| t.value.unwrap_or(0.0).max(0.0)).sum();
    if tot <= 0.0 || n == 0 {
        return vec![None; n];
    }
    let share: Vec<f64> = tiers
        .iter()
        .map(|t| t.value.unwrap_or(0.0).max(0.0) / tot * n as f64)
        .collect();
    let mut whole: Vec<usize> = share.iter().map(|s| s.floor() as usize).collect();
    let used: usize = whole.iter().sum();
    let mut left = n.saturating_sub(used);
    let mut rem: Vec<(f64, usize)> = share
        .iter()
        .enumerate()
        .map(|(i, s)| (s - s.floor(), i))
        .collect();
    rem.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    for (_, i) in rem {
        if left == 0 {
            break;
        }
        whole[i] += 1;
        left -= 1;
    }
    let mut out = Vec::with_capacity(n);
    for (i, count) in whole.iter().enumerate() {
        let tier = tiers.get(i).map(|t| t.tier).unwrap_or(i);
        for _ in 0..*count {
            out.push(Some(tier.min(3)));
        }
    }
    while out.len() < n {
        out.push(None);
    }
    out.truncate(n);
    out
}

/// One hexagon cell exactly as the BASE visualization paints it, before any
/// transient heat / spark / ripple overlay. The map painters and the legend
/// swatches share this type, so a legend color cannot drift from the cells it
/// explains.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CellVisual {
    fill: Color32,
    stroke: Option<Stroke>,
}

fn swatch_points(pos: Pos2) -> Vec<Pos2> {
    let rect = Rect::from_min_size(pos, vec2(9.0, 10.0));
    let (l, t, r, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let cx = rect.center().x;
    vec![
        pos2(cx, t),
        pos2(r, t + 0.25 * (b - t)),
        pos2(r, t + 0.75 * (b - t)),
        pos2(cx, b),
        pos2(l, t + 0.75 * (b - t)),
        pos2(l, t + 0.25 * (b - t)),
    ]
}

fn paint_tier_swatch(p: &Painter, pos: Pos2, visual: CellVisual) -> Rect {
    let rect = Rect::from_min_size(pos, vec2(9.0, 10.0));
    let stroke = visual.stroke.unwrap_or(Stroke::NONE);
    p.add(egui::Shape::Path(PathShape::convex_polygon(
        swatch_points(pos),
        visual.fill,
        stroke,
    )));
    rect
}

/// Median lookup used by the stone pass. A missing / non-positive distribution
/// degrades to one lookup per cell, exactly as the map painter does.
fn stone_median(recent: &[f64]) -> f64 {
    let mut sorted: Vec<f64> = recent.iter().copied().filter(|v| v.is_finite()).collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let med = sorted.get(sorted.len() >> 1).copied().unwrap_or(1.0);
    if med <= 0.0 { 1.0 } else { med }
}

fn stone_opacity(value: f64, med: f64) -> f64 {
    0.14 + 0.26 * (1.0 - (-value / med / 6.0).exp())
}

/// Base-cell style shared by the hex map and the legend. Tier 3 is the web
/// Console's neutral outlined cell; the other tiers are filled with their
/// theme color at the supplied base opacity.
fn base_cell_style(tier: usize, opacity: f64, pal: &BoardPalette) -> CellVisual {
    let alpha = (opacity.clamp(0.0, 1.0) * 255.0) as u8;
    if tier >= 3 {
        CellVisual {
            fill: with_alpha(pal.page_bg, alpha),
            stroke: Some(Stroke::new(
                1.0,
                with_alpha(
                    pal.outline,
                    ((alpha as f32) * 0.8 + 70.0).clamp(0.0, 235.0) as u8,
                ),
            )),
        }
    } else {
        CellVisual {
            fill: with_alpha(pal.tiers[tier.min(pal.tiers.len() - 1)], alpha),
            stroke: None,
        }
    }
}

/// Flat base pass (dense weights and the split fallback). It uses the same
/// neutral SSD cell as the stone pass but the flat painter's simpler stroke
/// alpha; keeping both formulas here prevents the legend from copying the
/// wrong mode.
fn flat_cell_style(tier: usize, opacity: f64, pal: &BoardPalette) -> CellVisual {
    let alpha = (opacity.clamp(0.0, 1.0) * 255.0) as u8;
    if tier >= 3 {
        CellVisual {
            fill: with_alpha(pal.page_bg, alpha),
            stroke: Some(Stroke::new(1.0, with_alpha(pal.outline, alpha.max(90)))),
        }
    } else {
        CellVisual {
            fill: with_alpha(pal.tiers[tier.min(pal.tiers.len() - 1)], alpha),
            stroke: None,
        }
    }
}

/// Legend swatch for one tier: the SAME style decision the hex-map painters
/// apply to that tier's cells ([`base_cell_style`]), taken at full strength —
/// the tier's own theme colour, without the stone/flat pass alpha, without
/// compositing over the background and without any median over live cells.
/// Tiers 0-2 are the pure tier token colour; tier 3 (SSD) keeps the map's
/// neutral outlined cell. The legend therefore follows the code that decides
/// WHICH hexagon a tier is drawn as, not the colour currently on the canvas
/// (user request 02.01.2027: «легенда зависит от кода, который решает, какой
/// шестиугольник рисовать, а не от того, какой цвет сейчас на визуализаторе»).
fn legend_tier_visual(tier: usize, pal: &BoardPalette) -> CellVisual {
    base_cell_style(tier, 1.0, pal)
}

fn hex_points(cx: f32, cy: f32, r: f32) -> Vec<Pos2> {
    let mut pts = Vec::with_capacity(6);
    for k in 0..6 {
        // Pointy-top cells tile the horizontal rows of the centred-hexagonal
        // arrangement (the rows widen to the middle and narrow again, so the
        // silhouette is a symmetric hexagon).
        let a = std::f32::consts::FRAC_PI_3 * k as f32 - std::f32::consts::FRAC_PI_2;
        pts.push(pos2(cx + a.cos() * r, cy + a.sin() * r));
    }
    pts
}

#[derive(Clone)]
struct MapLayout {
    centers: Vec<Pos2>,
    row_of: Vec<usize>,
    row_cells: Vec<Vec<usize>>,
    radius: f32,
    /// Screen position of the matrix centre (the widest row's middle cell).
    center: Pos2,
    /// Horizontal spacing between neighbouring cell centres (`sx`), used to
    /// turn a cell's screen offset into isotropic grid units for the hourglass.
    sx: f32,
}

/// Row-width profile of a centred hexagonal arrangement of radius `k` (rows
/// `k+1 .. 2k+1 .. k+1`), summing to `3k(k+1)+1` cells. This is the only row
/// profile that tiles a regular hexagon with straight, clean edges.
fn centered_hex_profile(k: usize) -> Vec<usize> {
    (0..2 * k + 1).map(|i| (k + 1) + i.min(2 * k - i)).collect()
}

fn map_layout(n: usize, rect: Rect) -> MapLayout {
    if n == 0 || rect.width() <= 2.0 || rect.height() <= 2.0 {
        return MapLayout {
            centers: Vec::new(),
            row_of: Vec::new(),
            row_cells: Vec::new(),
            radius: 0.0,
            center: Pos2::ZERO,
            sx: 0.0,
        };
    }
    let gap = MAP_GAP;
    // A centred hexagonal count tiles a clean hexagon (straight edges); any
    // other count falls back to a plain column block (callers fit counts:
    // the dashboard parser rounds slices down, the split fallback uses 631).
    let rows_widths = {
        let k = centered_hex_radius(n);
        if centered_hex_count(k) == n {
            centered_hex_profile(k)
        } else {
            let cols = if n >= 36 { 36 } else { n.max(1) };
            let rows = (n + cols - 1) / cols;
            let mut widths = Vec::with_capacity(rows);
            let mut left = n;
            for _ in 0..rows {
                let w = left.min(cols);
                widths.push(w);
                left -= w;
            }
            widths
        }
    };
    let rows_n = rows_widths.len();
    // Every row is centred on x=0, so the horizontal extent is set by the
    // widest row alone: span = (max_cols-1)*sx + w_cell.
    let max_cols = rows_widths.iter().copied().max().unwrap_or(1);
    let span_factor = max_cols.saturating_sub(1) as f32;
    let w_by_width = (rect.width() - gap * span_factor) / (span_factor + 1.0);
    let h_factor = rows_n as f32 * 0.866 + 0.2887;
    let w_by_height = (rect.height() - rows_n as f32 * gap * 0.87).max(1.0) / h_factor.max(0.1);
    let w_cell = w_by_width.min(w_by_height).clamp(2.0, 40.0);
    let h_cell = w_cell * 1.1547;
    let r = h_cell * 0.5;
    let sx = w_cell + gap;
    let sy = h_cell * 0.75 + gap * 0.87;
    let mut centers = vec![Pos2::ZERO; n];
    let mut row_of = vec![0usize; n];
    let mut row_cells = vec![Vec::new(); rows_n];
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut idx = 0usize;
    for (row, &k) in rows_widths.iter().enumerate() {
        // Centre each row on x=0 by its own width: the leftmost cell sits at
        // -(k-1)/2*sx. Even-width rows then land on half-integer multiples of
        // sx and odd-width rows on integer multiples, so consecutive rows
        // interlock by sx/2 exactly like the axial hex rendering — and every
        // row shares the same centre, keeping the silhouette symmetric.
        let row_left = -((k - 1) as f32) * sx * 0.5 - w_cell * 0.5;
        for col in 0..k {
            if idx >= n {
                break;
            }
            let cx = row_left + w_cell * 0.5 + col as f32 * sx;
            min_x = min_x.min(cx - w_cell * 0.5);
            max_x = max_x.max(cx + w_cell * 0.5);
            centers[idx] = pos2(cx, 0.0);
            row_of[idx] = row;
            if row < row_cells.len() {
                row_cells[row].push(idx);
            }
            idx += 1;
        }
    }
    let dx = rect.center().x - (min_x + max_x) * 0.5;
    let used_h = rows_n as f32 * sy + h_cell * 0.25;
    let oy = rect.top() + ((rect.height() - used_h).max(0.0)) * 0.5;
    for i in 0..idx {
        centers[i].x += dx;
        centers[i].y = oy + h_cell * 0.5 + row_of[i] as f32 * sy;
    }
    let center = pos2(
        dx,
        oy + h_cell * 0.5 + ((rows_n.saturating_sub(1)) as f32) * 0.5 * sy,
    );
    MapLayout {
        centers,
        row_of,
        row_cells,
        radius: r,
        center,
        sx,
    }
}

fn paint_flat_cells(
    p: &Painter,
    layout: &MapLayout,
    classes: &[Option<usize>],
    opacity: f32,
    pal: &BoardPalette,
) {
    for (i, center) in layout.centers.iter().enumerate() {
        let pts = hex_points(center.x, center.y, layout.radius);
        match classes.get(i).copied().flatten() {
            Some(tier) => {
                let visual = flat_cell_style(tier, opacity as f64, pal);
                p.add(egui::Shape::Path(PathShape::convex_polygon(
                    pts,
                    visual.fill,
                    visual.stroke.unwrap_or(Stroke::NONE),
                )));
            }
            None => {
                let stroke = Stroke::new(0.8, mix(pal.bg, pal.outline, 0.5));
                p.add(egui::Shape::Path(PathShape::convex_polygon(
                    pts,
                    Color32::TRANSPARENT,
                    stroke,
                )));
            }
        }
    }
}

fn paint_experts_stone(
    p: &Painter,
    layout: &MapLayout,
    tiers: &[i64],
    recent: &[f64],
    pal: &BoardPalette,
) {
    let med = stone_median(recent);
    for (i, center) in layout.centers.iter().enumerate() {
        let tier = tiers.get(i).copied().unwrap_or(2).clamp(0, 3) as usize;
        let v = recent.get(i).copied().unwrap_or(0.0);
        let visual = base_cell_style(tier, stone_opacity(v, med), pal);
        let pts = hex_points(center.x, center.y, layout.radius);
        p.add(egui::Shape::Path(PathShape::convex_polygon(
            pts,
            visual.fill,
            visual.stroke.unwrap_or(Stroke::NONE),
        )));
    }
}

fn paint_experts_glow(
    p: &Painter,
    layout: &MapLayout,
    heat: &[f32],
    spark: &[f32],
    ripples: &[(usize, f32)],
    pal: &BoardPalette,
) {
    // Audit (user requirement 31.12.2026): NO flash/glow/bloom/ripple may
    // extend outside the animated hex cell. Every overlay below is painted
    // with a radius ≤ the cell radius — the former r*2.0 bloom and the
    // r*(1.1..2.4) ripples spilled into the neighbour cells and are gone.
    let n = layout.centers.len();
    for i in 0..n {
        let h = heat.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        let s = spark.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        let v = h.max(s * 0.9);
        if v < 0.04 {
            continue;
        }
        let col = heat_color((0.3 + 0.56 * (h + s * 0.45).min(1.0)) as f64, pal);
        let alpha = (v * 1.15).min(1.0) * 255.0;
        let c = layout.centers[i];
        let r = layout.radius;
        p.add(egui::Shape::Path(PathShape::convex_polygon(
            hex_points(c.x, c.y, r * 0.96),
            with_alpha(col, alpha as u8),
            Stroke::NONE,
        )));
        if s > 0.30 {
            let a = ((s - 0.3) * 0.8 * 255.0) as u8;
            p.add(egui::Shape::Path(PathShape::convex_polygon(
                hex_points(c.x, c.y, r * 0.5),
                with_alpha(heat_color(0.9, pal), a),
                Stroke::NONE,
            )));
        }
    }
    for &(i, a) in ripples {
        let Some(c) = layout.centers.get(i) else {
            continue;
        };
        let a = a.clamp(0.0, 1.0);
        let alpha = (0.28 * (1.0 - a) * (1.0 - a) * 255.0) as u8;
        let col = heat_color((0.7 + 0.16 * (1.0 - a)) as f64, pal);
        // The ring grows inside the cell only (0.45·r → 0.9·r), so the whole
        // hexagon stays within the cell hexagon.
        let r = layout.radius * (0.45 + a * 0.45);
        let pts = hex_points(c.x, c.y, r);
        p.add(egui::Shape::Path(PathShape::closed_line(
            pts,
            Stroke::new(1.0, with_alpha(col, alpha)),
        )));
    }
}

fn paint_weights_sweep(p: &Painter, layout: &MapLayout, heat: &[f32], pal: &BoardPalette) {
    for (i, center) in layout.centers.iter().enumerate() {
        let h = heat.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        if h < 0.04 {
            continue;
        }
        let col = heat_color((0.3 + 0.5 * h) as f64, pal);
        let alpha = (h * 1.05).min(1.0) * 255.0;
        let pts = hex_points(center.x, center.y, layout.radius * 0.96);
        let stroke = if h > 0.6 {
            let a = ((h - 0.6) * 0.5 * 255.0) as u8;
            Stroke::new(1.0, with_alpha(heat_color(0.86, pal), a))
        } else {
            Stroke::NONE
        };
        p.add(egui::Shape::Path(PathShape::convex_polygon(
            pts,
            with_alpha(col, alpha as u8),
            stroke,
        )));
    }
}

// ---------------------------------------------------------------------------
// Hourglass placeholder (empty expert/weights matrix)
// ---------------------------------------------------------------------------
// When the matrix has no per-cell data (no `experts_map` and no split shares),
// the fallback would draw 631 empty outline cells. Instead we light a subset of
// those SAME hex cells as an hourglass: caps, funnel walls, sand and a falling
// grain stream, then flip it 180° and repeat. Everything is expressed in
// isotropic grid units — `X = (cell.x - centre.x) / sx`, `Y = (cell.y -
// centre.y) / sx` — so one row (≈0.866·sx) and one column are the same physical
// size and the shape never stretches.

/// Cycle timeline in seconds: sand flows, a short pause, the hourglass flips
/// 180°, then the cycle repeats seamlessly (the flipped drained state equals
/// the upright full state because the hourglass is 180°-symmetric).
const HG_FLOW_DUR: f32 = 3.0;
/// Minimal still pause in the cycle (user request 31.12.2026:
const HG_PAUSE_DUR: f32 = 0.45;
const HG_FLIP_DUR: f32 = 0.85;
const HG_CYCLE: f32 = HG_FLOW_DUR + HG_PAUSE_DUR + HG_FLIP_DUR;

/// Hourglass geometry in isotropic grid units (see module comment above).
/// Proportions follow the reference art, refined by user feedback 29.12.2026:
/// a thin single-row cap (not a thick two-row bar), rounded (bulged) bulb walls
/// instead of straight triangular tapers, and a rounded bottom mound.
const HG_CAP_Y: f32 = 9.6; // cap row sits at Y = ±this (row ±11)
const HG_CAP_HALF: f32 = 5.8; // cap half-width in columns (~12 cells, h/w ≈ ref)
const HG_NECK_Y: f32 = 0.95; // neck half-height (~1 row)
const HG_NECK_HALF: f32 = 0.6; // neck half-width
const HG_WALL_T: f32 = 0.55; // wall stroke thickness
const HG_ROW: f32 = 0.866; // one lattice row in isotropic units
/// Bulge: how much the bulb walls bow outward mid-way (0 = straight taper,
/// higher = rounder flask). User 29.12.2026: «колбу сделай округлую и не
/// треугольную».
const HG_BULGE: f32 = 0.3;
/// Sand/pile span (distance from the centre): inner edge near the neck, outer
/// edge near the cap. Top and bottom share the span so a full flipped pile
/// matches the upright full bulb (seamless 180° flip).
const HG_SAND_INNER: f32 = 1.2;
const HG_SAND_OUTER: f32 = 8.7;
/// Funnel dip: how much lower the top sand surface sits at the centre when the
/// bulb is half drained (the surface is highest against the walls).
const HG_DIP: f32 = 1.15;
/// Bottom mound: parabolic dome steepness (rise at the cap flank).
const HG_CONE_SLOPE: f32 = 1.3;

#[derive(Clone, Copy)]
struct HourglassFrame {
    /// Flip rotation in radians (0 while flowing/paused, 0→π while flipping).
    theta: f32,
    /// 1 = top bulb full of sand, 0 = empty.
    top_fill: f32,
    /// 1 = bottom pile full, 0 = empty.
    bot_fill: f32,
    /// True while sand is actively falling (grain stream visible).
    flowing: bool,
    /// Time within the flow phase, drives the grain motion.
    t: f32,
}

/// Resolve the animation state for a wall-clock `clock` (seconds).
fn hourglass_frame(clock: f32) -> HourglassFrame {
    let phase = clock.rem_euclid(HG_CYCLE);
    if phase < HG_FLOW_DUR {
        let p = phase / HG_FLOW_DUR;
        HourglassFrame {
            theta: 0.0,
            top_fill: 1.0 - p,
            bot_fill: p,
            flowing: true,
            t: phase,
        }
    } else if phase < HG_FLOW_DUR + HG_PAUSE_DUR {
        HourglassFrame {
            theta: 0.0,
            top_fill: 0.0,
            bot_fill: 1.0,
            flowing: false,
            t: HG_FLOW_DUR,
        }
    } else {
        let fp = (phase - HG_FLOW_DUR - HG_PAUSE_DUR) / HG_FLIP_DUR;
        let e = fp * fp * (3.0 - 2.0 * fp); // smoothstep
        HourglassFrame {
            theta: e * std::f32::consts::PI,
            top_fill: 0.0,
            bot_fill: 1.0,
            flowing: false,
            t: HG_FLOW_DUR,
        }
    }
}

/// Outer wall x at absolute height `ay`. The bulb sides bow outward mid-way
/// (`HG_BULGE`) so the flask reads rounded rather than a straight triangle.
fn hg_wall_x(ay: f32) -> f32 {
    let y_cap = HG_CAP_Y - 0.5;
    let t = ((ay - HG_NECK_Y) / (y_cap - HG_NECK_Y)).clamp(0.0, 1.0);
    let bulge = HG_BULGE * (std::f32::consts::PI * t).sin();
    HG_NECK_HALF + (HG_CAP_HALF - HG_NECK_HALF) * (t + bulge).min(1.0)
}

/// Top sand surface height (distance from the centre) at column `ax`. The
/// surface is a funnel: highest against the walls, dipping towards the neck in
/// the middle while the bulb drains (the dip fades out when full or empty).
fn hg_top_surface(ax: f32, f: &HourglassFrame) -> f32 {
    let base = HG_SAND_INNER + (HG_SAND_OUTER - HG_SAND_INNER) * f.top_fill;
    let dip = HG_DIP * (std::f32::consts::PI * f.top_fill).sin();
    let edge = (ax / HG_CAP_HALF).clamp(0.0, 1.0);
    base - dip * (1.0 - edge.powf(1.3))
}

/// Bottom pile surface height (distance from the centre) at column `ax`. The
/// pile is a rounded mound: a parabolic dome (flat-ish tip, steeper at the
/// flanks) instead of a straight cone. It flattens into the full bulb as
/// `bot_fill` → 1 so the flipped state matches the upright full bulb.
fn hg_pile_surface(ax: f32, f: &HourglassFrame) -> f32 {
    let h = (HG_SAND_OUTER - HG_SAND_INNER) * f.bot_fill;
    let dome = HG_CONE_SLOPE * (ax * ax) / HG_CAP_HALF;
    HG_SAND_OUTER - h + dome * (1.0 - f.bot_fill)
}

/// Glass tone (caps, walls, neck) at absolute coordinates. Depends only on
/// `|x|`/`|y|`, so the glass is 180°-symmetric by construction. Returns a
/// 0..1 intensity: 1 = hottest core, fading through the halftone skirt.
fn hg_glass_tone(ax: f32, ay: f32) -> f32 {
    let mut t = 0.0f32;
    // Caps: a SINGLE hot row at Y = ±CAP_Y with rounded ends and a tight bloom.
    // (The former two-row bar + wide skirt read as «слишком толстые» top/bottom,
    // user 29.12.2026.)
    let d_row = (ay - HG_CAP_Y).abs();
    if d_row < 1.0 && ax < HG_CAP_HALF + 0.6 {
        let vt = if d_row < 0.45 {
            1.0
        } else {
            (1.0 - (d_row - 0.45) / 0.55).max(0.0)
        };
        let end = HG_CAP_HALF + 0.4 - ax;
        let ht = if end > 0.8 { 1.0 } else { (end / 0.8).max(0.0) };
        t = t.max(vt * ht);
    }
    // Walls: the curved band from cap edge to neck — a crisp ~1-cell hot core
    // with a halftone skirt (the bloom), so the bulbs read as glowing outlined
    // glass rather than solid bars.
    if ay > HG_NECK_Y - 0.25 && ay < HG_CAP_Y - 0.15 {
        let dw = (ax - hg_wall_x(ay)).abs();
        if dw < 1.5 {
            let wt = if dw < 0.45 {
                0.98
            } else {
                (0.98 * (1.0 - (dw - 0.45) / 1.05)).max(0.0)
            };
            t = t.max(wt);
        }
    }
    // Neck: the narrow central column.
    let nd = (ay / (HG_NECK_Y + 0.25)).max(ax / (HG_NECK_HALF + 0.35));
    if nd < 1.3 {
        let nt = if nd < 0.85 {
            0.95
        } else {
            (0.95 * (1.0 - (nd - 0.85) / 0.45)).max(0.0)
        };
        t = t.max(nt);
    }
    t
}

/// Sand tone (top funnel / bottom cone) at signed coordinates. Returns 0..1:
/// the body sits near the top of the ramp, the surface edge a step lower so the
/// boundary reads as a halftone transition instead of a hard row.
fn hg_sand_tone(ax: f32, uy: f32, f: &HourglassFrame) -> f32 {
    let ay = uy.abs();
    let cap_inner = HG_CAP_Y - HG_ROW;
    if ay <= HG_NECK_Y + 0.1 || ay >= cap_inner {
        return 0.0;
    }
    let wx = hg_wall_x(ay) - HG_WALL_T * 0.45;
    if ax >= wx {
        return 0.0; // outside the bulb wall
    }
    // `inside` > 0 when the cell is within the sand, measured from the surface.
    let inside = if uy < 0.0 {
        hg_top_surface(ax, f) - ay
    } else {
        ay - hg_pile_surface(ax, f)
    };
    if inside <= 0.0 {
        // A faint bloom bleeding off the surface into the dark space above the
        // funnel / cone, so the sand mass glows instead of ending hard.
        return if inside > -0.55 {
            0.2 * (1.0 + inside / 0.55)
        } else {
            0.0
        };
    }
    // Sharp-ish surface: a short halftone ramp (≈0.6 units) from the boundary
    // up to the sand body, so the funnel/cone shape reads clearly.
    let edge = (inside / 0.6).clamp(0.0, 1.0);
    0.45 + 0.41 * edge
}

/// Combined hourglass intensity at a point in the hourglass's own frame (the
/// caller un-rotates the flip before calling).
fn hg_tone_at(ux: f32, uy: f32, f: &HourglassFrame) -> f32 {
    let ax = ux.abs();
    let ay = uy.abs();
    hg_glass_tone(ax, ay).max(hg_sand_tone(ax, uy, f))
}

/// Halftone paint for a tone level: a discrete `(colour, alpha)` pair built
/// only from the board palette (system accent, background, white). `None` for dark
/// cells so the grid outline shows through. `glow` scales the two dimmest
/// spill steps (the slow "breathing" of the bloom).
fn hg_tone_paint(t: f32, pal: &BoardPalette, glow: f32) -> Option<(Color32, u8)> {
    if t < 0.07 {
        return None;
    }
    // Quantise into halftone steps so every hexagon is a flat tone. The dim
    // steps stay pure base colour (bloom over the dark pane) rather than
    // mixing towards the background, which would desaturate to olive. The
    // base is the SYSTEM ACCENT (live, user request 29.12.2026: «должен быть
    // акцентный», «системный акцент, живой»), not a hard-coded amber.
    let q = (t * 7.0).round() / 7.0;
    let base = pal.accent;
    let (col, a) = if q <= 1.0 / 7.0 {
        (mix(base, pal.bg, 0.45), 60.0)
    } else if q <= 2.0 / 7.0 {
        (mix(base, pal.bg, 0.18), 104.0)
    } else if q <= 3.0 / 7.0 {
        (base, 148.0)
    } else if q <= 4.0 / 7.0 {
        (mix(base, Color32::WHITE, 0.14), 188.0)
    } else if q <= 5.0 / 7.0 {
        (mix(base, Color32::WHITE, 0.26), 214.0)
    } else if q <= 6.0 / 7.0 {
        (mix(base, Color32::WHITE, 0.42), 236.0)
    } else {
        (mix(base, Color32::WHITE, 0.66), 253.0)
    };
    let a = if q <= 2.0 / 7.0 { a * glow } else { a };
    Some((col, a.clamp(0.0, 255.0) as u8))
}

/// Falling grain positions (isotropic Y, screen space) while sand flows; empty
/// when the stream is paused or flipping. Centre-column cells (ux = 0) exist on
/// every other row, i.e. at Y = n·2·HG_ROW, so each grain is snapped to the
/// nearest such row: the stream then reads as a straight column of crisp
/// discrete dots (as in the reference) instead of smearing between rows. Grains
/// that collapse onto the same row are dropped.
fn hg_grains(f: &HourglassFrame) -> Vec<f32> {
    if !f.flowing {
        return Vec::new();
    }
    let y0 = HG_NECK_Y + 0.15;
    let y1 = hg_pile_surface(0.0, f).max(y0 + 0.8);
    let col_row = 2.0 * HG_ROW;
    let mut ys: Vec<f32> = (0..3)
        .map(|k| {
            let raw = y0 + (f.t * 1.15 + k as f32 / 3.0).rem_euclid(1.0) * (y1 - y0);
            (raw / col_row).round() * col_row
        })
        .collect();
    ys.sort_by(|a, b| a.partial_cmp(b).unwrap());
    ys.dedup_by(|a, b| (*a - *b).abs() < 0.3);
    ys
}

/// Drop isolated lit cells: a lit cell whose six lattice neighbours are all
/// dark is a stray pixel («отдельно торчащие пиксели это позор», user
/// 29.12.2026). Falling grains are added after this pass so they survive.
fn hg_despeckle(tones: &mut [f32], centers: &[Pos2], sx: f32) {
    if sx <= 0.0 || centers.is_empty() {
        return;
    }
    let mut grid: std::collections::HashMap<(i32, i32), Vec<usize>> = Default::default();
    for (i, c) in centers.iter().enumerate() {
        grid.entry(((c.x / sx) as i32, (c.y / sx) as i32))
            .or_default()
            .push(i);
    }
    let lim2 = (sx * 1.2) * (sx * 1.2);
    let stray: Vec<usize> = tones
        .iter()
        .enumerate()
        .filter(|&(_, &t)| t >= 0.07)
        .filter(|&(i, _)| {
            let c = centers[i];
            let bx = (c.x / sx) as i32;
            let by = (c.y / sx) as i32;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if let Some(v) = grid.get(&(bx + dx, by + dy)) {
                        for &j in v {
                            if j == i {
                                continue;
                            }
                            let o = centers[j];
                            let ddx = o.x - c.x;
                            let ddy = o.y - c.y;
                            if ddx * ddx + ddy * ddy < lim2 && tones[j] >= 0.07 {
                                return false;
                            }
                        }
                    }
                }
            }
            true
        })
        .map(|(i, _)| i)
        .collect();
    for i in stray {
        tones[i] = 0.0;
    }
}

/// Light the hourglass cells of an empty matrix in halftone tones. `clock` is
/// the BoardView's hourglass phase in seconds.
fn paint_hourglass(p: &Painter, layout: &MapLayout, clock: f32, pal: &BoardPalette) {
    if layout.sx <= 0.0 || layout.centers.is_empty() {
        return;
    }
    let f = hourglass_frame(clock);
    let center = layout.center;
    let sx = layout.sx;
    let flipping = f.theta.abs() > 1e-4;
    let (cos, sin) = if flipping {
        (f.theta.cos(), f.theta.sin())
    } else {
        (1.0, 0.0)
    };
    // Slow "breathing" of the glow skirts; the sand/glass bodies stay steady.
    let glow = 0.86 + 0.14 * (clock * 1.7).sin();
    let grains = hg_grains(&f);
    // Structural + sand tone field first, so strays can be despeckled before
    // the falling grains (which are intentionally isolated) are added.
    let mut tones: Vec<f32> = Vec::with_capacity(layout.centers.len());
    for &c in layout.centers.iter() {
        let ux = (c.x - center.x) / sx;
        let uy = (c.y - center.y) / sx;
        let (xr, yr) = if flipping {
            (ux * cos + uy * sin, -ux * sin + uy * cos)
        } else {
            (ux, uy)
        };
        tones.push(hg_tone_at(xr, yr, &f));
    }
    hg_despeckle(&mut tones, &layout.centers, sx);
    for (i, &c) in layout.centers.iter().enumerate() {
        let ux = (c.x - center.x) / sx;
        let uy = (c.y - center.y) / sx;
        let mut tone = tones[i];
        // Falling grains: discrete hot dots in the central column (screen
        // space). Kept small enough that consecutive grains stay separated by a
        // dark gap, so the stream reads as individual falling pellets.
        if f.flowing {
            for &gyc in &grains {
                let d = ((uy - gyc).abs() / 0.56).max(ux.abs() / 0.62);
                if d < 1.0 {
                    let gt = if d < 0.55 {
                        1.0
                    } else {
                        1.0 - (d - 0.55) / 0.45
                    };
                    tone = tone.max(gt * 0.99);
                }
            }
        }
        if let Some((col, a)) = hg_tone_paint(tone, pal, glow) {
            p.add(egui::Shape::Path(PathShape::convex_polygon(
                hex_points(c.x, c.y, layout.radius),
                with_alpha(col, a),
                Stroke::NONE,
            )));
        }
    }
}

// ---------------------------------------------------------------------------
// Pre-fill spiral (rotating placeholder over the expert map)
// ---------------------------------------------------------------------------
// While the engine reads the prompt (prefill) the expert map has no lookup
// data yet. Instead of the hourglass — which stays reserved for the idle
// matrix — a rotating spiral runs across the very same hex cells: an
// Archimedean spiral coordinate `theta + twist·r` whose crests rotate with
// the clock, quantised into the shared halftone ramp. Colours come only
// from the system accent palette (the [`hg_tone_paint`] steps: accent mixed
// with the pane background / white), never a fixed cyan/blue palette.
// Every lit cell is painted with its own hexagon at the cell radius — no
// overlay ever leaves the animated cell.

/// Number of spiral arms (an integer, so the atan2 seam at ±π is invisible:
/// the phase jumps by a multiple of 2π across it).
const SPIRAL_ARMS: f32 = 2.0;
/// Radians the arms wind per unit of isotropic radius (Archimedean twist):
/// ≈1.2 turns from the centre to the hexagon edge.
const SPIRAL_TWIST: f32 = 0.55;
/// Rotation speed: the crest angle advances this many radians per second
/// (one full revolution ≈ 3.9 s, a calm pace like the hourglass flow).
const SPIRAL_SPEED: f32 = 1.6;
/// Arm sharpness: the cosine wave is raised to this power so the arms read
/// as discrete bands of cells with a halftone skirt, not a soft gradient.
const SPIRAL_SHARP: f32 = 3.0;
/// Dark core radius (isotropic units): the spiral emanates from a dark
/// centre instead of a single pulsing cell.
const SPIRAL_CORE: f32 = 1.6;
/// Repaint cadence while the spiral runs — the same rate as the hourglass.
const SPIRAL_REPAINT_MS: u64 = 33;

/// Spiral intensity (0..1) at isotropic grid coordinates for a wall-clock
/// `clock` (seconds). The crests of `cos(arms·(theta + twist·r) − speed·arms·clock)`
/// form the rotating arms; the wave is sharpened and the core faded, so the
/// centre cell stays dark and the arms wind outward.
fn spiral_tone(ux: f32, uy: f32, clock: f32) -> f32 {
    let r = (ux * ux + uy * uy).sqrt();
    let theta = uy.atan2(ux);
    let phase = SPIRAL_ARMS * (theta + SPIRAL_TWIST * r) - clock * SPIRAL_SPEED * SPIRAL_ARMS;
    let wave = 0.5 + 0.5 * phase.cos();
    let core = (r / SPIRAL_CORE).clamp(0.0, 1.0);
    wave.powf(SPIRAL_SHARP) * core
}

/// Light the spiral cells of the matrix in halftone tones built from the
/// system accent (the shared [`hg_tone_paint`] ramp — accent/background/white
/// only). `clock` is the BoardView's spiral phase in seconds. Each lit cell
/// is painted with its own hexagon at the cell radius, so nothing spills into
/// the neighbours (user requirement 31.12.2026: no glow may leave the cell).
/// Heartbeat phases. The old single slow swell read as «дыхание», not a
/// heartbeat (user 01.01.2027: «сама анимация не похожа на сердцебиение»):
/// a real pulse is a sharp double thump («тук-тук») followed by a still
/// pause. (scale, glow) keyframes over the cycle, smoothstep-eased between
/// them: rest → STRONG first beat → dip → softer second beat → rest pause.
/// Heartbeat cycle length (seconds): one «тук-тук» pair + rest ≈ 60 bpm.
const HEART_CYCLE: f32 = 1.0;
/// (t, scale, glow) keyframes of one heartbeat cycle. The scales feed
/// [`heart_morph`]: rest = [`HEART_REST_SCALE`], strong peak =
/// [`HEART_PEAK_SCALE`].
const HEART_KEYS: [(f32, f32, f32); 6] = [
    (0.00, HEART_REST_SCALE, 0.30), // diastole rest
    (0.08, HEART_PEAK_SCALE, 1.00), // first, strong beat peak
    (0.24, HEART_REST_SCALE, 0.35), // dip between the beats
    (0.30, 1.03, 0.85), // second, softer beat peak
    (0.46, HEART_REST_SCALE, 0.30), // back to rest
    (1.00, HEART_REST_SCALE, 0.30), // still pause until the cycle wraps
];

fn heart_phase(clock: f32) -> (f32, f32) {
    let t = clock.rem_euclid(HEART_CYCLE) / HEART_CYCLE;
    let smooth = |a: f32, b: f32, u: f32| {
        let u = u.clamp(0.0, 1.0);
        a + (b - a) * (u * u * (3.0 - 2.0 * u))
    };
    for i in 0..HEART_KEYS.len() - 1 {
        let (t0, s0, g0) = HEART_KEYS[i];
        let (t1, s1, g1) = HEART_KEYS[i + 1];
        if t <= t1 {
            let u = (t - t0) / (t1 - t0);
            return (smooth(s0, s1, u), smooth(g0, g1, u));
        }
    }
    (HEART_KEYS[0].1, HEART_KEYS[0].2)
}

/// Pulse morph of the heartbeat: `p` is 0 at rest (diastole,
/// [`HEART_REST_SCALE`]) and 1 at the strong beat peak
/// ([`HEART_PEAK_SCALE`]). At rest the heart is the OLD small lowered
/// silhouette ([`HEART_FILL`], [`HEART_Y_SHIFT`]); at p = 1 it grows into
/// the big centred one ([`HEART_FILL_PEAK`], shift 0) whose vertical extent
/// reaches the matrix's edge rows (user request 02.01.2027: «верни какое
/// было раньше, только анимацию сделай больше, как сейчас» — the heart
/// itself stays as it was at rest; only the beat animation grows to the
/// edges). The intermediate scales of the softer second beat interpolate
/// the same way (p ≈ 0.72).
fn heart_morph(scale: f32) -> (f32, f32, f32) {
    let p = ((scale - HEART_REST_SCALE) / (HEART_PEAK_SCALE - HEART_REST_SCALE)).clamp(0.0, 1.0);
    (
        p,
        HEART_FILL + (HEART_FILL_PEAK - HEART_FILL) * p,
        HEART_Y_SHIFT * (1.0 - p),
    )
}

/// Heart implicit surface: (x²+y²−1)³ − x²·y³ < 0 inside (y up).
fn heart_inside(x: f32, y: f32) -> bool {
    let a = x * x + y * y - 1.0;
    a * a * a - x * x * y * y * y < 0.0
}

/// Number of angular samples on the heart contour. The curve is star-shaped
/// around (0, 0.2) (exactly one boundary crossing per ray), so sampling by
/// angle yields a closed polyline whose segment distance is accurate to
/// < 0.003 heart units.
const HEART_CONTOUR_SAMPLES: usize = 720;

/// Contour of the heart curve `(x²+y²−1)³ = x²y³`, sampled by rays from an
/// interior centre. Built once on first use.
fn heart_contour() -> &'static [[f32; 2]] {
    static CONTOUR: std::sync::LazyLock<Vec<[f32; 2]>> = std::sync::LazyLock::new(|| {
        const CX: f32 = 0.0;
        const CY: f32 = 0.2;
        let mut pts = Vec::with_capacity(HEART_CONTOUR_SAMPLES);
        for k in 0..HEART_CONTOUR_SAMPLES {
            let th = std::f32::consts::TAU * k as f32 / HEART_CONTOUR_SAMPLES as f32;
            let (dx, dy) = (th.cos(), th.sin());
            // Scan outward from the interior centre to the first crossing.
            let mut lo = 0.0f32;
            let mut hi = 0.0f32;
            let mut r = 0.01f32;
            while r < 2.4 {
                if !heart_inside(CX + dx * r, CY + dy * r) {
                    hi = r;
                    break;
                }
                lo = r;
                r += 0.01;
            }
            if hi <= 0.0 {
                continue;
            }
            for _ in 0..44 {
                let mid = (lo + hi) * 0.5;
                if heart_inside(CX + dx * mid, CY + dy * mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let rr = (lo + hi) * 0.5;
            pts.push([CX + dx * rr, CY + dy * rr]);
        }
        pts
    });
    &CONTOUR
}

/// Distance from (x, y) to the heart-contour polyline, in heart-local units
/// (unsigned). A coarse pass locates the nearest sample, then the surrounding
/// ±36 segments are refined exactly.
fn heart_contour_distance(x: f32, y: f32) -> f32 {
    let pts = heart_contour();
    let n = pts.len();
    if n == 0 {
        return 0.0;
    }
    let mut best_i = 0usize;
    let mut best_d2 = f32::MAX;
    let mut i = 0usize;
    while i < n {
        let p = pts[i];
        let dx = x - p[0];
        let dy = y - p[1];
        let d2 = dx * dx + dy * dy;
        if d2 < best_d2 {
            best_d2 = d2;
            best_i = i;
        }
        i += 12;
    }
    let mut best = f32::MAX;
    let start = (best_i + n - 36) % n;
    for off in 0..73 {
        let ia = start + off;
        let ia = if ia >= n { ia - n } else { ia };
        let ib = if ia + 1 >= n { ia + 1 - n } else { ia + 1 };
        let a = pts[ia];
        let b = pts[ib];
        let ex = b[0] - a[0];
        let ey = b[1] - a[1];
        let vx = x - a[0];
        let vy = y - a[1];
        let t = ((vx * ex + vy * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
        let dx = vx - ex * t;
        let dy = vy - ey * t;
        let d2 = dx * dx + dy * dy;
        if d2 < best {
            best = d2;
        }
    }
    best.sqrt()
}

/// Signed geometric distance to the heart silhouette (positive inside), in
/// heart-local units. Replaces the old implicit `f/|∇f|` approximation: the
/// cubic field understated the distance ~3× where the `a³` term dominates
/// (e.g. at (−1.11, −0.07) it reported −0.036 while the real gap is −0.130),
/// which stretched the coverage band to ~3 cell radii and painted dim
/// protrusions far OUTSIDE the contour (user 01.01.2027: «убрать эти
/// торчащие хексагоны … сердце смотрится рваным»). Now the band is uniform
/// and only cells whose centre is INSIDE the silhouette are painted.
fn heart_distance(x: f32, y: f32) -> f32 {
    let dist = heart_contour_distance(x, y);
    if heart_inside(x, y) { dist } else { -dist }
}

/// Brightness floor of the heart's rim cells: a constant bright accent edge
/// that keeps the silhouette readable against the dark grid (user complaint
/// 31.12.2026: «не видно границ сердца» — the heart's border was invisible).
const HEART_RIM: f32 = 0.40;
/// Centring offset: the curve spans y ∈ [−1, ≈1.2367], so its bounding-box
/// centre sits at +0.1183; adding this to a cell's screen-up coordinate
/// lands the heart centred on the matrix (user request 31.12.2026: «сделай
/// сердце по центру матрицы»).
const HEART_Y_MID: f32 = 0.1183;
/// Vertical offset of the heart from the matrix centre at REST (heart-local
/// units): the resting heart sits lowered on the matrix (user request
/// 31.12.2026: «опустить сердце ниже, чтобы края анимации не выходили за
/// края матрицы»). At the beat peak [`heart_morph`] eases the shift toward 0
/// so the enlarged pulse is centred (user request 02.01.2027: «верни какое
/// было раньше, только анимацию сделай больше, как сейчас»).
const HEART_Y_SHIFT: f32 = 0.20;
/// Isotropic fill at REST: ONE screen-unit-per-heart-unit scale for BOTH
/// axes (the old separate x/y fills stretched the silhouette ~19% wide).
/// The resting heart is the old small lowered one (user request 02.01.2027:
/// «я просил не сердце крупнее делать, а анимацию крупнее»).
const HEART_FILL: f32 = 0.62;
/// Fill of the ENLARGED pulse at the strong beat peak: [`heart_morph`]
/// interpolates the resting silhouette into this big centred one, whose
/// vertical extent reaches the matrix's top/bottom edge rows at the peak
/// beat (user request 02.01.2027: «анимацию сделай больше, как сейчас»).
const HEART_FILL_PEAK: f32 = 0.85;
/// Rest scale of the pulse keyframes (diastole) — morph base (p = 0).
const HEART_REST_SCALE: f32 = 0.90;
/// Strong-beat scale — morph peak (p = 1).
const HEART_PEAK_SCALE: f32 = 1.08;
/// Half-width of the anti-aliased inner fade, in hex-cell radii (converted
/// to heart-local units at render time): an inside cell whose centre is
/// farther than this from the contour keeps the full body tone, while one
/// nearer the contour is dimmed by its coverage. Cells whose centre is
/// OUTSIDE the silhouette are never painted — no protruding hex bumps at
/// any phase (user 01.01.2027: «по краям сделай немного полутона …»,
/// «надо лучше сгладить края сердца», then «убрать эти торчащие
/// хексагоны … сердце смотрится рваным»).
const HEART_AA_SPAN: f32 = 0.9;

/// Coverage of a hex cell centred at signed distance `distance` from the
/// contour: 1 fully inside, 0 outside, linear ramp over ±[`HEART_AA_SPAN`]
/// cell radii around the contour (`cell_r` is the hex radius in heart-local
/// units). Applied only to inside cells, so the dimmed boundary band fades
/// inward and never adds a hex outside the silhouette.
fn heart_coverage(distance: f32, cell_r: f32) -> f32 {
    if cell_r <= 0.0 {
        return if distance > 0.0 { 1.0 } else { 0.0 };
    }
    (0.5 + distance / (2.0 * HEART_AA_SPAN * cell_r)).clamp(0.0, 1.0)
}

/// Heartbeat tone of a cell centred at signed geometric distance `distance`
/// (positive inside): the body tone — bright rim ([`HEART_RIM`]) plus a core
/// that flashes with each beat — faded by the cell's coverage. Cells at or
/// outside the contour get tone 0 and are NEVER painted: the background
/// stays the neutral grid (user request 01.01.2027: «фон не надо
/// закрашивать … в #282f3b такие цвета»), and no protruding hex can appear
/// outside the silhouette.
fn heart_tone(distance: f32, glow: f32, cell_r: f32) -> f32 {
    if distance <= 0.0 {
        return 0.0;
    }
    let core = (distance / 0.5).clamp(0.0, 1.0);
    let body = HEART_RIM + (1.0 - HEART_RIM) * core * (0.45 + 0.55 * glow);
    body * heart_coverage(distance, cell_r)
}

/// Heart-local coordinates (x right, y up — the same space as
/// [`heart_inside`]) of a cell centre. ONE isotropic scale (`hh * fill *
/// scale`, fill from [`heart_morph`]) drives BOTH axes, so the silhouette
/// keeps its natural proportions; [`HEART_Y_MID`] centres the curve's bbox
/// on the matrix and the morph's shift lowers the resting heart (0 at the
/// beat peak, so the enlarged pulse is centred).
fn heart_cell_xy(c: Pos2, cx: f32, cy: f32, hh: f32, scale: f32) -> (f32, f32) {
    let (_p, fill, shift) = heart_morph(scale);
    let unit = hh * fill * scale;
    let x = (c.x - cx) / unit;
    let y = (cy - c.y) / unit + HEART_Y_MID + shift;
    (x, y)
}

/// Halftone ramp for the heartbeat placeholder: 16 discrete shades from the
/// pure system accent to a bright accent/white core, plus a dim inward edge
/// ramp below the rim tone (alpha 96/120/145 → rim 169) for boundary cells.
/// No background mixing — every painted cell is an accent shade, so the dim
/// matrix around the heart never turns into the washed #282f3b tone (user
/// request 01.01.2027).
fn heart_tone_paint(t: f32, pal: &BoardPalette) -> Option<(Color32, u8)> {
    if t < 0.04 {
        return None;
    }
    let q = (t.clamp(0.0, 1.0) * 15.0).round() / 15.0;
    let base = pal.accent;
    let (col, alpha) = if q < HEART_RIM {
        // Anti-aliased boundary cells (coverage in [0.5, 1] → tone in
        // [HEART_RIM*0.5, HEART_RIM]): a dim ramp from alpha 96 up to the
        // rim alpha, continuous with the band below at q == HEART_RIM.
        let rim_alpha = 96.0 + 114.0 * (HEART_RIM / 0.62);
        let q_min = HEART_RIM * 0.5;
        let u = ((q - q_min) / (HEART_RIM - q_min)).clamp(0.0, 1.0);
        (base, 96.0 + (rim_alpha - 96.0) * u)
    } else if q < 0.62 {
        let u = q / 0.62;
        (base, 96.0 + 114.0 * u)
    } else {
        let u = (q - 0.62) / 0.38;
        (
            mix(base, Color32::WHITE, (0.55 * u * u) as f64),
            210.0 + 45.0 * u,
        )
    };
    Some((col, alpha.clamp(0.0, 255.0) as u8))
}

/// Heartbeat placeholder over the hex grid: the heart silhouette painted in
/// halftone accent shades — a bright rim outlines it, the core flashes with
/// each beat, and inside boundary cells are dimmed by their coverage so the
/// edge reads smooth instead of a hex staircase. Only cells whose centre is
/// INSIDE the silhouette are painted: the surrounding matrix stays DARK and
/// no protruding hex appears outside the contour at any phase (user
/// 01.01.2027). At rest the heart is the old small lowered silhouette; the
/// beat ANIMATION grows it to the matrix's edge rows at the peak (user
/// 02.01.2027: «верни какое было раньше, только анимацию сделай больше, как
/// сейчас»). Nothing spills outside its own hex cell.
fn paint_experts_heartbeat(p: &Painter, layout: &MapLayout, clock: f32, pal: &BoardPalette) {
    if layout.centers.is_empty() {
        return;
    }
    let (scale, glow) = heart_phase(clock);
    let (_p, fill, _shift) = heart_morph(scale);
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for c in &layout.centers {
        min_x = min_x.min(c.x);
        max_x = max_x.max(c.x);
        min_y = min_y.min(c.y);
        max_y = max_y.max(c.y);
    }
    let cx = (min_x + max_x) / 2.0;
    let cy = (min_y + max_y) / 2.0;
    let hh = ((max_y - min_y) / 2.0).max(1.0);
    // Hex radius in heart-local units: the inner coverage fade spans
    // ±HEART_AA_SPAN of it around the contour (same unit as heart_cell_xy).
    let cell_r = layout.radius / (hh * heart_morph(scale).1 * scale);
    for c in &layout.centers {
        let (x, y) = heart_cell_xy(*c, cx, cy, hh, scale);
        let tone = heart_tone(heart_distance(x, y), glow, cell_r);
        if let Some((col, a)) = heart_tone_paint(tone, pal) {
            p.add(egui::Shape::Path(PathShape::convex_polygon(
                hex_points(c.x, c.y, layout.radius),
                with_alpha(col, a),
                Stroke::NONE,
            )));
        }
    }
}

fn paint_spiral(p: &Painter, layout: &MapLayout, clock: f32, pal: &BoardPalette) {
    if layout.sx <= 0.0 || layout.centers.is_empty() {
        return;
    }
    let center = layout.center;
    let sx = layout.sx;
    for &c in layout.centers.iter() {
        let ux = (c.x - center.x) / sx;
        let uy = (c.y - center.y) / sx;
        let tone = spiral_tone(ux, uy, clock);
        if let Some((col, a)) = hg_tone_paint(tone, pal, 1.0) {
            p.add(egui::Shape::Path(PathShape::convex_polygon(
                hex_points(c.x, c.y, layout.radius),
                with_alpha(col, a),
                Stroke::NONE,
            )));
        }
    }
}

// Shared tab UI helpers
// ---------------------------------------------------------------------------

fn section_heading(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .size(10.0)
            .color(ui.visuals().weak_text_color()),
    );
}

/// Natural width of a single-line string in the given font (logical px).
fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(text.to_owned(), font, Color32::WHITE)
            .size()
            .x
    })
}

/// Single-row galley that elides with `…` past `max_w` (never bleeds into the
/// neighbouring column / pane edge).
fn fitted_text(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, max_w.max(1.0));
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    ui.ctx().fonts_mut(|f| f.layout_job(job))
}

fn kv_heading_width(ui: &Ui, key: &str) -> f32 {
    text_width(
        ui,
        &i18n::tr(key).to_uppercase(),
        FontId::proportional(10.0),
    )
}

/// Label/value row painted inside the exact column width: the label is clipped
/// (elided) to the space left of the right-aligned value, so a translated
/// caption can never push the number outside the pane (the previous nested
/// `horizontal` + `right_to_left` layout did exactly that).
fn kv_row(ui: &mut Ui, label: &str, value: &str) {
    let w = ui.available_width().max(60.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 17.0), Sense::hover());
    let weak = ui.visuals().weak_text_color();
    let text_color = ui.visuals().text_color();
    let value_font = FontId::monospace(11.0);
    let value_w = text_width(ui, value, value_font.clone());
    let gap = 8.0;
    let label_max = (w - value_w - gap).max(24.0);
    let label_galley = fitted_text(ui, label, FontId::proportional(11.0), weak, label_max);
    let value_galley = fitted_text(ui, value, value_font, text_color, w.max(1.0));
    let p = ui.painter().with_clip_rect(rect);
    let cy = rect.center().y;
    p.galley(
        pos2(rect.left(), cy - label_galley.size().y * 0.5),
        label_galley,
        weak,
    );
    let vx = rect.right() - value_galley.size().x;
    p.galley(
        pos2(vx, cy - value_galley.size().y * 0.5),
        value_galley,
        text_color,
    );
}

const KV_GAP: f32 = 8.0;

fn totals_rows(d: &EngineDashboard) -> Vec<(String, String)> {
    let t = &d.totals;
    let avg_dec = match (t.decode_ms, t.written) {
        (Some(dm), Some(w)) if dm > 0.0 => {
            format!("{:.1} tok/s", w as f64 / (dm / 1000.0))
        }
        _ => "—".into(),
    };
    vec![
        (i18n::tr("Requests served"), fmt_opt_i(t.requests)),
        (i18n::tr("Tokens written"), fmt_opt_i(t.written)),
        (i18n::tr("Prompt tokens"), fmt_opt_i(t.prompt)),
        (i18n::tr("Reused from cache"), fmt_opt_i(t.reused)),
        (
            i18n::tr("Time reading"),
            fmt_dur_ms(t.prompt_ms.unwrap_or(0.0)),
        ),
        (
            i18n::tr("Time generating"),
            fmt_dur_ms(t.decode_ms.unwrap_or(0.0)),
        ),
        (i18n::tr("Average decode"), avg_dec),
        (
            i18n::tr("Counting since"),
            t.since.map(fmt_datetime).unwrap_or_else(|| "—".into()),
        ),
    ]
}

fn totals_natural_width(ui: &Ui, d: &EngineDashboard) -> f32 {
    let mut w = kv_heading_width(ui, "Totals");
    for (label, value) in totals_rows(d) {
        let lw = text_width(ui, &label, FontId::proportional(11.0));
        let vw = text_width(ui, &value, FontId::monospace(11.0));
        w = w.max(lw + KV_GAP + vw);
    }
    w + 8.0
}

fn stat_stacked(ui: &mut Ui, label: &str, value: &str) {
    ui.label(
        RichText::new(label)
            .size(10.5)
            .color(ui.visuals().weak_text_color()),
    );
    ui.label(
        RichText::new(value)
            .size(13.0)
            .monospace()
            .color(ui.visuals().strong_text_color()),
    );
    ui.add_space(6.0);
}

fn fraction_bar(ui: &mut Ui, frac: f32, fill: Color32) {
    let w = ui.available_width().max(30.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 7.0), Sense::hover());
    let track = widgets::header_fill(ui);
    ui.painter()
        .rect_filled(rect, CornerRadius::same(widgets::CORNER_R as u8), track);
    let fw = rect.width() * frac.clamp(0.0, 1.0);
    if fw > 0.5 {
        let r = Rect::from_min_size(rect.min, vec2(fw, rect.height()));
        ui.painter()
            .rect_filled(r, CornerRadius::same(widgets::CORNER_R as u8), fill);
    }
}

// ---------------------------------------------------------------------------
// Requests pane
// ---------------------------------------------------------------------------

fn render_requests_tab(ui: &mut Ui, d: &EngineDashboard) {
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.add_space(2.0);
    let w = ui.available_width();
    let gap = 12.0;
    let table_w = requests_natural_width(ui, d);
    let chart_w = chart_natural_width(ui, d).max(170.0);
    let last_w = last_request_natural_width(ui, d);
    let totals_w = totals_natural_width(ui, d);
    let base = table_w + chart_w + last_w + totals_w + 3.0 * gap;
    if w >= 880.0 && base <= w + 0.5 {
        // Web Console wide layout: the request table takes the flexible
        // main column while the three figure lists stay intact. Every
        // column starts from its measured natural width so a translated
        // caption can never be clipped by the pane edge.
        let spare = (w - base).max(0.0);
        let widths = [
            table_w + spare * 0.30,
            chart_w + spare * 0.45,
            last_w + spare * 0.05,
            totals_w + spare * 0.20,
        ];
        // The horizontal layout already inserts `item_spacing.x`
        // between children; setting it to the column gap avoids the
        // double gap that previously pushed the last column outside
        // the pane clip rect.
        ui.spacing_mut().item_spacing.x = gap;
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(widths[0]);
                // Bounded (user request 27.12.2026: «скорллится должна
                // только таблица»): the table is the last block of its
                // column, so its rows scroll inside the space the pane
                // leaves instead of dragging the whole tab along.
                requests_left(ui, d, true);
            });
            ui.vertical(|ui| {
                ui.set_width(widths[1]);
                tokens_chart(ui, d);
            });
            ui.vertical(|ui| {
                ui.set_width(widths[2]);
                last_request_block(ui, d);
            });
            ui.vertical(|ui| {
                ui.set_width(widths[3]);
                totals_block(ui, d);
            });
        });
    } else {
        // Narrow layout (web Console's sub-1600px form): the full-width
        // request table on top, the three lists below it. Stacked blocks
        // genuinely need the page scroll, so the table stays unbounded here.
        egui::ScrollArea::vertical()
            .id_salt("home_req_tab")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.add_space(2.0);
                requests_left(ui, d, false);
                ui.add_space(14.0);
                tokens_chart(ui, d);
                ui.add_space(14.0);
                if w >= 620.0 {
                    let half = ((w - 16.0) * 0.5).max(140.0);
                    ui.spacing_mut().item_spacing.x = 16.0;
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(half);
                            last_request_block(ui, d);
                        });
                        ui.vertical(|ui| {
                            ui.set_width(half);
                            totals_block(ui, d);
                        });
                    });
                } else {
                    last_request_block(ui, d);
                    ui.add_space(12.0);
                    totals_block(ui, d);
                }
                ui.add_space(6.0);
            });
    }
}

const REQ_HEADER_PX: f32 = 10.5;
const REQ_CELL_PX: f32 = 11.5;
const REQ_COL_PAD: f32 = 10.0;
const REQ_CELL_INSET: f32 = 4.0;
/// Right-aligned numeric columns start at Output (4).
const REQ_RIGHT_FROM: usize = 4;

fn request_columns() -> [String; 7] {
    [
        i18n::tr("Time"),
        "ID".to_string(),
        i18n::tr("Slot"),
        i18n::tr("Endpoint"),
        i18n::tr("Output"),
        i18n::tr("Rate"),
        i18n::tr("Duration"),
    ]
}

fn request_row_values(r: &crate::engine_dashboard::DashRequest) -> [String; 7] {
    [
        r.time.map(fmt_clock).unwrap_or_default(),
        r.id.clone(),
        r.slot.to_string(),
        short_endpoint(&r.path),
        fmt_opt_i(r.output_tokens),
        fmt_opt_f1(r.decode_tok_s),
        r.duration_s
            .map(|v| format!("{:.1} s", v))
            .unwrap_or_else(|| "—".into()),
    ]
}

/// Natural table width: every column wide enough for its widest header or
/// cell, plus a fixed inset on both sides (the web Console table stretches to
/// the column width; here it fills the allocated width proportionally).
fn requests_natural_width(ui: &Ui, d: &EngineDashboard) -> f32 {
    let header_font = FontId::proportional(REQ_HEADER_PX);
    let cell_font = FontId::monospace(REQ_CELL_PX);
    let mut natural = [0.0f32; 7];
    for (i, label) in request_columns().iter().enumerate() {
        natural[i] = text_width(ui, label, header_font.clone()) + REQ_COL_PAD;
    }
    for r in d.requests.iter().take(12) {
        let vals = request_row_values(r);
        for (i, v) in vals.iter().enumerate() {
            natural[i] = natural[i].max(text_width(ui, v, cell_font.clone()) + REQ_COL_PAD);
        }
    }
    natural.iter().sum()
}

fn requests_left(ui: &mut Ui, d: &EngineDashboard, bounded: bool) {
    let pal = palette(ui);
    section_heading(ui, &i18n::tr("Queue"));
    ui.add_space(1.0);
    let qtxt = if d.live.queued > 0 {
        tr_args("Queue: {n} waiting", &[("n", d.live.queued.to_string())])
    } else {
        i18n::tr("Queue empty — no request waiting")
    };
    ui.label(RichText::new(qtxt).size(11.5).color(pal.weak));
    ui.add_space(12.0);
    section_heading(ui, &i18n::tr("Recent requests"));
    ui.add_space(2.0);
    let w = ui.available_width().max(120.0);
    let n_show = d.requests.len().min(12);
    if n_show == 0 {
        ui.label(RichText::new("—").size(12.0).color(pal.weak));
        return;
    }
    let header_h = 20.0;
    let row_h = 19.0;
    let rows_h = row_h * n_show as f32;
    // Column layout shared by the pinned header and the scrolling body so the
    // columns always line up; offsets are relative to the table's left edge.
    let cols = request_columns();
    let header_font = FontId::proportional(REQ_HEADER_PX);
    let cell_font = FontId::monospace(REQ_CELL_PX);
    let mut natural = [0.0f32; 7];
    for (i, label) in cols.iter().enumerate() {
        natural[i] = text_width(ui, label, header_font.clone()) + REQ_COL_PAD;
    }
    let mut rows_vals = Vec::with_capacity(n_show);
    for r in d.requests.iter().take(n_show) {
        let vals = request_row_values(r);
        for (i, v) in vals.iter().enumerate() {
            natural[i] = natural[i].max(text_width(ui, v, cell_font.clone()) + REQ_COL_PAD);
        }
        rows_vals.push(vals);
    }
    let sum: f32 = natural.iter().sum::<f32>().max(1.0);
    let scale = w / sum;
    let mut xs: Vec<(f32, f32)> = Vec::with_capacity(7);
    let mut x = 0.0;
    for i in 0..7 {
        let wc = natural[i] * scale;
        xs.push((x, wc));
        x += wc;
    }
    // The header stays pinned; only the rows scroll, and only when they do not
    // fit the space the pane leaves (user request 27.12.2026: «скорллится
    // должна только таблица, значения которой не помещаются»).
    let fits = !bounded || rows_h <= ui.available_height() - 0.5;
    if fits {
        let (rect, _) = ui.allocate_exact_size(vec2(w, header_h + rows_h), Sense::hover());
        paint_request_header(ui, &rect, &cols, &xs, header_h);
        let body = Rect::from_min_size(pos2(rect.left(), rect.top() + header_h), vec2(w, rows_h));
        paint_request_rows(ui, &body, &xs, &rows_vals, row_h);
    } else {
        let (hrect, _) = ui.allocate_exact_size(vec2(w, header_h), Sense::hover());
        paint_request_header(ui, &hrect, &cols, &xs, header_h);
        egui::ScrollArea::vertical()
            .id_salt("home_req_rows")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let (brect, _) = ui.allocate_exact_size(vec2(w, rows_h), Sense::hover());
                paint_request_rows(ui, &brect, &xs, &rows_vals, row_h);
            });
    }
}

/// Pinned column header of the request table (separator line at its bottom).
fn paint_request_header(
    ui: &Ui,
    rect: &Rect,
    cols: &[String; 7],
    xs: &[(f32, f32)],
    header_h: f32,
) {
    let pal = palette(ui);
    let header_font = FontId::proportional(REQ_HEADER_PX);
    let p = ui.painter().with_clip_rect(*rect);
    for (i, label) in cols.iter().enumerate() {
        let (x0, wc) = xs[i];
        let cell = Rect::from_min_size(pos2(rect.left() + x0, rect.top()), vec2(wc, header_h));
        let cp = p.with_clip_rect(cell);
        let galley = fitted_text(
            ui,
            label,
            header_font.clone(),
            pal.weak,
            wc - 2.0 * REQ_CELL_INSET,
        );
        let gx = if i >= REQ_RIGHT_FROM {
            cell.right() - REQ_CELL_INSET - galley.size().x
        } else {
            cell.left() + REQ_CELL_INSET
        };
        let gy = rect.top() + (header_h - galley.size().y) * 0.5;
        cp.galley(pos2(gx, gy), galley, pal.weak);
    }
    p.line_segment(
        [
            pos2(rect.left(), rect.bottom() - 1.0),
            pos2(rect.right(), rect.bottom() - 1.0),
        ],
        Stroke::new(1.0, widgets::pane_border_color(ui)),
    );
}

/// Request table rows; `rect` is the body area (clipped by the caller's
/// painter, which the scroll area narrows to the viewport when scrolling).
fn paint_request_rows(
    ui: &Ui,
    rect: &Rect,
    xs: &[(f32, f32)],
    rows_vals: &[[String; 7]],
    row_h: f32,
) {
    let pal = palette(ui);
    let cell_font = FontId::monospace(REQ_CELL_PX);
    let p = ui.painter().with_clip_rect(*rect);
    for (row_i, vals) in rows_vals.iter().enumerate() {
        let y = rect.top() + row_i as f32 * row_h;
        for (i, v) in vals.iter().enumerate() {
            let (x0, wc) = xs[i];
            let cell = Rect::from_min_size(pos2(rect.left() + x0, y), vec2(wc, row_h));
            let cp = p.with_clip_rect(cell);
            let galley = fitted_text(
                ui,
                v,
                cell_font.clone(),
                pal.text,
                wc - 2.0 * REQ_CELL_INSET,
            );
            let gx = if i >= REQ_RIGHT_FROM {
                cell.right() - REQ_CELL_INSET - galley.size().x
            } else {
                cell.left() + REQ_CELL_INSET
            };
            let gy = y + (row_h - galley.size().y) * 0.5;
            cp.galley(pos2(gx, gy), galley, pal.text);
        }
    }
}

fn chart_natural_width(ui: &Ui, d: &EngineDashboard) -> f32 {
    let _ = d;
    let heading_w = kv_heading_width(ui, "Tokens per request");
    let font = FontId::proportional(10.5);
    let mut legend = 0.0;
    for (idx, key) in ["Prompt read", "Generated"].iter().enumerate() {
        if idx > 0 {
            legend += 12.0;
        }
        legend += 13.0 + text_width(ui, &i18n::tr(key), font.clone());
    }
    heading_w.max(legend) + 6.0
}

fn tokens_chart(ui: &mut Ui, d: &EngineDashboard) {
    let pal = palette(ui);
    section_heading(ui, &i18n::tr("Tokens per request"));
    ui.add_space(2.0);
    let w = ui.available_width().max(120.0);
    // Legend row.
    let (lrect, _) = ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
    let lp = ui.painter().with_clip_rect(lrect);
    let items = [
        (i18n::tr("Prompt read"), mix(pal.weak, pal.text, 0.4)),
        (i18n::tr("Generated"), pal.accent),
    ];
    let mut x = lrect.left();
    for (idx, (label, color)) in items.iter().enumerate() {
        if idx > 0 {
            x += 12.0;
        }
        lp.rect_filled(
            Rect::from_min_size(pos2(x, lrect.top() + 3.0), vec2(8.0, 8.0)),
            CornerRadius::same(2),
            *color,
        );
        let g =
            lp.fonts_mut(|f| f.layout_no_wrap(label.clone(), FontId::proportional(10.5), pal.weak));
        let tx = x + 13.0;
        x = tx + g.size().x;
        lp.galley(pos2(tx, lrect.top()), g, pal.weak);
    }
    ui.add_space(2.0);
    let (crc, _) = ui.allocate_exact_size(vec2(w, 104.0), Sense::hover());
    let cp = ui.painter().with_clip_rect(crc);
    let n = d.requests.len().min(12);
    if n == 0 {
        cp.text(
            crc.center(),
            Align2::CENTER_CENTER,
            "—",
            FontId::proportional(16.0),
            pal.weak,
        );
        return;
    }
    let mut max_v = 1.0_f64;
    for r in d.requests.iter().take(12) {
        let prompt_new = (r.prompt_tokens.unwrap_or(0) - r.reused.unwrap_or(0)).max(0) as f64;
        let outv = r.output_tokens.unwrap_or(0).max(0) as f64;
        max_v = max_v.max(prompt_new).max(outv);
    }
    let scaled_max = nice_max(max_v);
    let plot_top = crc.top() + 12.0;
    let base = crc.bottom() - 1.0;
    let plot_h = (base - plot_top).max(1.0);
    let group_w = crc.width() / n as f32;
    let bar_w = (group_w * 0.32).clamp(2.0, 14.0);
    let prompt_col = mix(pal.weak, pal.text, 0.4);
    let base_line = widgets::pane_border_color(ui);
    for idx in 0..n {
        let r = &d.requests[n - 1 - idx];
        let gx = crc.left() + idx as f32 * group_w;
        let total_w = bar_w * 2.0 + 2.0;
        let start = gx + (group_w - total_w).max(0.0) * 0.5;
        let prompt_new = (r.prompt_tokens.unwrap_or(0) - r.reused.unwrap_or(0)).max(0) as f64;
        let outv = r.output_tokens.unwrap_or(0).max(0) as f64;
        let hp = ((prompt_new / scaled_max).clamp(0.0, 1.0) as f32) * plot_h;
        let ho = ((outv / scaled_max).clamp(0.0, 1.0) as f32) * plot_h;
        if hp > 0.5 {
            cp.rect_filled(
                Rect::from_min_size(pos2(start, base - hp), vec2(bar_w, hp)),
                CornerRadius::same(1),
                prompt_col,
            );
        }
        if ho > 0.5 {
            cp.rect_filled(
                Rect::from_min_size(pos2(start + bar_w + 2.0, base - ho), vec2(bar_w, ho)),
                CornerRadius::same(1),
                pal.accent,
            );
        }
    }
    cp.line_segment(
        [pos2(crc.left(), base), pos2(crc.right(), base)],
        Stroke::new(1.0, base_line),
    );
    cp.text(
        pos2(crc.right() - 2.0, crc.top()),
        Align2::RIGHT_TOP,
        compact_tick(scaled_max),
        FontId::proportional(10.0),
        pal.weak,
    );
}

fn last_request_rows(d: &EngineDashboard) -> Vec<(String, String)> {
    if let Some(r) = d.requests.first() {
        let dec = r
            .decode_tok_s
            .map(|v| format!("{:.1} tok/s", v))
            .unwrap_or_else(|| "—".into());
        let sr = r
            .ttft_s
            .map(|v| format!("{:.2} s", v))
            .unwrap_or_else(|| "—".into());
        vec![
            (i18n::tr("Prompt tokens"), fmt_opt_i(r.prompt_tokens)),
            (i18n::tr("Reused from cache"), fmt_opt_i(r.reused)),
            (i18n::tr("Decode"), dec),
            ("TTFT".to_string(), sr),
        ]
    } else {
        Vec::new()
    }
}

fn last_request_natural_width(ui: &Ui, d: &EngineDashboard) -> f32 {
    let mut w = kv_heading_width(ui, "Last request");
    let rows = last_request_rows(d);
    if rows.is_empty() {
        w = w.max(text_width(ui, "—", FontId::proportional(12.0)));
    }
    for (label, value) in rows {
        w = w
            .max(text_width(ui, &label, FontId::proportional(10.5)))
            .max(text_width(ui, &value, FontId::monospace(13.0)));
    }
    w + 6.0
}

fn last_request_block(ui: &mut Ui, d: &EngineDashboard) {
    section_heading(ui, &i18n::tr("Last request"));
    ui.add_space(3.0);
    let rows = last_request_rows(d);
    if rows.is_empty() {
        ui.label(
            RichText::new("—")
                .size(12.0)
                .color(ui.visuals().weak_text_color()),
        );
    } else {
        for (label, value) in rows {
            stat_stacked(ui, &label, &value);
        }
    }
}

fn totals_block(ui: &mut Ui, d: &EngineDashboard) {
    section_heading(ui, &i18n::tr("Totals"));
    ui.add_space(2.0);
    for (label, value) in totals_rows(d) {
        kv_row(ui, &label, &value);
    }
}

// ---------------------------------------------------------------------------
// Slots pane
// ---------------------------------------------------------------------------

fn slot_state(slot: &DashSlot) -> (String, bool) {
    let s = slot.state.to_ascii_lowercase();
    let label = if s == "idle" || s.is_empty() {
        i18n::tr("Idle")
    } else if s == "prefill" {
        i18n::tr("Prefill")
    } else if s == "decode" || s == "generating" {
        i18n::tr("Generating")
    } else if s == "reading" {
        i18n::tr("Reading")
    } else {
        slot.state.clone()
    };
    (label, slot.is_processing || (!s.is_empty() && s != "idle"))
}

fn render_slots_tab(ui: &mut Ui, d: &EngineDashboard) {
    let pal = palette(ui);
    egui::ScrollArea::vertical()
        .id_salt("home_slots_tab")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add_space(2.0);
            if d.slots.is_empty() {
                ui.label(
                    RichText::new(i18n::tr("Loading data…"))
                        .size(12.0)
                        .color(pal.weak),
                );
                return;
            }
            for (idx, s) in d.slots.iter().enumerate() {
                if idx > 0 {
                    ui.add_space(16.0);
                }
                let (state_lbl, processing) = slot_state(s);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr_args("Slot {n}", &[("n", s.id.to_string())]))
                            .size(15.0)
                            .color(pal.strong),
                    );
                    ui.label(RichText::new(state_lbl).size(11.0).color(if processing {
                        pal.accent
                    } else {
                        pal.weak
                    }));
                    if !s.model.trim().is_empty() {
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(tr_args(
                                    "Model: {model}",
                                    &[("model", s.model.clone())],
                                ))
                                .size(11.0)
                                .color(pal.weak),
                            );
                        });
                    }
                });
                let tok = s.tok_s.unwrap_or(0.0);
                ui.label(RichText::new(format!("{:.1} tok/s", tok)).size(26.0).color(
                    if processing && tok > 0.0 {
                        pal.accent
                    } else {
                        pal.text
                    },
                ));
                let used = s.ctx_used.unwrap_or(0);
                let max_ctx = s.n_ctx.unwrap_or(0);
                ui.label(
                    RichText::new(format!(
                        "{}: {} / {}",
                        i18n::tr("Context"),
                        fmt_i(used),
                        if max_ctx > 0 {
                            fmt_i(max_ctx)
                        } else {
                            "—".into()
                        }
                    ))
                    .size(11.0)
                    .color(pal.weak),
                );
                let frac = if max_ctx > 0 {
                    used as f32 / max_ctx as f32
                } else {
                    0.0
                };
                fraction_bar(ui, frac, pal.accent);
                ui.add_space(6.0);
                kv_row(ui, &i18n::tr("Prompt tokens"), &fmt_opt_i(s.prompt_tokens));
                kv_row(ui, &i18n::tr("Generated"), &fmt_opt_i(s.generated));
                kv_row(ui, &i18n::tr("Reused from cache"), &fmt_opt_i(s.reused));
                kv_row(
                    ui,
                    "TTFT",
                    &s.ttft_s
                        .map(|v| format!("{:.2} s", v))
                        .unwrap_or_else(|| "—".into()),
                );
            }
            ui.add_space(4.0);
        });
}

// ---------------------------------------------------------------------------
// Hardware pane
// ---------------------------------------------------------------------------

fn paint_metric_chart(
    ui: &Ui,
    rect: Rect,
    label: &str,
    value: &str,
    values: &[f64],
    line: Color32,
    pal: &BoardPalette,
    fixed_max: Option<f64>,
) {
    let p = ui.painter().with_clip_rect(rect);
    p.text(
        rect.left_top() + vec2(0.0, 1.0),
        Align2::LEFT_TOP,
        label,
        FontId::proportional(10.0),
        pal.weak,
    );
    p.text(
        rect.right_top() + vec2(0.0, 1.0),
        Align2::RIGHT_TOP,
        value,
        FontId::monospace(11.0),
        pal.strong,
    );
    let chart = Rect::from_min_max(
        pos2(rect.left(), rect.top() + 17.0),
        pos2(rect.right(), rect.bottom()),
    );
    let alpha = if line == pal.accent { 34 } else { 16 };
    paint_area_chart(&p, chart, values, line, alpha, pal.weak, fixed_max);
}

fn gpu_column(ui: &mut Ui, d: &EngineDashboard, pal: &BoardPalette) {
    if d.hardware.gpus.is_empty() {
        ui.label(
            RichText::new(i18n::tr("No GPU readings"))
                .size(12.0)
                .color(pal.weak),
        );
        return;
    }
    for (idx, g) in d.hardware.gpus.iter().enumerate() {
        if idx > 0 {
            ui.add_space(16.0);
        }
        let name = d
            .hardware_static
            .gpus
            .iter()
            .find(|n| n.index == g.index)
            .map(|n| n.name.clone())
            .unwrap_or_default();
        let heading = if name.is_empty() {
            format!("GPU {}", g.index)
        } else {
            format!("GPU {} · {}", g.index, name)
        };
        ui.label(RichText::new(heading).size(14.0).color(pal.strong));
        ui.add_space(2.0);
        let hist = d.history.gpus.iter().find(|h| h.index == g.index);
        let w = ui.available_width().max(120.0);
        let gap = 10.0;
        let col_w = ((w - 2.0 * gap) / 3.0).max(40.0);
        let (rect, _) = ui.allocate_exact_size(vec2(w, 66.0), Sense::hover());
        let r0 = Rect::from_min_size(rect.left_top(), vec2(col_w, rect.height()));
        let r1 = Rect::from_min_size(
            pos2(rect.left() + col_w + gap, rect.top()),
            vec2(col_w, rect.height()),
        );
        let r2 = Rect::from_min_size(
            pos2(rect.left() + 2.0 * (col_w + gap), rect.top()),
            vec2(col_w, rect.height()),
        );
        let load_txt = g
            .util
            .map(|v| format!("{:.0} %", v))
            .unwrap_or_else(|| "—".into());
        paint_metric_chart(
            ui,
            r0,
            &i18n::tr("GPU load"),
            &load_txt,
            hist.map(|h| h.util.as_slice()).unwrap_or(&[]),
            pal.accent,
            pal,
            Some(100.0),
        );
        let power_txt = match (g.power, g.power_limit) {
            (Some(p), Some(l)) if l > 0.0 => format!("{:.0} / {:.0} W", p, l),
            (Some(p), _) => format!("{:.0} W", p),
            _ => "—".into(),
        };
        let muted = mix(pal.weak, pal.text, 0.35);
        paint_metric_chart(
            ui,
            r1,
            &i18n::tr("GPU power"),
            &power_txt,
            hist.map(|h| h.power.as_slice()).unwrap_or(&[]),
            muted,
            pal,
            None,
        );
        let temp_txt = g
            .temp
            .map(|v| format!("{:.0} °C", v))
            .unwrap_or_else(|| "—".into());
        paint_metric_chart(
            ui,
            r2,
            &i18n::tr("GPU temperature"),
            &temp_txt,
            hist.map(|h| h.temp.as_slice()).unwrap_or(&[]),
            muted,
            pal,
            None,
        );
        ui.add_space(4.0);
        let (used, total) = (g.mem_used, g.mem_total);
        let vram_txt = match (used, total) {
            (Some(u), Some(t)) if t > 0.0 => {
                format!("{} / {} GiB", fmt_gib(u), fmt_gib(t))
            }
            _ => "—".into(),
        };
        kv_row(ui, &i18n::tr("GPU memory"), &vram_txt);
        let frac = match (used, total) {
            (Some(u), Some(t)) if t > 0.0 => (u / t).clamp(0.0, 1.0) as f32,
            _ => 0.0,
        };
        fraction_bar(ui, frac, pal.accent);
    }
}

fn system_column(ui: &mut Ui, d: &EngineDashboard, pal: &BoardPalette) {
    let cpu_name = if d.hardware_static.cpu_name.trim().is_empty() {
        "CPU".to_string()
    } else {
        d.hardware_static.cpu_name.trim().to_string()
    };
    let cpu_txt = d
        .hardware
        .cpu
        .map(|v| format!("{:.1}%", v))
        .unwrap_or_else(|| "—".into());
    ui.horizontal(|ui| {
        ui.label(RichText::new(cpu_name).size(14.0).color(pal.strong));
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(cpu_txt).size(11.0).color(pal.weak));
        });
    });
    if let Some(cpu) = d.hardware.cpu {
        fraction_bar(ui, (cpu / 100.0) as f32, pal.accent);
    }
    ui.add_space(10.0);

    let ram_used = d.hardware.ram_used.unwrap_or(0.0);
    let ram_total = d.hardware.ram_total.unwrap_or(0.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("RAM").size(14.0).color(pal.strong));
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(format!(
                    "{} / {} GiB",
                    fmt_gib(ram_used),
                    fmt_gib(ram_total)
                ))
                .size(11.0)
                .color(pal.weak),
            );
        });
    });
    let ram_frac = if ram_total > 0.0 {
        (ram_used / ram_total).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    fraction_bar(ui, ram_frac, pal.accent);
    if let Some(pc) = d.hardware.ram_page_cache {
        kv_row(ui, &i18n::tr("Page cache"), &format!("{} GiB", fmt_gib(pc)));
    }
    ui.add_space(10.0);

    let w = ui.available_width().max(120.0);
    let (drect, _) = ui.allocate_exact_size(vec2(w, 64.0), Sense::hover());
    let disk_txt = d
        .hardware
        .disk_read_mb
        .map(|v| format!("{:.1} MB/s", v))
        .unwrap_or_else(|| "—".into());
    let muted = mix(pal.weak, pal.text, 0.35);
    paint_metric_chart(
        ui,
        drect,
        &i18n::tr("SSD read"),
        &disk_txt,
        &d.hardware.disk_hist,
        muted,
        pal,
        None,
    );
    ui.add_space(10.0);

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|x| x.as_secs_f64())
        .unwrap_or(0.0);
    let up_txt = d
        .started
        .map(|s| fmt_uptime((now - s).max(0.0)))
        .unwrap_or_else(|| "—".into());
    kv_row(ui, &i18n::tr("Uptime"), &up_txt);

    let driver = d.hardware_static.driver.trim();
    let cuda = d.hardware_static.cuda.trim();
    let driver_txt = if driver.is_empty() && cuda.is_empty() {
        "—".into()
    } else if cuda.is_empty() {
        driver.to_string()
    } else if driver.is_empty() {
        format!("CUDA {}", cuda)
    } else {
        format!("{} · CUDA {}", driver, cuda)
    };
    kv_row(ui, &i18n::tr("Driver"), &driver_txt);
}

fn render_hardware_tab(ui: &mut Ui, d: &EngineDashboard) {
    let pal = palette(ui);
    egui::ScrollArea::vertical()
        .id_salt("home_hardware_tab")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add_space(2.0);
            let w = ui.available_width();
            if w >= 860.0 {
                let gap = 18.0;
                let left = (w - gap) * 0.55;
                let right = w - gap - left;
                ui.spacing_mut().item_spacing.x = gap;
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(left);
                        gpu_column(ui, d, &pal);
                    });
                    ui.vertical(|ui| {
                        ui.set_width(right);
                        system_column(ui, d, &pal);
                    });
                });
            } else {
                gpu_column(ui, d, &pal);
                ui.add_space(14.0);
                system_column(ui, d, &pal);
            }
            ui.add_space(6.0);
        });
}

/// Placeholder title for the hero when there is no live board yet: what the
/// state line under the model shows ("Ready" / "Generating" / "Reading").
pub fn status_word(state: &str) -> String {
    match state.to_ascii_lowercase().as_str() {
        "generating" => i18n::tr("Generating"),
        "reading" => i18n::tr("Reading"),
        _ => i18n::tr("Ready"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_dashboard::DashRequest;

    #[test]
    fn formatters_group_digits_and_compact_ticks() {
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(4022), "4,022");
        assert_eq!(group_digits(733_633_910), "733,633,910");
        assert_eq!(compact_tick(1.5), "2");
        assert_eq!(compact_tick(1500.0), "1.5k");
        assert_eq!(compact_tick(262_000.0), "262k");
        assert_eq!(nice_max(0.5), 1.0);
        assert_eq!(nice_max(1050.4), 1500.0);
        assert_eq!(nice_max(57.4), 60.0);
    }

    #[test]
    fn hero_sections_are_equal_thirds() {
        let hero = Rect::from_min_size(pos2(10.0, 40.0), vec2(1280.0, 320.0));
        let [a, b, c] = hero_column_rects(hero);
        assert!((a.width() - b.width()).abs() < 1e-4);
        assert!((b.width() - c.width()).abs() < 1e-4);
        assert!((c.width() - a.width()).abs() < 1e-4);
        assert!((b.left() - a.right() - HERO_GAP).abs() < 1e-4);
        assert!((c.left() - b.right() - HERO_GAP).abs() < 1e-4);
        assert!((c.right() - hero.right()).abs() < 1e-4);
        assert!((a.top() - hero.top()).abs() < 1e-4);
        assert!((a.bottom() - hero.bottom()).abs() < 1e-4);
    }

    fn hex_cell_bbox(out: &egui::FullOutput) -> Option<(f32, f32)> {
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for sh in &out.shapes {
            if let egui::Shape::Path(p) = &sh.shape {
                if p.points.len() == 6 && p.fill != Color32::TRANSPARENT {
                    for pt in &p.points {
                        min_y = min_y.min(pt.y);
                        max_y = max_y.max(pt.y);
                    }
                }
            }
        }
        (min_y <= max_y).then_some((min_y, max_y))
    }

    fn tab_pane_height(ctx: &egui::Context, out: &egui::FullOutput) -> f32 {
        let fill = if ctx.global_style().visuals.dark_mode {
            Color32::from_rgb(0x22, 0x26, 0x2A)
        } else {
            Color32::from_rgb(0xF4, 0xF5, 0xF7)
        };
        out.shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => (r.fill == fill
                    && r.stroke.width == 0.0
                    && r.corner_radius == widgets::tab_pane_corner_radius()
                    && r.rect.height() > widgets::TAB_H + widgets::CORNER_R)
                    .then_some(r.rect.height()),
                _ => None,
            })
            .unwrap_or(0.0)
    }

    /// Drag the hero/tab splitter handle by `dy` pixels (headless gesture).
    fn drag_home_handle(board: &mut BoardView, size: egui::Vec2, dy: f32) {
        let d = test_board_dashboard();
        let ctx = egui::Context::default();
        let area = Rect::from_min_size(pos2(0.0, 0.0), size);
        let (_, handle_rect, _) = home_split_rects(area, board.hero_frac);
        let hx = handle_rect.center().x;
        let hy = handle_rect.center().y;
        let mut input = headless_board_input(size, None);
        // Frame 1 registers the widgets (band geometry).
        let mut out = ctx.run_ui(input.clone(), |ui| board.render(ui, &d, true, false));
        out.textures_delta.clear();
        // Frame 2: press on the handle.
        input
            .events
            .push(egui::Event::PointerMoved(egui::pos2(hx, hy)));
        input.events.push(egui::Event::PointerButton {
            pos: egui::pos2(hx, hy),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        let mut out = ctx.run_ui(input.clone(), |ui| board.render(ui, &d, true, false));
        out.textures_delta.clear();
        // Frame 3: drag, then release.
        input
            .events
            .push(egui::Event::PointerMoved(egui::pos2(hx, hy + dy)));
        let mut out = ctx.run_ui(input.clone(), |ui| board.render(ui, &d, true, false));
        out.textures_delta.clear();
        input.events.push(egui::Event::PointerButton {
            pos: egui::pos2(hx, hy + dy),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        let mut out = ctx.run_ui(input, |ui| board.render(ui, &d, true, false));
        out.textures_delta.clear();
    }

    #[test]
    fn hero_and_tabs_grow_with_the_window_and_the_map_uses_the_freed_space() {
        // Pure geometry: both blocks scale with the window height.
        let small = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 820.0));
        let big = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 1200.0));
        let (hero_s, handle, tabs_s) = home_split_rects(small, HOME_HERO_DEFAULT_FRAC);
        let (hero_b, _, tabs_b) = home_split_rects(big, HOME_HERO_DEFAULT_FRAC);
        assert!(
            hero_b.height() > hero_s.height(),
            "hero must grow with the window"
        );
        assert!(
            tabs_b.height() > tabs_s.height(),
            "tabs must grow with the window"
        );
        assert!((handle.height() - HOME_SPLIT_HANDLE_H).abs() < 1e-3);
        // The map uses the freed top and bottom bands: at the OLD fixed hero
        // height (320) the old 132 px row + key-line reserve left 186 px for
        // the map; the compact row and the removed line give the hexagon more.
        let old_map_h = 320.0 - 132.0 - 2.0;
        let hero = Rect::from_min_size(pos2(0.0, 0.0), vec2(410.0, 320.0));
        let map_rect = Rect::from_min_max(
            pos2(hero.left(), hero.top() + CHART_TOP),
            pos2(hero.right(), hero.bottom() - 2.0),
        );
        assert!(map_rect.height() > old_map_h);
        let layout = map_layout(547, map_rect);
        let ys: Vec<f32> = layout.centers.iter().map(|c| c.y).collect();
        let span = ys.iter().cloned().fold(f32::NEG_INFINITY, f32::max)
            - ys.iter().cloned().fold(f32::INFINITY, f32::min);
        assert!(
            span > old_map_h,
            "hexagon centre span {span} must beat the old {old_map_h}"
        );
    }

    #[test]
    fn home_render_paints_the_split_grip_and_grows_the_tab_pane() {
        let d = test_board_dashboard();
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        let mut frame = |size: egui::Vec2| -> egui::FullOutput {
            let mut out = ctx.run_ui(headless_board_input(size, None), |ui| {
                board.render(ui, &d, true, false);
            });
            out.textures_delta.clear();
            out
        };
        let small = frame(vec2(1280.0, 820.0));
        let big = frame(vec2(1280.0, 1200.0));
        assert!(
            tab_pane_height(&ctx, &big) > tab_pane_height(&ctx, &small),
            "the tab pane must grow with the window"
        );
        // The grip pill is painted centred in the splitter band.
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 820.0));
        let (_hero, handle, _tabs) = home_split_rects(area, board.hero_frac);
        let pill = small.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                (r.rect.size() - vec2(34.0, 6.0)).length() < 0.5
                    && (r.rect.center() - handle.center()).length() < 1.0
            }
            _ => false,
        });
        assert!(pill, "the splitter grip pill must be painted in the band");
        // The hexagon stays inside the (grown) hero column.
        let (hero_s, _h, _t) = home_split_rects(area, board.hero_frac);
        let bbox = hex_cell_bbox(&small).expect("hex map painted");
        assert!(
            bbox.1 <= hero_s.bottom(),
            "map bottom {} must stay inside the hero {}",
            bbox.1,
            hero_s.bottom()
        );
    }

    #[test]
    fn home_split_handle_drag_resizes_both_blocks_and_persists() {
        let size = vec2(1280.0, 900.0);
        let mut board = BoardView::default();
        let frac0 = board.hero_frac;
        drag_home_handle(&mut board, size, 120.0);
        assert!(
            board.hero_frac > frac0 + 0.05,
            "dragging the handle down must grow the hero: {} -> {}",
            frac0,
            board.hero_frac
        );
        let px = board
            .take_split()
            .expect("drag marks the split for persisting");
        assert!(board.take_split().is_none(), "the split is taken once");
        let total = (size.y - HOME_SPLIT_HANDLE_H) as i64;
        assert_eq!(px[0] as i64 + px[1] as i64, total);
        // A far drag clamps to the minimum sides instead of collapsing them.
        let mut board2 = BoardView::default();
        drag_home_handle(&mut board2, size, 2000.0);
        let total = size.y - HOME_SPLIT_HANDLE_H;
        let max_frac = 1.0 - (HOME_SPLIT_MIN_SIDE / total).min(0.45);
        assert!(
            board2.hero_frac <= max_frac + 1e-6,
            "hero fraction must clamp: {} > {}",
            board2.hero_frac,
            max_frac
        );
    }

    #[test]
    fn home_split_restore_roundtrip_and_defaults() {
        let mut b = BoardView::default();
        assert!((b.hero_frac - HOME_HERO_DEFAULT_FRAC).abs() < 1e-6);
        b.restore_split(&[300, 700]);
        assert!((b.hero_frac - 0.3).abs() < 1e-6);
        b.restore_split(&[]);
        assert!(
            (b.hero_frac - 0.3).abs() < 1e-6,
            "invalid saved keeps the current ratio"
        );
        let mut b2 = BoardView::default();
        b2.restore_split(&[0, 5]);
        assert!((b2.hero_frac - HOME_HERO_DEFAULT_FRAC).abs() < 1e-6);
        // Geometry: the three rects tile the area; a tiny area clamps the
        // fraction so neither side collapses.
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 700.0));
        let (hero, handle, tabs) = home_split_rects(area, b2.hero_frac);
        assert!((handle.height() - HOME_SPLIT_HANDLE_H).abs() < 1e-3);
        assert!((hero.bottom() - handle.top()).abs() < 1e-3);
        assert!((handle.bottom() - tabs.top()).abs() < 1e-3);
        assert!((hero.height() + handle.height() + tabs.height() - area.height()).abs() < 1e-3);
        let tiny = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 300.0));
        let (h2, _, _) = home_split_rects(tiny, 0.99);
        let total = tiny.height() - HOME_SPLIT_HANDLE_H;
        assert!(
            h2.height() <= total * 0.55 + 1.0,
            "the fraction clamps to the minimum sides: {}",
            h2.height()
        );
    }

    #[test]
    fn map_info_line_is_gone_and_spill_warnings_live_in_map_tooltip() {
        let mut d = test_board_dashboard();
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| {
            s.interaction.tooltip_delay = 0.0;
            s.interaction.show_tooltips_only_when_still = false;
        });
        let size = vec2(1280.0, 900.0);
        let mut frame = |d: &EngineDashboard, at: Option<Pos2>| -> String {
            let mut out = ctx.run_ui(headless_board_input(size, at), |ui| {
                board.render(ui, d, true, false);
            });
            out.textures_delta.clear();
            headless_texts(&out).join("\n")
        };
        // Experts map without spill: no info line under the map.
        let joined = frame(&d, None);
        assert!(
            !joined.contains("experts a cell"),
            "info line must be gone: {joined}"
        );
        assert!(!joined.contains("Glow"), "glow hint must be gone: {joined}");
        // Spill warning moved into the map tooltip (user request 27.12.2026:
        // «это помести в тултип»): no visible line under the map anymore.
        d.engine.spill_experts = Some(14400);
        d.engine.spill_bytes = Some(123_951_513_600f64);
        let _ = frame(&d, None);
        let visible = frame(&d, None);
        assert!(
            !visible.contains("experts on SSD"),
            "spill line must not be painted under the map: {visible}"
        );
        // Hover the map: the tooltip carries the warning.
        let col_w = (1280.0 - HERO_GAP * 2.0) / 3.0;
        let exp_left = 2.0 * (col_w + HERO_GAP);
        let _ = frame(&d, Some(pos2(exp_left + 100.0, 240.0)));
        let hovered = frame(&d, None);
        assert!(
            hovered.contains("experts on SSD"),
            "spill warning must be in the map tooltip: {hovered}"
        );
        // No map at all and no requests: the fallback line is gone too.
        let mut d2 = EngineDashboard::default();
        d2.engine.expert_total = 100;
        let joined = frame(&d2, None);
        assert!(
            !joined.contains("no request yet"),
            "fallback line must be gone: {joined}"
        );
        assert!(
            !joined.contains("last request's lookups"),
            "fallback line must be gone: {joined}"
        );
    }

    /// First painted galley whose text equals `text`: `(pos, color, height)`.
    fn text_galley(out: &egui::FullOutput, text: &str) -> Option<(Pos2, Color32, f32)> {
        out.shapes.iter().find_map(|sh| match &sh.shape {
            egui::Shape::Text(t) if t.galley.text() == text => {
                Some((t.pos, t.fallback_color, t.galley.size().y))
            }
            _ => None,
        })
    }

    /// First painted galley whose text starts with `prefix`.
    fn text_galley_prefix(out: &egui::FullOutput, prefix: &str) -> Option<(Pos2, Color32, f32)> {
        out.shapes.iter().find_map(|sh| match &sh.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with(prefix) => {
                Some((t.pos, t.fallback_color, t.galley.size().y))
            }
            _ => None,
        })
    }

    /// Typographic baseline (absolute y) of painted galleys with exactly
    /// `text`; `min_h` filters by galley height (≥ 20 keeps only hero figures,
    /// dropping same-text body-table rows like the request rate column).
    fn text_baselines_filtered(out: &egui::FullOutput, text: &str, min_h: f32) -> Vec<f32> {
        out.shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::Shape::Text(t) if t.galley.text() == text && t.galley.size().y >= min_h => {
                    let r = t.galley.rows.first()?;
                    let gl = r.glyphs.first()?;
                    Some(t.pos.y + r.pos.y + gl.pos.y)
                }
                _ => None,
            })
            .collect()
    }

    fn text_baselines(out: &egui::FullOutput, text: &str) -> Vec<f32> {
        text_baselines_filtered(out, text, 0.0)
    }

    #[test]
    fn hero_values_scale_by_rate_and_vram_with_a_fixed_baseline() {
        // Value-driven sizing (user report 28.12.2026: digits scaled from the
        // tok/s and VRAM levels, no jumps active↔idle).
        let s1 = hero_speed_font_px(Some(1.0));
        let s10 = hero_speed_font_px(Some(10.0));
        let s100 = hero_speed_font_px(Some(100.0));
        let s1000 = hero_speed_font_px(Some(1000.0));
        assert!(s1 < s10 && s10 < s100 && s100 < s1000);
        assert_eq!(s1000, HERO_VALUE_MAX_PX);
        assert_eq!(hero_speed_font_px(None), HERO_VALUE_MIN_PX);
        assert_eq!(hero_speed_font_px(Some(0.0)), HERO_VALUE_MIN_PX);
        assert!(hero_share_font_px(Some(0.1)) < hero_share_font_px(Some(0.63)));
        assert_eq!(hero_share_font_px(Some(1.0)), HERO_VALUE_MAX_PX);
        assert_eq!(hero_share_font_px(None), HERO_VALUE_MIN_PX);

        let ctx = egui::Context::default();
        let size = vec2(1280.0, 900.0);
        let mut board = BoardView::default();
        let mut frame = |d: &EngineDashboard| -> egui::FullOutput {
            let mut out = ctx.run_ui(headless_board_input(size, None), |ui| {
                board.render(ui, d, true, false);
            });
            out.textures_delta.clear();
            out
        };
        // Live: generating at a slow 10 tok/s plus one real long read (2000
        // tok/s), so Decode is a small active figure and Prefill a big plain
        // one — size follows the rate level, colour the activity.
        let mut live = test_board_dashboard();
        live.live.state = "generating".into();
        live.live.tok_s = 10.0;
        live.requests.push(DashRequest {
            prompt_tokens: Some(2000),
            prompt_ms: Some(1000.0),
            ..Default::default()
        });
        let out_live = frame(&live);
        // Idle: same last request rate 10 tok/s — the same figure size, only
        // its colour turns plain.
        let mut idle = test_board_dashboard();
        idle.live.state = "ready".into();
        idle.live.tok_s = 0.0;
        idle.slots.clear();
        idle.requests.push(DashRequest {
            decode_tok_s: Some(10.0),
            ..Default::default()
        });
        let out_idle = frame(&idle);

        let (live_pos, live_c, live_h) = text_galley(&out_live, "10.0").expect("live decode value");
        let (_idle_pos, idle_c, idle_h) =
            text_galley(&out_idle, "10.0").expect("idle decode value");
        // Same value → identical size regardless of active/idle: no jump.
        assert!(
            (live_h - idle_h).abs() < 0.5,
            "same rate must keep the same size: {live_h} vs {idle_h}"
        );
        // Higher reading rate (2000 tok/s) → visibly larger than 10 tok/s.
        let (_, pre_c, pre_h) = text_galley(&out_live, "2,000").expect("prefill value");
        assert!(
            pre_h > live_h * 1.25,
            "higher tok/s must enlarge the figure: {pre_h} vs {live_h}"
        );
        assert!(
            live_pos.y >= 14.0,
            "the figure touches the caption: top {}",
            live_pos.y
        );
        // Glyph baseline is fixed (user request 29.12.2026: «цифры и tok/s
        // на одно уровне»): the same rate keeps the identical baseline, and
        // a larger figure shares that same baseline instead of moving.
        let live_bases = text_baselines_filtered(&out_live, "10.0", 20.0);
        let idle_bases = text_baselines_filtered(&out_idle, "10.0", 20.0);
        assert_eq!(live_bases.len(), 1, "one live decode figure");
        assert_eq!(idle_bases.len(), 1, "one idle decode figure");
        let live_base = live_bases[0];
        let idle_base = idle_bases[0];
        assert!(
            (live_base - idle_base).abs() < 0.5,
            "same rate must keep the same glyph baseline: {live_base} vs {idle_base}"
        );
        let pre_base = text_baselines_filtered(&out_live, "2,000", 20.0)[0];
        assert!(
            (pre_base - live_base).abs() < 0.5,
            "different figure sizes must sit on one baseline: {pre_base} vs {live_base}"
        );
        // Decode and Prefill units («tok/s») sit on their figures' baseline,
        // not below it.
        let unit_bases = text_baselines(&out_live, "tok/s");
        assert_eq!(
            unit_bases.len(),
            2,
            "decode + prefill units: {unit_bases:?}"
        );
        for ub in &unit_bases {
            assert!(
                (*ub - live_base).abs() < 0.5 || (*ub - pre_base).abs() < 0.5,
                "tok/s baseline {ub} must equal a figure baseline ({live_base} / {pre_base})"
            );
        }
        // Highlighted when active, plain when idle; an idle Prefill shares
        // the plain colour even though its rate makes it larger.
        assert_ne!(live_c, idle_c, "the active figure must be highlighted");
        assert_eq!(pre_c, idle_c, "idle figures share the plain colour");
        // The sub-line sits at a constant offset below the fixed baseline.
        let sub_live = text_galley_prefix(&out_live, "1 slot").expect("live sub line");
        let sub_idle = text_galley_prefix(&out_idle, "1 slot").expect("idle sub line");
        let off_live = sub_live.0.y - live_base;
        let off_idle = sub_idle.0.y - idle_base;
        assert!(
            (off_live - off_idle).abs() < 0.5
                && (off_live - (HERO_SUB_TOP - HERO_VALUE_BASE)).abs() < 0.5,
            "sub line must hold a constant offset under the baseline: {off_live} / {off_idle}"
        );
        // Experts figure scales with the VRAM share too: 20% smaller than 80%.
        let mut low = test_board_dashboard();
        low.requests.push(DashRequest {
            hit_rate: Some(0.2),
            pcie_share: Some(0.0),
            ssd_share: Some(0.0),
            ..Default::default()
        });
        let mut high = test_board_dashboard();
        high.requests.push(DashRequest {
            hit_rate: Some(0.8),
            pcie_share: Some(0.0),
            ssd_share: Some(0.0),
            ..Default::default()
        });
        let out_low = frame(&low);
        let out_high = frame(&high);
        let (_, _, low_h) = text_galley(&out_low, "19.9%")
            .or_else(|| text_galley(&out_low, "20.0%"))
            .expect("low VRAM value");
        let (_, _, high_h) = text_galley(&out_high, "79.9%")
            .or_else(|| text_galley(&out_high, "80.0%"))
            .expect("high VRAM value");
        assert!(
            high_h > low_h * 1.15,
            "higher VRAM share must enlarge Experts: {high_h} vs {low_h}"
        );
    }

    #[test]
    fn requests_table_scrolls_itself_and_not_the_whole_tab() {
        let mut d = test_board_dashboard();
        d.requests = (0..12)
            .map(|i| DashRequest {
                id: format!("req-{i}"),
                path: "/v1/chat/completions".into(),
                slot: 0,
                output_tokens: Some(1000 + i as i64),
                decode_tok_s: Some(50.0 + i as f64),
                duration_s: Some(10.0 + i as f64),
                ..Default::default()
            })
            .collect();
        let ctx = egui::Context::default();
        // Short pane: 12 rows (20 + 12*19 = 248 px) do not fit, so only the
        // rows may scroll — the rest of the tab stays put.
        let size = vec2(1280.0, 620.0);
        let mut board = BoardView::default();
        let mut frame = |input: egui::RawInput| -> egui::FullOutput {
            let mut out = ctx.run_ui(input, |ui| board.render(ui, &d, true, false));
            out.textures_delta.clear();
            out
        };
        let out1 = frame(headless_board_input(size, None));
        let header = text_galley(&out1, "Time").expect("table header painted");
        // Section headings are painted upper-cased.
        let chart = text_galley(&out1, "TOKENS PER REQUEST").expect("chart painted");
        // Wheel over the table body. Negative Y moves the content up (the
        // scroll offset has an inverted axis); small point deltas go straight
        // to the smooth scroll delta, so one frame per notch is enough.
        let pointer = pos2(header.0.x + 10.0, header.0.y + 40.0);
        let wheel_input = || {
            let mut input = headless_board_input(size, Some(pointer));
            input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -5.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::default(),
            });
            input
        };
        let out2 = frame(wheel_input());
        let out3 = frame(wheel_input());
        // Header and chart columns did not move.
        let header2 = text_galley(&out2, "Time").expect("header after one notch");
        let header3 = text_galley(&out3, "Time").expect("header after scroll");
        let chart2 = text_galley(&out2, "TOKENS PER REQUEST").expect("chart after one notch");
        let chart3 = text_galley(&out3, "TOKENS PER REQUEST").expect("chart after scroll");
        assert!(
            (header2.0.y - header.0.y).abs() < 0.5 && (header3.0.y - header.0.y).abs() < 0.5,
            "the pinned header moved: {} -> {} -> {}",
            header.0.y,
            header2.0.y,
            header3.0.y
        );
        assert!(
            (chart2.0.y - chart.0.y).abs() < 0.5 && (chart3.0.y - chart.0.y).abs() < 0.5,
            "the other columns moved: {} -> {} -> {}",
            chart.0.y,
            chart2.0.y,
            chart3.0.y
        );
        // The rows did.
        let row1 = text_galley(&out1, "req-0").expect("row painted");
        let row3 = text_galley(&out3, "req-0").expect("row after scroll");
        assert!(
            (row3.0.y - row1.0.y).abs() > 1.0,
            "the rows must scroll: {} -> {}",
            row1.0.y,
            row3.0.y
        );
    }

    #[test]
    fn web_chart_axis_follows_the_fixed_ladder_and_tail_pads_front() {
        // Web Console `nice`: next fixed step above v*1.15 (40 -> 50, 142 -> 200).
        assert_eq!(web_nice(40.0), 50.0);
        assert_eq!(web_nice(142.0), 200.0);
        assert_eq!(web_nice(210.0), 250.0);
        assert_eq!(web_nice(50000.0), 60000.0);
        let series = tail_series(&[1.0, 2.0, 3.0], false);
        assert_eq!(series.len(), HIST_SAMPLES);
        assert!(series[..HIST_SAMPLES - 3].iter().all(|v| v.is_none()));
        assert_eq!(
            &series[HIST_SAMPLES - 3..],
            &[Some(1.0), Some(2.0), Some(3.0)]
        );
        let max = chart_max_of(&series, Some(1050.4));
        assert_eq!(max, 1500.0, "axis ladder includes the shown figure");
        // Prefill zero samples stay on the line; negative/missing are gaps.
        let pre = tail_series(&[1200.0, 0.0, -1.0, f64::NAN], true);
        assert_eq!(
            &pre[HIST_SAMPLES - 4..],
            &[Some(1200.0), Some(0.0), None, None]
        );
        assert_eq!(web_tick(2000.0), "2k");
        assert_eq!(web_tick(142.0), "142");
    }

    #[test]
    fn expert_map_fits_the_slice_count_to_a_symmetric_hexagon() {
        // The engine sends 576 slices; the largest centred hexagonal number
        // <= 576 is 547 (n=14 per side) — the only count whose rows tile a
        // perfectly symmetric hexagon (user request 27.12.2026: the rows must
        // run 14 -> 15 -> ... -> 27 (centre) -> ... -> 15 -> 14).
        let k = centered_hex_radius(576);
        assert_eq!(k, 13);
        assert_eq!(centered_hex_count(k), 547);
        let profile = centered_hex_profile(k);
        assert_eq!(profile.len(), 27);
        assert_eq!(profile.iter().sum::<usize>(), 547);
        // Rows widen by exactly one per step to the centre, then mirror.
        for i in 0..13 {
            assert_eq!(profile[i + 1], profile[i] + 1, "row {i} must grow by 1");
        }
        for i in 0..14 {
            assert_eq!(profile[i], profile[26 - i], "rows must be symmetric");
        }
        assert_eq!(profile[13], 27, "centre row is the widest");
        assert_eq!(profile.first(), Some(&14));
        assert_eq!(profile.last(), Some(&14));

        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(372.0, 200.0));
        let layout = map_layout(547, rect);
        assert_eq!(layout.centers.len(), 547);
        assert_eq!(layout.row_cells.len(), 27);
        assert_eq!(layout.row_cells[0].len(), 14);
        assert_eq!(layout.row_cells[13].len(), 27);
        assert_eq!(layout.row_cells[26].len(), 14);
        // Every cell centre stays inside the rect (rounded to half a pixel).
        for c in &layout.centers {
            assert!(c.x >= rect.left() - 0.5 && c.x <= rect.right() + 0.5);
            assert!(c.y >= rect.top() - 0.5 && c.y <= rect.bottom() + 0.5);
        }
        // The centre row is the widest; the top/bottom rows are narrower and
        // share its horizontal centre (a symmetric hexagon, not a skewed one).
        let row_center = |row: usize| {
            let cells = &layout.row_cells[row];
            let xs: Vec<f32> = cells.iter().map(|&i| layout.centers[i].x).collect();
            let min = xs.iter().cloned().fold(f32::INFINITY, f32::min);
            let max = xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
            ((min + max) / 2.0, max - min)
        };
        let (tc, tw) = row_center(0);
        let (mc, mw) = row_center(13);
        let (bc, bw) = row_center(26);
        assert!(mw > tw && mw > bw, "centre row must be the widest");
        assert!((tc - mc).abs() < 1.0, "top row not centred on the middle");
        assert!(
            (bc - mc).abs() < 1.0,
            "bottom row not centred on the middle"
        );
    }

    #[test]
    fn split_fallback_uses_a_centred_hexagon_not_the_old_640_block() {
        // After a model switch the engine's per-cell map is empty for a
        // moment; the fallback split must still tile a hexagon (user report
        // 28.12.2026: it turned into a shapeless 36-column rectangle).
        assert_eq!(
            centered_hex_count(centered_hex_radius(SPLIT_CELLS)),
            SPLIT_CELLS
        );
        assert_eq!(SPLIT_CELLS, 631);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(372.0, 200.0));
        let layout = map_layout(SPLIT_CELLS, rect);
        assert_eq!(layout.centers.len(), 631);
        assert_eq!(layout.row_cells.len(), 29, "29 hex rows, not 18 blocks");
        assert_eq!(layout.row_cells[0].len(), 15);
        assert_eq!(layout.row_cells[14].len(), 29);
        assert_eq!(layout.row_cells[28].len(), 15);
        // The old 640-cell split fell to 36 columns x 18 rows; its silhouette
        // was a rectangle. Here every row grows by one from the edge to the
        // centre (15..29), which is the hexagonal profile.
        assert!(layout.row_cells[14].len() > layout.row_cells[0].len());
        assert_eq!(
            layout.row_cells[14].len(),
            layout.row_cells[14 - 1].len() + 1
        );
    }

    #[test]
    fn fallback_map_after_model_switch_is_hexagonal() {
        // Simulate the engine right after a model switch: the snapshot has
        // requests but no per-cell experts map (`experts_map: null`). The
        // fallback tier split must still paint a hexagon (631 cells in 29
        // rows 15..29..15), not the old 36x18 rectangle (user report
        // 28.12.2026).
        let mut d = test_board_dashboard();
        d.experts_map = crate::engine_dashboard::DashExpertsMap::default();
        d.live.state = "idle".into();
        d.live.tok_s = 0.0;
        let v = serde_json::json!({
            "live": {"state": "idle"},
            "requests": [{
                "id": "r", "time": 1.0, "hit_rate": 0.63, "pcie_share": 0.0, "ssd_share": 0.37
            }]
        });
        d.requests = crate::engine_dashboard::parse_dashboard_value(&v)
            .unwrap()
            .requests;
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(headless_board_input(vec2(1280.0, 900.0), None), |ui| {
            board.render(ui, &d, true, false)
        });
        out.textures_delta.clear();
        // Collect the hex cell centres by average vertex position.
        let mut rows: std::collections::BTreeMap<i32, Vec<f32>> = std::collections::BTreeMap::new();
        let mut hexes = 0usize;
        for sh in &out.shapes {
            if let egui::epaint::Shape::Path(p) = &sh.shape {
                if p.points.len() == 6 && p.fill != Color32::TRANSPARENT {
                    let cx = p.points.iter().map(|q| q.x).sum::<f32>() / 6.0;
                    let cy = p.points.iter().map(|q| q.y).sum::<f32>() / 6.0;
                    // The map starts at CHART_TOP; the hero's legend swatches
                    // (small hexes) sit above it and are not map cells.
                    if cy < CHART_TOP {
                        continue;
                    }
                    hexes += 1;
                    rows.entry((cy * 4.0).round() as i32).or_default().push(cx);
                }
            }
        }
        assert_eq!(hexes, SPLIT_CELLS, "fallback must paint all 631 hex cells");
        assert_eq!(rows.len(), 29, "hex silhouette has 29 rows, not 18");
        let widths: Vec<usize> = rows.values().map(|v| v.len()).collect();
        assert_eq!(widths[0], 15);
        assert_eq!(widths[14], 29);
        assert_eq!(widths[28], 15);
        // No cell of the fallback spills into a 36-column band: the widest
        // row is the hexagon side (29 cells).
        assert_eq!(widths.iter().copied().max(), Some(29));
    }

    // ---- Hourglass placeholder (empty matrix) ----

    /// A representative experts-column map layout for the pure geometry tests.
    fn hg_test_layout() -> MapLayout {
        map_layout(
            SPLIT_CELLS,
            Rect::from_min_size(pos2(0.0, 0.0), vec2(372.0, 220.0)),
        )
    }

    /// Count hourglass cells by category for a clock, mirroring
    /// `paint_hourglass`' coordinate un-rotation so the tests exercise the same
    /// geometry. Categories: `[glass, sand_top, sand_bot, lit]`.
    fn hg_tone_counts(layout: &MapLayout, clock: f32) -> [usize; 4] {
        let f = hourglass_frame(clock);
        let mut counts = [0usize; 4];
        let flipping = f.theta.abs() > 1e-4;
        let (cos, sin) = if flipping {
            (f.theta.cos(), f.theta.sin())
        } else {
            (1.0, 0.0)
        };
        for &c in layout.centers.iter() {
            let ux = (c.x - layout.center.x) / layout.sx;
            let uy = (c.y - layout.center.y) / layout.sx;
            let (xr, yr) = if flipping {
                (ux * cos + uy * sin, -ux * sin + uy * cos)
            } else {
                (ux, uy)
            };
            let ax = xr.abs();
            let ay = yr.abs();
            if hg_glass_tone(ax, ay) >= 0.5 {
                counts[0] += 1;
            }
            if hg_sand_tone(ax, yr, &f) >= 0.4 {
                if yr < 0.0 {
                    counts[1] += 1;
                } else {
                    counts[2] += 1;
                }
            }
            if hg_tone_at(xr, yr, &f) >= 0.07 {
                counts[3] += 1;
            }
        }
        counts
    }

    /// The heartbeat placeholder runs only while no model is loaded; with a
    /// loaded model the idle hourglass returns (user task 31.12.2026).
    #[test]
    fn heartbeat_runs_only_without_loaded_model() {
        let mut d = test_board_dashboard();
        let ctx = egui::Context::default();
        let size = egui::vec2(1280.0, 820.0);
        let render = |board: &mut BoardView,
                      d: &EngineDashboard,
                      model_loaded: bool|
         -> (egui::FullOutput, Color32) {
            {
                let mut accent = Color32::TRANSPARENT;
                let mut out = ctx.run_ui(headless_board_input(size, None), |ui| {
                    accent = palette(ui).accent;
                    board.render(ui, d, model_loaded, false);
                });
                out.textures_delta.clear();
                (out, accent)
            }
        };
        // No model loaded per /v1/models (UI truth): heartbeat over a
        // neutral hex field EVEN when the stale SSE `engine.model` still
        // names a model (user hit 31.12.2026).
        d.engine.model = "Stale".to_string();
        d.live.state = "idle".to_string();
        d.slots.clear();
        d.experts_map = crate::engine_dashboard::DashExpertsMap::default();
        let mut board = BoardView::default();
        let (out, accent) = render(&mut board, &d, false);
        assert!(
            board.heartbeat_active(),
            "heartbeat must run without a model"
        );
        assert!(!board.hourglass_active(), "hourglass stays away");
        let near_accent = |c: Color32| {
            (c.r() as i32 - accent.r() as i32).abs() <= 48
                && (c.g() as i32 - accent.g() as i32).abs() <= 48
                && (c.b() as i32 - accent.b() as i32).abs() <= 48
        };
        let accent_cells = out
            .shapes
            .iter()
            .filter(|sh| matches!(&sh.shape, egui::epaint::Shape::Path(p) if near_accent(p.fill)))
            .count();
        assert!(accent_cells > 20, "heart cells painted: {accent_cells}");
        // The placeholder keeps the FULL matrix (631 cells, 29 rows) and the
        // heart is drawn as a multi-step halftone gradient, not a two-tone
        // silhouette (user complaint 31.12.2026: «я не просил менять размер
        // матрицы!!!!! сама анимация примитивная, нет полутонов»).
        let mut rows: std::collections::BTreeSet<i32> = Default::default();
        let mut shades: std::collections::BTreeSet<(u8, u8, u8, u8)> = Default::default();
        let mut hexes = 0usize;
        for sh in &out.shapes {
            if let egui::epaint::Shape::Path(p) = &sh.shape {
                if p.points.len() == 6 {
                    let cy = p.points.iter().map(|q| q.y).sum::<f32>() / 6.0;
                    if cy < CHART_TOP {
                        continue;
                    }
                    hexes += 1;
                    rows.insert((cy * 4.0).round() as i32);
                    if p.fill.a() > 0 {
                        shades.insert((p.fill.r(), p.fill.g(), p.fill.b(), p.fill.a()));
                    }
                }
            }
        }
        assert!(
            hexes >= SPLIT_CELLS,
            "heart placeholder uses full matrix: {hexes}"
        );
        assert_eq!(rows.len(), 29, "placeholder matrix keeps 29 hex rows");
        assert!(
            shades.len() >= 6,
            "heart halftone has multiple accent shades: {}",
            shades.len()
        );
        // Model loaded: hourglass back, heartbeat off.
        d.engine.model = "Model".to_string();
        let mut board2 = BoardView::default();
        let (_out2, _a2) = render(&mut board2, &d, true);
        assert!(!board2.heartbeat_active());
        assert!(
            board2.hourglass_active(),
            "idle hourglass returns with a model"
        );
    }

    /// While the model loads, the hourglass runs (user choice
    /// 31.12.2026: «часы во время загрузки модели»).
    #[test]
    fn hourglass_runs_while_model_loading() {
        let mut d = test_board_dashboard();
        d.engine.model = String::new();
        d.live.state = "idle".to_string();
        d.slots.clear();
        d.experts_map = crate::engine_dashboard::DashExpertsMap::default();
        let ctx = egui::Context::default();
        let mut board = BoardView::default();
        let mut out = ctx.run_ui(
            headless_board_input(egui::vec2(1280.0, 820.0), None),
            |ui| board.render(ui, &d, false, true),
        );
        out.textures_delta.clear();
        assert!(board.hourglass_active(), "hourglass runs while loading");
        assert!(
            !board.heartbeat_active(),
            "heartbeat stays away while loading"
        );
        // Loading hourglass also keeps the full 631-cell / 29-row matrix
        // (user complaint 31.12.2026: matrix must not shrink).
        let mut rows: std::collections::BTreeSet<i32> = Default::default();
        let mut hexes = 0usize;
        for sh in &out.shapes {
            if let egui::epaint::Shape::Path(p) = &sh.shape {
                if p.points.len() == 6 {
                    let cy = p.points.iter().map(|q| q.y).sum::<f32>() / 6.0;
                    if cy < CHART_TOP {
                        continue;
                    }
                    hexes += 1;
                    rows.insert((cy * 4.0).round() as i32);
                }
            }
        }
        assert!(
            hexes >= SPLIT_CELLS,
            "loading hourglass uses full matrix: {hexes}"
        );
        assert_eq!(rows.len(), 29, "loading matrix keeps 29 hex rows");
    }

    /// Heartbeat phase keyframes (rest → strong beat → dip → softer beat →
    /// still pause) and the heart implicit mask sanity (user 01.01.2027:
    /// «сама анимация не похожа на сердцебиение» — a real pulse is a sharp
    /// double thump with a pause, not a slow swell).
    #[test]
    fn heart_phase_keyframes_and_mask() {
        // Rest (diastole) at the cycle start.
        let (s0, g0) = heart_phase(0.0);
        assert!((s0 - 0.90).abs() < 1e-3 && (g0 - 0.30).abs() < 1e-3);
        // First beat: the STRONG peak at t = 0.08.
        let (s1, g1) = heart_phase(HEART_CYCLE * 0.08);
        assert!(
            (s1 - 1.08).abs() < 1e-3 && (g1 - 1.0).abs() < 1e-3,
            "first beat: {s1} {g1}"
        );
        // Second beat: softer, at t = 0.30.
        let (s2, g2) = heart_phase(HEART_CYCLE * 0.30);
        assert!(
            (s2 - 1.03).abs() < 1e-3 && (g2 - 0.85).abs() < 1e-3,
            "second beat: {s2} {g2}"
        );
        assert!(s2 < s1 && g2 < g1, "second beat softer than the first");
        // The dip between the beats returns to the rest scale.
        let (sd, gd) = heart_phase(HEART_CYCLE * 0.24);
        assert!((sd - 0.90).abs() < 1e-3 && gd >= g0, "dip: {sd} {gd}");
        // Still pause from 0.46 to the end of the cycle.
        let (sr, gr) = heart_phase(HEART_CYCLE * 0.70);
        assert!(
            (sr - 0.90).abs() < 1e-3 && (gr - 0.30).abs() < 1e-3,
            "pause: {sr} {gr}"
        );
        // Seamless wrap back to rest.
        let (we, ge) = heart_phase(HEART_CYCLE - 1e-4);
        assert!((we - 0.90).abs() < 0.02 && (ge - 0.30).abs() < 0.02);
        assert!(heart_inside(0.0, 0.0));
        assert!(heart_inside(0.5, 0.2));
        assert!(!heart_inside(1.0, 0.0));
        assert!(!heart_inside(0.0, 1.1));
    }

    /// Typical hex radius in heart-local units for the boundary checks:
    /// measured 0.060–0.073 across the beat cycle on both the 372×620 test
    /// rect and the real 1280×820 window.
    const TEST_CELL_R: f32 = 0.065;

    /// Outside the silhouette the background is NEVER painted (tone zero at
    /// every glow, no bg-mixed shades — cells with centre outside the
    /// contour are dropped entirely, so no protruding hex bumps), coverage
    /// dims the boundary cells INSIDE the contour, the rim keeps its bright
    /// floor at every glow, the geometric distance is uniform around the
    /// silhouette, the mapping is isotropic, at REST the heart is the old
    /// small lowered silhouette ([`HEART_Y_SHIFT`] > 0), and the beat
    /// ANIMATION grows it to the matrix's edge rows at the peak
    /// (user requests 01.01.2027: «фон не надо закрашивать», «по краям
    /// сделай немного полутона», «надо лучше сгладить края сердца», «убрать
    /// эти торчащие хексагоны … сердце смотрится рваным»; 02.01.2027:
    /// «верни какое было раньше, только анимацию сделай больше, как
    /// сейчас»).
    #[test]
    fn heart_border_contrast_centring_and_peak_fit() {
        // Outside the silhouette the tone is zero at every glow: the
        // background cells are left to the neutral grid, never washed in
        // accent/bg mixes. Even a cell barely outside is dropped — no
        // protruding hex may be painted past the contour.
        for glow in [0.30, 0.65, 1.00] {
            assert_eq!(
                heart_tone(heart_distance(0.0, -1.30), glow, TEST_CELL_R),
                0.0
            );
            assert_eq!(heart_tone(heart_distance(2.0, 0.0), glow, TEST_CELL_R), 0.0);
            assert_eq!(
                heart_tone(heart_distance(0.0, -4.00), glow, TEST_CELL_R),
                0.0
            );
            assert_eq!(heart_tone(-0.001, glow, TEST_CELL_R), 0.0);
            assert_eq!(heart_tone(-0.5 * TEST_CELL_R, glow, TEST_CELL_R), 0.0);
            // The rim keeps its bright floor at every glow (deep enough
            // inside that coverage is 1).
            let rim = heart_tone(heart_distance(0.0, -0.80), glow, TEST_CELL_R);
            assert!(rim >= HEART_RIM - 1e-4, "rim floor at glow {glow}: {rim}");
        }
        // Geometric distance: the old implicit f/|∇f| understated it ~3×
        // where the a³ term dominates, which stretched the coverage band and
        // painted protrusions far outside. The sampled contour gives the
        // real gap: 0.3 below the tip, −0.13 at (−1.11, −0.07), symmetric.
        assert!(
            (heart_distance(0.0, -1.30) + 0.30).abs() < 0.01,
            "gap below the tip: {}",
            heart_distance(0.0, -1.30)
        );
        assert!(
            heart_distance(-1.11, -0.07) < -0.10,
            "real gap at the old cusp protrusion: {}",
            heart_distance(-1.11, -0.07)
        );
        assert!(
            (heart_distance(-1.11, -0.07) - heart_distance(1.11, -0.07)).abs() < 1e-3,
            "distance is symmetric"
        );
        assert!(
            heart_distance(0.0, -1.0).abs() < 1e-3,
            "tip lies on the contour: {}",
            heart_distance(0.0, -1.0)
        );
        assert!(heart_distance(0.0, 0.0) > 0.3, "centre is deep inside");
        // Coverage anti-aliasing INSIDE the contour: the ramp is 0 at
        // HEART_AA_SPAN cell radii outside, 0.5 on the contour and 1 at
        // HEART_AA_SPAN cell radii inside; only inside cells are painted, so
        // the dim band fades inward (tone grows monotonically with distance
        // and stays below the rim near the edge).
        assert_eq!(
            heart_coverage(-HEART_AA_SPAN * TEST_CELL_R, TEST_CELL_R),
            0.0,
            "coverage ends HEART_AA_SPAN cell radii outside"
        );
        assert_eq!(
            heart_coverage(HEART_AA_SPAN * TEST_CELL_R, TEST_CELL_R),
            1.0,
            "coverage completes HEART_AA_SPAN cell radii inside"
        );
        assert_eq!(heart_coverage(0.0, TEST_CELL_R), 0.5, "half on the contour");
        let edge = heart_tone(0.25 * TEST_CELL_R, 1.0, TEST_CELL_R);
        let mid = heart_tone(0.60 * TEST_CELL_R, 1.0, TEST_CELL_R);
        let full = heart_tone(0.95 * TEST_CELL_R, 1.0, TEST_CELL_R);
        assert!(
            edge > 0.0 && edge < mid && mid < full,
            "inward coverage fades the edge: {edge} {mid} {full}"
        );
        assert!(
            edge < HEART_RIM,
            "edge tone stays dimmer than the rim: {edge} vs {HEART_RIM}"
        );
        assert!(
            (heart_tone(0.0, 1.0, TEST_CELL_R) - 0.0).abs() < 1e-6,
            "tone at the contour is zero (masked)"
        );
        // Alpha ramp: the boundary cells (coverage 0.5..1 → q in
        // [0.2, 0.4)) get the dim steps 96/120/145; the rim q = 0.4 is the
        // unchanged 169; the core band q >= 0.62 keeps its white mix.
        let pal = hg_test_palette();
        let alpha_at = |t: f32| heart_tone_paint(t, &pal).map(|(_, a)| a);
        assert_eq!(alpha_at(0.2), Some(96), "dim edge step at coverage 0.5");
        assert_eq!(alpha_at(4.0 / 15.0), Some(120), "dim edge step 2");
        assert_eq!(alpha_at(5.0 / 15.0), Some(145), "dim edge step 3");
        assert_eq!(alpha_at(HEART_RIM), Some(169), "rim alpha unchanged");
        for (lo, hi) in [(0.2, 4.0 / 15.0), (4.0 / 15.0, 5.0 / 15.0)] {
            assert!(
                alpha_at(lo).unwrap() < alpha_at(hi).unwrap(),
                "edge alpha grows: {lo} -> {hi}"
            );
        }
        assert!(alpha_at(1.0).unwrap() >= 210, "core stays bright");
        // The core flashes with the beat (deep inside, coverage = 1).
        let core_rest = heart_tone(heart_distance(0.0, 0.0), 0.30, TEST_CELL_R);
        let core_beat = heart_tone(heart_distance(0.0, 0.0), 1.00, TEST_CELL_R);
        assert!(
            core_beat > core_rest,
            "core flash: {core_rest} -> {core_beat}"
        );
        // Isotropic mapping at REST: equal screen units per heart unit on
        // both axes, with the resting lowered shift.
        let (rp, rfill, rshift) = heart_morph(HEART_REST_SCALE);
        assert_eq!(rp, 0.0, "rest morph base");
        let unit_rest = 80.0 * rfill * HEART_REST_SCALE;
        let (x1, _) = heart_cell_xy(pos2(60.0, 40.0), 50.0, 40.0, 80.0, HEART_REST_SCALE);
        let (_, y1) = heart_cell_xy(pos2(50.0, 30.0), 50.0, 40.0, 80.0, HEART_REST_SCALE);
        assert!((x1 - 10.0 / unit_rest).abs() < 1e-4, "isotropic x: {x1}");
        assert!(
            (y1 - HEART_Y_MID - rshift - 10.0 / unit_rest).abs() < 1e-4,
            "isotropic y: {y1}"
        );
        // At REST the matrix centre maps BELOW the curve's bbox centre: the
        // resting heart sits lowered on the matrix, as before.
        let (mx, my) = heart_cell_xy(pos2(50.0, 40.0), 50.0, 40.0, 80.0, HEART_REST_SCALE);
        assert!(mx.abs() < 1e-5, "matrix centre x: {mx}");
        assert!(
            (my - (HEART_Y_MID + HEART_Y_SHIFT)).abs() < 1e-5,
            "matrix centre y: {my}"
        );
        assert!(rshift > 0.19, "resting heart lowered: {rshift}");
        // At the PEAK the morph centres the heart and grows it to the peak
        // fill (the enlarged beat animation, user 02.01.2027).
        let (pp, pfill, pshift) = heart_morph(HEART_PEAK_SCALE);
        assert!((pp - 1.0).abs() < 1e-6, "peak morph: {pp}");
        assert!((pfill - HEART_FILL_PEAK).abs() < 1e-6, "peak fill: {pfill}");
        assert!(pshift.abs() < 1e-6, "peak centred: {pshift}");
        // The softer second beat interpolates between rest and peak.
        let (sp, sfill, sshift) = heart_morph(1.03);
        assert!(sp > 0.70 && sp < 0.75, "second beat morph: {sp}");
        assert!(sshift > 0.04 && sshift < 0.07, "second beat shift: {sshift}");
        assert!(
            sfill > HEART_FILL && sfill < HEART_FILL_PEAK,
            "second beat fill: {sfill}"
        );
        // Centring reference: numeric scan of the curve's bounding box.
        let (mut xmin, mut xmax, mut ymin, mut ymax) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for i in -600..=600 {
            let x = i as f32 / 500.0;
            for j in -600..=700 {
                let y = j as f32 / 500.0;
                if heart_inside(x, y) {
                    xmin = xmin.min(x);
                    xmax = xmax.max(x);
                    ymin = ymin.min(y);
                    ymax = ymax.max(y);
                }
            }
        }
        assert!((xmin + xmax).abs() < 0.01, "curve x-centred: {xmin} {xmax}");
        assert!(
            ((ymin + ymax) / 2.0 - HEART_Y_MID).abs() < 0.005,
            "HEART_Y_MID is the bbox centre: {}",
            (ymin + ymax) / 2.0
        );
        // Peak reach: at scale 1.08 the silhouette's vertical extent reaches
        // the matrix's edge rows (the heart fills the matrix top-to-bottom),
        // while its width stays inside the widest row — a heart is narrower
        // than the grid's middle, so the side margin is inherent.
        let layout = map_layout(
            SPLIT_CELLS,
            Rect::from_min_size(pos2(0.0, 0.0), vec2(372.0, 620.0)),
        );
        let (mut mnx, mut mxx, mut mny, mut mxy) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for c in &layout.centers {
            mnx = mnx.min(c.x);
            mxx = mxx.max(c.x);
            mny = mny.min(c.y);
            mxy = mxy.max(c.y);
        }
        let hw = (mxx - mnx) / 2.0;
        let hh = (mxy - mny) / 2.0;
        let unit_peak = hh * HEART_FILL_PEAK * HEART_PEAK_SCALE;
        // Only cells with their centre INSIDE the silhouette are painted, so
        // the painted bbox can never grow past the contour; the discrete
        // scans below check the real painted cells and the border reach.
        // At the PEAK (morph p = 1) the silhouette is centred and its
        // vertical extent reaches the matrix's edge rows, while its width
        // stays inside the widest row — a heart is narrower than the grid's
        // middle, so the side margin is inherent.
        assert!(xmax * unit_peak <= hw, "peak width stays inside");
        assert!(
            (ymax - HEART_Y_MID) * unit_peak >= hh * 0.98,
            "peak top reaches the edge rows"
        );
        assert!(
            (HEART_Y_MID - ymin) * unit_peak >= hh * 0.98,
            "peak bottom reaches the edge rows"
        );
        // At REST the old small lowered heart: its top stays well below the
        // matrix centre row while the tip reaches further down.
        let unit_rest = hh * HEART_FILL * HEART_REST_SCALE;
        assert!(
            (ymax - (HEART_Y_MID + HEART_Y_SHIFT)) * unit_rest < hh * 0.6,
            "rest top stays low: {}",
            (ymax - (HEART_Y_MID + HEART_Y_SHIFT)) * unit_rest / hh
        );
        assert!(
            (HEART_Y_MID + HEART_Y_SHIFT - ymin) * unit_rest > hh * 0.65,
            "rest tip reaches down"
        );
    }

    /// Rendered heartbeat at the FIRST beat peak: the background stays dark
    /// (only heart cells painted), the dim inward edge hugs the contour from
    /// inside (no protruding hex outside it), the heart is centred on the
    /// matrix and reaches its edge rows at the peak — user requests
    /// 01.01.2027 («по краям сделай немного полутона» + «убрать эти торчащие
    /// хексагоны … сердце смотрится рваным») and 02.01.2027 («сделай
    /// побольше, чтобы доставало до краёв визуализации»).
    #[test]
    fn heart_render_is_centred_and_fits_at_peak() {
        let mut d = test_board_dashboard();
        d.engine.model = String::new();
        d.live.state = "idle".to_string();
        d.slots.clear();
        d.experts_map = crate::engine_dashboard::DashExpertsMap::default();
        let ctx = egui::Context::default();
        let mut board = BoardView::default();
        // Warm the context up (fonts, textures, allocator) so the pinned
        // clock below does not drift while the first real frame loads:
        // heart_tick advances the clock by the REAL elapsed time since
        // heart_last, clamped to 0.1 s.
        let mut warm = ctx.run_ui(
            headless_board_input(egui::vec2(1280.0, 820.0), None),
            |_| {},
        );
        warm.textures_delta.clear();
        // Force the first-beat peak frame (scale 1.08, glow 1.0): pin
        // heart_last so the first tick does not rewind the clock.
        board.heart_last = Some(Instant::now());
        board.heart_clock = HEART_CYCLE * 0.08;
        let mut out = ctx.run_ui(
            headless_board_input(egui::vec2(1280.0, 820.0), None),
            |ui| board.render(ui, &d, false, false),
        );
        out.textures_delta.clear();
        // Grid outline cells (transparent fill) give the matrix centre and
        // pitch; painted cells (fill alpha > 0) are the heart ONLY — the
        // background must stay unpainted. The painted cells split into the
        // bright body (alpha >= 169 by construction: rim and core) and the
        // dim anti-aliased edge (alpha <= 145): 155 separates the bands.
        let (mut gmin_x, mut gmax_x, mut gmin_y, mut gmax_y) =
            (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        let mut grid_n = 0usize;
        let mut heart_n = 0usize;
        let mut body_n = 0usize;
        let mut fringe_n = 0usize;
        let mut painted: Vec<(f32, f32)> = Vec::new();
        for sh in &out.shapes {
            if let egui::epaint::Shape::Path(p) = &sh.shape {
                if p.points.len() != 6 {
                    continue;
                }
                let cx = p.points.iter().map(|q| q.x).sum::<f32>() / 6.0;
                let cy = p.points.iter().map(|q| q.y).sum::<f32>() / 6.0;
                if cy < CHART_TOP {
                    continue;
                }
                if p.fill.a() == 0 {
                    grid_n += 1;
                    gmin_x = gmin_x.min(cx);
                    gmax_x = gmax_x.max(cx);
                    gmin_y = gmin_y.min(cy);
                    gmax_y = gmax_y.max(cy);
                } else {
                    heart_n += 1;
                    painted.push((cx, cy));
                    if p.fill.a() < 155 {
                        fringe_n += 1;
                    } else {
                        body_n += 1;
                    }
                }
            }
        }
        assert_eq!(grid_n, SPLIT_CELLS, "grid outlines under the heart");
        // Background NOT painted: the heart covers well under the whole
        // matrix (the old halo flooded all 631 cells in #282f3b tones).
        assert!(heart_n > 50, "heart cells painted: {heart_n}");
        assert!(
            heart_n < SPLIT_CELLS - 100,
            "background stays dark: painted {heart_n} of {SPLIT_CELLS}"
        );
        // The inward anti-aliased edge is really there and really dim: at the
        // peak frame it carries >= 15 cells (measured 10–29 over the whole
        // cycle) and the body >= 150 (measured 175–263).
        assert!(body_n >= 150, "heart body cells: {body_n}");
        assert!(fringe_n >= 15, "anti-aliased edge cells: {fringe_n}");
        let gcx = (gmin_x + gmax_x) / 2.0;
        let gcy = (gmin_y + gmax_y) / 2.0;
        let hw = (gmax_x - gmin_x) / 2.0;
        let pitch_x = (gmax_x - gmin_x) / 28.0;
        let pitch_y = (gmax_y - gmin_y) / 28.0;
        // Horizontally centred on the matrix, with a full half-pitch of
        // margin to the widest row's edge cells.
        assert!(
            painted
                .iter()
                .all(|&(x, _)| (x - gcx).abs() <= hw - 0.5 * pitch_x),
            "heart stays inside the matrix width at peak"
        );
        // Centred and reaching the edges: the painted bounding-box centre
        // sits on the matrix centre, and the extreme painted rows come within
        // a pitch of the grid's top/bottom edge rows (the heart fills the
        // matrix top-to-bottom at the peak beat).
        let bmin_y = painted.iter().map(|&(_, y)| y).fold(f32::MAX, f32::min);
        let bmax_y = painted.iter().map(|&(_, y)| y).fold(f32::MIN, f32::max);
        let bbox_cy = (bmin_y + bmax_y) / 2.0;
        assert!(
            (bbox_cy - gcy).abs() <= 1.0 * pitch_y,
            "heart centred: {bbox_cy} vs {gcy}"
        );
        assert!(
            bmin_y <= gmin_y + 1.0 * pitch_y,
            "heart reaches the top rows: {bmin_y} vs {gmin_y}"
        );
        assert!(
            bmax_y >= gmax_y - 1.0 * pitch_y,
            "heart reaches the bottom rows: {bmax_y} vs {gmax_y}"
        );
    }

    /// Rendered heartbeat at REST (diastole) versus the peak: the resting
    /// heart is the OLD small lowered silhouette — bbox centre below the
    /// matrix centre, top rows dark, and far fewer painted cells than the
    /// enlarged beat peak (user request 02.01.2027: «верни какое было
    /// раньше, только анимацию сделай больше, как сейчас»).
    #[test]
    fn heart_render_rest_is_small_and_low() {
        let mut d = test_board_dashboard();
        d.engine.model = String::new();
        d.live.state = "idle".to_string();
        d.slots.clear();
        d.experts_map = crate::engine_dashboard::DashExpertsMap::default();
        let ctx = egui::Context::default();
        let mut board = BoardView::default();
        let mut warm = ctx.run_ui(
            headless_board_input(egui::vec2(1280.0, 820.0), None),
            |_| {},
        );
        warm.textures_delta.clear();
        let collect = |out: &egui::FullOutput| -> (f32, f32, Vec<(f32, f32)>) {
            let (mut gmin_y, mut gmax_y) = (f32::MAX, f32::MIN);
            let mut painted: Vec<(f32, f32)> = Vec::new();
            for sh in &out.shapes {
                if let egui::epaint::Shape::Path(p) = &sh.shape {
                    if p.points.len() != 6 {
                        continue;
                    }
                    let cx = p.points.iter().map(|q| q.x).sum::<f32>() / 6.0;
                    let cy = p.points.iter().map(|q| q.y).sum::<f32>() / 6.0;
                    if cy < CHART_TOP {
                        continue;
                    }
                    if p.fill.a() == 0 {
                        gmin_y = gmin_y.min(cy);
                        gmax_y = gmax_y.max(cy);
                    } else {
                        painted.push((cx, cy));
                    }
                }
            }
            (gmin_y, gmax_y, painted)
        };
        // Peak frame (scale 1.08) for the reference count.
        board.heart_last = Some(Instant::now());
        board.heart_clock = HEART_CYCLE * 0.08;
        let mut out_peak = ctx.run_ui(
            headless_board_input(egui::vec2(1280.0, 820.0), None),
            |ui| board.render(ui, &d, false, false),
        );
        out_peak.textures_delta.clear();
        let (_, _, peak) = collect(&out_peak);
        // Rest frame (diastole pause, scale 0.90).
        board.heart_last = Some(Instant::now());
        board.heart_clock = HEART_CYCLE * 0.60;
        let mut out_rest = ctx.run_ui(
            headless_board_input(egui::vec2(1280.0, 820.0), None),
            |ui| board.render(ui, &d, false, false),
        );
        out_rest.textures_delta.clear();
        let (gmin_y, gmax_y, rest) = collect(&out_rest);
        let gcy = (gmin_y + gmax_y) / 2.0;
        let pitch_y = (gmax_y - gmin_y) / 28.0;
        let bmin_y = rest.iter().map(|&(_, y)| y).fold(f32::MAX, f32::min);
        let bmax_y = rest.iter().map(|&(_, y)| y).fold(f32::MIN, f32::max);
        let bbox_cy = (bmin_y + bmax_y) / 2.0;
        // Old lowered position: the painted bbox centre sits BELOW the
        // matrix centre and the top rows stay dark.
        assert!(
            bbox_cy > gcy + 0.5 * pitch_y,
            "rest heart lowered: {bbox_cy} vs {gcy}"
        );
        assert!(bmin_y > gmin_y + 1.5 * pitch_y, "top rows stay dark");
        // Small: the rest heart paints far fewer cells than the peak.
        assert!(rest.len() >= 50, "rest heart painted: {}", rest.len());
        assert!(
            rest.len() * 2 < peak.len(),
            "rest heart small: {} vs peak {}",
            rest.len(),
            peak.len()
        );
    }

    /// The coverage anti-aliasing smooths the silhouette WITHOUT painting
    /// anything outside it: over the whole beat cycle no painted cell has its
    /// centre outside the heart (no protruding hex bumps at any phase — user
    /// 01.01.2027: «убрать эти торчащие хексагоны … сердце смотрится рваным;
    /// в последующих анимациях их тоже не должно быть»). At the peak the
    /// heart reaches the grid border (user 02.01.2027: «доставало до краёв
    /// визуализации»), and the inward edge is present with three dim steps,
    /// clearly dimmer than the bright rim inside.
    #[test]
    fn heart_fringe_inside_contour_and_reaches_border() {
        let layout = map_layout(
            SPLIT_CELLS,
            Rect::from_min_size(pos2(0.0, 0.0), vec2(372.0, 620.0)),
        );
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for c in &layout.centers {
            min_x = min_x.min(c.x);
            max_x = max_x.max(c.x);
            min_y = min_y.min(c.y);
            max_y = max_y.max(c.y);
        }
        let cx = (min_x + max_x) / 2.0;
        let cy = (min_y + max_y) / 2.0;
        let hh = ((max_y - min_y) / 2.0).max(1.0);
        // Border cells: every cell of the first/last row plus the first and
        // last cell of each middle row — the hexagon outline.
        let mut border = vec![false; layout.centers.len()];
        for (row, cells) in layout.row_cells.iter().enumerate() {
            if row == 0 || row + 1 == layout.row_cells.len() {
                for &i in cells {
                    border[i] = true;
                }
            } else {
                border[cells[0]] = true;
                border[*cells.last().unwrap()] = true;
            }
        }
        let pal = hg_test_palette();
        // Scan the whole cycle in 5 ms steps (201 phases). The peak scale
        // (t = 0.08) is the worst case for the border margin: the silhouette
        // (+ coverage ramp) is largest exactly there.
        let mut peak_body = 0usize;
        let mut peak_fringe = 0usize;
        let mut peak_fringe_alphas: Vec<u8> = Vec::new();
        let mut peak_border = 0usize;
        for step in 0..=200 {
            let clock = HEART_CYCLE * step as f32 / 200.0;
            let (scale, glow) = heart_phase(clock);
            let at_peak = (clock - HEART_CYCLE * 0.08).abs() < 1e-4;
            let cell_r = layout.radius / (hh * heart_morph(scale).1 * scale);
            for (i, &c) in layout.centers.iter().enumerate() {
                let (x, y) = heart_cell_xy(c, cx, cy, hh, scale);
                let dist = heart_distance(x, y);
                let tone = heart_tone(dist, glow, cell_r);
                let painted = heart_tone_paint(tone, &pal);
                // No protruding hex: only cells whose centre is INSIDE the
                // silhouette may be painted, at every phase of the cycle.
                assert!(
                    painted.is_none() || heart_inside(x, y),
                    "protruding cell painted at clock {clock} (dist {dist}, tone {tone})"
                );
                if at_peak {
                    if let Some((_, a)) = painted {
                        if border[i] {
                            peak_border += 1;
                        }
                        if a >= 155 {
                            peak_body += 1;
                        } else {
                            peak_fringe += 1;
                            peak_fringe_alphas.push(a);
                        }
                    }
                }
            }
        }
        // The heart reaches the grid border at the peak (user 02.01.2027:
        // «доставало до краёв визуализации») — edge-row cells are painted.
        assert!(peak_border > 0, "heart reaches the grid border at peak");
        // At the peak frame the inward anti-aliased edge is substantial and
        // multi-toned: 3 dim steps 96/120/145 (measured 21 cells at peak,
        // 10–29 across the cycle), dimmer than the body rim.
        assert!(peak_body >= 150, "peak body cells: {peak_body}");
        assert!(peak_fringe >= 15, "peak edge cells: {peak_fringe}");
        let distinct: Vec<u8> = {
            let mut v = peak_fringe_alphas.clone();
            v.sort_unstable();
            v.dedup();
            v
        };
        assert!(
            distinct.len() >= 3,
            "edge halftone steps: {distinct:?} (alphas {peak_fringe_alphas:?})"
        );
        assert!(
            distinct.iter().all(|&a| a < 155),
            "edge stays dimmer than the body rim: {distinct:?}"
        );
    }

    /// The hourglass frame timeline: flow → pause → flip → seamless wrap.
    /// (Orphaned by the 41534c4 heartbeat insertion — attribute restored
    /// 31.12.2026.)
    #[test]
    fn hourglass_frame_runs_flow_pause_flip_and_wraps_seamlessly() {
        // Early flow: upright, top bulb full, sand falling.
        let f = hourglass_frame(0.0);
        assert_eq!(f.theta, 0.0);
        assert!(f.flowing);
        assert!((f.top_fill - 1.0).abs() < 1e-6);
        assert!(f.bot_fill.abs() < 1e-6);
        // Mid flow: top draining, bottom filling monotonically.
        let mid = hourglass_frame(HG_FLOW_DUR * 0.5);
        assert!(mid.flowing);
        assert!((mid.top_fill - 0.5).abs() < 1e-6);
        assert!((mid.bot_fill - 0.5).abs() < 1e-6);
        // Pause: drained, not flowing, still upright.
        let pause = hourglass_frame(HG_FLOW_DUR + HG_PAUSE_DUR * 0.5);
        assert!(!pause.flowing);
        assert_eq!(pause.theta, 0.0);
        assert!(pause.top_fill.abs() < 1e-6);
        assert!((pause.bot_fill - 1.0).abs() < 1e-6);
        // Flip: rotates 0→π with the drained state held.
        let flip_mid = hourglass_frame(HG_FLOW_DUR + HG_PAUSE_DUR + HG_FLIP_DUR * 0.5);
        assert!(!flip_mid.flowing);
        assert!(flip_mid.theta > 1.0 && flip_mid.theta < std::f32::consts::PI);
        let flip_end = hourglass_frame(HG_CYCLE - 1e-3);
        assert!(
            flip_end.theta > std::f32::consts::PI - 0.05,
            "flip reaches π"
        );
        // The cycle wraps: just past a full cycle we are back at flow start.
        let wrapped = hourglass_frame(HG_CYCLE + 0.0);
        assert_eq!(wrapped.theta, 0.0);
        assert!(wrapped.flowing);
        assert!((wrapped.top_fill - 1.0).abs() < 1e-6);
    }

    #[test]
    fn hourglass_glass_is_centre_symmetric() {
        // The structural glass (caps, walls, neck) must be invariant under a
        // 180° point reflection through the matrix centre, so the flip looks
        // identical at 0 and π.
        let layout = hg_test_layout();
        // Key each cell by (row offset from the centre row, doubled column so
        // half-integer columns of even rows stay distinct). The lattice maps
        // (row, col) → (-row, -col) under a 180° reflection.
        let mid_row = (layout.row_cells.len() / 2) as isize;
        let mut glass: std::collections::HashSet<(isize, isize)> = Default::default();
        for (i, &c) in layout.centers.iter().enumerate() {
            let ux = (c.x - layout.center.x) / layout.sx;
            let uy = (c.y - layout.center.y) / layout.sx;
            if hg_glass_tone(ux.abs(), uy.abs()) >= 0.5 {
                let row = layout.row_of[i] as isize - mid_row;
                let col = (ux * 2.0).round() as isize;
                glass.insert((row, col));
            }
        }
        assert!(
            glass.len() > 40,
            "hourglass glass has a substantial cell count"
        );
        for &(row, col) in &glass {
            assert!(
                glass.contains(&(-row, -col)),
                "glass cell (row {row}, col {col}) lacks its 180° partner"
            );
        }
    }

    #[test]
    fn hourglass_sand_drains_top_and_fills_bottom() {
        let layout = hg_test_layout();
        let early = hg_tone_counts(&layout, 0.1);
        let late = hg_tone_counts(&layout, HG_FLOW_DUR - 0.1);
        // Early: top bulb full of sand, bottom pile nearly empty.
        assert!(early[1] > early[2], "early flow: top sand dominates");
        assert!(early[1] > 20);
        // Late: the top has drained into the bottom pile.
        assert!(late[2] > late[1], "late flow: bottom pile dominates");
        assert!(late[2] > 20);
        assert!(early[1] > late[1], "top sand decreases over the flow");
        assert!(late[2] > early[2], "bottom pile grows over the flow");
    }

    #[test]
    fn hourglass_stays_inside_the_matrix_and_is_centred() {
        let layout = hg_test_layout();
        let counts = hg_tone_counts(&layout, 0.1);
        assert!(
            counts[3] > 60,
            "hourglass lights a meaningful subset of cells, got {}",
            counts[3]
        );
        // Every lit cell is a matrix cell (by construction) and the hourglass
        // spans well within the 29-row hexagon: collect the lit cells' rows.
        let f = hourglass_frame(0.1);
        let mut min_uy = f32::INFINITY;
        let mut max_uy = f32::NEG_INFINITY;
        let mut sum_x = 0.0f32;
        let mut n = 0usize;
        for &c in layout.centers.iter() {
            let ux = (c.x - layout.center.x) / layout.sx;
            let uy = (c.y - layout.center.y) / layout.sx;
            if hg_tone_at(ux, uy, &f) >= 0.07 {
                min_uy = min_uy.min(uy);
                max_uy = max_uy.max(uy);
                sum_x += ux;
                n += 1;
            }
        }
        // The matrix half-height is 14 rows; the hourglass must not reach it.
        assert!(max_uy < 13.0 && min_uy > -13.0, "hourglass fits the rows");
        // Horizontally centred on the matrix centre.
        assert!(
            (sum_x / n as f32).abs() < 1.0,
            "hourglass is centred horizontally"
        );
    }

    #[test]
    fn empty_matrix_paints_hourglass_and_marks_animating() {
        // No experts map, no requests, no weight bytes → the matrix is empty.
        let mut d = EngineDashboard::default();
        d.engine.model = "M".into();
        d.live.state = "idle".into();
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        let size = vec2(1280.0, 900.0);
        let mut out = ctx.run_ui(headless_board_input(size, None), |ui| {
            board.render(ui, &d, true, false);
        });
        out.textures_delta.clear();
        assert!(
            board.hourglass_active(),
            "empty matrix animates the hourglass"
        );
        // Count the painted halftone cells (6-point hexagon paths with a
        // non-transparent fill) in the map band; the empty outline grid below
        // is stroke-only (transparent fill), so it is not counted.
        let mut cells = 0usize;
        for sh in &out.shapes {
            if let egui::epaint::Shape::Path(p) = &sh.shape {
                if p.points.len() == 6
                    && p.fill.a() >= 40
                    && p.points.iter().map(|q| q.y).sum::<f32>() / 6.0 >= CHART_TOP
                {
                    cells += 1;
                }
            }
        }
        assert!(
            cells > 100,
            "hourglass cells are actually painted, got {cells}"
        );
    }

    /// The hourglass halftone hexagons are tinted with the SYSTEM ACCENT
    /// (user request 29.12.2026: «должен быть акцентный», «системный акцент,
    /// живой»), not the hard-coded amber tier colour. The bright steps carry
    /// fixed alphas, so their exact colors are predictable; the old amber
    /// palette must not show up at all.
    #[test]
    fn hourglass_hexagons_use_system_accent() {
        let mut d = EngineDashboard::default();
        d.engine.model = "M".into();
        d.live.state = "idle".into();
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        let size = vec2(1280.0, 900.0);
        let mut accent = Color32::TRANSPARENT;
        let mut out = ctx.run_ui(headless_board_input(size, None), |ui| {
            accent = crate::ui::theme::current(ui).tokens.accent.into();
            board.render(ui, &d, true, false);
        });
        out.textures_delta.clear();
        let amber = Color32::from_rgb(0xC9, 0xA2, 0x4B);
        let accent_steps: Vec<Color32> = vec![
            with_alpha(accent, 148),
            with_alpha(mix(accent, Color32::WHITE, 0.14), 188),
            with_alpha(mix(accent, Color32::WHITE, 0.26), 214),
            with_alpha(mix(accent, Color32::WHITE, 0.42), 236),
            with_alpha(mix(accent, Color32::WHITE, 0.66), 253),
        ];
        let amber_steps: Vec<Color32> = vec![
            with_alpha(amber, 148),
            with_alpha(mix(amber, Color32::WHITE, 0.14), 188),
            with_alpha(mix(amber, Color32::WHITE, 0.26), 214),
            with_alpha(mix(amber, Color32::WHITE, 0.42), 236),
            with_alpha(mix(amber, Color32::WHITE, 0.66), 253),
        ];
        let mut has_accent = false;
        let mut has_amber = false;
        for sh in &out.shapes {
            if let egui::epaint::Shape::Path(p) = &sh.shape {
                if p.points.len() == 6 && p.fill.a() >= 40 {
                    if accent_steps.contains(&p.fill) {
                        has_accent = true;
                    }
                    if amber_steps.contains(&p.fill) {
                        has_amber = true;
                    }
                }
            }
        }
        assert!(has_accent, "hourglass cells must be tinted with the accent");
        assert!(
            !has_amber,
            "hard-coded amber must be gone from the hourglass"
        );
    }

    #[test]
    fn hourglass_is_hidden_once_the_matrix_has_data() {
        // Live lookup activity (engine serving + rates on the map) switches
        // the placeholder off. Stale rates alone at idle would NOT (the engine
        // keeps the last request's rates after it finishes).
        let mut d = test_board_dashboard();
        d.live.state = "generating".into();
        d.experts_map.routed = vec![1.0; 576];
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        let size = vec2(1280.0, 900.0);
        let mut out = ctx.run_ui(headless_board_input(size, None), |ui| {
            board.render(ui, &d, true, false);
        });
        out.textures_delta.clear();
        assert!(
            !board.hourglass_active(),
            "a matrix with lookup activity must not run the hourglass"
        );
    }

    /// User decision 29.12.2026 («простая/неактивная матрица»): an idle map
    /// with no recent/routed activity renders as a dead grid — the hourglass
    /// takes over instead of the stone cells.
    #[test]
    fn idle_map_with_no_lookup_activity_runs_the_hourglass() {
        let mut d = EngineDashboard::default();
        d.engine.model = "M".into();
        d.live.state = "idle".into();
        d.experts_map.kind = "experts".into();
        d.experts_map.total = 16;
        d.experts_map.tier = vec![0; 547];
        d.experts_map.routed = vec![0.0; 547];
        d.experts_map.recent = vec![0.0; 547];
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(headless_board_input(vec2(1280.0, 900.0), None), |ui| {
            board.render(ui, &d, true, false);
        });
        out.textures_delta.clear();
        assert!(
            board.hourglass_active(),
            "idle plain matrix runs the hourglass"
        );
        let cores = hg_core_count(&out);
        assert!(
            cores > 60,
            "hourglass painted over the idle map, got {cores}"
        );
    }

    /// User complaint 29.12.2026 («опять нет анимации при простое»): after a
    /// request the engine keeps the previous rates in the map; at idle those
    /// STALE rates must not block the hourglass placeholder.
    #[test]
    fn idle_with_stale_rates_still_runs_the_hourglass() {
        let mut d = EngineDashboard::default();
        d.engine.model = "M".into();
        d.live.state = "idle".into();
        d.experts_map.kind = "experts".into();
        d.experts_map.total = 16;
        d.experts_map.tier = vec![0; 547];
        // Stale leftover rates from the previous request.
        d.experts_map.routed = vec![1.0; 547];
        d.experts_map.recent = vec![1.0; 547];
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(headless_board_input(vec2(1280.0, 900.0), None), |ui| {
            board.render(ui, &d, true, false);
        });
        out.textures_delta.clear();
        assert!(
            board.hourglass_active(),
            "idle with stale rates still runs the hourglass"
        );
        assert!(hg_core_count(&out) > 60, "hourglass painted over stale map");
    }

    /// User task 31.12.2026 («при префиле — спиральная анимация»): during
    /// prefill the prompt is read but expert lookups have not reported yet,
    /// so the map would be a dead grid — the rotating spiral runs there
    /// INSTEAD of the hourglass (the hourglass stays reserved for idle).
    fn prefill_dashboard() -> EngineDashboard {
        let mut d = EngineDashboard::default();
        d.engine.model = "M".into();
        d.live.state = "reading".into();
        d.slots = vec![DashSlot {
            id: 0,
            is_processing: true,
            state: "prefill".into(),
            ..Default::default()
        }];
        d.experts_map.kind = "experts".into();
        d.experts_map.total = 16;
        d.experts_map.tier = vec![0; 547];
        d.experts_map.routed = vec![0.0; 547];
        d.experts_map.recent = vec![0.0; 547];
        d
    }

    #[test]
    fn prefill_runs_the_spiral_and_not_the_hourglass() {
        let d = prefill_dashboard();
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(headless_board_input(vec2(1280.0, 900.0), None), |ui| {
            board.render(ui, &d, true, false);
        });
        out.textures_delta.clear();
        assert!(
            !board.hourglass_active(),
            "prefill must not leave the hourglass active"
        );
        assert!(
            board.spiral_active(),
            "prefill without lookup data runs the spiral"
        );
        assert!(
            hg_core_count(&out) > 60,
            "spiral cells are actually painted during prefill"
        );
    }

    /// The spiral must not freeze: the lit pattern changes with the clock
    /// (the arms rotate), and a single cell reads a different tone at a
    /// different time. The tone itself stays inside 0..1 and the centre cell
    /// stays dark at every clock (the spiral emanates from a dark core).
    #[test]
    fn spiral_rotates_and_changes_with_time() {
        let layout = hg_test_layout();
        let tone_at = |idx: usize, clock: f32| -> f32 {
            let c = layout.centers[idx];
            let ux = (c.x - layout.center.x) / layout.sx;
            let uy = (c.y - layout.center.y) / layout.sx;
            spiral_tone(ux, uy, clock)
        };
        let lit_set = |clock: f32| -> Vec<usize> {
            (0..layout.centers.len())
                .filter(|&i| tone_at(i, clock) >= 0.07)
                .collect()
        };
        // A cell away from the dark core rotates through the arm.
        let far = layout
            .centers
            .iter()
            .position(|&c| {
                let ux = (c.x - layout.center.x) / layout.sx;
                let uy = (c.y - layout.center.y) / layout.sx;
                ux * ux + uy * uy > 9.0
            })
            .expect("layout has cells away from the centre");
        let t0 = tone_at(far, 0.0);
        let t1 = tone_at(far, 1.7);
        assert!(
            (t0 - t1).abs() > 1e-3,
            "the pattern must change with time: {t0} vs {t1}"
        );
        // The lit set as a whole moves (rotation by ≈0.43 of a revolution).
        let a = lit_set(0.0);
        let b = lit_set(1.7);
        assert!(!a.is_empty() && !b.is_empty());
        assert_ne!(a, b, "the spiral pattern must change with time");
        // Tone stays in range and the centre cell never lights up.
        for clock in [0.0, 0.9, 2.3, 5.1] {
            for i in 0..layout.centers.len() {
                let t = tone_at(i, clock);
                assert!((0.0..=1.0).contains(&t), "tone out of range: {t}");
            }
            let centre = layout.centers.len() / 2;
            let c = layout.centers[centre];
            let ux = (c.x - layout.center.x) / layout.sx;
            let uy = (c.y - layout.center.y) / layout.sx;
            assert!(
                ux.abs() < 1e-3 && uy.abs() < 1e-3,
                "the test layout must have a centre cell"
            );
            assert!(
                spiral_tone(0.0, 0.0, clock) < 0.07,
                "the dark core stays dark at clock {clock}"
            );
        }
    }

    /// The spiral lights a meaningful, partial subset of the cells (a band of
    /// arms, not the whole matrix and not a handful of dots).
    #[test]
    fn spiral_lights_a_meaningful_subset_of_cells() {
        let layout = hg_test_layout();
        let count = |clock: f32| -> usize {
            layout
                .centers
                .iter()
                .filter(|&&c| {
                    let ux = (c.x - layout.center.x) / layout.sx;
                    let uy = (c.y - layout.center.y) / layout.sx;
                    spiral_tone(ux, uy, clock) >= 0.07
                })
                .count()
        };
        for clock in [0.0, 1.3, 2.9] {
            let n = count(clock);
            assert!(
                n > 60,
                "spiral lights a visible band at clock {clock}, got {n}"
            );
            assert!(
                n < layout.centers.len(),
                "spiral is not the whole matrix at clock {clock}"
            );
        }
    }

    /// The spiral state machine: ticking advances the phase with dt and marks
    /// the board animating; resetting clears both (so prefill never leaves a
    /// stale spiral flag behind when the matrix goes live).
    #[test]
    fn spiral_tick_advances_the_clock_and_reset_clears_it() {
        let mut b = BoardView::default();
        assert!(!b.spiral_active());
        b.spiral_tick();
        assert!(b.spiral_active(), "ticking marks the spiral active");
        let c0 = b.spiral_clock;
        std::thread::sleep(std::time::Duration::from_millis(15));
        b.spiral_tick();
        assert!(
            b.spiral_clock > c0,
            "the phase advances with the real dt: {c0} -> {}",
            b.spiral_clock
        );
        b.spiral_reset();
        assert!(!b.spiral_active());
        assert_eq!(b.spiral_clock, 0.0);
        assert!(b.spiral_last.is_none());
    }

    /// Audit (user requirement 31.12.2026): no flash/glow/bloom/ripple may
    /// extend outside the animated hex cell. Paint every expert-map overlay
    /// at maximum intensity and check that each painted hexagon is concentric
    /// with a cell and no farther from its centre than the cell radius (the
    /// old r*2.0 bloom and the r*(1.1..2.4) ripples fail this check).
    #[test]
    fn animation_overlays_stay_inside_their_cells() {
        let layout = hg_test_layout();
        let n = layout.centers.len();
        let heat = vec![1.0f32; n];
        let spark = vec![1.0f32; n];
        let ripples: Vec<(usize, f32)> = (0..10).map(|k| ((k * 37) % n, 0.5)).collect();
        let pal = hg_test_palette();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(headless_board_input(vec2(420.0, 260.0), None), |ui| {
            let p = ui.painter();
            paint_experts_glow(&p, &layout, &heat, &spark, &ripples, &pal);
            paint_weights_sweep(&p, &layout, &heat, &pal);
            paint_spiral(&p, &layout, 1.37, &pal);
        });
        out.textures_delta.clear();
        let mut checked = 0usize;
        for sh in &out.shapes {
            if let egui::epaint::Shape::Path(p) = &sh.shape {
                if p.points.len() != 6 {
                    continue;
                }
                let cx = p.points.iter().map(|q| q.x).sum::<f32>() / 6.0;
                let cy = p.points.iter().map(|q| q.y).sum::<f32>() / 6.0;
                assert!(
                    layout
                        .centers
                        .iter()
                        .any(|&c| (c.x - cx).abs() < 0.01 && (c.y - cy).abs() < 0.01),
                    "overlay hexagon ({cx}, {cy}) is not concentric with a cell"
                );
                let max_d = p
                    .points
                    .iter()
                    .map(|q| ((q.x - cx).powi(2) + (q.y - cy).powi(2)).sqrt())
                    .fold(0.0f32, f32::max);
                assert!(
                    max_d <= layout.radius + 0.01,
                    "overlay escapes its cell: reach {max_d} > radius {}",
                    layout.radius
                );
                checked += 1;
            }
        }
        assert!(
            checked > 100,
            "glow, sparks, ripples, sweep and spiral were actually painted"
        );
    }

    /// The spiral hexagons are tinted with the SYSTEM ACCENT palette only
    /// (the shared halftone ramp: accent mixed with the pane background or
    /// white) — never a fixed cyan/blue palette.
    #[test]
    fn spiral_hexagons_use_system_accent_only() {
        let d = prefill_dashboard();
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        let mut accent = Color32::TRANSPARENT;
        let mut out = ctx.run_ui(headless_board_input(vec2(1280.0, 900.0), None), |ui| {
            accent = crate::ui::theme::current(ui).tokens.accent.into();
            board.render(ui, &d, true, false);
        });
        out.textures_delta.clear();
        // The bright ramp steps (alpha ≥ 148) are pure accent / accent+white
        // mixes; the dim steps additionally mix with the pane background.
        let accent_steps: Vec<Color32> = vec![
            with_alpha(accent, 148),
            with_alpha(mix(accent, Color32::WHITE, 0.14), 188),
            with_alpha(mix(accent, Color32::WHITE, 0.26), 214),
            with_alpha(mix(accent, Color32::WHITE, 0.42), 236),
            with_alpha(mix(accent, Color32::WHITE, 0.66), 253),
        ];
        // Fixed cyan/blue palette that must never show up (the old hard-coded
        // ideas): tailwind cyan/blue and pure cyan.
        let forbidden: [Color32; 4] = [
            Color32::from_rgb(0x22, 0xD3, 0xEE),
            Color32::from_rgb(0x06, 0xB6, 0xD4),
            Color32::from_rgb(0x3B, 0x82, 0xF6),
            Color32::from_rgb(0x00, 0xFF, 0xFF),
        ];
        let mut painted = 0usize;
        for sh in &out.shapes {
            if let egui::epaint::Shape::Path(p) = &sh.shape {
                if p.points.len() == 6
                    && p.fill.a() >= 148
                    && p.points.iter().map(|q| q.y).sum::<f32>() / 6.0 >= CHART_TOP
                {
                    painted += 1;
                    assert!(
                        accent_steps.contains(&p.fill),
                        "spiral fill must be a system-accent shade: {:?}",
                        p.fill
                    );
                    assert!(
                        !forbidden.contains(&p.fill),
                        "fixed cyan/blue palette leaked into the spiral"
                    );
                }
            }
        }
        assert!(painted > 60, "spiral cells painted, got {painted}");
    }

    /// A test palette for the pure tone-ramp checks (amber tier = YELLOW here,
    /// so the ramp is provably derived from the palette, not a hard-coded hue).
    fn hg_test_palette() -> BoardPalette {
        BoardPalette {
            accent: Color32::WHITE,
            weak: Color32::WHITE,
            text: Color32::WHITE,
            strong: Color32::WHITE,
            bg: Color32::BLACK,
            page_bg: Color32::BLACK,
            outline: Color32::GRAY,
            tiers: [Color32::RED, Color32::GREEN, Color32::BLUE, Color32::YELLOW],
            heat: [
                Color32::BLACK,
                Color32::from_rgb(40, 40, 80),
                Color32::from_rgb(80, 80, 160),
                Color32::BLUE,
                Color32::from_rgb(120, 120, 255),
                Color32::WHITE,
            ],
        }
    }

    #[test]
    fn hourglass_tone_ramp_is_dark_below_floor_and_brightens_monotonically() {
        let pal = hg_test_palette();
        // Below the floor nothing is painted (the grid outline shows through).
        assert!(hg_tone_paint(0.0, &pal, 1.0).is_none());
        assert!(hg_tone_paint(0.06, &pal, 1.0).is_none());
        // At and above the floor a colour is produced, and alpha never decreases
        // as the tone rises (halftone steps get brighter, never darker).
        let mut prev = 0u8;
        for i in 0..=100 {
            let t = i as f32 / 100.0;
            if let Some((_, a)) = hg_tone_paint(t, &pal, 1.0) {
                assert!(a >= prev, "alpha must not decrease at t={t}");
                prev = a;
            }
        }
        // The hottest step is the brightest and is exactly the palette accent
        // mixed towards white, proving the ramp reads the palette accent
        // (system accent, user request 29.12.2026) rather than a fixed hue.
        let (hot_col, hot_a) = hg_tone_paint(1.0, &pal, 1.0).unwrap();
        assert_eq!(hot_a, 253);
        assert_eq!(hot_col, mix(pal.accent, Color32::WHITE, 0.66));
    }

    #[test]
    fn hourglass_top_surface_has_funnel_dip() {
        let f = HourglassFrame {
            theta: 0.0,
            top_fill: 0.5,
            bot_fill: 0.5,
            flowing: true,
            t: 1.5,
        };
        // Half drained: the surface dips in the middle, highest against the walls.
        let centre = hg_top_surface(0.0, &f);
        let edge = hg_top_surface(HG_CAP_HALF, &f);
        assert!(
            centre < edge - 0.5,
            "funnel centre {centre} must sit below the wall edge {edge}"
        );
        // Full: no dip (flat surface at the top of the span).
        let full = HourglassFrame { top_fill: 1.0, ..f };
        assert!(
            (hg_top_surface(0.0, &full) - hg_top_surface(HG_CAP_HALF, &full)).abs() < 1e-3,
            "full bulb surface is flat"
        );
    }

    #[test]
    fn hourglass_bottom_pile_is_a_cone_that_flattens_when_full() {
        let f = HourglassFrame {
            theta: 0.0,
            top_fill: 0.5,
            bot_fill: 0.5,
            flowing: true,
            t: 1.5,
        };
        // Half full: the tip is at the centre, the surface slopes down to the cap.
        let tip = hg_pile_surface(0.0, &f);
        let edge = hg_pile_surface(4.0, &f);
        assert!(
            tip < edge - 0.5,
            "cone tip {tip} must be above (smaller ay) the sloped edge {edge}"
        );
        // Full: the cone flattens into the whole bulb (seamless 180° flip).
        let full = HourglassFrame { bot_fill: 1.0, ..f };
        assert!(
            (hg_pile_surface(0.0, &full) - HG_SAND_INNER).abs() < 1e-3,
            "full pile surface meets the inner span"
        );
        assert!(
            (hg_pile_surface(5.0, &full) - HG_SAND_INNER).abs() < 1e-3,
            "full pile is flat across the bulb"
        );
    }

    #[test]
    fn hourglass_falling_grains_run_only_while_flow() {
        // Early flow: a long fall fits several snapped centre-column rows, so
        // the stream is a column of discrete dots.
        let flow = hourglass_frame(HG_FLOW_DUR * 0.3);
        let grains = hg_grains(&flow);
        assert!(
            grains.len() >= 2,
            "grains fall during the flow, got {grains:?}"
        );
        assert!(
            grains
                .windows(2)
                .all(|w| (w[0] - w[1]).abs() >= 2.0 * HG_ROW - 0.1),
            "grains snap to distinct centre-column rows, got {grains:?}"
        );
        assert!(
            grains.iter().all(|&y| y > HG_NECK_Y),
            "grains fall below the neck"
        );
        // Paused and flipping: no stream.
        assert!(hg_grains(&hourglass_frame(HG_FLOW_DUR + HG_PAUSE_DUR * 0.5)).is_empty());
        assert!(
            hg_grains(&hourglass_frame(
                HG_FLOW_DUR + HG_PAUSE_DUR + HG_FLIP_DUR * 0.5
            ))
            .is_empty()
        );
    }

    #[test]
    fn hourglass_halftone_spill_lights_neighbour_cells() {
        // A cell just outside a wall catches a dim spill tone (the halftone
        // bloom), the wall core is hot, and a far cell stays dark.
        let f = hourglass_frame(0.0);
        let ay = 5.0;
        let wx = hg_wall_x(ay);
        let on_wall = hg_tone_at(wx, -ay, &f);
        let spill = hg_tone_at(wx + 1.1, -ay, &f);
        let far = hg_tone_at(wx + 3.0, -ay, &f);
        assert!(on_wall > 0.9, "wall core is hot, got {on_wall}");
        assert!(
            spill > 0.07 && spill < on_wall,
            "neighbour cell catches a dim spill, got {spill}"
        );
        assert!(far < 0.07, "far cell stays dark, got {far}");
    }

    /// Count the lit hourglass halftone cells in a frame (6-point hexagon paths
    /// with a copper-or-brighter fill inside the map band; the dim outline grid
    /// is stroke-only/transparent and is not counted).
    fn hg_core_count(out: &egui::FullOutput) -> usize {
        out.shapes
            .iter()
            .filter(|sh| {
                matches!(&sh.shape, egui::epaint::Shape::Path(p)
                    if p.points.len() == 6
                        && p.fill.a() >= 100
                        && p.points.iter().map(|q| q.y).sum::<f32>() / 6.0 >= CHART_TOP)
            })
            .count()
    }

    #[test]
    fn hex_cells_are_pointy_top_oriented() {
        // Pointy-top cells tile the horizontal rows of the arrangement: a
        // single vertex at the top (min y) and a single vertex at the bottom
        // (max y), with the two side vertices at half height.
        let pts = hex_points(0.0, 0.0, 10.0);
        let ys: Vec<f32> = pts.iter().map(|p| p.y).collect();
        let min_y = ys.iter().cloned().fold(f32::INFINITY, f32::min);
        let max_y = ys.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        assert_eq!(
            ys.iter().filter(|&&y| (y - min_y).abs() < 1e-3).count(),
            1,
            "single top vertex expected"
        );
        assert_eq!(
            ys.iter().filter(|&&y| (y - max_y).abs() < 1e-3).count(),
            1,
            "single bottom vertex expected"
        );
    }

    #[test]
    fn expert_heat_follows_routed_rates_without_row_sweep() {
        // 547 is a centred hexagonal number, so the slice-count fit is a no-op
        // and this test exercises the heat scaling on its own.
        let mut routed = vec![1.0_f64; 547];
        routed[5] = 10.0;
        routed[40] = 0.0;
        routed[300] = 9.0;
        let v = serde_json::json!({
            "live": {"state": "generating", "tok_s": 57.4, "slots": {"total": 1, "active": 1}},
            "engine": {"model": "M", "expert_slots": 4, "expert_total": 16, "spill": {"experts": 8, "bytes": 1e9}},
            "experts_map": {
                "kind": "experts",
                "total": 15360,
                "tier": vec![0_i64; 547],
                "routed": routed,
                "recent": vec![5.0_f64; 547]
            }
        });
        let d = crate::engine_dashboard::parse_dashboard_value(&v).unwrap();
        let mut b = BoardView::default();
        b.update_heat(&d);
        assert_eq!(b.heat.len(), 547);
        // Heat is the 30th..97th percentile routing scale of the routed rates.
        assert!(
            (b.heat[5] - 1.0).abs() < 0.01,
            "busiest cell heat {}",
            b.heat[5]
        );
        assert!(b.heat[40] < 0.2, "quiet cell heat {}", b.heat[40]);
        // An experts map never sweeps rows: only the dense weights pass does.
        let before = b.sweep_pos;
        std::thread::sleep(std::time::Duration::from_millis(12));
        b.update_heat(&d);
        assert_eq!(b.sweep_pos, before, "no row sweep on the experts map");
        // ...but an idle map stays completely calm.
        let idle = serde_json::json!({
            "live": {"state": "idle", "tok_s": null},
            "engine": {"model": "M"},
            "experts_map": {"kind": "experts", "total": 16, "tier": [0,0,0,0], "routed": [], "recent": [0,0,0,0]}
        });
        let d = crate::engine_dashboard::parse_dashboard_value(&idle).unwrap();
        let mut b = BoardView::default();
        b.update_heat(&d);
        assert!(b.heat.iter().all(|h| *h < 0.01));
        assert!(!b.animating());
        let idle_before = b.sweep_pos;
        b.update_heat(&d);
        assert_eq!(b.sweep_pos, idle_before, "no sweep when idle");
    }

    #[test]
    fn expert_legend_uses_last_request_shares_without_placement_fallback() {
        let mut d = EngineDashboard::default();
        d.engine.expert_slots = 640;
        d.engine.expert_total = 15360;
        d.engine.spill_experts = Some(14400);
        d.experts_map.kind = "experts".into();
        d.experts_map.total = 15360;
        d.experts_map.tier = vec![3; 576];
        let pal = BoardPalette {
            accent: Color32::from_rgb(120, 120, 200),
            weak: Color32::WHITE,
            text: Color32::WHITE,
            strong: Color32::WHITE,
            bg: Color32::BLACK,
            page_bg: Color32::from_rgb(10, 10, 12),
            outline: Color32::from_rgb(90, 95, 105),
            tiers: [Color32::RED, Color32::GREEN, Color32::BLUE, Color32::YELLOW],
            heat: [
                Color32::BLACK,
                Color32::from_rgb(40, 40, 80),
                Color32::from_rgb(80, 80, 160),
                Color32::BLUE,
                Color32::from_rgb(120, 120, 255),
                Color32::WHITE,
            ],
        };
        // Without a request every tier is a dash: no placement fallback.
        let items = expert_tiers(&d, &pal);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["VRAM", "CPU", "SSD"]);
        assert!(items.iter().all(|i| i.value.is_none() && i.missing));
        // A last request with hit_rate/pcie/ssd drives the tier split.
        let v = serde_json::json!({
            "live": {"state": "idle"},
            "requests": [{"id":"r","time":1.0,"hit_rate":0.569,"pcie_share":0.0,"ssd_share":0.214}]
        });
        d.requests = crate::engine_dashboard::parse_dashboard_value(&v)
            .unwrap()
            .requests;
        let items = expert_tiers(&d, &pal);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["VRAM", "PCIe", "CPU", "SSD"]);
        let vals: Vec<f64> = items.iter().map(|i| i.value.unwrap()).collect();
        assert!((vals[0] - 0.569).abs() < 0.001);
        assert!((vals[1] - 0.0).abs() < 0.001);
        assert!((vals[2] - ((1.0 - 0.569) - 0.214)).abs() < 0.001);
        assert!((vals[3] - 0.214).abs() < 0.001);
        assert!((vals.iter().sum::<f64>() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn dense_weights_tiers_split_by_bytes_and_flag_spill() {
        let mut d = EngineDashboard::default();
        d.engine.host_weight_bytes = Some(2.0 * 1024.0 * 1024.0 * 1024.0);
        d.engine.host_embedding_bytes = Some(512.0 * 1024.0 * 1024.0);
        d.engine.gpu_weight_bytes = Some(20.0 * 1024.0 * 1024.0 * 1024.0);
        d.engine.spill_experts = Some(0);
        d.engine.spill_bytes = Some(3.0 * 1024.0 * 1024.0 * 1024.0);
        let pal = BoardPalette {
            accent: Color32::WHITE,
            weak: Color32::WHITE,
            text: Color32::WHITE,
            strong: Color32::WHITE,
            bg: Color32::BLACK,
            page_bg: Color32::BLACK,
            outline: Color32::GRAY,
            tiers: [Color32::RED, Color32::GREEN, Color32::BLUE, Color32::YELLOW],
            heat: [
                Color32::BLACK,
                Color32::from_rgb(40, 40, 80),
                Color32::from_rgb(80, 80, 160),
                Color32::BLUE,
                Color32::from_rgb(120, 120, 255),
                Color32::WHITE,
            ],
        };
        let tiers = weights_tiers(&d, &pal);
        let labels: Vec<&str> = tiers.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["VRAM", "RAM", "SSD"]);
        assert!((tiers[0].value.unwrap() / 1024f64.powi(3) - 20.0).abs() < 0.01);
        assert!((tiers[1].value.unwrap() / 1024f64.powi(3) - 2.5).abs() < 0.01);
        assert!((tiers[2].value.unwrap() / 1024f64.powi(3) - 3.0).abs() < 0.01);
        let classes = split_classes(&tiers, SPLIT_CELLS);
        assert_eq!(classes.len(), SPLIT_CELLS);
        assert!(classes.iter().all(|c| c.is_some()));
        let ratio0 = classes.iter().filter(|c| **c == Some(0)).count() as f64 / SPLIT_CELLS as f64;
        assert!((ratio0 - 20.0 / 25.5).abs() < 0.01);
    }

    /// The legend swatches follow the tier→hexagon DECISION (the same style
    /// function the map cells use, [`legend_tier_visual`]), at full strength —
    /// not a sample of the colours currently painted on the canvas (user
    /// request 02.01.2027). SSD stays a neutral outlined cell; CPU stays a
    /// filled tier cell.
    #[test]
    fn expert_legend_follows_the_tier_style_decision() {
        let mut d = EngineDashboard::default();
        d.live.state = "generating".into();
        d.live.tok_s = 10.0;
        d.live.slots_total = 1;
        d.live.slots_active = 1;
        d.engine.model = "M".into();
        d.engine.expert_slots = 640;
        d.engine.expert_total = 15360;
        d.engine.spill_experts = Some(14400);
        d.experts_map.kind = "experts".into();
        d.experts_map.total = 15360;
        d.experts_map.tier = (0..576).map(|i| if i % 2 == 0 { 2 } else { 3 }).collect();
        d.experts_map.routed = vec![1.0; 576];
        d.experts_map.recent = (0..576).map(|i| 1.0 + (i % 7) as f64 * 0.1).collect();
        let v = serde_json::json!({
            "live": {"state": "generating"},
            "requests": [{
                "id": "r", "time": 1.0, "hit_rate": 0.66, "pcie_share": 0.166, "ssd_share": 0.172
            }]
        });
        d.requests = crate::engine_dashboard::parse_dashboard_value(&v)
            .unwrap()
            .requests;
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(headless_board_input(vec2(1280.0, 900.0), None), |ui| {
            board.render(ui, &d, true, false)
        });
        out.textures_delta.clear();

        // Recompute the expected swatches through the same pure helper used by
        // the renderer. This is the single source of truth for both surfaces.
        let mut pal = BoardPalette {
            accent: Color32::WHITE,
            weak: Color32::WHITE,
            text: Color32::WHITE,
            strong: Color32::WHITE,
            bg: Color32::BLACK,
            page_bg: Color32::BLACK,
            outline: Color32::GRAY,
            tiers: [Color32::RED, Color32::GREEN, Color32::BLUE, Color32::YELLOW],
            heat: [Color32::BLACK; 6],
        };
        let mut palette_out = ctx.run_ui(Default::default(), |ui| {
            pal = palette(ui);
        });
        palette_out.textures_delta.clear();
        let tiers = expert_tiers(&d, &pal);
        let expected: Vec<CellVisual> = tiers
            .iter()
            .map(|spec| legend_tier_visual(spec.tier, &pal))
            .collect();

        use egui::epaint::{ColorMode, PathStroke};
        let stroke_color = |s: &PathStroke| -> Color32 {
            match s.color {
                ColorMode::Solid(c) => c,
                _ => Color32::TRANSPARENT,
            }
        };
        let mut legend: Vec<(Color32, PathStroke)> = Vec::new();
        let mut map: Vec<(Color32, PathStroke)> = Vec::new();
        for sh in &out.shapes {
            if let egui::epaint::Shape::Path(p) = &sh.shape {
                if p.points.len() != 6 || p.fill.a() == 0 {
                    continue;
                }
                let cy = p.points.iter().map(|q| q.y).sum::<f32>() / 6.0;
                if cy < CHART_TOP {
                    legend.push((p.fill, p.stroke.clone()));
                } else {
                    map.push((p.fill, p.stroke.clone()));
                }
            }
        }
        assert_eq!(legend.len(), expected.len(), "one swatch per legend tier");
        for (i, (fill, stroke)) in legend.iter().enumerate() {
            assert_eq!(
                *fill, expected[i].fill,
                "legend swatch {i} must be the tier's own colour, full strength"
            );
            assert_eq!(fill.a(), 255, "legend swatches are opaque");
            let expected_stroke = expected[i].stroke.map(|s| s.width);
            assert_eq!(
                if stroke.width == 0.0 {
                    None
                } else {
                    Some(stroke.width)
                },
                expected_stroke,
                "legend swatch {i} outline must follow the base-cell style"
            );
            if let (Some(_), true) = (expected[i].stroke, stroke.width > 0.0) {
                assert_eq!(stroke_color(stroke), expected[i].stroke.unwrap().color);
            }
        }

        // The map paints each tier with the SAME base colour the legend shows:
        // a cell's unmultiplied fill equals its tier's legend swatch (the pass
        // alpha only modulates opacity, not the hue).
        let rgb3 = |c: Color32| -> [u8; 3] {
            let u = c.to_srgba_unmultiplied();
            [u[0], u[1], u[2]]
        };
        let near = |c: Color32, want: [u8; 3]| {
            (0..3).all(|i| (rgb3(c)[i] as i32 - want[i] as i32).abs() <= 2)
        };
        assert!(
            map.iter().any(|(f, st)| st.width == 0.0
                && near(*f, rgb3(expected[2].fill))),
            "CPU map cells must carry the CPU legend colour"
        );
        assert!(
            map.iter().any(|(f, st)| st.width > 0.0
                && near(*f, rgb3(expected[3].fill))
                && near(
                    stroke_color(st),
                    rgb3(expected[3].stroke.unwrap().color)
                )),
            "SSD map cells must carry the SSD legend fill and outline"
        );

        // No invented amber fill in either surface.
        let invented_amber = [0xC9u8, 0xA2, 0x4B];
        assert!(!map.iter().any(|(f, _)| near(*f, invented_amber)));
        assert!(!legend.iter().any(|(f, _)| near(*f, invented_amber)));
        assert!(pal.tiers.iter().all(|c| !near(*c, invented_amber)));
    }

    /// The legend depends ONLY on the tier→style decision and the theme
    /// palette — never on the live heat ramp or the `recent` lookup rates
    /// (user request 02.01.2027: «легенда зависит от кода, который решает,
    /// какой шестиугольник рисовать, а не от того, какой цвет сейчас на
    /// визуализаторе»).
    #[test]
    fn legend_ignores_heat_and_recent_data() {
        let mut d = EngineDashboard::default();
        d.live.state = "generating".into();
        d.engine.model = "M".into();
        d.engine.expert_slots = 640;
        d.engine.expert_total = 15360;
        d.experts_map.kind = "experts".into();
        d.experts_map.total = 15360;
        d.experts_map.tier = vec![0, 1, 2];
        d.experts_map.routed = vec![0.0; 3];
        d.experts_map.recent = vec![1.0, 8.0, 3.0];
        let v = serde_json::json!({
            "live": {"state": "generating"},
            "requests": [{"id":"r","time":1.0,"hit_rate":1.0,"pcie_share":0.0,"ssd_share":0.0}]
        });
        d.requests = crate::engine_dashboard::parse_dashboard_value(&v)
            .unwrap()
            .requests;
        let pal = BoardPalette {
            accent: Color32::from_rgb(100, 100, 220),
            weak: Color32::WHITE,
            text: Color32::WHITE,
            strong: Color32::WHITE,
            bg: Color32::BLACK,
            page_bg: Color32::BLACK,
            outline: Color32::GRAY,
            tiers: [Color32::RED, Color32::GREEN, Color32::BLUE, Color32::YELLOW],
            heat: [Color32::WHITE; 6],
        };
        let legend_of = |tiers: &[TierSpec], pal: &BoardPalette| -> Vec<CellVisual> {
            tiers
                .iter()
                .map(|spec| legend_tier_visual(spec.tier, pal))
                .collect()
        };
        let tiers = expert_tiers(&d, &pal);
        let calm = legend_of(&tiers, &pal);
        // The heat ramp is not an input to the legend.
        let hot_pal = BoardPalette {
            accent: pal.accent,
            weak: pal.weak,
            text: pal.text,
            strong: pal.strong,
            bg: pal.bg,
            page_bg: pal.page_bg,
            outline: pal.outline,
            tiers: pal.tiers,
            heat: [Color32::BLACK; 6],
        };
        assert_eq!(calm, legend_of(&tiers, &hot_pal));
        // The live `recent` rates are not an input either: the legend does not
        // track the stone-pass alpha of whatever is on the canvas.
        d.experts_map.recent = vec![8.0, 8.0, 8.0];
        let busy_tiers = expert_tiers(&d, &pal);
        assert_eq!(calm, legend_of(&busy_tiers, &pal));
        // But the theme palette drives it — no hard-coded colours.
        let other_pal = BoardPalette {
            accent: pal.accent,
            weak: pal.weak,
            text: pal.text,
            strong: pal.strong,
            bg: pal.bg,
            page_bg: pal.page_bg,
            outline: pal.outline,
            tiers: [Color32::GREEN, Color32::RED, Color32::BLUE, Color32::YELLOW],
            heat: pal.heat,
        };
        let other = legend_of(&tiers, &other_pal);
        assert_ne!(
            calm[0].fill, other[0].fill,
            "the tier palette drives the swatch"
        );
    }

    fn test_board_dashboard() -> EngineDashboard {
        let mut d = EngineDashboard::default();
        d.live.state = "generating".into();
        d.live.tok_s = 10.0;
        d.live.slots_total = 1;
        d.live.slots_active = 1;
        d.slots = vec![DashSlot {
            id: 0,
            is_processing: true,
            state: "decode".into(),
            ..Default::default()
        }];
        d.engine.model = "M".into();
        d.history.tok_s = vec![10.0; HIST_SAMPLES];
        d.experts_map.kind = "experts".into();
        d.experts_map.total = 15360;
        d.experts_map.tier = vec![0; 576];
        d.experts_map.routed = vec![0.0; 576];
        d.experts_map.recent = vec![0.0; 576];
        d
    }

    fn headless_board_input(size: egui::Vec2, at: Option<Pos2>) -> egui::RawInput {
        let mut i = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        };
        i.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        if let Some(p) = at {
            i.events.push(egui::Event::PointerMoved(p));
        }
        i
    }

    fn collect_text_strings(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(v) => {
                for s in v {
                    collect_text_strings(s, out);
                }
            }
            _ => {}
        }
    }

    fn headless_texts(out: &egui::FullOutput) -> Vec<String> {
        let mut v = Vec::new();
        for sh in &out.shapes {
            collect_text_strings(&sh.shape, &mut v);
        }
        v
    }

    #[test]
    fn hero_chart_hover_draws_guide_dot_and_readout() {
        let d = test_board_dashboard();
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        let size = vec2(1280.0, 900.0);
        let mut frame = |at: Option<Pos2>| -> egui::FullOutput {
            let mut out = ctx.run_ui(headless_board_input(size, at), |ui| {
                board.render(ui, &d, true, false);
            });
            out.textures_delta.clear();
            out
        };
        let _ = frame(None);
        // Decode hero column 0..410.67; plot has the right 34 px reserved for
        // the axis tick: x(i=30) = 30/59 * (410.67-34) ≈ 191.5.
        let plot_w = (1280.0 - HERO_GAP * 2.0) / 3.0 - CHART_TICK_W;
        let px = 30.0 / (HIST_SAMPLES - 1) as f32 * plot_w;
        let out = frame(Some(pos2(px, 200.0)));
        let texts = headless_texts(&out);
        assert!(
            texts.iter().any(|t| t == "10 tok/s · 29 s ago"),
            "chart hover readout missing: {texts:?}"
        );
        let galley_span = |needle: &str| -> Option<(f32, f32)> {
            out.shapes.iter().find_map(|sh| match &sh.shape {
                egui::Shape::Text(t) if t.galley.text() == needle => {
                    Some((t.pos.y, t.pos.y + t.galley.size().y))
                }
                _ => None,
            })
        };
        // The readout stays inside the chart's bottom band (below the plot
        // and the guide) and never lands on the hero's static rows (user
        // request 27.12.2026: «временная информация перекрывает данные» +
        // «подсказку ниже»).
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let (hero, _handle, _tabs) = home_split_rects(area, HOME_HERO_DEFAULT_FRAC);
        let chart_top = hero.top() + CHART_TOP;
        let chart_bottom = hero.bottom() - 2.0;
        let readout = galley_span("10 tok/s · 29 s ago").expect("readout galley");
        let sub = galley_span("1 slot · busy").expect("hero sub line");
        assert!(
            sub.1 <= chart_top,
            "hero sub line must end above the chart: {sub:?} vs chart top {chart_top}"
        );
        assert!(
            readout.0 >= chart_top + HOVER_READOUT_ROW - 0.5
                && readout.1 <= chart_top + HOVER_READOUT_H,
            "readout must sit one row below the tick inside the top band: {readout:?} vs [{}, {}]",
            chart_top + HOVER_READOUT_ROW,
            chart_top + HOVER_READOUT_H
        );
        let guide = out.shapes.iter().any(|sh| match &sh.shape {
            egui::Shape::LineSegment { stroke, points } => {
                (points[0].x - points[1].x).abs() < 0.01
                    && (points[0].y - points[1].y).abs() > 100.0
                    && points[0].y >= chart_top + HOVER_READOUT_H - 0.5
                    && points[1].y <= chart_bottom + 0.5
                    && stroke.width == 1.0
                    && stroke.color.a() == 150
            }
            _ => false,
        });
        assert!(guide, "vertical hover guide line missing");
        let dot = out.shapes.iter().any(|sh| match &sh.shape {
            egui::Shape::Circle(c) => (c.radius - 3.5).abs() < 0.01 && c.fill.a() > 0,
            _ => false,
        });
        assert!(dot, "hover dot missing");
    }

    #[test]
    fn hero_value_tooltip_shows_best_decode_and_chat_cache() {
        let mut d = test_board_dashboard();
        d.best.decode = Some(crate::engine_dashboard::DashBestEntry {
            tok_s: Some(11.7),
            id: "r_4003".into(),
            time: Some(1798305722.37),
            output_tokens: Some(459),
            read_tokens: None,
        });
        d.conversation.parked = 2;
        d.conversation.bytes = Some(437_675_144.0);
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| {
            s.interaction.tooltip_delay = 0.0;
            s.interaction.show_tooltips_only_when_still = false;
        });
        let size = vec2(1280.0, 900.0);
        let mut frame = |at: Option<Pos2>| -> egui::FullOutput {
            let mut out = ctx.run_ui(headless_board_input(size, at), |ui| {
                board.render(ui, &d, true, false);
            });
            out.textures_delta.clear();
            out
        };
        let _ = frame(None);
        let _ = frame(Some(pos2(30.0, 60.0)));
        let out = frame(None);
        let texts = headless_texts(&out);
        let joined = texts.join("\n");
        assert!(
            joined.contains("Best 11.7 tok/s"),
            "best-decode tooltip missing: {joined}"
        );
        assert!(
            joined.contains("chat cached"),
            "chat-cache tooltip line missing: {joined}"
        );
    }

    #[test]
    fn expert_map_tooltip_describes_cells_tiers_and_glow() {
        let mut d = test_board_dashboard();
        d.live.state = "generating".into();
        d.live.tok_s = 0.0;
        // Visible lookup activity: the live map (and its descriptive tooltip)
        // shows while the engine is serving with rates on the map — an idle
        // (non-serving) map runs the hourglass placeholder instead, even if it
        // still carries the previous request's stale rates (29.12.2026 rule).
        d.experts_map.routed = vec![1.0; 576];
        d.experts_map.recent = vec![1.0; 576];
        d.engine.expert_slots = 720;
        d.engine.expert_total = 15360;
        let mut board = BoardView::default();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| {
            s.interaction.tooltip_delay = 0.0;
            s.interaction.show_tooltips_only_when_still = false;
        });
        let size = vec2(1280.0, 900.0);
        let mut frame = |at: Option<Pos2>| -> egui::FullOutput {
            let mut out = ctx.run_ui(headless_board_input(size, at), |ui| {
                board.render(ui, &d, true, false);
            });
            out.textures_delta.clear();
            out
        };
        let _ = frame(None);
        // Experts column starts at 2*(col_w+HERO_GAP); the map begins at
        // CHART_TOP (104) and covers most of the column height.
        let col_w = (1280.0 - HERO_GAP * 2.0) / 3.0;
        let exp_left = 2.0 * (col_w + HERO_GAP);
        let _ = frame(Some(pos2(exp_left + 100.0, 190.0)));
        let out = frame(None);
        let texts = headless_texts(&out);
        let joined = texts.join("\n");
        assert!(
            joined.contains("Each cell is"),
            "expert map tooltip missing: {joined}"
        );
    }

    #[test]
    fn status_words_follow_live_state() {
        let g = status_word("generating");
        let r = status_word("reading");
        let i = status_word("idle");
        assert_ne!(g, r);
        assert_ne!(i, r);
        assert_eq!(i, status_word(""));
    }
}
