//! Overview dashboard in the spirit of basalt's web Console (`serve/web/app.js`):
//! the hero (Decode / Prefill / Experts-hex-map) above a framed tab pane with
//! Requests, Slots and Hardware panes (no Logs here — the Journal page owns
//! the log). Data comes from the full SSE snapshot in
//! [`crate::engine_dashboard::EngineDashboard`].

use std::time::Instant;

use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use egui::epaint::PathShape;

use crate::engine_dashboard::{DashSlot, EngineDashboard};
use crate::i18n;
use crate::ui::widgets;

pub const HERO_H: f32 = 292.0;
const MAP_COLS: usize = 36;
const HERO_GAP: f32 = 24.0;
/// Chart / hero vertical rhythm (logical px).
const CHART_TOP: f32 = 118.0;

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
/// (`--t-vram` gray, `--t-peer` violet, `--t-cpu` slate, `--warn` sulfur) with
/// darker light-theme variants so they stay visible on the light pane. Heat is
/// drawn in the app accent, never a hard-coded theme colour.
struct BoardPalette {
    light: bool,
    accent: Color32,
    weak: Color32,
    text: Color32,
    strong: Color32,
    bg: Color32,
    /// Recessed tone behind the hex map (dark `page_fill` / light window tone).
    page_bg: Color32,
    outline: Color32,
    tiers: [Color32; 4],
    warn: Color32,
}

fn palette(ui: &Ui) -> BoardPalette {
    let light = !ui.visuals().dark_mode;
    let (tiers, warn) = if light {
        (
            [
                Color32::from_rgb(0x8C, 0x9B, 0xAE),
                Color32::from_rgb(0x7B, 0x68, 0xCC),
                Color32::from_rgb(0x69, 0x74, 0x80),
                Color32::from_rgb(0xB8, 0x83, 0x2E),
            ],
            Color32::from_rgb(0xB4, 0x53, 0x09),
        )
    } else {
        (
            [
                Color32::from_rgb(0xC2, 0xCA, 0xD0),
                Color32::from_rgb(0x9A, 0x86, 0xE0),
                Color32::from_rgb(0x5E, 0x6A, 0x75),
                Color32::from_rgb(0xC9, 0xA2, 0x4B),
            ],
            Color32::from_rgb(0xE5, 0xC0, 0x7B),
        )
    };
    let bg = widgets::pane_fill(ui);
    let page_bg = widgets::page_fill(ui);
    BoardPalette {
        light,
        accent: ui.visuals().selection.bg_fill,
        weak: ui.visuals().weak_text_color(),
        text: ui.visuals().text_color(),
        strong: ui.visuals().strong_text_color(),
        bg,
        page_bg,
        outline: mix(bg, widgets::pane_border_color(ui), 0.72),
        tiers,
        warn,
    }
}

// ---------------------------------------------------------------------------
// Number / text formatters
// ---------------------------------------------------------------------------

fn group_digits(v: i64) -> String {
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
    let dt = chrono::DateTime::from_timestamp(whole, (frac * 1e9).round().clamp(0.0, 999_999_999.0) as u32);
    dt.map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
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

fn put_wrapped(
    p: &Painter,
    pos: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    max_w: f32,
) -> Rect {
    let mut job = LayoutJob::default();
    job.wrap.max_width = max_w.max(20.0);
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    let g = p.fonts_mut(|f| f.layout_job(job));
    let rect = Rect::from_min_size(pos, g.size());
    p.galley(pos, g, color);
    rect
}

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
    let max = fixed_max.unwrap_or_else(|| nice_max(raw_max.max(40.0))).max(1.0);
    let base = rect.bottom() - 1.0;
    let plot_h = (rect.height() - 12.0).max(1.0);
    let x_of = |i: usize| -> f32 {
        if values.len() <= 1 {
            rect.left()
        } else {
            rect.left() + i as f32 / (values.len() - 1) as f32 * rect.width()
        }
    };
    let y_of = |v: f64| -> f32 {
        base - (v / max).clamp(0.0, 1.0) as f32 * plot_h
    };
    if values.is_empty() {
        p.line_segment(
            [pos2(rect.left(), base), pos2(rect.right(), base)],
            Stroke::new(1.0, with_alpha(tick_color, 70)),
        );
        return max;
    }
    let pts: Vec<Pos2> = (0..values.len()).map(|i| pos2(x_of(i), y_of(values[i]))).collect();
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

pub struct BoardView {
    /// Selected lower pane: 0 Requests, 1 Slots, 2 Hardware.
    pub tab: usize,
    heat: Vec<f32>,
    last_frame: Option<Instant>,
    sweep_pos: f32,
}

impl Default for BoardView {
    fn default() -> Self {
        Self {
            tab: 0,
            heat: Vec::new(),
            last_frame: None,
            sweep_pos: 0.0,
        }
    }
}

impl BoardView {
    /// Draw the hero + the framed tab pane filling the rest of the page.
    pub fn render(&mut self, ui: &mut Ui, d: &EngineDashboard) {
        self.update_heat(d);
        let w = ui.available_width();
        let (hero_rect, _) = ui.allocate_exact_size(vec2(w, HERO_H), Sense::hover());
        let usable = (w - HERO_GAP * 2.0).max(120.0);
        let dec_rect = Rect::from_min_size(hero_rect.left_top(), vec2(usable * 0.40, HERO_H));
        let pre_rect = Rect::from_min_size(
            pos2(dec_rect.right() + HERO_GAP, hero_rect.top()),
            vec2(usable * 0.23, HERO_H),
        );
        let exp_rect = Rect::from_min_max(
            pos2(pre_rect.right() + HERO_GAP, hero_rect.top()),
            hero_rect.right_bottom(),
        );
        self.paint_decode(ui, dec_rect, d);
        self.paint_prefill(ui, pre_rect, d);
        self.paint_experts(ui, exp_rect, d);
        ui.add_space(12.0);
        self.render_tabs(ui, d);
    }

    fn update_heat(&mut self, d: &EngineDashboard) {
        let map = &d.experts_map;
        let n = map.tier.len();
        if n == 0 {
            self.heat.clear();
            return;
        }
        if self.heat.len() != n {
            self.heat = vec![0.0; n];
            self.last_frame = None;
        }
        let now = Instant::now();
        let dt = self
            .last_frame
            .map(|l| now.duration_since(l).as_secs_f32().clamp(0.0, 0.25))
            .unwrap_or(0.0);
        let first = self.last_frame.is_none();
        self.last_frame = Some(now);

        let state = d.live.state.to_ascii_lowercase();
        let active = state == "generating"
            || state == "reading"
            || d.slots.iter().any(|s| s.is_processing);
        let rows = (n + MAP_COLS - 1) / MAP_COLS;

        let mut sorted = map.recent.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let base = sorted
            .get((sorted.len() * 3) / 10)
            .copied()
            .unwrap_or(0.0);
        let top = sorted
            .get((sorted.len() * 97) / 100)
            .copied()
            .unwrap_or(base);
        let scale = (top - base).max(1.0);

        let mut band_row: Option<(usize, usize)> = None;
        if active && rows > 0 {
            let tps = if d.live.tok_s > 0.0 {
                d.live.tok_s
            } else {
                60.0
            };
            let period = (3.4 - 0.5 * (tps.max(1.0) / 25.0).log2())
                .clamp(1.6, 3.4) as f32;
            self.sweep_pos = (self.sweep_pos + dt * (rows as f32) / period) % (rows as f32);
            let row = (self.sweep_pos.floor() as usize) % rows;
            let band = if state == "reading" { 3 } else { 1 };
            band_row = Some((row, band));
        }

        let up = 1.0 - (-dt / 0.25).exp();
        let down = 1.0 - (-dt / 1.4).exp();
        for i in 0..n {
            let rec = map.recent.get(i).copied().unwrap_or(0.0);
            let norm = ((rec - base) / scale).clamp(0.0, 1.0) as f32;
            let mut target = norm;
            if let Some((row, band)) = band_row {
                let ri = i / MAP_COLS;
                let dist = (row + rows - ri) % rows;
                if dist < band {
                    target = 1.0;
                }
            }
            let h = &mut self.heat[i];
            if first {
                *h = target;
            } else {
                let k = if target > *h { up } else { down };
                *h += (target - *h) * k;
            }
            *h = h.clamp(0.0, 1.0);
        }
    }

    fn paint_decode(&self, ui: &Ui, rect: Rect, d: &EngineDashboard) {
        let pal = palette(ui);
        let p = ui.painter().with_clip_rect(rect);
        let live = d.live.state == "generating" && d.live.tok_s > 0.0;
        let last_dec = d
            .requests
            .first()
            .and_then(|r| r.decode_tok_s)
            .filter(|v| *v > 0.0);
        let val = if live { Some(d.live.tok_s) } else { last_dec };
        let val_color = if live { pal.accent } else { pal.text };
        let mut cap = i18n::tr("Decode").to_uppercase();
        if live {
            cap.push_str(" · ");
            cap.push_str(&i18n::tr("All slots"));
        } else if last_dec.is_some() {
            cap.push_str(" · ");
            cap.push_str(&i18n::tr("Last request"));
        }
        p.text(
            rect.left_top(),
            Align2::LEFT_TOP,
            cap,
            FontId::proportional(11.5),
            pal.weak,
        );
        let val_str = val
            .map(|v| format!("{:.1}", v))
            .unwrap_or_else(|| "—".into());
        let num = p.text(
            pos2(rect.left(), rect.top() + 24.0),
            Align2::LEFT_TOP,
            val_str,
            FontId::proportional(54.0),
            val_color,
        );
        let unit = p.text(
            pos2(num.right() + 7.0, num.bottom() - 15.0),
            Align2::LEFT_TOP,
            "tok/s",
            FontId::proportional(13.0),
            pal.weak,
        );
        let _ = unit;
        let sub = tr_args(
            "Slots busy: {active} of {total}",
            &[
                ("active", d.live.slots_active.to_string()),
                ("total", d.live.slots_total.max(1).to_string()),
            ],
        );
        p.text(
            pos2(rect.left(), num.bottom() + 1.0),
            Align2::LEFT_TOP,
            sub,
            FontId::proportional(11.0),
            pal.weak,
        );
        let chart_rect = Rect::from_min_max(
            pos2(rect.left(), rect.top() + CHART_TOP),
            pos2(rect.right(), rect.bottom() - 10.0),
        );
        let (line, alpha) = if live {
            (pal.accent, 38)
        } else {
            (pal.weak, 16)
        };
        paint_area_chart(
            &p,
            chart_rect,
            &d.history.tok_s,
            line,
            alpha,
            pal.weak,
            None,
        );
    }

    fn paint_prefill(&self, ui: &Ui, rect: Rect, d: &EngineDashboard) {
        let pal = palette(ui);
        let p = ui.painter().with_clip_rect(rect);
        let live = d.live.state == "reading" && d.live.prefill_tok_s_mean > 0.0;
        let req0 = d.requests.first();
        let last_rate = req0.and_then(|r| {
            let p_tok = r.prompt_tokens.unwrap_or(0);
            let reused = r.reused.unwrap_or(0);
            let ms = r.prompt_ms.unwrap_or(0.0);
            if p_tok > reused && ms > 0.0 {
                Some((p_tok - reused) as f64 / (ms / 1000.0))
            } else {
                None
            }
        });
        let val = if live {
            Some(d.live.prefill_tok_s_mean)
        } else {
            last_rate
        };
        let mut cap = i18n::tr("Prefill").to_uppercase();
        cap.push_str(" · ");
        cap.push_str(&if live {
            i18n::tr("All slots")
        } else {
            i18n::tr("Last request")
        });
        p.text(
            rect.left_top(),
            Align2::LEFT_TOP,
            cap,
            FontId::proportional(11.5),
            pal.weak,
        );
        let val_str = val
            .map(|v| fmt_i(v.round() as i64))
            .unwrap_or_else(|| "—".into());
        let num = p.text(
            pos2(rect.left(), rect.top() + 22.0),
            Align2::LEFT_TOP,
            val_str,
            FontId::proportional(40.0),
            if live { pal.accent } else { pal.text },
        );
        p.text(
            pos2(num.right() + 6.0, num.bottom() - 13.0),
            Align2::LEFT_TOP,
            "tok/s",
            FontId::proportional(12.0),
            pal.weak,
        );
        if let Some(r) = req0 {
            if let (Some(tokens), Some(ms)) = (r.prompt_tokens, r.prompt_ms) {
                let seconds = format!("{:.2}", ms / 1000.0);
                let pct = if tokens > 0 {
                    r.reused
                        .map(|re| (re as f64 / tokens as f64 * 100.0).round() as i64)
                } else {
                    None
                };
                let line = if let Some(pct) = pct {
                    tr_args(
                        "Last prompt: {tokens} tokens in {seconds} s · {pct}% cached",
                        &[
                            ("tokens", fmt_i(tokens)),
                            ("seconds", seconds),
                            ("pct", pct.to_string()),
                        ],
                    )
                } else {
                    tr_args(
                        "Last prompt: {tokens} tokens in {seconds} s",
                        &[("tokens", fmt_i(tokens)), ("seconds", seconds)],
                    )
                };
                put_wrapped(
                    &p,
                    pos2(rect.left(), num.bottom() + 2.0),
                    &line,
                    FontId::proportional(11.0),
                    pal.weak,
                    rect.width(),
                );
            }
        }
        let chart_rect = Rect::from_min_max(
            pos2(rect.left(), rect.top() + CHART_TOP),
            pos2(rect.right(), rect.bottom() - 10.0),
        );
        let (line, alpha) = if live {
            (pal.accent, 38)
        } else {
            (pal.weak, 14)
        };
        paint_area_chart(
            &p,
            chart_rect,
            &d.history.prefill_tok_s_mean,
            line,
            alpha,
            pal.weak,
            None,
        );
    }

    fn expert_legend(&self, d: &EngineDashboard, pal: &BoardPalette) -> Vec<(String, Color32, f64)> {
        let map = &d.experts_map;
        let tiers = pal.tiers;
        let mut items: Vec<(String, Color32, f64)> = Vec::new();
        if map.kind == "weights" {
            let n = map.tier.len().max(1);
            let mut counts = [0usize; 4];
            for t in &map.tier {
                counts[(*t).clamp(0, 3) as usize] += 1;
            }
            let labels = ["VRAM", "Peer", "CPU / RAM", "SSD"];
            for (i, count) in counts.iter().enumerate() {
                if *count > 0 {
                    items.push((
                        labels[i].to_string(),
                        tiers[i],
                        *count as f64 / n as f64,
                    ));
                }
            }
        } else {
            if let Some(r) = d.requests.first() {
                if let Some(hit) = r.hit_rate {
                    let pcie = r.pcie_share.unwrap_or(0.0).clamp(0.0, 1.0);
                    let ssd = r.ssd_share.unwrap_or(0.0).clamp(0.0, 1.0);
                    let vram = (hit * (1.0 - pcie)).clamp(0.0, 1.0);
                    let cpu = ((1.0 - hit) * (1.0 - pcie) - ssd).clamp(0.0, 1.0);
                    items.push(("VRAM".into(), tiers[0], vram));
                    if pcie > 0.005 {
                        items.push(("Peer".into(), tiers[1], pcie));
                    }
                    items.push(("CPU / RAM".into(), tiers[2], cpu));
                    if ssd > 0.005 || d.engine.spill_experts.is_some() {
                        items.push(("SSD".into(), tiers[3], ssd));
                    }
                }
            }
            if items.is_empty() {
                let total = if d.engine.expert_total > 0 {
                    d.engine.expert_total
                } else {
                    map.total
                };
                if total > 0 {
                    let slots = d.engine.expert_slots.clamp(0, total);
                    let rest = total - slots;
                    let spill = d
                        .engine
                        .spill_experts
                        .unwrap_or(0)
                        .clamp(0, rest);
                    let ram = (rest - spill).max(0);
                    items.push(("VRAM".into(), tiers[0], slots as f64 / total as f64));
                    items.push(("CPU / RAM".into(), tiers[2], ram as f64 / total as f64));
                    if spill > 0 || d.engine.spill_experts.is_some() {
                        items.push(("SSD".into(), tiers[3], spill as f64 / total as f64));
                    }
                }
            }
        }
        items
    }

    fn paint_experts(&self, ui: &Ui, rect: Rect, d: &EngineDashboard) {
        let pal = palette(ui);
        let p = ui.painter().with_clip_rect(rect);
        let map = &d.experts_map;
        let is_weights = map.kind == "weights";
        let cap = if is_weights {
            i18n::tr("Weights").to_uppercase()
        } else {
            i18n::tr("Experts").to_uppercase()
        };
        p.text(
            rect.left_top(),
            Align2::LEFT_TOP,
            cap,
            FontId::proportional(11.5),
            pal.weak,
        );

        // Legend (tier shares) at the top, wrapping if the column is narrow.
        let items = self.expert_legend(d, &pal);
        let mut x = rect.left();
        let mut y = rect.top() + 22.0;
        let mut bottom = y + 16.0;
        for (label, color, frac) in &items {
            let text = format!("{} {:.1}%", label, frac * 100.0);
            let g = p.fonts_mut(|f| {
                f.layout_no_wrap(text, FontId::proportional(11.0), pal.weak)
            });
            let need = 8.0 + 5.0 + g.size().x;
            if x + need > rect.right() && x > rect.left() {
                y += 16.0;
                x = rect.left();
                bottom = y + 16.0;
            }
            p.rect_filled(
                Rect::from_min_size(pos2(x, y + 2.5), vec2(8.0, 8.0)),
                CornerRadius::same(2),
                *color,
            );
            p.galley(pos2(x + 13.0, y), g, pal.weak);
            x += need + 12.0;
            bottom = (y + 16.0).max(bottom);
        }

        let total = if map.total > 0 {
            map.total
        } else {
            d.engine.expert_total
        };
        let cells = map.tier.len();
        let caption = if !is_weights && total > 0 && cells > 0 {
            let per = ((total as f64) / cells as f64).round().max(1.0) as i64;
            tr_args(
                "{total} experts · {per} per cell",
                &[("total", fmt_i(total)), ("per", fmt_i(per))],
            )
        } else {
            String::new()
        };
        let spill_line = d.engine.spill_experts.filter(|n| *n > 0).map(|n| {
            tr_args(
                "SSD spill: {n} experts ({gib} GiB)",
                &[
                    ("n", fmt_i(n)),
                    ("gib", fmt_gib(d.engine.spill_bytes.unwrap_or(0.0))),
                ],
            )
        });
        let reserve = if spill_line.is_some() {
            40.0
        } else if !caption.is_empty() {
            24.0
        } else {
            8.0
        };
        let map_top = bottom + 6.0;
        let map_bottom = (rect.bottom() - reserve).max(map_top + 20.0);
        let map_rect = Rect::from_min_max(pos2(rect.left(), map_top), pos2(rect.right(), map_bottom));
        paint_hex_map(&p, map_rect, d, &self.heat, &pal);
        if !caption.is_empty() {
            p.text(
                pos2(rect.left(), map_bottom + 3.0),
                Align2::LEFT_TOP,
                caption,
                FontId::proportional(11.0),
                pal.weak,
            );
        }
        if let Some(line) = spill_line {
            p.text(
                pos2(rect.left(), rect.bottom() - 15.0),
                Align2::LEFT_TOP,
                line,
                FontId::proportional(11.0),
                pal.warn,
            );
        }
    }

    fn render_tabs(&mut self, ui: &mut Ui, d: &EngineDashboard) {
        let total_slots = d
            .live
            .slots_total
            .max(d.slots.len() as i64)
            .max(1);
        let active_slots = d
            .live
            .slots_active
            .max(d.slots.iter().filter(|s| s.is_processing).count() as i64);
        let labels = [
            format!("{} {}", i18n::tr("Requests"), d.requests.len()),
            format!("{} {}/{}", i18n::tr("Slots"), active_slots, total_slots),
            format!("{} {} GPU", i18n::tr("Hardware"), d.hardware.gpus.len()),
        ];
        let tabs: Vec<widgets::TabSpec> = labels
            .into_iter()
            .map(widgets::TabSpec::new)
            .collect();
        let bar = widgets::tab_bar(ui, "home_board_tabs", &tabs, self.tab);
        let tab = bar.clicked.unwrap_or(self.tab);
        self.tab = tab;
        widgets::tab_pane(ui, &bar, |ui| match tab {
            1 => render_slots_tab(ui, d),
            2 => render_hardware_tab(ui, d),
            _ => render_requests_tab(ui, d),
        });
    }
}

fn paint_hex_map(p: &Painter, rect: Rect, d: &EngineDashboard, heat: &[f32], pal: &BoardPalette) {
    let n = d.experts_map.tier.len().min(heat.len());
    if n == 0 {
        return;
    }
    let cols = if n >= MAP_COLS { MAP_COLS } else { n.max(1) };
    let rows = (n + cols - 1) / cols;
    let gap = 2.0f32;
    let w_by_width =
        (rect.width() - (cols as f32 - 0.5) * gap) / (cols as f32 + 0.5);
    let h_factor = rows as f32 * 0.866 + 0.2887;
    let w_by_height = (rect.height() - 0.87 * rows as f32 * gap) / h_factor;
    let w_cell = w_by_width.min(w_by_height).clamp(2.0, 20.0);
    let h_cell = w_cell * 1.1547;
    let sx = w_cell + gap;
    let sy = h_cell * 0.75 + gap * 0.87;
    let used_h = rows as f32 * sy + h_cell * 0.25;
    let ox = rect.left();
    let oy = rect.top() + ((rect.height() - used_h).max(0.0)) * 0.5;
    let r = h_cell / 2.0;
    for i in 0..n {
        let row = i / cols;
        let col = i % cols;
        let cx = ox + w_cell * 0.5 + col as f32 * sx + if row % 2 == 1 { sx * 0.5 } else { 0.0 };
        let cy = oy + h_cell * 0.5 + row as f32 * sy;
        let tier = d.experts_map.tier.get(i).copied().unwrap_or(0).clamp(0, 3) as usize;
        let h = heat.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        // Web Console palette: VRAM / peer cells keep their tier tint at a
        // low opacity; RAM / SSD cells are dark outlined hexes (the stone the
        // routing heat glows over), exactly like the `.t2/.t3.not(.flat)`
        // rule of serve/web/app.css. Heat blends toward the app accent.
        let (mut color, outline_alpha) = if tier >= 2 {
            let fill = mix(pal.page_bg, pal.tiers[tier], if pal.light { 0.08 } else { 0.04 });
            let base = mix(fill, pal.accent, h as f64 * 0.95);
            let alpha = ((1.0 - h).max(0.0) * 190.0) as u8;
            (base, alpha)
        } else {
            let dim = mix(
                pal.bg,
                pal.tiers[tier],
                if pal.light { 0.44 } else { 0.22 },
            );
            (mix(dim, pal.accent, h as f64 * 0.95), 0)
        };
        if h > 0.78 {
            let k = ((h - 0.78) / 0.22) as f64 * 0.32;
            color = mix(color, Color32::WHITE, k);
        }
        let stroke = if outline_alpha > 8 {
            Stroke::new(0.8, with_alpha(pal.outline, outline_alpha))
        } else {
            Stroke::NONE
        };
        let mut pts = Vec::with_capacity(6);
        for k in 0..6 {
            let a = std::f32::consts::FRAC_PI_3 * k as f32 - std::f32::consts::FRAC_PI_2;
            pts.push(pos2(cx + a.cos() * r, cy + a.sin() * r));
        }
        p.add(egui::Shape::Path(PathShape::convex_polygon(
            pts, color, stroke,
        )));
    }
}

// ---------------------------------------------------------------------------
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
    text_width(ui, &i18n::tr(key).to_uppercase(), FontId::proportional(10.0))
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
        (i18n::tr("Time reading"), fmt_dur_ms(t.prompt_ms.unwrap_or(0.0))),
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
    egui::ScrollArea::vertical()
        .id_salt("home_req_tab")
        .auto_shrink([false, false])
        .show(ui, |ui| {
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
                        requests_left(ui, d);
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
                // request table on top, the three lists below it.
                requests_left(ui, d);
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
            }
            ui.add_space(6.0);
        });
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

fn requests_left(ui: &mut Ui, d: &EngineDashboard) {
    let pal = palette(ui);
    section_heading(ui, &i18n::tr("Queue"));
    ui.add_space(1.0);
    let qtxt = if d.live.queued > 0 {
        tr_args(
            "Queue: {n} waiting",
            &[("n", d.live.queued.to_string())],
        )
    } else {
        i18n::tr("Queue empty — no request waiting")
    };
    ui.label(
        RichText::new(qtxt)
            .size(11.5)
            .color(pal.weak),
    );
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
    let h = header_h + row_h * n_show as f32;
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let p = ui.painter().with_clip_rect(rect);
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
    let scale = rect.width() / sum;
    let mut xs: Vec<(f32, f32)> = Vec::with_capacity(7);
    let mut x = rect.left();
    for i in 0..7 {
        let wc = natural[i] * scale;
        xs.push((x, wc));
        x += wc;
    }
    for (i, label) in cols.iter().enumerate() {
        let (x0, wc) = xs[i];
        let cell = Rect::from_min_size(pos2(x0, rect.top()), vec2(wc, header_h));
        let cp = p.with_clip_rect(cell);
        let galley = fitted_text(ui, label, header_font.clone(), pal.weak, wc - 2.0 * REQ_CELL_INSET);
        let gx = if i >= REQ_RIGHT_FROM {
            x0 + wc - REQ_CELL_INSET - galley.size().x
        } else {
            x0 + REQ_CELL_INSET
        };
        let gy = rect.top() + (header_h - galley.size().y) * 0.5;
        cp.galley(pos2(gx, gy), galley, pal.weak);
    }
    p.line_segment(
        [pos2(rect.left(), rect.top() + header_h - 1.0), pos2(rect.right(), rect.top() + header_h - 1.0)],
        Stroke::new(1.0, widgets::pane_border_color(ui)),
    );
    for (row_i, vals) in rows_vals.iter().enumerate() {
        let y = rect.top() + header_h + row_i as f32 * row_h;
        for (i, v) in vals.iter().enumerate() {
            let (x0, wc) = xs[i];
            let cell = Rect::from_min_size(pos2(x0, y), vec2(wc, row_h));
            let cp = p.with_clip_rect(cell);
            let galley = fitted_text(ui, v, cell_font.clone(), pal.text, wc - 2.0 * REQ_CELL_INSET);
            let gx = if i >= REQ_RIGHT_FROM {
                x0 + wc - REQ_CELL_INSET - galley.size().x
            } else {
                x0 + REQ_CELL_INSET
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
        let g = lp.fonts_mut(|f| {
            f.layout_no_wrap(label.clone(), FontId::proportional(10.5), pal.weak)
        });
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
                        RichText::new(tr_args(
                            "Slot {n}",
                            &[("n", s.id.to_string())],
                        ))
                        .size(15.0)
                        .color(pal.strong),
                    );
                    ui.label(
                        RichText::new(state_lbl)
                            .size(11.0)
                            .color(if processing { pal.accent } else { pal.weak }),
                    );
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
                ui.label(
                    RichText::new(format!("{:.1} tok/s", tok))
                        .size(26.0)
                        .color(if processing && tok > 0.0 { pal.accent } else { pal.text }),
                );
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
                kv_row(
                    ui,
                    &i18n::tr("Prompt tokens"),
                    &fmt_opt_i(s.prompt_tokens),
                );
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
            ui.label(
                RichText::new(cpu_txt)
                    .size(11.0)
                    .color(pal.weak),
            );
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
        kv_row(
            ui,
            &i18n::tr("Page cache"),
            &format!("{} GiB", fmt_gib(pc)),
        );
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
    fn endpoints_and_durations_read_like_the_console() {
        assert_eq!(short_endpoint("/v1/chat/completions"), "chat");
        assert_eq!(short_endpoint("/v1/completions"), "completions");
        assert_eq!(short_endpoint("/v1/responses"), "responses");
        assert_eq!(short_endpoint("/weird/x"), "x");
        assert_eq!(fmt_dur_ms(950.0), "950 ms");
        assert_eq!(fmt_dur_ms(5_751.8), "5.8 s");
        assert_eq!(fmt_dur_ms(180_000.0), "3 min");
        assert_eq!(fmt_dur_ms(20_000_000.0), "5.6 h");
        assert_eq!(fmt_uptime(27.0 * 3600.0), "27.0 h");
        assert_eq!(fmt_opt_i(Some(3467937)), "3,467,937");
        assert_eq!(fmt_opt_i(None), "—");
        assert_eq!(fmt_gib(21463552000.0), "20.0");
    }

    #[test]
    fn heat_map_fills_from_recent_lookups_and_sweeps_while_generating() {
        let mut recent = vec![5.0_f64; 576];
        recent[5] = 100.0;
        recent[40] = 0.0;
        let v = serde_json::json!({
            "live": {"state": "generating", "tok_s": 57.4, "slots": {"total": 1, "active": 1}},
            "engine": {"model": "M", "expert_slots": 4, "expert_total": 16, "spill": {"experts": 8, "bytes": 1e9}},
            "experts_map": {
                "kind": "experts",
                "total": 15360,
                "tier": vec![0_i64; 576],
                "routed": vec![1.0_f64; 576],
                "recent": recent
            }
        });
        let d = crate::engine_dashboard::parse_dashboard_value(&v).unwrap();
        let mut b = BoardView::default();
        b.update_heat(&d);
        assert_eq!(b.heat.len(), 576);
        // The busiest recent cell carries real heat; a quiet cell in the
        // next row stays cold (the sweep covers only the active row band).
        assert!(b.heat[5] > 0.5, "hottest cell heat {}", b.heat[5]);
        assert!(b.heat[40] < 0.2, "quiet cell heat {}", b.heat[40]);
        let before = b.sweep_pos;
        std::thread::sleep(std::time::Duration::from_millis(12));
        b.update_heat(&d);
        assert_ne!(b.sweep_pos, before, "sweep must advance while generating");
    }

    #[test]
    fn heat_map_stays_calm_when_idle() {
        let v = serde_json::json!({
            "live": {"state": "idle", "tok_s": null},
            "engine": {"model": "M"},
            "experts_map": {"kind": "experts", "total": 16, "tier": [0,0,0,0], "routed": [], "recent": [0,0,0,0]}
        });
        let d = crate::engine_dashboard::parse_dashboard_value(&v).unwrap();
        let mut b = BoardView::default();
        b.update_heat(&d);
        assert!(b.heat.iter().all(|h| *h < 0.01));
        let before = b.sweep_pos;
        b.update_heat(&d);
        assert_eq!(b.sweep_pos, before, "no sweep when idle");
    }

    #[test]
    fn expert_legend_uses_last_request_shares_and_falls_back_to_placement() {
        let mut d = EngineDashboard::default();
        d.engine.expert_slots = 640;
        d.engine.expert_total = 15360;
        d.engine.spill_experts = Some(14400);
        d.experts_map.kind = "experts".into();
        d.experts_map.total = 15360;
        d.experts_map.tier = vec![3; 576];
        let pal = BoardPalette {
            light: false,
            accent: Color32::from_rgb(120, 120, 200),
            weak: Color32::WHITE,
            text: Color32::WHITE,
            strong: Color32::WHITE,
            bg: Color32::BLACK,
            page_bg: Color32::from_rgb(10, 10, 12),
            outline: Color32::from_rgb(90, 95, 105),
            tiers: [
                Color32::RED,
                Color32::GREEN,
                Color32::BLUE,
                Color32::YELLOW,
            ],
            warn: Color32::YELLOW,
        };
        let b = BoardView::default();
        // Without a request the placement split is shown.
        let items = b.expert_legend(&d, &pal);
        let labels: Vec<&str> = items.iter().map(|i| i.0.as_str()).collect();
        assert_eq!(labels, vec!["VRAM", "CPU / RAM", "SSD"]);
        let sum: f64 = items.iter().map(|i| i.2).sum();
        assert!((sum - 1.0).abs() < 0.01);
        assert!((items[0].2 - 640.0 / 15360.0).abs() < 0.001);
        // A last request with hit_rate/pcie/ssd overrides it.
        let v = serde_json::json!({
            "live": {"state": "idle"},
            "requests": [{"id":"r","time":1.0,"hit_rate":0.569,"pcie_share":0.0,"ssd_share":0.214}]
        });
        d.requests = crate::engine_dashboard::parse_dashboard_value(&v).unwrap().requests;
        let items = b.expert_legend(&d, &pal);
        let labels: Vec<&str> = items.iter().map(|i| i.0.as_str()).collect();
        assert_eq!(labels, vec!["VRAM", "CPU / RAM", "SSD"]);
        assert!((items[0].2 - 0.569).abs() < 0.001);
        assert!((items[2].2 - 0.214).abs() < 0.001);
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
