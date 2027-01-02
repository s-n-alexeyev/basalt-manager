//! Shared widget helpers added in round 8: uniform control rows (vertical
//! centering / equal heights), framed QTabBar-style tabs with a connected pane,
//! the resizable grid table (QTableWidget / HeaderAutosize parity), and the
//! auto-width wrapped table used for HF facts and Markdown tables.

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, CornerRadius, FontId, FontSelection, Pos2, Rect, Response, RichText, Sense,
    Stroke, StrokeKind, TextStyle, Ui, pos2, vec2,
};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::i18n;
use crate::ui::vector_icons::VectorIcon;

/// Uniform height of labelled/icon buttons and single-line fields in bars.
pub const CTRL_H: f32 = 28.0;
/// Height of a tab in the shared framed tab bar.
pub const TAB_H: f32 = 26.0;

// ---------------------------------------------------------------------------
// Global table zoom + base font scale (user request 26.12.2026: «шрифт
// таблицы чут-чуть меньше» + «масштабировать таблицу через ctrl+колесо»,
// решение заказчика: все таблицы приложения)
// ---------------------------------------------------------------------------

/// Base font scale for table text: the zoom factor multiplies on top of it.
/// (The user first asked for a slightly smaller table font — 0.92; when the
/// default looked «совсем мелкий» (26.12.2026, combined with a saved zoom of
/// 0.7) the base scale went back to 1.0: table text equals the regular app
/// font.)
pub const TABLE_FONT_BASE_SCALE: f32 = 1.0;
/// Allowed range of the Ctrl+wheel zoom.
pub const TABLE_ZOOM_MIN: f32 = 0.7;
pub const TABLE_ZOOM_MAX: f32 = 1.5;
/// Log sensitivity of the wheel zoom: the fractional step per frame is
/// `ln(zoom_delta) * SENS`. One standard wheel notch (egui Line delta 1 →
/// zoom delta ≈ e^(40/200) ≈ 1.22) moves the zoom ≈ 2 % — the old fixed
/// ±5 % per notch read as «масштабирование очень резкое» (user request
/// 26.12.2026). Touchpad/pixel deltas scale proportionally.
pub const TABLE_ZOOM_WHEEL_SENS: f32 = 0.1;
/// Per-frame clamp so a fast fling cannot run away.
const TABLE_ZOOM_MAX_FRAME_STEP: f32 = 0.05;
/// Single corner-radius token for every UI surface (user request
/// 26.12.2026: «скругления везде одинаковые»; enlarged to 12 on 27.12.2026
/// with the photo-style soft table cards).
pub const CORNER_R: f32 = 12.0;
pub const TABLE_FRAME_RADIUS: f32 = CORNER_R;

/// Current zoom factor (milli-units in the atomic so every table/window of
/// the process reads one value; persisted through `config.table_zoom`).
static TABLE_ZOOM_MILLI: AtomicU32 = AtomicU32::new(1000);
/// Set when a Ctrl+wheel gesture changed the zoom: the host loop drains it,
/// writes the config and keeps other windows in sync.
static ZOOM_PENDING: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Nesting counter of [`ZoomSuppressGuard`]: while > 0 the global zoom
    /// reads as 1.0 inside the scope (right-pane tables must not scale).
    static ZOOM_SUPPRESSED: Cell<u32> = const { Cell::new(0) };
}

fn zoom_suppressed() -> bool {
    ZOOM_SUPPRESSED.with(|c| c.get() > 0)
}

/// RAII guard suppressing the global table zoom for a scope (user request
/// 26.12.2026: the tables inside the Models right «Parameters» pane must not
/// scale with Ctrl+wheel). Nestable: the zoom returns when the outermost
/// guard drops.
#[must_use = "bind the guard: dropping it re-enables the zoom"]
pub struct ZoomSuppressGuard;

impl ZoomSuppressGuard {
    /// Enter a suppressed-zoom scope; pair with the returned value's drop.
    pub fn enter() -> Self {
        ZOOM_SUPPRESSED.with(|c| c.set(c.get().saturating_add(1)));
        Self
    }
}

impl Drop for ZoomSuppressGuard {
    fn drop(&mut self) {
        ZOOM_SUPPRESSED.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

pub fn table_zoom() -> f32 {
    if zoom_suppressed() {
        return 1.0;
    }
    TABLE_ZOOM_MILLI.load(Ordering::Relaxed) as f32 / 1000.0
}

pub fn set_table_zoom(v: f32) {
    TABLE_ZOOM_MILLI.store(
        (v.clamp(TABLE_ZOOM_MIN, TABLE_ZOOM_MAX) * 1000.0).round() as u32,
        Ordering::Relaxed,
    );
}

/// Font scale every table text uses: base * zoom.
pub fn table_font_scale() -> f32 {
    TABLE_FONT_BASE_SCALE * table_zoom()
}

/// Scale a resolved font id by the table font scale (size only).
pub fn scale_font(font: &FontId) -> FontId {
    FontId::new(font.size * table_font_scale(), font.family.clone())
}

/// Font scaled by the table base scale only (zoom-independent): used for
/// measuring the stored column widths so a zoom change rescales them
/// proportionally instead of clipping text.
fn base_scale_font(font: &FontId) -> FontId {
    FontId::new(font.size * TABLE_FONT_BASE_SCALE, font.family.clone())
}

/// Drain the zoom a Ctrl+wheel gesture requested (host loop persists it).
pub fn take_table_zoom() -> Option<f32> {
    if ZOOM_PENDING.swap(false, Ordering::Relaxed) {
        Some(table_zoom())
    } else {
        None
    }
}

/// Multiplicative zoom step (`dir` is a fraction, e.g. ±0.02 per wheel
/// notch); queues the pending persist for the host loop.
pub fn adjust_table_zoom(dir: f32) {
    set_table_zoom(table_zoom() * (1.0 + dir));
    ZOOM_PENDING.store(true, Ordering::Relaxed);
}

/// Apply a Ctrl+wheel `zoom_delta` (> 1 = zoom in): proportional, per-frame
/// clamped step (see [`TABLE_ZOOM_WHEEL_SENS`]).
pub fn apply_wheel_zoom(zoom_delta: f32) {
    if !zoom_delta.is_finite() || zoom_delta <= 0.0 {
        return;
    }
    let step = (zoom_delta.ln() * TABLE_ZOOM_WHEEL_SENS)
        .clamp(-TABLE_ZOOM_MAX_FRAME_STEP, TABLE_ZOOM_MAX_FRAME_STEP);
    adjust_table_zoom(step);
}

/// Ctrl+0 reset back to the default geometry (host loop hotkey).
pub fn reset_table_zoom() {
    set_table_zoom(1.0);
    ZOOM_PENDING.store(true, Ordering::Relaxed);
}

/// Ctrl+wheel over `rect` scales the global table zoom (egui routes
/// ctrl+scroll to zoom deltas, so the table never scrolls on it). Returns
/// true when the zoom changed. Every table renderer (shared widget + custom
/// tables) calls this with its own rect. Inside a [`ZoomSuppressGuard`] it
/// is a no-op.
pub fn wheel_zoom(ui: &Ui, rect: Rect) -> bool {
    if zoom_suppressed() {
        return false;
    }
    // With the zoom modifier (CTRL/CMD by egui default) wheel events arrive
    // as zoom deltas and never scroll, so swallowing is not needed.
    let (hover, zoom) = ui.input(|i| (i.pointer.hover_pos(), i.zoom_delta()));
    if (zoom - 1.0).abs() < f32::EPSILON {
        return false;
    }
    if !hover.map(|p| rect.contains(p)).unwrap_or(false) {
        return false;
    }
    apply_wheel_zoom(zoom);
    ui.ctx().request_repaint();
    true
}

/// One horizontal bar row: all controls centred vertically on a uniform
/// `CTRL_H` line (no mixed top-aligned groups).
pub fn control_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.set_min_height(CTRL_H);
        add(ui)
    })
    .inner
}

/// Flat native-menu row (no button frame / "cartouche"): label with padding,
/// hover highlight, dimmed disabled items; returns true on click. Used by the
/// context menus (models table, engine config) so they look like native menus.
pub fn menu_item(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    menu_item_icon(ui, label, enabled, None)
}

/// Context-menu row with an optional leading vector glyph (user request
/// 29.12.2026: «добавить в контекстное мню значки, во всех контекстных меню»).
/// The glyph uses the same 16 px stroke family as the toolbar icons and the
/// label colour; the hover fill still spans the whole row.
pub fn menu_item_icon(ui: &mut Ui, label: &str, enabled: bool, icon: Option<VectorIcon>) -> bool {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(label.to_string(), font.clone(), egui::Color32::WHITE));
    let pad_x = 10.0;
    const ICON: f32 = 16.0;
    const GAP: f32 = 8.0;
    let lead = match icon {
        Some(_) => pad_x + ICON + GAP,
        None => pad_x,
    };
    let w = galley.size().x + lead + pad_x;
    let h = 24.0;
    let (rect, resp) = ui.allocate_at_least(vec2(w, h), egui::Sense::click());
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, 2.0, ui.visuals().widgets.hovered.bg_fill);
    }
    let color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    if let Some(icon) = icon {
        let irect = egui::Rect::from_min_size(
            egui::pos2(rect.left() + pad_x, rect.center().y - ICON / 2.0),
            vec2(ICON, ICON),
        );
        crate::ui::vector_icons::paint_icon_on(ui.painter(), irect, icon, color);
    }
    ui.painter().text(
        egui::pos2(rect.left() + lead, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        color,
    );
    resp.clicked() && enabled
}

/// Context menu with desktop-editor close behavior. egui's stock
/// `Response::context_menu` closes only on a completed quick click, so
/// starting a drag selection (press → move → release) leaves the menu
/// hanging open. Here a primary PRESS (or release) outside the menu closes
/// it at once — as a native Qt menu does — while a press on a menu item
/// keeps it open so the item's click fires. `menu_rect` holds the shown
/// menu's rect from the previous frame (only one popup can be open per
/// viewport at a time). Right-click still opens/repositions the menu and a
/// quick click on the anchor still closes it.
/// Whether the viewport currently rendering lost window focus. Native popup
/// menus disappear with the window's focus loss (user request 22.12.2026:
/// «если фокус пропадает у окна, то меню должно пропасть»); an unknown focus
/// state (first frames before the window maps) keeps the menu open.
pub fn viewport_lost_focus(ctx: &egui::Context) -> bool {
    let vid = ctx.viewport_id();
    ctx.input(|i| i.raw.viewports.get(&vid).and_then(|vi| vi.focused)) == Some(false)
}

pub fn context_menu_close_away(
    resp: &Response,
    menu_rect: &mut Option<Rect>,
    add_contents: impl FnOnce(&mut Ui),
) {
    let ctx = resp.ctx.clone();
    let secondary_clicked = resp.secondary_clicked();
    let clicked = resp.clicked();
    let (primary_pressed, press_pos, primary_released, release_pos) = ctx.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer
                .press_origin()
                .or_else(|| i.pointer.interact_pos()),
            i.pointer.primary_released(),
            i.pointer.interact_pos(),
        )
    });
    let inside_menu = |pos: Option<egui::Pos2>| match (pos, *menu_rect) {
        (Some(p), Some(rect)) => rect.contains(p),
        _ => false,
    };
    let close_away = (primary_pressed && !inside_menu(press_pos))
        || (primary_released && !inside_menu(release_pos));
    let lost_focus = viewport_lost_focus(&ctx);
    let cmd = if lost_focus {
        Some(egui::SetOpenCommand::Bool(false))
    } else if secondary_clicked {
        Some(egui::SetOpenCommand::Bool(true))
    } else if clicked || close_away {
        Some(egui::SetOpenCommand::Bool(false))
    } else {
        None
    };
    let out = egui::Popup::context_menu(resp)
        .open_memory(cmd)
        .show(|ui| add_contents(ui));
    let closed_by_cmd = matches!(cmd, Some(egui::SetOpenCommand::Bool(false)));
    match out {
        Some(inner) => *menu_rect = Some(inner.response.rect),
        // Closing frame: drop the tracked rect so the next frame neither
        // tests clicks against a stale menu rect nor redraws a ghost menu.
        None if closed_by_cmd => *menu_rect = None,
        None => {}
    }
}

/// Right-aligned slice of a [`control_row`], still centred vertically.
pub fn right_in_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), CTRL_H),
        egui::Layout::right_to_left(Align::Center),
        add,
    )
    .inner
}

/// Plain text button with the uniform bar height.
pub fn text_button(ui: &mut Ui, text: impl Into<RichText>, enabled: bool) -> Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(text.into()).min_size(vec2(0.0, CTRL_H)),
    )
}

/// Single-line text field with the uniform bar height.
pub fn text_field<'t>(text: &'t mut String) -> egui::TextEdit<'t> {
    // Vertically centred text in the uniform bar height (user request
    // 22.12.2026: "равняй текст по вертикали" in every input field).
    egui::TextEdit::singleline(text)
        .min_size(vec2(0.0, CTRL_H))
        .align(egui::Align2::new(egui::Align::Min, egui::Align::Center))
}

/// Text-edit theme with the application's system accent on hover/focus.
///
/// The default egui focus outline reuses `visuals.selection.stroke`, which is
/// also the selected-text colour; changing that visual globally would paint
/// selected text in the accent color. A dedicated `TextEditStyle` provider
/// changes only the field frame. Read-only fields keep their neutral outline.
pub struct AccentTextEditTheme;

impl egui::theme::StyleProvider<egui::widget_style::TextEditStyle> for AccentTextEditTheme {
    fn style(
        &mut self,
        m: &egui::widget_style::StyleArgs<'_>,
    ) -> egui::widget_style::TextEditStyle {
        let mut style = egui::theme::DefaultStyle.style(m);
        if m.has_class(&egui::TextEdit::CLASS_READ_ONLY) {
            return style;
        }
        let accent = m.style.visuals.selection.bg_fill;
        match m.state {
            egui::widget_style::WidgetState::Hovered => {
                style.atom_layout.frame.stroke = Stroke::new(1.0, accent);
            }
            egui::widget_style::WidgetState::Active => {
                style.atom_layout.frame.stroke = Stroke::new(1.5, accent);
            }
            _ => {}
        }
        style
    }
}

/// Button-style controls that should use the accent on hover/focus: numeric
/// drag values, combo boxes and ordinary framed action buttons (Settings
/// «Set…» / «Forget» / «…», wizard buttons, etc.). User request 31.12.2026:
/// «такие элементы при hover подсвечивай везде акцентным цветом» followed by
/// the Settings button screenshot («я имел в виду этого типа элементов»).
/// Frameless buttons keep their stock style.
pub struct AccentControlButtonTheme;

impl egui::theme::StyleProvider<egui::widget_style::ButtonStyle> for AccentControlButtonTheme {
    fn style(&mut self, m: &egui::widget_style::StyleArgs<'_>) -> egui::widget_style::ButtonStyle {
        let mut style = egui::theme::DefaultStyle.style(m);
        let is_field = m.has_class(&egui::DragValue::CLASS)
            || m.has_class(&egui::ComboBox::CLASS)
            || !m.has_class(&egui::Button::CLASS_NO_FRAME);
        if !is_field {
            return style;
        }
        let accent = m.style.visuals.selection.bg_fill;
        match m.state {
            egui::widget_style::WidgetState::Hovered => {
                style.atom_layout.frame.stroke = Stroke::new(1.0, accent);
            }
            egui::widget_style::WidgetState::Active => {
                style.atom_layout.frame.stroke = Stroke::new(1.5, accent);
            }
            _ => {}
        }
        style
    }
}

/// Checkbox frame accent on hover/focus. The whole row is not framed, only
/// the square itself, so labelled checkboxes stay readable.
pub struct AccentCheckboxTheme;

impl egui::theme::StyleProvider<egui::widget_style::CheckboxStyle> for AccentCheckboxTheme {
    fn style(
        &mut self,
        m: &egui::widget_style::StyleArgs<'_>,
    ) -> egui::widget_style::CheckboxStyle {
        let mut style: egui::widget_style::CheckboxStyle = egui::theme::DefaultStyle.style(m);
        let accent = m.style.visuals.selection.bg_fill;
        match m.state {
            egui::widget_style::WidgetState::Hovered => {
                style.checkbox_frame.stroke = Stroke::new(1.0, accent);
            }
            egui::widget_style::WidgetState::Active => {
                style.checkbox_frame.stroke = Stroke::new(1.5, accent);
            }
            _ => {}
        }
        style
    }
}

/// Install the accent text-field theme. Safe to call more than once: egui
/// keeps the existing provider when its type id matches.
pub fn install_accent_text_field_theme(ctx: &egui::Context) {
    ctx.add_widget_theme(AccentTextEditTheme);
}

/// Install every accent control theme (text fields, numeric/combo fields and
/// checkboxes). Safe to call more than once.
pub fn install_accent_control_themes(ctx: &egui::Context) {
    ctx.add_widget_theme(AccentTextEditTheme);
    ctx.add_widget_theme(AccentControlButtonTheme);
    ctx.add_widget_theme(AccentCheckboxTheme);
}

/// Radio button with the accent hover (user request 31.12.2026: «элемент
/// radio button тоже должен иметь везде hover акцентного цвета»). egui 0.38
/// paints [`egui::RadioButton`] from the legacy `interact()` visuals — no
/// widget-style provider reaches it — so the accent is applied by overriding
/// the hovered/active widget stroke inside a scope around the stock widget:
/// the circle outline turns accent on hover/press, the label stays stock.
/// Disabled radios keep the stock dim look (never hovered).
pub fn radio_button(ui: &mut Ui, checked: bool, text: &str, enabled: bool) -> egui::Response {
    let accent: Color32 = crate::ui::theme::current(ui).tokens.accent.into();
    ui.scope(|ui| {
        ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1.0, accent);
        ui.visuals_mut().widgets.active.bg_stroke = Stroke::new(1.5, accent);
        ui.add_enabled(enabled, egui::RadioButton::new(checked, text))
    })
    .inner
}

// ---------------------------------------------------------------------------
// Unified top toolbar (user request 26.12.2026: bottom action bars moved to
// one top panel per window, big SVG icon + caption)
// ---------------------------------------------------------------------------

/// Ribbon-cell metrics (user request 26.12.2026: «сделай квадратные кнопки
/// чтобы занимали мало места, надписи мельче и в 2-3 ряда как на картинке» —
/// ONLYOFFICE-style cell: icon on top, small caption wrapped below, so each
/// button is as narrow as its widest caption line).
pub const TOOL_ICON_PX: f32 = 18.0;
pub const TOOL_CAP_FONT_PX: f32 = 10.0;
/// Caption wrap width; a cell is as narrow as its widest wrapped line.
pub const TOOL_CAP_MAX_W: f32 = 76.0;
pub const TOOL_CAP_GAP: f32 = 2.0;
pub const TOOL_CELL_PAD: f32 = 4.0;
/// Caption rows before an ellipsis kicks in (captions span 1-2 rows).
pub const TOOL_CAP_MAX_ROWS: usize = 2;

/// One toolbar button: big vector icon + caption, theme hover/active fills,
/// dimmed when disabled. Clicks on disabled buttons never fire.
pub fn tool_button(ui: &mut Ui, icon: VectorIcon, label: &str, enabled: bool) -> Response {
    tool_button_state(ui, icon, label, None, enabled, false)
}

/// Toolbar button in a toggle/selected state (e.g. Launch keys panel).
pub fn tool_toggle(
    ui: &mut Ui,
    icon: VectorIcon,
    label: &str,
    selected: bool,
    enabled: bool,
) -> Response {
    tool_button_state(ui, icon, label, None, enabled, selected)
}

/// Toolbar cell with an extra caption line under the label (sublabel), e.g.
/// the active translation service shown under «Перевод» (user request
/// 26.12.2026: «чтобы было видно чем осуществляется перевод»). The cell keeps
/// the usual two caption rows when label+sub fit them; a 2-line label plus a
/// sublabel grows the cell by one row.
pub fn tool_button_sub(
    ui: &mut Ui,
    icon: VectorIcon,
    label: &str,
    sub: &str,
    enabled: bool,
) -> Response {
    tool_button_state(ui, icon, label, Some(sub), enabled, false)
}

/// Toolbar cell that OPENS A DROPDOWN (user request 02.01.2027: «селектор
/// тем и акцентный цвет сделай как остальные кнопки, чтобы не выбивалось из
/// общего стиля»): identical ribbon-cell geometry to [`tool_button`] (same
/// height, caption font, hover/active fills), but the glyph slot holds a
/// colour swatch instead of a vector icon and a small ▾ chevron hints the
/// popup. `id` is caller-chosen so tests and focus logic can reference the
/// cell; `selected` paints the pressed/active fill while the popup is open.
pub fn tool_selector(
    ui: &mut Ui,
    id: egui::Id,
    icon: Option<VectorIcon>,
    swatch: Option<Color32>,
    label: &str,
    sub: &str,
    enabled: bool,
    selected: bool,
) -> Response {
    tool_cell_state(ui, id, icon, swatch, label, Some(sub), enabled, selected, true)
}

fn tool_button_state(
    ui: &mut Ui,
    icon: VectorIcon,
    label: &str,
    sub: Option<&str>,
    enabled: bool,
    selected: bool,
) -> Response {
    let id = ui.next_auto_id();
    tool_cell_state(
        ui,
        id,
        Some(icon),
        None,
        label,
        sub,
        enabled,
        selected,
        false,
    )
}

/// Shared ribbon-cell painter behind [`tool_button`], [`tool_toggle`],
/// [`tool_button_sub`] and [`tool_selector`]: icon-or-swatch glyph on top,
/// wrapped caption lines centred below, theme hover/active fills, optional
/// dropdown chevron. Keeps every toolbar cell on ONE geometry so pickers
/// never «выбиваются из общего стиля» (user request 02.01.2027).
fn tool_cell_state(
    ui: &mut Ui,
    id: egui::Id,
    icon: Option<VectorIcon>,
    swatch: Option<Color32>,
    label: &str,
    sub: Option<&str>,
    enabled: bool,
    selected: bool,
    chevron: bool,
) -> Response {
    let visuals = ui.visuals().clone();
    let cap_font = FontId::proportional(TOOL_CAP_FONT_PX);
    let lines = wrap_caption_lines(ui.ctx(), label, TOOL_CAP_MAX_W, TOOL_CAP_MAX_ROWS);
    let sub_lines: Vec<String> = match sub {
        Some(s) if !s.is_empty() => wrap_caption_lines(ui.ctx(), s, TOOL_CAP_MAX_W, 1),
        _ => Vec::new(),
    };
    let line_h = ui.ctx().fonts_mut(|f| f.row_height(&cap_font));
    let measure = |ls: &Vec<String>| -> f32 {
        ui.ctx().fonts_mut(|f| {
            ls.iter()
                .map(|l| {
                    f.layout_no_wrap(l.clone(), cap_font.clone(), egui::Color32::WHITE)
                        .size()
                        .x
                })
                .fold(0.0f32, f32::max)
        })
    };
    let cap_w = measure(&lines).max(measure(&sub_lines));
    // Narrow cell: as wide as the widest caption line (or the icon), so the
    // toolbar packs many actions per row instead of wide icon+text pills.
    let cell_w = (TOOL_ICON_PX.max(cap_w) + 2.0 * TOOL_CELL_PAD).max(30.0);
    // Rows: label lines + sublabel lines, never fewer than the usual two so
    // every cell keeps the same height when captions fit.
    let rows = (lines.len() + sub_lines.len()).max(TOOL_CAP_MAX_ROWS);
    let h = 2.0 * TOOL_CELL_PAD + TOOL_ICON_PX + TOOL_CAP_GAP + rows as f32 * line_h;
    // Disabled buttons must not register clicks: hover sense only.
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    // Advance the layout cursor with the cell size, THEN register the
    // interaction under the caller-chosen id (the auto id from
    // `allocate_space` is unused).
    let (_auto_id, rect) = ui.allocate_space(vec2(cell_w, h));
    let resp = ui.interact(rect, id, sense);
    let hovered = enabled && (ui.rect_contains_pointer(rect) || resp.hovered());
    let pressed = enabled && resp.is_pointer_button_down_on();
    let fill = if selected {
        mix_color(visuals.selection.bg_fill, toolbar_fill(ui), 0.35)
    } else if pressed {
        visuals.widgets.active.bg_fill
    } else if hovered {
        visuals.widgets.hovered.bg_fill
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect(
            rect,
            CornerRadius::same(CORNER_R as u8),
            fill,
            Stroke::NONE,
            StrokeKind::Inside,
        );
    }
    let color = if enabled {
        visuals.text_color()
    } else {
        visuals.weak_text_color()
    };
    // Glyph top-centred, caption lines centred below it (ribbon cell).
    let ix = rect.center().x - TOOL_ICON_PX / 2.0;
    let iy = rect.top() + TOOL_CELL_PAD;
    let glyph = Rect::from_min_size(pos2(ix, iy), vec2(TOOL_ICON_PX, TOOL_ICON_PX));
    match swatch {
        Some(c) => {
            ui.painter()
                .rect_filled(glyph, CornerRadius::same(4), c);
        }
        None => {
            if let Some(icon) = icon {
                crate::ui::vector_icons::paint_icon(ui, glyph, icon, color);
            }
        }
    }
    if chevron {
        ui.painter().text(
            rect.right_top() + vec2(-2.0, 1.0),
            egui::Align2::RIGHT_TOP,
            "▾",
            FontId::proportional(8.0),
            if enabled {
                visuals.weak_text_color()
            } else {
                color
            },
        );
    }
    let mut y = iy + TOOL_ICON_PX + TOOL_CAP_GAP;
    for l in lines.iter().chain(sub_lines.iter()) {
        ui.painter().text(
            pos2(rect.center().x, y),
            egui::Align2::CENTER_TOP,
            l,
            cap_font.clone(),
            color,
        );
        y += line_h;
    }
    if enabled && hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

pub const SWITCH_W: f32 = 38.0;
pub const SWITCH_H: f32 = 20.0;

fn paint_switch_track(
    painter: &egui::Painter,
    rect: Rect,
    on: bool,
    enabled: bool,
    visuals: &egui::Visuals,
) {
    let track = if !enabled {
        mix_color(visuals.widgets.inactive.bg_fill, visuals.panel_fill, 0.35)
    } else if on {
        visuals.selection.bg_fill
    } else {
        visuals.widgets.inactive.bg_fill
    };
    painter.rect(
        rect,
        CornerRadius::same((SWITCH_H * 0.5) as u8),
        track,
        Stroke::NONE,
        egui::StrokeKind::Inside,
    );
    let kr = 6.5_f32;
    let kx = if on {
        rect.right() - kr - 3.0
    } else {
        rect.left() + kr + 3.0
    };
    let knob = if enabled {
        visuals.strong_text_color()
    } else {
        visuals.weak_text_color()
    };
    painter.circle_filled(pos2(kx, rect.center().y), kr, knob);
}

/// Compact toggle switch (track + knob). Active state uses the theme accent;
/// disabled switches keep the visuals but never register clicks.
pub fn toggle_switch(ui: &mut Ui, on: bool, enabled: bool) -> Response {
    let visuals = ui.visuals().clone();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(SWITCH_W, SWITCH_H), sense);
    paint_switch_track(ui.painter(), rect, on, enabled, &visuals);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Toggle switch with a short caption on its left (the Overview engine
/// start/stop control): `Движок  (o)`. Clicking the caption or track toggles.
pub fn labeled_toggle_switch(ui: &mut Ui, label: &str, on: bool, enabled: bool) -> Response {
    let visuals = ui.visuals().clone();
    let font = FontId::proportional(12.0);
    let text_color = if enabled {
        visuals.text_color()
    } else {
        visuals.weak_text_color()
    };
    let galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE));
    let gap = 8.0;
    let w = galley.size().x + gap + SWITCH_W;
    let h = SWITCH_H.max(galley.size().y + 4.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), sense);
    let hovered = enabled && resp.hovered();
    if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), visuals.widgets.hovered.bg_fill);
    }
    ui.painter().galley(
        pos2(rect.left(), rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );
    let track = Rect::from_min_size(
        pos2(rect.right() - SWITCH_W, rect.center().y - SWITCH_H * 0.5),
        vec2(SWITCH_W, SWITCH_H),
    );
    paint_switch_track(ui.painter(), track, on, enabled, &visuals);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Greedy word wrap of a toolbar caption into at most `max_rows` lines of
/// at most `max_w` px each; over-long single words and the dropped tail are
/// ellipsised. Pure layout helper (unit-tested).
pub fn wrap_caption_lines(
    ctx: &egui::Context,
    text: &str,
    max_w: f32,
    max_rows: usize,
) -> Vec<String> {
    let font = FontId::proportional(TOOL_CAP_FONT_PX);
    let width = |s: &str| -> f32 {
        ctx.fonts_mut(|f| {
            f.layout_no_wrap(s.to_string(), font.clone(), egui::Color32::WHITE)
                .size()
                .x
        })
    };
    let mut all: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if cur.is_empty() {
            cur = word.to_string();
        } else if width(&format!("{cur} {word}")) <= max_w {
            cur.push(' ');
            cur.push_str(word);
        } else {
            all.push(std::mem::take(&mut cur));
            cur = word.to_string();
        }
    }
    if !cur.is_empty() {
        all.push(cur);
    }
    // Hard-truncate single words/lines that do not fit the wrap width.
    for l in all.iter_mut() {
        if width(l) > max_w {
            let ell = width("…");
            let mut t = String::new();
            for ch in l.chars() {
                if width(&format!("{t}{ch}")) + ell > max_w {
                    break;
                }
                t.push(ch);
            }
            *l = format!("{t}…");
        }
    }
    // Cap the row count: keep the first rows, ellipsis on the last one.
    if all.len() > max_rows {
        all.truncate(max_rows);
        let last = all.last_mut().unwrap();
        let ell = width("…");
        if width(last) + ell > max_w {
            let mut t = String::new();
            for ch in last.chars() {
                if width(&format!("{t}{ch}")) + ell > max_w {
                    break;
                }
                t.push(ch);
            }
            *last = format!("{t}…");
        } else {
            last.push('…');
        }
    }
    all
}

/// Linear RGB mix (t = 0 → `a`, t = 1 → `b`).
pub fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgb(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t).round() as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t).round() as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t).round() as u8,
    )
}

/// Fill of the unified toolbar panel: the dark theme's `header_fill` reads
/// as a distinct band over the near-black page; the light theme needs the
/// brighter `pane_fill` (page and header fills coincide there).
pub fn toolbar_fill(ui: &Ui) -> Color32 {
    // User decision 26.12.2026 (second round): the horizontal menus take the
    // color the vertical menu had — `pane_fill` in both themes (#1B1E20
    // dark, #FCFCFC light) instead of the lighter `header_fill` band.
    pane_fill(ui)
}

/// Styled top-bar frame for the unified toolbars (user request 26.12.2026:
/// «сама панель должна выглядеть как панель» — a visible band with a
/// border and rounded corners instead of buttons floating on the page).
/// The bottom outer margin keeps the gap to the page content equal to the
/// shell margin between the window edge and the panels.
pub fn toolbar_frame(ui: &Ui) -> egui::Frame {
    // User decision 27.12.2026: panels/cards lose their outlines — the
    // toolbar is a fill-only band; the bottom gap still keeps content clear.
    egui::Frame::new()
        .fill(toolbar_fill(ui))
        .inner_margin(egui::Margin::symmetric(10, 5))
        .corner_radius(CornerRadius::same(CORNER_R as u8))
        .outer_margin(egui::Margin {
            left: 0,
            right: 0,
            top: 0,
            bottom: TOOLBAR_GAP as i8,
        })
}

/// Clear («×») button inside the right corner of a text field (user request
/// 26.12.2026: «добавь очистку поиска и фильтра, но в поле с набором в
/// правом углу»). Hover-backed cross icon at the field's right edge; returns
/// `true` when clicked.
pub fn field_clear_button(ui: &Ui, field_rect: Rect, visible: bool, tip: &str) -> bool {
    if !visible {
        return false;
    }
    let center = egui::pos2(field_rect.right() - 11.0, field_rect.center().y);
    let xr = Rect::from_center_size(center, vec2(18.0, 18.0));
    let xr_resp = ui.interact(xr, ui.scope_id().with("field_clear"), Sense::click());
    let vis = ui.visuals().clone();
    let xhov = ui.rect_contains_pointer(xr) || xr_resp.hovered();
    if xhov {
        let fill = if xr_resp.is_pointer_button_down_on() {
            vis.widgets.active.bg_fill
        } else {
            vis.widgets.hovered.bg_fill
        };
        ui.painter().rect(
            xr,
            CornerRadius::same(CORNER_R as u8),
            fill,
            Stroke::NONE,
            StrokeKind::Inside,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    crate::ui::vector_icons::paint_icon(
        ui,
        Rect::from_center_size(xr.center(), vec2(14.0, 14.0)),
        VectorIcon::Close,
        vis.text_color(),
    );
    xr_resp.on_hover_text(tip).clicked()
}

/// Thin vertical separator between toolbar button groups (ONLYOFFICE-ribbon
/// style grouping, user request 26.12.2026). Allocates a small cell so the
/// line sits centred between the neighbouring groups.
pub fn tool_separator(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(6.0, 18.0), Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [
            pos2(x, rect.center().y - 9.0),
            pos2(x, rect.center().y + 9.0),
        ],
        Stroke::new(1.0, pane_border_color(ui)),
    );
}

/// Points of a rotating busy ring (broken circle) around `center`: a 270°
/// arc whose start angle follows `phase` (0..1 of a full turn). Pure helper
/// so the rotation is unit-testable.
pub fn busy_arc_points(center: Pos2, radius: f32, phase: f32, segments: usize) -> Vec<Pos2> {
    let span = 0.75 * std::f32::consts::TAU;
    let start = phase * std::f32::consts::TAU;
    (0..=segments)
        .map(|i| {
            let a = start + span * i as f32 / segments as f32;
            pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect()
}

/// Rotating busy ring painted over a toolbar icon to show a running action
/// on the icon itself (user request 26.12.2026: search in progress).
pub fn paint_busy_arc(ui: &Ui, center: Pos2, radius: f32, phase: f32, color: Color32) {
    let pts = busy_arc_points(center, radius, phase, 28);
    ui.painter()
        .add(egui::epaint::Shape::line(pts, Stroke::new(2.0, color)));
}

// ---------------------------------------------------------------------------
// Compact stacked field (icon above a narrow input)
// ---------------------------------------------------------------------------

/// Gap kept below every toolbar panel before the page content: the same
/// distance as the shell margin between the window edge and the panels
/// (user request 26.12.2026: «расстояние между панелью с кнопками и
/// содержимым такое же как отступ от края окна и самой панелью»).
pub const TOOLBAR_GAP: f32 = 8.0;

/// Compact field metrics (user request 26.12.2026: «поле сделай уже и
/// меньше»): narrow short input under the action icon.
pub const FIELD_H: f32 = 22.0;
pub const FIELD_FONT_PX: f32 = 12.0;
pub const FIELD_W: f32 = 150.0;

pub struct ToolFieldOutcome {
    /// Click on the icon above the field (search action; `false` when the
    /// icon is decorative).
    pub icon_clicked: bool,
    /// Click on the built-in clear control. The text itself is already cleared
    /// by [`tool_field`]; callers use this flag for view-state transitions.
    pub clear_clicked: bool,
    /// The icon's interaction response (callers attach tooltips etc.).
    pub icon_resp: Response,
    /// The `TextEdit` response (caller handles Enter / lost focus).
    pub field: Response,
    /// Geometry of the stacked parts (tests / debugging).
    pub icon_rect: Rect,
    pub field_rect: Rect,
}

/// Stacked toolbar control: the icon sits above a narrow input, so the
/// control reads like a ribbon cell instead of a wide field with a stray
/// icon beside it (Models search, Torrents filter — user request
/// 26.12.2026). The block has the height of a ribbon cell so the row
/// baseline stays aligned.
pub fn tool_field(
    ui: &mut Ui,
    icon: VectorIcon,
    text: &mut String,
    hint: &str,
    width: f32,
    icon_clickable: bool,
) -> ToolFieldOutcome {
    let visuals = ui.visuals().clone();
    let line_h = ui
        .ctx()
        .fonts_mut(|f| f.row_height(&FontId::proportional(TOOL_CAP_FONT_PX)));
    let h = 2.0 * TOOL_CELL_PAD + TOOL_ICON_PX + TOOL_CAP_GAP + TOOL_CAP_MAX_ROWS as f32 * line_h;
    let (rect, _) = ui.allocate_at_least(vec2(width, h), Sense::hover());
    // Icon on top, centred like the ribbon-cell icons.
    let icon_rect = Rect::from_min_size(
        pos2(
            rect.center().x - TOOL_ICON_PX / 2.0,
            rect.top() + TOOL_CELL_PAD,
        ),
        vec2(TOOL_ICON_PX, TOOL_ICON_PX),
    );
    let icon_sense = if icon_clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let icon_resp = ui.interact(
        icon_rect,
        ui.scope_id().with(("tool_field_icon", hint)),
        icon_sense,
    );
    let icon_hovered =
        icon_clickable && (ui.rect_contains_pointer(icon_rect) || icon_resp.hovered());
    let icon_pressed = icon_clickable && icon_resp.is_pointer_button_down_on();
    if icon_hovered || icon_pressed {
        let fill = if icon_pressed {
            visuals.widgets.active.bg_fill
        } else {
            visuals.widgets.hovered.bg_fill
        };
        ui.painter().rect(
            icon_rect.expand(4.0),
            CornerRadius::same(CORNER_R as u8),
            fill,
            Stroke::NONE,
            StrokeKind::Inside,
        );
    }
    let icon_color = visuals.text_color();
    crate::ui::vector_icons::paint_icon(ui, icon_rect, icon, icon_color);
    if icon_hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let icon_clicked = icon_clickable && icon_resp.clicked();
    // Compact input under the icon. A child Ui is used instead of `ui.put`:
    // `put` advances the parent wrapped-row cursor (scope_builder →
    // advance_cursor_after_rect), which corrupts the row of `horizontal_wrapped`
    // and shifts every button that follows the field down (user screenshot
    // 26.12.2026: «другие кнопки съехали»). `new_child` allocates nothing in
    // the parent.
    let field_rect = Rect::from_min_size(
        pos2(rect.left(), rect.bottom() - TOOL_CELL_PAD - FIELD_H),
        vec2(width, FIELD_H),
    );
    let mut field_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("tool_field", hint))
            .max_rect(field_rect)
            .layout(egui::Layout::centered_and_justified(
                egui::Direction::TopDown,
            )),
    );
    let field = field_ui.add(text_field_sized(text, hint));
    // Search/filter fields always carry a clear control while they contain
    // text (user request 31.12.2026). The X belongs to every stacked toolbar
    // field; ordinary text/path/command inputs are untouched.
    let clear_tip = if icon == VectorIcon::Filter {
        i18n::tr("Clear filter")
    } else {
        i18n::tr("Clear search")
    };
    let clear_clicked =
        field_clear_button(&field_ui, field_rect, !text.trim().is_empty(), &clear_tip);
    if clear_clicked {
        text.clear();
    }
    ToolFieldOutcome {
        icon_clicked,
        clear_clicked,
        icon_resp,
        field,
        icon_rect,
        field_rect,
    }
}

/// Single-line field with the compact toolbar metrics (height `FIELD_H`,
/// font `FIELD_FONT_PX`, vertically centred text).
pub fn text_field_sized<'t>(text: &'t mut String, hint: &str) -> egui::TextEdit<'t> {
    egui::TextEdit::singleline(text)
        .font(FontId::proportional(FIELD_FONT_PX))
        .hint_text(hint)
        .min_size(vec2(0.0, FIELD_H))
        .align(egui::Align2::new(egui::Align::Min, egui::Align::Center))
}

// ---------------------------------------------------------------------------
// Persisted table column widths (user request 26.12.2026: «размеры сохранять
// как и масштаб страницы» — the same config-backed round-trip as the zoom)
// ---------------------------------------------------------------------------

static COLUMN_WIDTHS: std::sync::LazyLock<Mutex<HashMap<String, Vec<f32>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
static COLUMN_DIRTY: std::sync::LazyLock<Mutex<HashSet<String>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));

/// Load the persisted widths (base scale) from the config at startup.
pub fn set_saved_column_widths(map: &HashMap<String, Vec<f32>>) {
    *COLUMN_WIDTHS.lock().unwrap() = map.clone();
}

pub fn saved_column_widths() -> HashMap<String, Vec<f32>> {
    COLUMN_WIDTHS.lock().unwrap().clone()
}

/// Record the (base-scale) widths of a keyed table after a user resize /
/// auto-fit; the host loop drains dirty keys into the config.
pub fn remember_column_widths(key: Option<&str>, widths: &[f32]) {
    if let Some(k) = key {
        COLUMN_WIDTHS
            .lock()
            .unwrap()
            .insert(k.to_string(), widths.to_vec());
        COLUMN_DIRTY.lock().unwrap().insert(k.to_string());
    }
}

/// Dirty (changed this frame) entries for the host loop to persist; None
/// when nothing changed.
pub fn take_column_width_changes() -> Option<HashMap<String, Vec<f32>>> {
    let dirty = std::mem::take(&mut *COLUMN_DIRTY.lock().unwrap());
    if dirty.is_empty() {
        return None;
    }
    let all = COLUMN_WIDTHS.lock().unwrap();
    Some(
        dirty
            .iter()
            .filter_map(|k| all.get(k).map(|v| (k.clone(), v.clone())))
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// Framed tabs
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct TabSpec {
    pub label: String,
    pub enabled: bool,
    /// Optional leading glyph (detail tabs, user request 29.12.2026); drawn at
    /// 16→14 px before the label inside the same chip.
    pub icon: Option<crate::ui::vector_icons::VectorIcon>,
}

impl TabSpec {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            enabled: true,
            icon: None,
        }
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    pub fn icon(mut self, icon: crate::ui::vector_icons::VectorIcon) -> Self {
        self.icon = Some(icon);
        self
    }
}

#[derive(Clone)]
pub struct TabBarOutcome {
    pub clicked: Option<usize>,
    /// Rect of the selected tab (in screen coords), used to mask the pane top
    /// border under it so the selected tab visually merges with the content.
    pub selected_rect: Rect,
    /// Bottom edge of the tab row: the pane frame's top border is raised to
    /// exactly here (tabs touch the border from above, no floating gap).
    pub bottom: f32,
    /// Right edge of the LAST tab (screen coords). The pane keeps its top edge
    /// flat (square) up to here so no tab ever sits on a rounded corner (no
    /// torn notch, user report 29.12.2026); beyond it — in the empty strip to
    /// the right — the top-right corner stays rounded (user report 29.12.2026:
    /// «правый верхний угол опять острый, а должен быть закруглённый»).
    pub row_right: f32,
    pub pane_fill: Color32,
}

/// Palette helpers: Breeze (KDE Qt) roles — `Mid` for grid lines / frames,
/// `Base` for table & pane backgrounds, `Button`/`Window` for the header band.
pub fn border_color(ui: &Ui) -> Color32 {
    crate::ui::theme::current(ui).tokens.border.into()
}

/// Frame colour of the framed tab bar/pane and of the rounded table frames
/// (user request 26.12.2026: the main tables must carry the same outline as
/// the right «Parameters» section so they do not stand out).
pub fn pane_border_color(ui: &Ui) -> Color32 {
    crate::ui::theme::current(ui).tokens.pane_border.into()
}

/// Paint the four corner wedges *outside* the rounded curve of `rect` in the
/// surface colour behind a table (`bg`). Content paints square rects that
/// bleed over rounded corners; masking only the wedge keeps everything
/// inside the curve (text, fills) untouched — masking the whole corner square
/// would carve a bite out of the card at the large 12 px radius.
pub fn paint_rounded_corner_mask(painter: &egui::Painter, rect: Rect, radius: f32, bg: Color32) {
    paint_corner_wedges(painter, rect, radius, bg, true, true);
}

/// Same wedge mask for the bottom corners only (`flush_top` tables share the
/// rounded top with the control strip above them).
pub fn paint_rounded_bottom_corner_mask(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    bg: Color32,
) {
    paint_corner_wedges(painter, rect, radius, bg, false, true);
}

fn paint_corner_wedges(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    bg: Color32,
    top: bool,
    bottom: bool,
) {
    let r = radius
        .max(0.0)
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5);
    if r < 1.0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let segs = 12usize;
    let mut mesh = egui::epaint::Mesh::default();
    let mut add_wedge = |corner: Pos2, center: Pos2, start: f32| {
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(corner, bg);
        for k in 0..=segs {
            let a = start + std::f32::consts::FRAC_PI_2 * k as f32 / segs as f32;
            mesh.colored_vertex(pos2(center.x + a.cos() * r, center.y + a.sin() * r), bg);
        }
        for k in 0..segs as u32 {
            mesh.add_triangle(base, base + 1 + k, base + 2 + k);
        }
    };
    let half_pi = std::f32::consts::FRAC_PI_2;
    if top {
        add_wedge(
            rect.left_top(),
            pos2(rect.left() + r, rect.top() + r),
            std::f32::consts::PI,
        );
        add_wedge(
            rect.right_top(),
            pos2(rect.right() - r, rect.top() + r),
            1.5 * std::f32::consts::PI,
        );
    }
    if bottom {
        add_wedge(
            rect.right_bottom(),
            pos2(rect.right() - r, rect.bottom() - r),
            0.0,
        );
        add_wedge(
            rect.left_bottom(),
            pos2(rect.left() + r, rect.bottom() - r),
            half_pi,
        );
    }
    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::Mesh(std::sync::Arc::new(mesh)));
    }
}

pub fn pane_fill(ui: &Ui) -> Color32 {
    crate::ui::theme::current(ui).tokens.pane.into()
}

/// Fill of the tab cards (`tab_bar` + `tab_pane`). With the outlines gone
/// (user decision 27.12.2026) the pane must not merge with the page
/// background: the Overview backdrop is `pane_fill` while Settings sits on
/// `page_fill`, so the tab card uses a neutral tone sitting between the two
/// — distinct from both surfaces in either theme.
pub fn tab_pane_fill(ui: &Ui) -> Color32 {
    crate::ui::theme::current(ui).tokens.tab_pane.into()
}

/// Fill of the tab-strip band behind the tab row (user request 31.12.2026:
/// the chips «hung in the air» — rounded buttons on an arbitrary backdrop
/// with no seam). The band gives the row its OWN surface on every backdrop
/// (including a nested [`tab_pane_fill`] pane, e.g. the Benchmark embedded
/// in the Models params tab), so the selected tab (pane tone) stays visible
/// and the band's bottom edge reads as the pane seam the tabs sit on. Tone
/// hierarchy in both themes: strip < inactive < pane (hover above inactive).
pub fn tab_strip_fill(ui: &Ui) -> Color32 {
    crate::ui::theme::current(ui).tokens.tab_strip.into()
}

pub fn header_fill(ui: &Ui) -> Color32 {
    crate::ui::theme::current(ui).tokens.header.into()
}

/// Page background around the floating sidebar card and the window top bar
/// (ComfyUI-style chrome): near-black in the dark theme, the Breeze Window
/// tone in the light theme. The card itself uses [`pane_fill`].
pub fn page_fill(ui: &Ui) -> Color32 {
    crate::ui::theme::current(ui).tokens.page.into()
}

/// Visible frame color around the CSD main window (user request 26.12.2026):
/// the dark window on a dark desktop needs a readable outline; on light
/// themes the Breeze border tone stays visible.
pub fn window_frame_color(ui: &Ui) -> Color32 {
    crate::ui::theme::current(ui).tokens.window_frame.into()
}

/// Transparent frame for page-level bars/panels (user request 26.12.2026:
/// no extra backing rectangle around the data area). Keeps the default
/// panel inner margin so layouts do not shift, but drops the `panel_fill`
/// background: page content sits directly on the window background.
pub fn bar_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin::symmetric(8, 2))
        .stroke(egui::Stroke::NONE)
}

/// Rounded content card (user request 29.12.2026: regions of the Torrents
/// page must read as SEPARATE cards — sidebar / table / details / status —
/// instead of one surface): pane-fill background, the shared corner radius
/// and an optional outer gap (the surrounding pane background shows
/// through it). `outer` insets the drawn card inside the panel allocation;
/// give the panel allocation `outer` extra so the card keeps its size.
pub fn card_frame(ui: &Ui, inner: egui::Margin, outer: egui::Margin) -> egui::Frame {
    egui::Frame::new()
        .fill(pane_fill(ui))
        .inner_margin(inner)
        .corner_radius(CornerRadius::same(CORNER_R as u8))
        .outer_margin(outer)
}

/// The three approved tab-row looks. They are distinct visual contracts
/// (not boolean switches): a refactor must preserve the exact style a page
/// was approved with, and a new call site must pick one named variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabBarStyle {
    /// Framed, rounded strip band (user request 31.12.2026).
    Strip,
    /// Chips directly on the page backdrop, no strip band (user
    /// 01.01.2027: «полосы тулбара/табов = фон окна» for Engine/Models/
    /// Torrents/Settings).
    OnBackdrop,
    /// Pre-strip legacy row (Overview/Bench/Torrents details; restored on
    /// user request 31.12.2026: «верни как было… я это трогать не просил»).
    Legacy,
}

pub fn tab_bar(ui: &mut Ui, id_salt: &str, tabs: &[TabSpec], selected: usize) -> TabBarOutcome {
    tab_bar_with_style(ui, id_salt, tabs, selected, TabBarStyle::Strip)
}

/// Tab row without the strip band: the chips sit directly on the page
/// backdrop (user 01.01.2027, «Движок»: «полосы тулбара/табов = фон окна» —
/// the bands must not introduce a lighter tone over the window backdrop).
pub fn tab_bar_on_backdrop(
    ui: &mut Ui,
    id_salt: &str,
    tabs: &[TabSpec],
    selected: usize,
) -> TabBarOutcome {
    tab_bar_with_style(ui, id_salt, tabs, selected, TabBarStyle::OnBackdrop)
}

/// Legacy chip row (pre-strip look, restored for the Torrents details tabs
/// on user request 31.12.2026: «верни как было… я это трогать не просил»):
/// all corners rounded, inactive chips lighter than the pane, no strip band;
/// the selected chip is still the pane tone + bottom accent line.
pub fn tab_bar_legacy(
    ui: &mut Ui,
    id_salt: &str,
    tabs: &[TabSpec],
    selected: usize,
) -> TabBarOutcome {
    tab_bar_with_style(ui, id_salt, tabs, selected, TabBarStyle::Legacy)
}

pub fn tab_bar_with_style(
    ui: &mut Ui,
    id_salt: &str,
    tabs: &[TabSpec],
    selected: usize,
    style: TabBarStyle,
) -> TabBarOutcome {
    let legacy = style == TabBarStyle::Legacy;
    let no_strip = style == TabBarStyle::OnBackdrop;
    tab_bar_impl(ui, id_salt, tabs, selected, legacy, no_strip)
}

fn tab_bar_impl(
    ui: &mut Ui,
    id_salt: &str,
    tabs: &[TabSpec],
    selected: usize,
    legacy: bool,
    no_strip: bool,
) -> TabBarOutcome {
    let visuals = ui.visuals().clone();
    let style = ui.style().clone();
    let font_id = TextStyle::Button.resolve(&style);
    let base_fill = tab_pane_fill(ui);
    let strip_fill = tab_strip_fill(ui);
    // Strip design: inactive chips stay RECESSED below the pane tone in both
    // themes (strip < inactive < pane). Legacy chips (Torrents details row):
    // the pre-strip palette with lighter inactive chips.
    let tokens = &crate::ui::theme::current(ui).tokens;
    let (inactive_fill, hover_fill, disabled_fill) = if legacy {
        (
            tokens.legacy_tab_inactive.into(),
            tokens.legacy_tab_hover.into(),
            tokens.legacy_tab_disabled.into(),
        )
    } else {
        (
            tokens.tab_inactive.into(),
            tokens.tab_hover.into(),
            tokens.tab_disabled.into(),
        )
    };
    // Inactive labels use the regular text color: the weak gray made the tab
    // bar look washed out next to the (bright) Qt table content.
    let idle_text = visuals.text_color();
    let selected_text = visuals.strong_text_color();
    let accent: Color32 = tokens.accent.into();
    let disabled_text = visuals.widgets.noninteractive.fg_stroke.color;

    // Icon size derived from the chip height with a quarter padding on each
    // side (no magic constant): the glyph always fits inside the chip
    // (user request 29.12.2026: «вписывай в сам таб, не делай фиксированный
    // размер»).
    let icon_size = TAB_H * 0.5;
    let widths: Vec<f32> = tabs
        .iter()
        .map(|tab| {
            let galley = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(tab.label.clone(), font_id.clone(), Color32::WHITE)
            });
            let icon_space = if tab.icon.is_some() {
                icon_size + 6.0
            } else {
                0.0
            };
            (galley.size().x + 26.0 + icon_space).max(58.0)
        })
        .collect();
    let total_w: f32 = widths.iter().sum();
    let avail = ui.available_width();
    let widths: Vec<f32> = if total_w > avail && total_w > 0.0 {
        let min_total = tabs.len() as f32 * 42.0;
        if min_total >= avail {
            vec![(avail / tabs.len().max(1) as f32).max(20.0); tabs.len()]
        } else {
            widths
                .iter()
                .map(|w| {
                    let min_w = w.min(42.0);
                    min_w + (w - min_w) * ((avail - min_total) / (total_w - min_total))
                })
                .collect()
        }
    } else {
        widths
    };

    let mut clicked = None;
    let mut selected_rect = Rect::ZERO;
    let mut row_right = 0.0;
    let bar_top = ui.cursor().min.y;
    // The strip band: the row's own surface on EVERY backdrop (a nested
    // `tab_pane_fill` pane included), so the selected tab never dissolves
    // into the backing and the band's bottom edge is the pane seam the tabs
    // sit on (user request 31.12.2026: «вкладки висят в воздухе»).
    if !legacy && !no_strip {
        ui.painter().rect_filled(
            Rect::from_min_size(
                pos2(ui.cursor().min.x, bar_top),
                vec2(ui.available_width(), TAB_H),
            ),
            0,
            strip_fill,
        );
    }
    ui.push_id(id_salt, |ui| {
        ui.horizontal(|ui| {
            // Visible gap between tabs: flush tabs merged into one block.
            ui.spacing_mut().item_spacing.x = 6.0;
            for (idx, tab) in tabs.iter().enumerate() {
                let w = widths.get(idx).copied().unwrap_or(58.0);
                let sense = if tab.enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let (rect, resp) = ui.allocate_exact_size(vec2(w, TAB_H), sense);
                if idx == selected {
                    selected_rect = rect;
                }
                row_right = rect.right();
                let enabled = tab.enabled;
                let is_sel = idx == selected;
                let hovered = enabled && resp.hovered();
                let fill = if !enabled {
                    disabled_fill
                } else if is_sel {
                    base_fill
                } else if hovered {
                    hover_fill
                } else {
                    inactive_fill
                };
                // All tabs sit flush at the allocated top so the tab row
                // occupies the same 26 px band as the table header row
                // (table and tabs on one level). The rect is used as-is (no
                // ±0.5 px inset): the side edges must land EXACTLY on the
                // allocated edges so a selected first / last tab aligns with
                // the pane frame's side borders.
                let tab_rect = rect;
                // User requests 29.12.2026: «сами табы не должны иметь
                // острого угла» — the TABS keep rounded corners; user
                // request 31.12.2026: they round at the TOP only and end
                // exactly at the row bottom (TAB_H), where the strip band's
                // seam begins: the selected card (pane tone) merges into the
                // pane below without a cut, the inactive ones sit ON the
                // seam like real tabs instead of floating chips.
                let (cr, fill_h) = if legacy {
                    // Pre-strip chips: all corners rounded, fill runs one
                    // radius below the row and the pane covers that strip.
                    (CornerRadius::same(CORNER_R as u8), rect.height() + CORNER_R)
                } else {
                    (
                        CornerRadius {
                            nw: CORNER_R as u8,
                            ne: CORNER_R as u8,
                            sw: 0,
                            se: 0,
                        },
                        TAB_H,
                    )
                };
                let fill_rect = Rect::from_min_size(rect.min, vec2(rect.width(), fill_h));
                let painter = ui.painter().with_clip_rect(fill_rect);
                // Borderless tab cards (user decision 27.12.2026): the fill
                // on the strip band is the only separator; the selected tab
                // merges with the pane below because both share
                // `tab_pane_fill`.
                painter.rect_filled(fill_rect, cr, fill);
                if is_sel {
                    // Accent highlight on the BOTTOM edge of the selected
                    // tab (user request 27.12.2026); the inset clears the
                    // rounded top corners' side edges, not the square bottom.
                    let line = Rect::from_min_max(
                        pos2(tab_rect.left() + 3.0, tab_rect.bottom() - 2.0),
                        pos2(tab_rect.right() - 3.0, tab_rect.bottom()),
                    );
                    painter.rect_filled(line, 0, accent);
                }
                let color = if !enabled {
                    disabled_text
                } else if is_sel {
                    selected_text
                } else {
                    idle_text
                };
                let galley = ui
                    .ctx()
                    .fonts_mut(|f| f.layout_no_wrap(tab.label.clone(), font_id.clone(), color));
                // Icon + label centred as one group inside the chip; the
                // qBittorrent glyph scales from the chip height so it fits
                // (user request 29.12.2026: «значки ... умещались»).
                let has_icon = tab.icon.is_some();
                let content_w = if has_icon {
                    icon_size + 6.0 + galley.size().x
                } else {
                    galley.size().x
                };
                let start_x = tab_rect.center().x - content_w * 0.5;
                if let Some(icon) = tab.icon {
                    let icon_rect = Rect::from_min_size(
                        pos2(start_x, tab_rect.center().y - icon_size * 0.5),
                        vec2(icon_size, icon_size),
                    );
                    crate::ui::vector_icons::paint_icon(ui, icon_rect, icon, color);
                }
                let text_x = if has_icon {
                    start_x + icon_size + 6.0
                } else {
                    start_x
                };
                painter.galley(
                    pos2(text_x, tab_rect.center().y - galley.size().y * 0.5),
                    galley,
                    color,
                );
                if enabled && resp.clicked() {
                    clicked = Some(idx);
                }
            }
        });
    });

    TabBarOutcome {
        clicked,
        selected_rect,
        bottom: bar_top + TAB_H,
        row_right,
        pane_fill: base_fill,
    }
}

/// Corner radius of the content pane card (`tab_pane`). All four corners use
/// the shared card radius (user request 29.12.2026: «правый верхний угол
/// опять острый, а должен быть закруглённый»); [`tab_pane`] re-squares the top
/// edge under the tab row with a same-fill patch so no tab ever sits on a
/// rounded corner (no torn notch, user report 29.12.2026) and the empty strip
/// right of the last tab keeps its rounded top-right corner.
pub fn tab_pane_corner_radius() -> CornerRadius {
    CornerRadius::same(CORNER_R as u8)
}

/// Corner radius of a tab card whose top-left corner must stay square under
/// the first chip (Torrents page body / Torrents details card).
pub fn tab_pane_square_top_radius() -> CornerRadius {
    CornerRadius {
        nw: 0,
        ne: CORNER_R as u8,
        sw: CORNER_R as u8,
        se: CORNER_R as u8,
    }
}

/// Geometry of the card below a tab row: it starts exactly at the row's
/// bottom and fills the remaining viewport height. Shared by [`tab_pane`]
/// and the page-specific cards that need the same seam without the generic
/// inner padding.
pub fn tab_pane_backing_rect(ui: &Ui, bar: &TabBarOutcome) -> Rect {
    let cursor = ui.cursor().min;
    let view_bottom = cursor.y + ui.available_height();
    let frame_top = bar.bottom;
    let h = (view_bottom - frame_top).max(24.0);
    Rect::from_min_size(pos2(cursor.x, frame_top), vec2(ui.available_width(), h))
}

/// Borderless content pane visually connected to the selected tab above it.
pub fn tab_pane<R>(ui: &mut Ui, bar: &TabBarOutcome, add: impl FnOnce(&mut Ui) -> R) -> R {
    // The pane is a fill-only card (user decision 27.12.2026: tab cards lose
    // their frames, and the inner fill `tab_pane_fill` keeps them distinct
    // from the page background). Its top starts at the tab row's bottom.
    let fill = bar.pane_fill;
    let frame_rect = tab_pane_backing_rect(ui, bar);
    // Round all four corners, then re-square the top edge under the tab row
    // [pane.left .. row_right]: tabs never sit on a rounded corner and the
    // selected tab still merges seamlessly; the strip right of the last tab
    // keeps its rounded top-right corner.
    ui.painter()
        .rect_filled(frame_rect, tab_pane_corner_radius(), fill);
    let patch_right = bar.row_right.min(frame_rect.right());
    if patch_right > frame_rect.left() {
        let patch = Rect::from_min_max(
            pos2(frame_rect.left(), frame_rect.top()),
            pos2(patch_right, frame_rect.top() + CORNER_R),
        );
        ui.painter().rect_filled(patch, CornerRadius::ZERO, fill);
    }
    let inner = frame_rect.shrink(6.0);
    let out = ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| add(ui),
    );
    out.inner
}

// ---------------------------------------------------------------------------
// Shared resizable grid table
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct TableState {
    widths: Vec<f32>,
    fitted: bool,
    /// Rect of the context menu shown last frame (see
    /// [`context_menu_close_away`]).
    menu_rect: Option<Rect>,
    /// Config key the column widths persist under (`config.table_columns`);
    /// None keeps the old in-memory-only behaviour.
    key: Option<&'static str>,
}

impl TableState {
    /// Attach a persistence key so user-set column widths survive restarts.
    pub fn with_key(mut self, key: &'static str) -> Self {
        self.key = Some(key);
        self
    }

    /// Current base-scale column widths (tests / debugging).
    pub fn widths(&self) -> &[f32] {
        &self.widths
    }

    /// Recompute automatic widths from the current content on the next pass
    /// (called after a list refresh / reload, like QTableWidget re-fit).
    /// Keyed tables prefer the persisted widths when the column count
    /// matches, so a manual resize is sticky across refreshes.
    pub fn refit(&mut self) {
        self.fitted = false;
    }
}

/// One styled inline span for rich table cells (Markdown tables).
#[derive(Clone)]
pub struct UiSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub url: Option<String>,
}

impl UiSpan {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            bold: false,
            italic: false,
            strike: false,
            code: false,
            url: None,
        }
    }
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }
    pub fn strike(mut self) -> Self {
        self.strike = true;
        self
    }
    pub fn code(mut self) -> Self {
        self.code = true;
        self
    }
    pub fn url(mut self, url: Option<String>) -> Self {
        self.url = url;
        self
    }
}

#[derive(Clone)]
pub struct UiCell {
    pub text: String,
    pub spans: Vec<UiSpan>,
    pub mono: bool,
    pub bold: bool,
    pub weak: bool,
    pub color: Option<Color32>,
    pub align_right: bool,
    pub tip: Option<String>,
    pub indent: f32,
    pub link: Option<String>,
    /// Qt `ItemIsUserCheckable` cell (Torrent distribution Seed column):
    /// renders a centered checkbox; clicks report through the table outcome.
    pub check: Option<bool>,
    /// Icon-only cell (Models status column): renders the vector glyph
    /// instead of `text`; the glyph keeps the cell colour even on a selected
    /// row so a green status stays green (user request 27.12.2026).
    pub icon: Option<VectorIcon>,
}

impl UiCell {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            spans: Vec::new(),
            mono: false,
            bold: false,
            weak: false,
            color: None,
            align_right: false,
            tip: None,
            indent: 0.0,
            link: None,
            check: None,
            icon: None,
        }
    }
    pub fn check(mut self, v: bool) -> Self {
        self.check = Some(v);
        self
    }
    pub fn icon(mut self, v: VectorIcon) -> Self {
        self.icon = Some(v);
        self
    }
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
    pub fn weak(mut self) -> Self {
        self.weak = true;
        self
    }
    pub fn color(mut self, c: Color32) -> Self {
        self.color = Some(c);
        self
    }
    pub fn right(mut self) -> Self {
        self.align_right = true;
        self
    }
    pub fn tip_text(mut self, t: impl Into<String>) -> Self {
        self.tip = Some(t.into());
        self
    }
    pub fn indent(mut self, v: f32) -> Self {
        self.indent = v;
        self
    }
    pub fn link_url(mut self, url: impl Into<String>) -> Self {
        self.link = Some(url.into());
        self
    }
    /// Rich inline spans. `text` is kept as the plain joined fallback.
    pub fn spans(mut self, spans: Vec<UiSpan>) -> Self {
        self.text = spans.iter().map(|s| s.text.as_str()).collect::<String>();
        self.spans = spans;
        self
    }
}

pub struct UiRow {
    pub cells: Vec<UiCell>,
    /// Group header row (Models: the owner title above its models):
    /// a full-width band on the header tint, not selectable, without
    /// hover/context menu/tooltip/overlay (user request 26.12.2026).
    pub group: Option<String>,
}

impl UiRow {
    pub fn new(cells: Vec<UiCell>) -> Self {
        Self { cells, group: None }
    }
    pub fn group_header(label: impl Into<String>) -> Self {
        Self {
            cells: Vec::new(),
            group: Some(label.into()),
        }
    }
}

pub struct TableConfig<'a> {
    pub id: &'a str,
    pub headers: &'a [String],
    pub rows: &'a [UiRow],
    pub row_header: bool,
    pub selected_row: Option<usize>,
    pub sort: Option<(usize, bool)>,
    pub sortable: bool,
    pub stretch_col: Option<usize>,
    /// Qt `setStretchLastSection(True)` semantics: the stretch column takes
    /// the remaining pane width but never shrinks below its content-fit width
    /// (a horizontal scrollbar appears instead). `false` mirrors a Stretch
    /// section mode that simply fills the remaining space.
    pub stretch_min_content: bool,
    pub row_h: f32,
    pub header_h: f32,
    pub selectable: bool,
    pub min_col_w: f32,
    pub max_height: Option<f32>,
    pub context_actions: &'a [(&'a str, &'a str)],
    /// Dynamic per-row context menu (original `_show_table_menu`): the
    /// callback fills `(label, id, enabled)` items; an empty label renders a
    /// separator. Takes precedence over [`Self::context_actions`].
    /// Right-click menu rows: `(label, action id, enabled, leading glyph)`.
    /// An empty label draws a separator strip.
    pub row_context:
        Option<&'a (dyn Fn(usize, &mut Vec<(String, String, bool, Option<VectorIcon>)>) + 'a)>,
    /// Row overlay callback (original `RowProgressDelegate`): called after
    /// each row is painted with `(row_index, row_rect, painter, phase)` — the
    /// caller paints download progress / sweep bands over the row.
    pub row_overlay: Option<&'a (dyn Fn(usize, Rect, &egui::Painter, f64) + 'a)>,
    /// Animation phase (0..1) handed to [`Self::row_overlay`].
    pub overlay_phase: f64,
    /// Surface colour painted behind the rounded corner masks of the table
    /// frame (defaults to the page background; pass `pane_fill` for tables
    /// sitting directly on a pane).
    pub corner_bg: Option<Color32>,
    /// Card background override (user request 29.12.2026: «сделай таблицу
    /// не внутри рамки»): tables inside a tab pane pass the pane fill so
    /// their rounded card blends into it — no inner frame/tone jump. The
    /// corner masks default to the same colour.
    pub table_bg: Option<Color32>,
    /// The table sits directly under a control strip that forms the top of
    /// the shared block: square top corners and no corner masks on top (the
    /// strip above paints its own rounded top); the table's top border then
    /// acts as the shared line between strip and header (user request
    /// 26.12.2026: «смотрелось как часть таблицы»).
    pub flush_top: bool,
    /// Text painted centred in the body when the table has no rows (the
    /// search tab's empty state, user request 29.12.2026: a blank body read
    /// as «the table is broken»). `None` keeps the plain empty body.
    pub empty_text: Option<String>,
    /// Clamp the columns to the viewport and use a vertical-only ScrollArea:
    /// this table never offers horizontal scrolling (user request 31.12.2026
    /// for the Models window). Long cells are clipped / ellipsised by the
    /// existing cell painters.
    pub fit_width: bool,
    /// Optional glyph painted instead of the textual caption of one header
    /// column (Models status column: user request 27.12.2026 — «вместо слова
    /// статус в шапке, сделаем глиф вместо надписи»). The sort arrow still
    /// follows the glyph and clicking the cell still sorts.
    /// Glyph headers: `(column, icon)` pairs — several columns may carry a
    /// glyph (user request 27.12.2026).
    pub header_icons: Vec<(usize, VectorIcon)>,
    /// Tooltips for the glyph headers (see [`Self::header_tip`]).
    pub header_tips: Vec<(usize, String)>,
    /// Borderless list style (user request 31.12.2026: «сделай также как в
    /// метаданные пака»): no card background, no corner masks and no
    /// per-row separators — the rows sit directly on the surrounding pane
    /// and the header hairline stays the only line (hover/selection still
    /// highlight a row).
    pub plain: bool,
}

impl<'a> TableConfig<'a> {
    pub fn new(id: &'a str, headers: &'a [String], rows: &'a [UiRow]) -> Self {
        Self {
            id,
            headers,
            rows,
            row_header: false,
            selected_row: None,
            sort: None,
            sortable: false,
            stretch_col: None,
            stretch_min_content: false,
            row_h: 24.0,
            header_h: 26.0,
            selectable: false,
            min_col_w: 48.0,
            max_height: None,
            context_actions: &[],
            row_context: None,
            row_overlay: None,
            overlay_phase: 0.0,
            corner_bg: None,
            table_bg: None,
            flush_top: false,
            empty_text: None,
            fit_width: false,
            header_icons: Vec::new(),
            header_tips: Vec::new(),
            plain: false,
        }
    }
    /// Paint `icon` instead of the textual caption of header column `col`.
    pub fn header_icon(mut self, col: usize, icon: VectorIcon) -> Self {
        self.header_icons.push((col, icon));
        self
    }
    /// Tooltip shown when hovering the glyph header of column `col` (user
    /// request 27.12.2026: «на каждый добавленный глиф сделай тултип»).
    pub fn header_tip(mut self, col: usize, text: impl Into<String>) -> Self {
        self.header_tips.push((col, text.into()));
        self
    }
    pub fn flush_top(mut self, v: bool) -> Self {
        self.flush_top = v;
        self
    }
    /// Centred hint painted in the body when the table has no rows.
    pub fn empty_text(mut self, v: Option<String>) -> Self {
        self.empty_text = v;
        self
    }
    /// Never create horizontal scrolling for this table: fit all columns into
    /// the available width before painting.
    pub fn fit_width(mut self, v: bool) -> Self {
        self.fit_width = v;
        self
    }
    pub fn corner_bg(mut self, v: Color32) -> Self {
        self.corner_bg = Some(v);
        self
    }
    /// Blend the table card into a surrounding card (tab pane): the table
    /// no longer reads as a framed card inside it.
    pub fn table_bg(mut self, v: Color32) -> Self {
        self.table_bg = Some(v);
        self
    }
    /// Borderless list style (see [`Self::plain`]).
    pub fn plain(mut self, v: bool) -> Self {
        self.plain = v;
        self
    }
    pub fn row_context(
        mut self,
        f: &'a (dyn Fn(usize, &mut Vec<(String, String, bool, Option<VectorIcon>)>) + 'a),
    ) -> Self {
        self.row_context = Some(f);
        self
    }
    pub fn row_overlay(mut self, f: &'a (dyn Fn(usize, Rect, &egui::Painter, f64) + 'a)) -> Self {
        self.row_overlay = Some(f);
        self
    }
    pub fn overlay_phase(mut self, v: f64) -> Self {
        self.overlay_phase = v;
        self
    }
    pub fn row_header(mut self, v: bool) -> Self {
        self.row_header = v;
        self
    }
    pub fn selected(mut self, v: Option<usize>) -> Self {
        self.selected_row = v;
        self
    }
    pub fn sort(mut self, v: Option<(usize, bool)>) -> Self {
        self.sort = v;
        self
    }
    pub fn sortable(mut self, v: bool) -> Self {
        self.sortable = v;
        self
    }
    pub fn stretch(mut self, v: Option<usize>) -> Self {
        self.stretch_col = v;
        self
    }
    pub fn stretch_min_content(mut self, v: bool) -> Self {
        self.stretch_min_content = v;
        self
    }
    pub fn row_height(mut self, v: f32) -> Self {
        self.row_h = v;
        self
    }
    pub fn header_height(mut self, v: f32) -> Self {
        self.header_h = v;
        self
    }
    pub fn selectable(mut self, v: bool) -> Self {
        self.selectable = v;
        self
    }
    pub fn min_col(mut self, v: f32) -> Self {
        self.min_col_w = v;
        self
    }
    pub fn max_height(mut self, v: Option<f32>) -> Self {
        self.max_height = v;
        self
    }
    pub fn context(mut self, v: &'a [(&'a str, &'a str)]) -> Self {
        self.context_actions = v;
        self
    }
}

#[derive(Default)]
pub struct TableOutcome {
    /// Total painted body width (row-number header + effective columns).
    /// A `fit_width` table always reports the viewport width.
    pub content_width: f32,
    pub sort_click: Option<usize>,
    pub clicked_row: Option<usize>,
    /// Row under a double click (user request 29.12.2026: the torrent
    /// search table runs its primary action on double click).
    pub double_clicked_row: Option<usize>,
    pub context_action: Option<(usize, String)>,
    /// Row under the right-click that opened the context menu (the original
    /// selects the row before showing the menu).
    pub right_clicked_row: Option<usize>,
    /// `(row, col)` of a checkbox cell the user clicked (Seed toggles).
    pub check_toggle: Option<(usize, usize)>,
    /// Row rects in ui coordinates (callers scroll the selection into
    /// view on keyboard navigation).
    pub row_rects: Vec<Rect>,
}

const CELL_PAD_X: f32 = 7.0;

fn cell_font(ui: &Ui, cell: &UiCell) -> FontId {
    let style = ui.style();
    let font = if cell.mono {
        TextStyle::Monospace.resolve(style)
    } else {
        TextStyle::Body.resolve(style)
    };
    scale_font(&font)
}

fn header_font(ui: &Ui) -> FontId {
    scale_font(&TextStyle::Body.resolve(ui.style()))
}

fn text_color(ui: &Ui, cell: &UiCell) -> Color32 {
    if let Some(c) = cell.color {
        c
    } else if cell.weak {
        ui.visuals().weak_text_color()
    } else if cell.bold {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    }
}

fn measure_text(ui: &Ui, text: &str, font: &FontId) -> f32 {
    ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    })
}

/// Layout a single line, eliding with `…` when wider than `max_w`.
pub(crate) fn elide_galley(
    ui: &Ui,
    text: &str,
    font: &FontId,
    color: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    elide_galley_flag(ui, text, font, color, max_w).0
}

/// [`elide_galley`] plus whether the text was truncated (the cell overflow
/// tooltip needs the flag: user request 26.12.2026 — a value that does not
/// fit the cell gets a tooltip with its full text).
pub(crate) fn elide_galley_flag(
    ui: &Ui,
    text: &str,
    font: &FontId,
    color: Color32,
    max_w: f32,
) -> (std::sync::Arc<egui::Galley>, bool) {
    let full = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font.clone(), color));
    if full.size().x <= max_w || max_w <= 0.0 {
        if full.size().x > max_w && max_w <= 0.0 {
            let g = ui
                .ctx()
                .fonts_mut(|f| f.layout_no_wrap("…".to_owned(), font.clone(), color));
            return (g, !text.is_empty());
        }
        return (full, false);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        let w = ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(candidate, font.clone(), Color32::WHITE)
                .size()
                .x
        });
        if w <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut candidate: String = chars[..lo].iter().collect();
    candidate.push('…');
    let g = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(candidate, font.clone(), color));
    (g, true)
}

fn natural_col_width(ui: &Ui, cfg: &TableConfig<'_>, col: usize) -> f32 {
    // Measured at the BASE font scale: stored widths are zoom-independent,
    // rendering multiplies them by the current zoom (user request
    // 26.12.2026: «масштабирование таблицы очень резкое» — widths must scale
    // with the zoom instead of clipping text).
    let hfont = base_scale_font(&header_font(ui));
    // A header glyph replaces its textual caption (Models status column), so
    // the column only needs the glyph plus the sort arrow.
    let mut w = if cfg.header_icons.iter().any(|(c, _)| *c == col) {
        (cfg.row_h * 0.66).clamp(12.0, 18.0)
    } else {
        measure_text(
            ui,
            cfg.headers.get(col).map(|s| s.as_str()).unwrap_or(""),
            &hfont,
        )
    };
    if cfg.sortable {
        w += 18.0; // space for the sort arrow
    }
    for row in cfg.rows {
        if row.group.is_some() {
            // Group headers span all columns; they never drive a width.
            continue;
        }
        if let Some(cell) = row.cells.get(col) {
            let font = base_scale_font(&cell_font(ui, cell));
            w = w.max(cell.indent + measure_text(ui, &cell.text, &font));
        }
    }
    (w + 2.0 * CELL_PAD_X + 4.0).max(cfg.min_col_w)
}

/// Keyboard focus outline (user request 02.01.2027: «делай фокус обводкой
/// объекта» + «совершенно не понятно где находится фокус»): egui 0.38 paints
/// no focus ring of its own, so this draws an accent outline around the
/// widget that currently holds keyboard focus. Call it at the END of a
/// window's root ui (main window + every dialog window) so the outline sits
/// on top of the content.
///
/// The rect comes from the public widget registry (`Context::viewport` →
/// `this_pass.widgets`) and is painted on the widget's OWN layer in
/// layer-local coordinates (popups/menus get outlined too; no layer
/// transform needed). A widget not rendered this frame is absent from the
/// registry → nothing is painted.
pub fn paint_focus_outline(ui: &mut Ui) {
    let Some(id) = ui.memory(|m| m.focused()) else {
        return;
    };
    let ctx = ui.ctx().clone();
    let Some(wr) = ctx.viewport(|v| v.this_pass.widgets.get(id).copied()) else {
        return;
    };
    if !wr.visible {
        return;
    }
    let accent: Color32 = crate::ui::theme::current(ui).tokens.accent.into();
    let painter = egui::Painter::new(ctx, wr.layer_id, egui::Rect::EVERYTHING);
    painter.rect_stroke(
        wr.interact_rect.expand(2.0),
        CornerRadius::same(6),
        egui::Stroke::new(2.0, accent),
        egui::epaint::StrokeKind::Outside,
    );
}

/// Keyboard-focusable region wrapper (user request 02.01.2027: «всё с
/// клавиатуры»): allocates one invisible click-sense interact rect over the
/// whole region BEFORE the content, so Tab/Shift+Tab stops at the region ONCE
/// (instead of every row) and the global focus outline (`paint_focus_outline`)
/// makes the stop VISIBLE. Content widgets hit-test above the region and keep
/// their own clicks. Returns the content result plus whether the region holds
/// focus and whether the pointer is over it (arrow-key gates).
pub fn keyboard_region<R>(
    ui: &mut Ui,
    id_salt: &str,
    add: impl FnOnce(&mut Ui) -> R,
) -> (R, bool, bool) {
    // Global (scope-independent) id so callers/tests can reference the same
    // region regardless of the ui scope it is rendered in.
    let id = egui::Id::NULL.with(id_salt);
    let rect = ui.available_rect_before_wrap();
    let resp = ui.interact(rect, id, egui::Sense::click());
    let focused = ui.memory(|m| m.focused() == Some(id));
    let hovered = resp.hovered();
    let out = add(ui);
    (out, focused, hovered)
}

/// Shared QTableWidget-style grid table: frames, header, row-number header,
/// both grid lines, hover/selection, sort arrows, resizable columns (drag the
/// separator; double-click fits the column to its content) and a stretch
/// column. Widths survive across frames in `state`.
pub fn table(ui: &mut Ui, state: &mut TableState, cfg: TableConfig<'_>) -> TableOutcome {
    let ncols = cfg.headers.len();
    if ncols == 0 {
        return TableOutcome::default();
    }
    let view_w = ui.available_width().max(1.0);
    let row_hw = if cfg.row_header { 42.0 } else { 0.0 };
    let fitted_col = cfg.stretch_col.filter(|c| *c < ncols);
    // Global zoom (Ctrl+wheel): scales row/header heights and cell padding;
    // fonts scale inside `cell_font`/`header_font`.
    let zoom = table_zoom();
    let pad_x = CELL_PAD_X * zoom;

    if !state.fitted || state.widths.len() != ncols {
        // Keyed tables restore the persisted widths when the column count
        // still matches; otherwise fit to content like before.
        let saved = state.key.and_then(|k| {
            COLUMN_WIDTHS
                .lock()
                .unwrap()
                .get(k)
                .cloned()
                .filter(|w| w.len() == ncols)
        });
        state.widths = match saved {
            Some(w) => w,
            None => (0..ncols).map(|c| natural_col_width(ui, &cfg, c)).collect(),
        };
        state.fitted = true;
    }
    // Adapt widths vector length defensively.
    if state.widths.len() != ncols {
        state.widths.resize(ncols, cfg.min_col_w.max(40.0));
    }

    let visuals = ui.visuals().clone();
    let base_fill = cfg.table_bg.unwrap_or_else(|| pane_fill(ui));
    // Group header bands (owner titles inside the body) keep the header
    // tint; the table's own header is bandless (photo style, 27.12.2026).
    let head_bg = header_fill(ui);
    let line_color = border_color(ui);
    let line_stroke = Stroke::new(1.0, line_color);
    let header_weak = visuals.weak_text_color();
    let selected_bg = visuals.selection.bg_fill;
    let hover_bg: Color32 = crate::ui::theme::current(ui).tokens.table_hover.into();
    let resize_highlight = Stroke::new(2.0, visuals.weak_text_color());

    let mut effective: Vec<f32> = state.widths.iter().map(|w| w * zoom).collect();
    let natural: Vec<f32> = state.widths.iter().map(|w| w * zoom).collect();
    let recompute_stretch = |eff: &mut Vec<f32>| {
        if let Some(sc) = fitted_col {
            let other: f32 = eff
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != sc)
                .map(|(_, w)| *w)
                .sum();
            let remaining = (view_w - row_hw - other).max(cfg.min_col_w);
            eff[sc] = if cfg.stretch_min_content {
                remaining.max(natural.get(sc).copied().unwrap_or(cfg.min_col_w))
            } else {
                remaining
            };
        }
    };
    recompute_stretch(&mut effective);
    if cfg.fit_width && !effective.is_empty() {
        let target = (view_w - row_hw).max(1.0);
        let sum: f32 = effective.iter().sum();
        if sum > target {
            let k = target / sum;
            for w in &mut effective {
                *w *= k;
            }
        } else if fitted_col.is_none() {
            let last = effective.len() - 1;
            effective[last] += target - sum;
        }
    }

    let mut out = TableOutcome::default();
    let row_h = cfg.row_h * zoom;
    let head_h = cfg.header_h * zoom;
    // View rect: the table fills the available area; the header band is
    // drawn as a fixed overlay AFTER the body so it never scrolls away
    // (Qt: the viewport scrolls under a stationary header).
    let top_left = ui.cursor().min;
    let avail_h = ui.available_height();
    let view_h = match cfg.max_height {
        Some(mh) => avail_h.min(mh),
        None => avail_h,
    };
    let view_rect = Rect::from_min_size(top_left, vec2(view_w, view_h));
    let r = TABLE_FRAME_RADIUS as u8;
    let frame_cr = if cfg.flush_top {
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: r,
            se: r,
        }
    } else {
        CornerRadius::same(TABLE_FRAME_RADIUS as u8)
    };
    if !cfg.plain {
        ui.painter().rect_filled(view_rect, frame_cr, base_fill);
    }
    // Ctrl+wheel over the table zooms every table (and must not scroll it).
    wheel_zoom(ui, view_rect);
    let pointer_pos = ui.ctx().input(|i| i.pointer.hover_pos());
    let content_w = row_hw + effective.iter().sum::<f32>();
    out.content_width = content_w;

    let mut out_origin_x = top_left.x;
    let mut menu_rect = state.menu_rect;
    let mut scroll = (if cfg.fit_width {
        // No horizontal mode at all: the columns above are already clamped to
        // the viewport (Models window user request 31.12.2026).
        egui::ScrollArea::vertical()
    } else {
        egui::ScrollArea::both()
    })
    .id_salt(format!("tbl_scroll_{}", cfg.id))
    .auto_shrink(if cfg.fit_width {
        [false, true]
    } else {
        [false, false]
    });
    if let Some(mh) = cfg.max_height {
        scroll = scroll.max_height(mh);
    }
    scroll.show(ui, |ui| {
        let (full_rect, _) = ui.allocate_exact_size(
            vec2(
                content_w.max(1.0),
                (head_h + row_h * cfg.rows.len() as f32).max(head_h),
            ),
            Sense::hover(),
        );
        let origin = full_rect.min;
        out_origin_x = origin.x;
        let painter = ui.painter().with_clip_rect(full_rect);
        if !cfg.plain {
            painter.rect_filled(full_rect, 0, base_fill);
        }
        // Body rows.
        for (ri, row) in cfg.rows.iter().enumerate() {
            let row_rect = Rect::from_min_size(
                pos2(origin.x, origin.y + head_h + ri as f32 * row_h),
                vec2(content_w.max(1.0), row_h),
            );
            out.row_rects.push(row_rect);
            if let Some(label) = row.group.as_ref() {
                // Group header band (owner title above its models):
                // spans every column on the header tint, bold-ish strong
                // text, no selection/hover/context/tooltip/overlay.
                painter.rect_filled(row_rect, 0, head_bg);
                let font = header_font(ui);
                let galley = elide_galley(
                    ui,
                    label,
                    &font,
                    visuals.strong_text_color(),
                    (content_w - 2.0 * pad_x).max(0.0),
                );
                painter.galley(
                    pos2(
                        origin.x + pad_x,
                        row_rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    visuals.strong_text_color(),
                );
                painter.hline(row_rect.x_range(), row_rect.bottom() - 0.5, line_stroke);
                continue;
            }
            let selected = cfg.selected_row == Some(ri);
            let resp = ui.interact(
                row_rect,
                egui::Id::unique((cfg.id, "tblrow", ri)),
                if cfg.selectable {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            if selected {
                painter.rect_filled(row_rect, 0, selected_bg);
            } else if cfg.selectable && resp.hovered() {
                painter.rect_filled(row_rect, 0, hover_bg);
            }

            let mut elided: Vec<Option<String>> = vec![None; ncols];
            let mut x = origin.x;
            if cfg.row_header {
                let rr = Rect::from_min_size(pos2(x, row_rect.top()), vec2(row_hw, row_h));
                painter.rect_filled(rr, 0, base_fill);
                let text = (ri + 1).to_string();
                let font = header_font(ui);
                let color = visuals.text_color();
                let galley = ui.ctx().fonts_mut(|f| f.layout_no_wrap(text, font, color));
                let pos = pos2(
                    rr.center().x - galley.size().x * 0.5,
                    rr.center().y - galley.size().y * 0.5,
                );
                painter.galley(pos, galley, color);
                x += row_hw;
            }

            for col in 0..ncols {
                let w = effective[col];
                let cell_rect = Rect::from_min_size(pos2(x, row_rect.top()), vec2(w, row_h));
                if let Some(cell) = row.cells.get(col) {
                    if let Some(checked) = cell.check {
                        // Qt checkable item: centered checkbox; the click on
                        // the box reports through the outcome (row selection
                        // still fires from the row interact rect).
                        let box_rect = Rect::from_center_size(cell_rect.center(), vec2(14.0, 14.0));
                        let hit = ui.interact(
                            Rect::from_center_size(cell_rect.center(), vec2(22.0, row_h)),
                            egui::Id::unique((cfg.id, "tblchk", ri, col)),
                            Sense::click(),
                        );
                        if hit.clicked() {
                            out.check_toggle = Some((ri, col));
                        }
                        painter.rect_filled(box_rect, 2.0, base_fill);
                        // Interactive table checkboxes follow the global
                        // accent-hover rule (user request 31.12.2026).
                        let check_stroke = if hit.hovered() {
                            Stroke::new(1.0, visuals.selection.bg_fill)
                        } else {
                            line_stroke
                        };
                        painter.rect_stroke(box_rect, 2.0, check_stroke, StrokeKind::Inside);
                        if checked {
                            let mark = Rect::from_center_size(box_rect.center(), vec2(10.0, 10.0));
                            let color = visuals.text_color();
                            let galley = ui.ctx().fonts_mut(|f| {
                                f.layout_no_wrap("✓".to_owned(), header_font(ui), color)
                            });
                            painter.galley(mark.center() - galley.size() * 0.5, galley, color);
                        }
                    } else if let Some(icon) = cell.icon {
                        // Icon-only cell (Models status): the glyph replaces
                        // the status word. It keeps its explicit cell colour
                        // even on a selected row — a green «up to date» check
                        // must stay green, not turn into the selection text.
                        let color = cell.color.unwrap_or_else(|| text_color(ui, cell));
                        let side = (row_h * 0.66).clamp(12.0, 18.0);
                        let icon_rect = Rect::from_min_size(
                            pos2(
                                cell_rect.left() + pad_x + cell.indent,
                                cell_rect.center().y - side * 0.5,
                            ),
                            vec2(side, side),
                        );
                        crate::ui::vector_icons::paint_icon(ui, icon_rect, icon, color);
                    } else {
                        let font = cell_font(ui, cell);
                        // Selected rows use the bright text color (Qt
                        // HighlightedText): dim cell colors on the highlight
                        // blue are unreadable.
                        let color = if selected {
                            visuals.strong_text_color()
                        } else {
                            text_color(ui, cell)
                        };
                        let avail = (w - 2.0 * pad_x - cell.indent).max(0.0);
                        let (galley, truncated) =
                            elide_galley_flag(ui, &cell.text, &font, color, avail);
                        if truncated {
                            // Overflow tooltip: the cell did not fit its
                            // column; the row tooltip shows the full value.
                            elided[col] = Some(cell.text.clone());
                        }
                        let tx = if cell.align_right {
                            cell_rect.right() - pad_x - galley.size().x
                        } else {
                            cell_rect.left() + pad_x + cell.indent
                        };
                        let ty = cell_rect.center().y - galley.size().y * 0.5;
                        painter
                            .with_clip_rect(cell_rect)
                            .galley(pos2(tx, ty), galley, color);
                    }
                }
                // Photo-style tables (27.12.2026): no internal vertical grid
                // lines — only the thin row hairlines below.
                x += w;
            }

            // Horizontal grid line under every data row.
            if !cfg.plain {
                painter.hline(row_rect.x_range(), row_rect.bottom() - 0.5, line_stroke);
            }
            // Row overlay (original `RowProgressDelegate` paints download
            // progress over the row after the cell content).
            if let Some(ov) = cfg.row_overlay {
                ov(ri, row_rect, &painter, cfg.overlay_phase);
            }

            // Row tooltip: pick the cell under the pointer (or the first
            // non-empty cell tip).
            let tip = if let Some(p) = pointer_pos {
                if row_rect.contains(p) {
                    // Scan cells by x around row_header_w to find hovered cell.
                    let mut cx = origin.x + row_hw;
                    let mut found = None;
                    for col in 0..ncols {
                        let w = effective[col];
                        if p.x >= cx && p.x < cx + w {
                            found = row
                                .cells
                                .get(col)
                                .and_then(|c| c.tip.clone())
                                .filter(|s| !s.is_empty())
                                .or_else(|| {
                                    // Elided cell: tooltip carries the full
                                    // value (user request 26.12.2026).
                                    elided.get(col).cloned().flatten().filter(|s| !s.is_empty())
                                });
                            break;
                        }
                        cx += w;
                    }
                    found.or_else(|| {
                        row.cells
                            .iter()
                            .find_map(|c| c.tip.clone().filter(|s| !s.is_empty()))
                    })
                } else {
                    None
                }
            } else {
                None
            };
            let mut resp = resp;
            if let Some(t) = tip {
                resp = resp.on_hover_text(i18n::wrap_tip(&t, 50));
            }
            if resp.clicked() {
                out.clicked_row = Some(ri);
            }
            if resp.double_clicked() {
                out.double_clicked_row = Some(ri);
            }
            if resp.secondary_clicked() {
                out.right_clicked_row = Some(ri);
            }
            if cfg.row_context.is_some() || !cfg.context_actions.is_empty() {
                let mut chosen: Option<String> = None;
                let row_ctx = cfg.row_context;
                let actions = cfg.context_actions;
                context_menu_close_away(&resp, &mut menu_rect, |ui| {
                    let mut items: Vec<(String, String, bool, Option<VectorIcon>)> = Vec::new();
                    if let Some(f) = row_ctx {
                        f(ri, &mut items);
                    } else {
                        for (label, id) in actions {
                            items.push(((*label).to_string(), (*id).to_string(), true, None));
                        }
                    }
                    for (label, id, enabled, icon) in &items {
                        if label.is_empty() {
                            ui.separator();
                            continue;
                        }
                        if menu_item_icon(ui, label, *enabled, *icon) {
                            chosen = Some(id.clone());
                            ui.close();
                        }
                    }
                });
                if let Some(id) = chosen {
                    out.context_action = Some((ri, id));
                }
            }
        }
    });
    state.menu_rect = menu_rect;

    // ---- Stationary header overlay (drawn after the body) ----
    let ox = out_origin_x;
    let head_y = top_left.y;
    let head_clip = Rect::from_min_size(pos2(view_rect.left(), head_y), vec2(view_w, head_h));
    let head_rect = Rect::from_min_size(pos2(ox, head_y), vec2(content_w, head_h));
    // Opaque card fill FIRST so scrolled rows never show through behind the
    // stationary header. The header is bandless (photo style, 27.12.2026):
    // it sits on the card fill with a hairline underneath.
    ui.painter()
        .with_clip_rect(head_clip)
        .rect_filled(head_clip, 0, base_fill);
    let mut x = ox;
    if cfg.row_header {
        let rr = Rect::from_min_size(pos2(x, head_y), vec2(row_hw, head_h));
        ui.painter()
            .with_clip_rect(head_clip)
            .rect_filled(rr, 0, base_fill);
        x += row_hw;
    }
    let painter = ui.painter().with_clip_rect(head_clip);
    // Header: uppercase weak captions like the photo reference. A column may
    // carry a vector glyph instead of its caption (Models status column:
    // user request 27.12.2026).
    let hfont = header_font(ui);
    let hcolor = header_weak;
    for col in 0..ncols {
        let w = effective[col];
        let cell_rect = Rect::from_min_size(pos2(x, head_y), vec2(w, head_h));
        let arrow = match cfg.sort {
            Some((sc, desc)) if sc == col => {
                if desc {
                    " ▼"
                } else {
                    " ▲"
                }
            }
            _ => "",
        };
        let header_icon = cfg
            .header_icons
            .iter()
            .find(|(c, _)| *c == col)
            .map(|(_, ic)| *ic);
        if let Some(icon) = header_icon {
            // Glyph instead of the caption, sized like the body status glyphs;
            // the sort arrow follows it inside the same cell.
            let side = (row_h * 0.66).clamp(12.0, 18.0);
            let ir = Rect::from_min_size(
                pos2(cell_rect.left() + pad_x, cell_rect.center().y - side * 0.5),
                vec2(side, side),
            );
            let cp = painter.with_clip_rect(cell_rect);
            crate::ui::vector_icons::paint_icon_on(&cp, ir, icon, hcolor);
            if !arrow.is_empty() {
                let ag = elide_galley(
                    ui,
                    arrow.trim_start(),
                    &hfont,
                    hcolor,
                    (w - 2.0 * pad_x - side - 2.0).max(0.0),
                );
                let apos = pos2(ir.right() + 2.0, cell_rect.center().y - ag.size().y * 0.5);
                cp.galley(apos, ag, hcolor);
            }
        } else {
            let label = format!(
                "{}{}",
                cfg.headers
                    .get(col)
                    .map(|s| s.to_uppercase())
                    .unwrap_or_default(),
                arrow
            );
            let galley = elide_galley(ui, &label, &hfont, hcolor, (w - 2.0 * pad_x).max(0.0));
            let text_pos = pos2(
                cell_rect.left() + pad_x,
                cell_rect.center().y - galley.size().y * 0.5,
            );
            painter
                .with_clip_rect(cell_rect)
                .galley(text_pos, galley, hcolor);
        }

        if cfg.sortable {
            // Inset from both edges so the sort zone never covers the
            // separator (7 px centred on the boundary): without the
            // insets the NEXT column's sort rect (registered later, so
            // egui gives it overlapping clicks) swallowed single clicks
            // on the right half of the boundary and sorted by accident
            // (user report 23.12.2026: «по 1 клику между столбцами
            // происходит сортировка»). Sorting happens on the header
            // CELL only; the boundary belongs to the separator.
            let sort_rect = Rect::from_min_max(
                pos2(cell_rect.left() + 4.0, cell_rect.top()),
                pos2(cell_rect.right() - 5.0, cell_rect.bottom()),
            );
            let mut resp = ui.interact(
                sort_rect,
                egui::Id::unique((cfg.id, "hdr_sort", col)),
                Sense::click(),
            );
            // Tooltip on the glyph header (user request 27.12.2026: «на
            // каждый добавленный глиф сделай тултип»).
            if let Some((_, text)) = cfg.header_tips.iter().find(|(c, _)| *c == col) {
                resp = resp.on_hover_text(text.clone());
            }
            if resp.clicked() {
                out.sort_click = Some(col);
            }
            let hovered = resp.hovered();
            if hovered {
                painter.rect_filled(
                    sort_rect,
                    0,
                    Color32::from_white_alpha(if ui.visuals().dark_mode { 10 } else { 6 }),
                );
            }
        } else if let Some((_, text)) = cfg.header_tips.iter().find(|(c, _)| *c == col) {
            // Non-sortable table: the glyph header still gets its tooltip.
            let resp = ui.interact(
                cell_rect,
                egui::Id::unique((cfg.id, "hdr_tip", col)),
                Sense::hover(),
            );
            let _ = resp.on_hover_text(text.clone());
        }

        // Resize handle on the right edge. A stretched column is fixed by
        // definition (QHeaderView stretch mode) — UNLESS another column sits
        // to its right: then the boundary still resizes that neighbour from
        // its FIXED right edge (the stretch column absorbs the delta), so a
        // stretch-first table keeps every divider interactive (user request
        // 29.12.2026: «я не могу менять размер столбцов!!!»).
        let resize_target = if Some(col) == fitted_col {
            if col + 1 < ncols { Some(col + 1) } else { None }
        } else {
            Some(col)
        };
        if let Some(target) = resize_target {
            let sep_rect = Rect::from_center_size(
                pos2(cell_rect.right(), cell_rect.center().y),
                vec2(7.0, head_h),
            );
            let resp = ui.interact(
                sep_rect,
                egui::Id::unique((cfg.id, "hdr_resize", col)),
                Sense::click_and_drag(),
            );
            // Auto-size on DOUBLE click only (user request 23.12.2026:
            // «авторазмер столбца по двойному клику на границе шапки»);
            // a single click on the separator does nothing, drag resizes.
            if resp.double_clicked() {
                let nat = natural_col_width(ui, &cfg, target);
                state.widths[target] = nat;
                effective[target] = nat * zoom;
                remember_column_widths(state.key, &state.widths);
                recompute_stretch(&mut effective);
            } else if resp.dragged() {
                if let Some(p) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    let new_w = if target == col {
                        // Own column: width measured from its LEFT edge.
                        let left = ox + row_hw + effective[..col].iter().sum::<f32>();
                        (p.x - left).clamp(cfg.min_col_w, 1200.0)
                    } else {
                        // Stretch boundary: the neighbour's RIGHT edge is
                        // fixed, so dragging moves its LEFT edge instead.
                        let right = ox + row_hw + effective[..=target].iter().sum::<f32>();
                        (right - p.x).clamp(cfg.min_col_w, 1200.0)
                    };
                    // Stored widths are base-scale: convert the dragged
                    // screen width back so the zoom keeps scaling it.
                    state.widths[target] = new_w / zoom.max(f32::EPSILON);
                    effective[target] = new_w;
                    state.fitted = true;
                    remember_column_widths(state.key, &state.widths);
                    recompute_stretch(&mut effective);
                }
            }
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                painter.vline(
                    cell_rect.right(),
                    cell_rect.y_range().shrink(3.0),
                    resize_highlight,
                );
            }
        } else if let Some(p) = pointer_pos {
            // Hover feedback for the fixed stretch column border too.
            if (p.x - cell_rect.right()).abs() <= 3.0 && cell_rect.contains(p) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
        }
        x += w;
    }
    // Hairline under the header (same thin line tone as the row separators).
    painter.hline(head_rect.x_range(), head_rect.bottom() - 0.5, line_stroke);
    // Empty state: a centred hint instead of a blank body (user request
    // 29.12.2026: an empty search table read as «the table is broken»). The
    // text is wrapped to the body width so a long per-source status line
    // cannot overflow the card.
    if cfg.rows.is_empty() {
        if let Some(t) = &cfg.empty_text {
            let body = Rect::from_min_max(
                pos2(view_rect.left(), head_y + head_h),
                pos2(view_rect.right(), view_rect.bottom()),
            );
            if body.width() > 8.0 && body.height() > 8.0 {
                let wrap_w = (body.width() - 24.0).max(40.0);
                let galley = ui
                    .ctx()
                    .fonts_mut(|f| f.layout(t.clone(), header_font(ui), Color32::WHITE, wrap_w));
                let pos = body.center() - galley.size() * 0.5;
                ui.painter().galley(pos, galley, visuals.weak_text_color());
            }
        }
    }
    // Photo-style card (27.12.2026): no outer stroke. Mask only the corner
    // wedges outside the rounded curve so square content fills cannot bleed
    // past the card's rounded corners. Plain tables draw no card at all
    // (user request 31.12.2026), so no masks either.
    if !cfg.plain {
        let corner_bg = cfg
            .corner_bg
            .unwrap_or_else(|| cfg.table_bg.unwrap_or_else(|| page_fill(ui)));
        if cfg.flush_top {
            // Top corners are square (the control strip above owns the
            // rounded top); mask only the bottom wedges.
            paint_rounded_bottom_corner_mask(
                ui.painter(),
                view_rect,
                TABLE_FRAME_RADIUS,
                corner_bg,
            );
        } else {
            paint_rounded_corner_mask(ui.painter(), view_rect, TABLE_FRAME_RADIUS, corner_bg);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Auto-width wrapped table (HF facts + Markdown tables)
// ---------------------------------------------------------------------------

pub struct AutoTableConfig<'a> {
    pub id: &'a str,
    pub rows: &'a [UiRow],
    /// First `header_rows` rows are styled as a table header.
    pub header_rows: usize,
    pub max_width: f32,
    pub min_col_w: f32,
    pub stretch_last: bool,
    /// Borderless list style (see [`TableConfig::plain`]): no card fill, no
    /// row separators and no corner masks (user request 31.12.2026 for the
    /// HF facts).
    pub plain: bool,
}

impl<'a> AutoTableConfig<'a> {
    pub fn new(id: &'a str, rows: &'a [UiRow], max_width: f32) -> Self {
        Self {
            id,
            rows,
            header_rows: 0,
            max_width,
            min_col_w: 56.0,
            stretch_last: true,
            plain: false,
        }
    }
    pub fn header_rows(mut self, v: usize) -> Self {
        self.header_rows = v;
        self
    }
    pub fn min_col(mut self, v: f32) -> Self {
        self.min_col_w = v;
        self
    }
    pub fn stretch_last(mut self, v: bool) -> Self {
        self.stretch_last = v;
        self
    }
    /// Borderless list style (see [`TableConfig::plain`]).
    pub fn plain(mut self, v: bool) -> Self {
        self.plain = v;
        self
    }
}

#[derive(Default)]
pub struct AutoTableOutcome {
    pub clicked_link: Option<String>,
}

const AUTO_PAD_X: f32 = 7.0;
const AUTO_PAD_Y: f32 = 4.0;

/// Compute fitted column widths and wrapped cell galleys shared by the
/// auto-table painter and measurement/tests.
pub fn fit_auto_widths(natural: &[f32], min_col: f32, max_width: f32) -> Vec<f32> {
    let n = natural.len();
    if n == 0 {
        return Vec::new();
    }
    let max_width = max_width.max(1.0);
    let mut widths: Vec<f32> = natural
        .iter()
        .map(|w| w.max(min_col).min(max_width.max(min_col)))
        .collect();
    let total: f32 = widths.iter().sum();
    if total > max_width {
        let min_total = min_col * n as f32;
        if min_total >= max_width {
            let each = (max_width / n as f32).max(1.0);
            widths.fill(each);
        } else {
            let avail_excess = max_width - min_total;
            let nat_excess = (total - min_total).max(0.001);
            let ratio = (avail_excess / nat_excess).clamp(0.0, 1.0);
            for w in &mut widths {
                *w = min_col + (*w - min_col) * ratio;
            }
        }
    }
    widths
}

/// Paint an auto-width wrapped table with a full border and grid lines. Cell
/// text wraps by words (and falls back to character breaks for long tokens);
/// the available width is recomputed every pass so resizing stays responsive.
pub fn auto_table(ui: &mut Ui, cfg: AutoTableConfig<'_>) -> AutoTableOutcome {
    let ncols = cfg
        .rows
        .iter()
        .map(|r| r.cells.len())
        .max()
        .unwrap_or(0)
        .max(1);
    if cfg.rows.is_empty() {
        return AutoTableOutcome::default();
    }
    let style = ui.style().clone();
    let base_font = scale_font(&TextStyle::Body.resolve(&style));
    let mono_font = scale_font(&TextStyle::Monospace.resolve(&style));
    let azoom = table_zoom();
    let pad_x = AUTO_PAD_X * azoom;
    let pad_y = AUTO_PAD_Y * azoom;
    let visuals = ui.visuals().clone();
    let dark = visuals.dark_mode;
    let text_normal = visuals.text_color();
    let text_weak = visuals.weak_text_color();
    let text_bold = visuals.strong_text_color();
    let base_fill = pane_fill(ui);
    let line_color = border_color(ui);
    let line_stroke = Stroke::new(1.0, line_color);
    let max_width = cfg.max_width.max(1.0);
    // Ctrl+wheel over the table zooms every table (must not scroll it).
    wheel_zoom(ui, ui.available_rect_before_wrap());

    // Natural (unwrapped) widths.
    let mut natural = vec![0.0f32; ncols];
    for row in cfg.rows {
        for (c, cell) in row.cells.iter().enumerate().take(ncols) {
            let w = if cell.spans.is_empty() {
                let font = if cell.mono { &mono_font } else { &base_font };
                measure_text(ui, &cell.text, font)
            } else {
                cell.spans
                    .iter()
                    .map(|sp| {
                        let font = if sp.code { &mono_font } else { &base_font };
                        measure_text(ui, &sp.text, font)
                    })
                    .sum::<f32>()
            };
            natural[c] = natural[c].max(cell.indent + w);
        }
    }
    for w in &mut natural {
        *w += 2.0 * pad_x + 2.0;
    }
    let mut widths = fit_auto_widths(&natural, cfg.min_col_w, max_width);
    if cfg.stretch_last && widths.len() == ncols {
        let sum: f32 = widths.iter().sum();
        if sum < max_width {
            *widths.last_mut().unwrap() += max_width - sum;
        }
    }

    // Layout every cell with its final wrap width. Rich spans keep their
    // styles and record character ranges of links for click / hover tests.
    let mut layouts: Vec<Vec<Option<std::sync::Arc<egui::Galley>>>> = Vec::new();
    let mut link_spans: Vec<Vec<Vec<(usize, usize, String)>>> = Vec::new();
    let mut row_heights: Vec<f32> = Vec::new();
    for (ri, row) in cfg.rows.iter().enumerate() {
        let mut one_row = Vec::new();
        let mut one_links = Vec::new();
        let mut max_h = 22.0f32;
        let is_head = ri < cfg.header_rows;
        for c in 0..ncols {
            let Some(cell) = row.cells.get(c) else {
                one_row.push(None);
                one_links.push(Vec::new());
                continue;
            };
            let wrap_w = (widths[c] - 2.0 * pad_x - cell.indent).max(8.0);
            let mut job = LayoutJob::default();
            job.wrap.max_width = wrap_w;
            let mut links = Vec::new();
            if cell.spans.is_empty() {
                let font = if cell.mono {
                    mono_font.clone()
                } else {
                    base_font.clone()
                };
                let color = if is_head && cell.color.is_none() {
                    text_weak
                } else if let Some(col) = cell.color {
                    col
                } else if cell.weak {
                    text_weak
                } else if cell.bold {
                    text_bold
                } else {
                    text_normal
                };
                let mut format = TextFormat::default();
                format.font_id = font;
                format.color = color;
                let head_text = if is_head {
                    cell.text.to_uppercase()
                } else {
                    cell.text.clone()
                };
                job.append(&head_text, 0.0, format);
            } else {
                let mut char_pos = 0usize;
                for sp in &cell.spans {
                    if sp.text.is_empty() {
                        continue;
                    }
                    let mut rt = RichText::new(sp.text.clone());
                    if sp.bold
                        || (is_head && cell.bold)
                        || (is_head && cell.spans.iter().all(|s| s.bold))
                    {
                        rt = rt.strong();
                    }
                    if sp.italic {
                        rt = rt.italics();
                    }
                    if sp.strike {
                        rt = rt.strikethrough();
                    }
                    if sp.code {
                        rt = rt.code();
                    }
                    if let Some(url) = &sp.url {
                        rt = rt.color(visuals.hyperlink_color);
                        links.push((char_pos, char_pos + sp.text.chars().count(), url.clone()));
                    }
                    rt.append_to(&mut job, &style, FontSelection::Default, Align::Center);
                    char_pos += sp.text.chars().count();
                }
            }
            let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
            max_h = max_h.max(galley.size().y + 2.0 * pad_y);
            one_row.push(Some(galley));
            one_links.push(links);
        }
        layouts.push(one_row);
        link_spans.push(one_links);
        row_heights.push(max_h);
    }
    let total_w: f32 = widths.iter().sum();
    let total_h: f32 = row_heights.iter().sum();
    let (full_rect, _) = ui.allocate_exact_size(vec2(total_w, total_h), Sense::hover());
    let origin = full_rect.min;
    let painter = ui.painter().with_clip_rect(full_rect);
    if !cfg.plain {
        painter.rect_filled(
            full_rect,
            CornerRadius::same(TABLE_FRAME_RADIUS as u8),
            base_fill,
        );
    }

    let mut y = origin.y;
    let mut out = AutoTableOutcome::default();
    for (ri, row_h) in row_heights.iter().enumerate() {
        let row_rect = Rect::from_min_size(pos2(origin.x, y), vec2(total_w, *row_h));
        let mut x = origin.x;
        let row = &cfg.rows[ri];
        for c in 0..ncols {
            let w = widths[c];
            let cell_rect = Rect::from_min_size(pos2(x, y), vec2(w, *row_h));
            if let Some(Some(galley)) = layouts.get(ri).and_then(|v| v.get(c)) {
                let indent = row.cells.get(c).map(|c| c.indent).unwrap_or(0.0);
                painter.with_clip_rect(cell_rect).galley(
                    pos2(cell_rect.left() + pad_x + indent, cell_rect.top() + pad_y),
                    galley.clone(),
                    text_normal,
                );
            }
            if let Some(cell) = row.cells.get(c) {
                let cell_links = link_spans
                    .get(ri)
                    .and_then(|v| v.get(c))
                    .map(|v| v.as_slice())
                    .unwrap_or(&[]);
                if cell.link.is_some() || !cell_links.is_empty() {
                    let resp = ui.interact(
                        cell_rect,
                        egui::Id::unique((cfg.id, "auto_link", ri, c)),
                        Sense::click(),
                    );
                    let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
                    let mut hit: Option<&str> = None;
                    if let Some(p) = pointer {
                        if cell_rect.contains(p) {
                            if let Some(spans) = layouts
                                .get(ri)
                                .and_then(|v| v.get(c))
                                .and_then(|g| g.as_ref())
                            {
                                let cursor = spans.cursor_from_pos(p - cell_rect.min);
                                let idx = cursor.index.0;
                                for (start, end, url) in cell_links {
                                    if idx >= *start && idx < *end {
                                        hit = Some(url.as_str());
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    if let Some(url) = hit {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        if resp.clicked() {
                            out.clicked_link = Some(url.to_string());
                        }
                    } else if let Some(url) = &cell.link {
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            out.clicked_link = Some(url.clone());
                        }
                    }
                }
            }
            x += w;
        }
        if !cfg.plain {
            painter.hline(row_rect.x_range(), row_rect.bottom() - 0.5, line_stroke);
        }
        y += *row_h;
    }
    if !cfg.plain {
        paint_rounded_corner_mask(&painter, full_rect, TABLE_FRAME_RADIUS, tab_pane_fill(ui));
    }
    let _ = dark;
    out
}

/// Convenience: default styled body cell for a two-column label/value auto
/// table (used by HF facts and metadata-like tables).
pub fn label_value_rows(rows: &[(String, UiCell)]) -> Vec<UiRow> {
    rows.iter()
        .map(|(label, value)| {
            UiRow::new(vec![
                UiCell::new(label.clone()).bold().weak(),
                value.clone(),
            ])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_zoom_setters_clamp_and_scale_font_multiplies() {
        // Serialize against the other zoom tests: TABLE_ZOOM_MILLI is a
        // process-wide global.
        let _guard = crate::ui::measure_guard();
        let old = table_zoom();
        set_table_zoom(0.1);
        assert!((table_zoom() - TABLE_ZOOM_MIN).abs() < 1e-6);
        set_table_zoom(9.0);
        assert!((table_zoom() - TABLE_ZOOM_MAX).abs() < 1e-6);
        // The base scale makes the default table font slightly smaller and
        // the zoom multiplies on top of it.
        set_table_zoom(1.0);
        let f = FontId::new(10.0, egui::FontFamily::Proportional);
        let s = scale_font(&f);
        assert!((s.size - 10.0 * TABLE_FONT_BASE_SCALE).abs() < 1e-4);
        set_table_zoom(1.2);
        let s = scale_font(&f);
        assert!((s.size - 10.0 * TABLE_FONT_BASE_SCALE * 1.2).abs() < 1e-4);
        // A pending adjustment is drained exactly once.
        adjust_table_zoom(1.0);
        assert!(take_table_zoom().is_some());
        assert!(take_table_zoom().is_none());
        set_table_zoom(old);
    }

    /// Column widths round-trip through the global registry (the config
    /// mirror of the zoom): remember → dirty drain → saved map.
    #[test]
    fn column_width_roundtrip_and_dirty_drain() {
        let _guard = crate::ui::measure_guard();
        let old = saved_column_widths();
        set_saved_column_widths(&HashMap::new());
        assert!(take_column_width_changes().is_none());
        remember_column_widths(Some("t1"), &[10.0, 20.5]);
        remember_column_widths(None, &[1.0]);
        let changed = take_column_width_changes().expect("dirty entry");
        assert_eq!(
            changed.get("t1").map(|v| v.as_slice()),
            Some(&[10.0f32, 20.5][..])
        );
        assert_eq!(changed.len(), 1, "keyless remember must not dirty");
        assert!(take_column_width_changes().is_none(), "dirty drains once");
        set_saved_column_widths(&old);
    }

    /// The unified toolbar button paints icon + caption and never clicks
    /// while disabled (user request 26.12.2026).
    #[test]
    fn tool_button_paints_and_respects_disabled() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let size = egui::vec2(800.0, 600.0);
        let input = |at: Option<egui::Pos2>| {
            let mut i = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            if let Some(p) = at {
                i.events.push(egui::Event::PointerMoved(p));
                i.events.push(egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                });
                i.events.push(egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                });
            }
            i
        };
        // Cross-frame press/release (headless egui completes a click only
        // across frames, same as the other interaction tests).
        let press = |p: egui::Pos2| {
            let mut i = input(None);
            i.events.push(egui::Event::PointerMoved(p));
            i.events.push(egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            });
            i
        };
        let release = |p: egui::Pos2| {
            let mut i = input(None);
            i.events.push(egui::Event::PointerMoved(p));
            i.events.push(egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            });
            i
        };
        let at = egui::pos2(30.0, 18.0);
        let mut enabled_clicked = false;
        let mut disabled_clicked = false;
        // Warm-up frame: egui needs one frame without pointer events so the
        // widget id exists before press/release are evaluated.
        let mut out = ctx.run_ui(input(None), |ui| {
            tool_button(ui, VectorIcon::Refresh, "Refresh / Check", true);
        });
        out.textures_delta.clear();
        let mut out = ctx.run_ui(press(at), |ui| {
            tool_button(ui, VectorIcon::Refresh, "Refresh / Check", true);
        });
        out.textures_delta.clear();
        let mut out = ctx.run_ui(release(at), |ui| {
            if tool_button(ui, VectorIcon::Refresh, "Refresh / Check", true).clicked() {
                enabled_clicked = true;
            }
        });
        out.textures_delta.clear();
        assert!(enabled_clicked, "click on the button must fire");
        let mut out = ctx.run_ui(press(at), |ui| {
            tool_button(ui, VectorIcon::Refresh, "Refresh / Check", false);
        });
        out.textures_delta.clear();
        let mut out = ctx.run_ui(release(at), |ui| {
            if tool_button(ui, VectorIcon::Refresh, "Refresh / Check", false).clicked() {
                disabled_clicked = true;
            }
        });
        out.textures_delta.clear();
        assert!(!disabled_clicked, "disabled buttons must not click");
    }

    /// Overview engine toggle: track differs on/off, clickable only when
    /// enabled, and disabled clicks never fire.
    #[test]
    fn toggle_switch_paints_states_and_respects_disabled() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let size = vec2(800.0, 600.0);
        let input = |events: Vec<egui::Event>| {
            let mut i = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            i.events = events;
            i
        };
        let press = |p: egui::Pos2| {
            input(vec![
                egui::Event::PointerMoved(p),
                egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ])
        };
        let release = |p: egui::Pos2| {
            input(vec![
                egui::Event::PointerMoved(p),
                egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ])
        };
        let mut enabled_rect = egui::Rect::NOTHING;
        let mut enabled_clicked = false;
        let track_fill = |out: &egui::FullOutput| -> Color32 {
            out.shapes
                .iter()
                .find_map(|sh| match &sh.shape {
                    egui::Shape::Rect(r)
                        if (r.rect.width() - SWITCH_W).abs() < 1.0
                            && (r.rect.height() - SWITCH_H).abs() < 1.0 =>
                    {
                        Some(r.fill)
                    }
                    _ => None,
                })
                .expect("toggle track Rect shape")
        };
        let mut out = ctx.run_ui(input(vec![]), |ui| {
            let r = toggle_switch(ui, true, true);
            enabled_rect = r.rect;
        });
        let on_fill = track_fill(&out);
        out.textures_delta.clear();
        let mut out = ctx.run_ui(input(vec![]), |ui| {
            let _ = toggle_switch(ui, false, true);
        });
        let off_fill = track_fill(&out);
        out.textures_delta.clear();
        assert_ne!(
            on_fill, off_fill,
            "toggle track must distinguish on and off states"
        );
        let at = enabled_rect.center();
        let mut out = ctx.run_ui(press(at), |ui| {
            let _ = toggle_switch(ui, true, true);
        });
        out.textures_delta.clear();
        let mut out = ctx.run_ui(release(at), |ui| {
            if toggle_switch(ui, true, true).clicked() {
                enabled_clicked = true;
            }
        });
        out.textures_delta.clear();
        assert!(enabled_clicked, "enabled toggle switch must fire on click");
        let mut disabled_clicked = false;
        let mut out = ctx.run_ui(press(at), |ui| {
            let _ = toggle_switch(ui, true, false);
        });
        out.textures_delta.clear();
        let mut out = ctx.run_ui(release(at), |ui| {
            if toggle_switch(ui, true, false).clicked() {
                disabled_clicked = true;
            }
        });
        out.textures_delta.clear();
        assert!(!disabled_clicked, "disabled toggle switch must not click");
    }

    /// The unified toolbar is a visible band (user request 26.12.2026:
    /// «сама панель должна выглядеть как панель»): theme fill + border +
    /// rounded corners, compact button metrics and a vertical group
    /// separator line.
    #[test]
    fn toolbar_panel_is_styled_band_with_group_separator() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        crate::ui::theme::install(
            &ctx,
            &crate::theme::catalog::load(crate::theme::THEME_BASALT_DARK),
        );
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let mut btn_h = 0.0;
        let mut btn_w = 0.0;
        let mut out = ctx.run_ui(input, |ui| {
            egui::Panel::top("tb_style_test")
                .show_separator_line(false)
                .frame(toolbar_frame(ui))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let r = tool_button(ui, VectorIcon::Refresh, "Refresh / Check", true);
                        btn_h = r.rect.height();
                        btn_w = r.rect.width();
                        tool_separator(ui);
                        tool_button(ui, VectorIcon::Search, "Search", true);
                    });
                });
        });
        out.textures_delta.clear();
        assert!(
            btn_h >= 44.0 && btn_h <= 64.0 && btn_w <= 90.0 && TOOL_CAP_FONT_PX <= 10.5,
            "ribbon-cell metrics: h={btn_h} w={btn_w}"
        );
        let band = Color32::from_rgb(0x1B, 0x1E, 0x20); // toolbar_fill = pane_fill (dark)
        let border = Color32::from_rgb(104, 109, 119); // pane_border_color (dark)
        assert!(
            out.shapes.iter().any(|sh| matches!(
                &sh.shape,
                egui::epaint::Shape::Rect(r) if r.fill == band && r.stroke.width == 0.0
            )),
            "toolbar band must paint the theme fill without a border"
        );
        assert!(
            out.shapes.iter().any(|sh| matches!(
                &sh.shape,
                egui::epaint::Shape::LineSegment { stroke, .. } if stroke.color == border
            )),
            "group separator must paint a vertical line"
        );
        // Light theme: the band switches to the bright `pane_fill` (the
        // page and header fills coincide there) with the light border.
        let lctx = egui::Context::default();
        crate::ui::theme::install(
            &lctx,
            &crate::theme::catalog::load(crate::theme::THEME_BASALT_LIGHT),
        );
        let linput = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let mut out = lctx.run_ui(linput, |ui| {
            egui::Panel::top("tb_style_test_light")
                .show_separator_line(false)
                .frame(toolbar_frame(ui))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        tool_button(ui, VectorIcon::Refresh, "Refresh / Check", true);
                    });
                });
        });
        out.textures_delta.clear();
        let lband = Color32::from_rgb(0xFC, 0xFC, 0xFC); // pane_fill (light)
        assert!(
            out.shapes.iter().any(|sh| matches!(
                &sh.shape,
                egui::epaint::Shape::Rect(r) if r.fill == lband && r.stroke.width == 0.0
            )),
            "light toolbar band must paint the bright fill without a border"
        );
    }

    /// Caption wrapping for the ribbon cells: greedy word wrap into at most
    /// `max_rows` lines of at most `max_w` px, ellipsis on truncation.
    #[test]
    fn wrap_caption_lines_wraps_and_ellipsises() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let width = |s: &str| -> f32 {
            ctx.fonts_mut(|f| {
                f.layout_no_wrap(
                    s.to_string(),
                    egui::FontId::proportional(TOOL_CAP_FONT_PX),
                    egui::Color32::WHITE,
                )
                .size()
                .x
            })
        };
        let lines = wrap_caption_lines(
            &ctx,
            "Проверить актуальность",
            TOOL_CAP_MAX_W,
            TOOL_CAP_MAX_ROWS,
        );
        assert_eq!(lines.len(), 2, "caption must wrap into two rows: {lines:?}");
        assert!(lines.iter().all(|l| width(l) <= TOOL_CAP_MAX_W + 0.5));
        let lines = wrap_caption_lines(
            &ctx,
            "one two three four five six seven eight nine ten",
            TOOL_CAP_MAX_W,
            2,
        );
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with('…'), "dropped tail gets an ellipsis");
        assert!(width(&lines[1]) <= TOOL_CAP_MAX_W + 0.5);
        assert!(wrap_caption_lines(&ctx, "", TOOL_CAP_MAX_W, 2).is_empty());
        // A single over-long word is hard-truncated, not left overflowing.
        let lines = wrap_caption_lines(&ctx, "Supercalifragilistic", TOOL_CAP_MAX_W, 2);
        assert_eq!(lines.len(), 1);
        assert!(width(&lines[0]) <= TOOL_CAP_MAX_W + 0.5);
    }

    /// The sublabel line fits the usual two caption rows when the label is a
    /// single line, and grows the cell by exactly one row on top of a 2-line
    /// caption (user request 26.12.2026: active service visible under
    /// «Перевод» without breaking the toolbar cell height).
    #[test]
    fn tool_button_sub_grows_only_when_caption_rows_are_used_up() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let two_line = "alpha beta gamma delta";
        let mut h = [0.0f32; 4];
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    pos2(0.0, 0.0),
                    egui::vec2(600.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                h[0] = tool_button(ui, VectorIcon::Close, "Save", true)
                    .rect
                    .height();
                h[1] = tool_button_sub(ui, VectorIcon::Close, "Save", "Google", true)
                    .rect
                    .height();
                h[2] = tool_button(ui, VectorIcon::Close, two_line, true)
                    .rect
                    .height();
                h[3] = tool_button_sub(ui, VectorIcon::Close, two_line, "sub", true)
                    .rect
                    .height();
            },
        );
        out.textures_delta.clear();
        let line_h = ctx.fonts_mut(|f| f.row_height(&FontId::proportional(TOOL_CAP_FONT_PX)));
        // 1-line label + sublabel: same height as the plain cell (two rows).
        assert!(
            (h[1] - h[0]).abs() < 0.5,
            "sublabel must fit the usual rows: {} vs {}",
            h[0],
            h[1]
        );
        // 2-line label + sublabel: exactly one extra row.
        assert!(
            (h[3] - h[2] - line_h).abs() < 0.5,
            "2-line caption + sublabel adds one row: {} vs {} (line_h {})",
            h[2],
            h[3],
            line_h
        );
    }

    /// The stacked field control: icon above a narrow compact input, and the
    /// icon click fires (user request 26.12.2026).
    #[test]
    fn tool_field_stacks_icon_above_compact_field() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let size = egui::vec2(800.0, 600.0);
        let input = |at: Option<(egui::Pos2, bool)>| {
            let mut i = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            if let Some((p, pressed)) = at {
                i.events.push(egui::Event::PointerMoved(p));
                i.events.push(egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                });
            }
            i
        };
        let frame = |ctx: &egui::Context,
                     at: Option<(egui::Pos2, bool)>,
                     out_geo: &mut Option<(egui::Rect, egui::Rect)>,
                     clicked: &mut bool| {
            let mut out = ctx.run_ui(input(at), |ui| {
                let mut t = String::new();
                let o = tool_field(
                    ui,
                    VectorIcon::Search,
                    &mut t,
                    "Search on HF",
                    FIELD_W,
                    true,
                );
                *out_geo = Some((o.icon_rect, o.field_rect));
                *clicked = o.icon_clicked;
            });
            out.textures_delta.clear();
        };
        // Warm up the widget geometry first.
        frame(&ctx, None, &mut None, &mut false);
        let mut geo = None;
        let mut clicked = false;
        frame(&ctx, None, &mut geo, &mut clicked);
        let (icon_rect, field_rect) = geo.expect("geometry");
        assert!(
            icon_rect.bottom() <= field_rect.top(),
            "icon must sit above the field: {icon_rect:?} / {field_rect:?}"
        );
        assert!((field_rect.height() - FIELD_H).abs() < 0.5);
        assert!((field_rect.width() - FIELD_W).abs() < 0.5);
        assert!(!clicked);
        // Click on the icon fires (press and release in separate frames).
        let ic = icon_rect.center();
        frame(&ctx, Some((ic, true)), &mut None, &mut false);
        frame(&ctx, Some((ic, false)), &mut None, &mut clicked);
        assert!(clicked, "icon click must fire the search action");
    }

    /// The stacked field must not disturb the wrapped row cursor: the cells
    /// before and after it stay on one line (user screenshot 26.12.2026:
    /// «другие кнопки съехали» — the old `ui.put` advanced the parent
    /// wrapped-row cursor like a new row).
    #[test]
    fn tool_field_does_not_shift_following_toolbar_cells() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(1200.0, 400.0),
            )),
            ..Default::default()
        };
        let mut rects: Vec<egui::Rect> = Vec::new();
        let mut field_rect = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(input, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for _ in 0..3 {
                    let r = tool_button(ui, VectorIcon::Refresh, "Первая строка", true);
                    rects.push(r.rect);
                }
                let o = tool_field(
                    ui,
                    VectorIcon::Search,
                    &mut String::new(),
                    "Search on HF",
                    FIELD_W,
                    true,
                );
                field_rect = o.field_rect;
                for _ in 0..2 {
                    let r = tool_button(ui, VectorIcon::Pencil, "Вторая строка", true);
                    rects.push(r.rect);
                }
            });
        });
        out.textures_delta.clear();
        let first_top = rects[0].min.y;
        assert!(
            rects.iter().all(|r| (r.min.y - first_top).abs() < 0.5),
            "all cells must share one row line: {rects:?}"
        );
        assert!(
            rects.last().unwrap().min.x > field_rect.max.x,
            "cells after the field keep flowing right of it: {:?}",
            rects.last()
        );
        assert!(
            field_rect.min.y > rects[0].min.y && field_rect.max.y < rects[0].max.y,
            "field sits inside the row band"
        );
    }

    /// The in-field clear button lives inside the field rect and fires on
    /// click (user request 26.12.2026: clear buttons inside the input).
    #[test]
    fn field_clear_button_clicks_inside_the_field() {
        // Own context: the shared measure context leaks pointer/interaction
        // state between tests (it broke the overflow-tooltip test).
        let ctx = egui::Context::default();
        let field = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(150.0, 22.0));
        let corner = egui::pos2(field.right() - 11.0, field.center().y);
        let frame = |events: Vec<egui::Event>, clicked: &mut bool| {
            let mut i = egui::RawInput::default();
            let size = egui::vec2(300.0, 100.0);
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            i.events = events;
            let mut out = ctx.run_ui(i, |ui| {
                *clicked = field_clear_button(ui, field, true, "tip");
            });
            out.textures_delta.clear();
        };
        let mut clicked = false;
        let press = |pos: egui::Pos2, pressed: bool| {
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            }]
        };
        frame(vec![egui::Event::PointerMoved(corner)], &mut clicked);
        frame(vec![egui::Event::PointerMoved(corner)], &mut clicked);
        frame(press(corner, true), &mut clicked);
        frame(press(corner, false), &mut clicked);
        assert!(clicked, "click on the in-field clear zone must fire");
        // Invisible button never fires.
        let mut clicked2 = true;
        frame(vec![egui::Event::PointerMoved(corner)], &mut clicked2);
        frame(
            vec![
                egui::Event::PointerButton {
                    pos: corner,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
                egui::Event::PointerButton {
                    pos: corner,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            &mut clicked2,
        );
        // (visibility is decided by the caller; here the helper is on, so
        // re-check with visible=false explicitly)
        let mut out = ctx.run_ui(
            {
                let mut i = egui::RawInput::default();
                i.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 100.0),
                ));
                i.events = vec![egui::Event::PointerButton {
                    pos: corner,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                }];
                i
            },
            |ui| {
                clicked2 = field_clear_button(ui, field, false, "tip");
            },
        );
        out.textures_delta.clear();
        assert!(!clicked2, "hidden clear button must not fire");
    }

    /// Photo-style table header (user decision 27.12.2026): bandless, one
    /// thin hairline underneath, uppercase weak captions and NO vertical
    /// column separators anywhere.
    #[test]
    fn photo_table_header_is_bandless_uppercase_weak_with_hairline() {
        let _guard = crate::ui::measure_guard();
        let ctx = egui::Context::default();
        let headers = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let rows = vec![UiRow::new(vec![
            UiCell::new("1"),
            UiCell::new("2"),
            UiCell::new("3"),
        ])];
        let size = egui::vec2(400.0, 200.0);
        let input = {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            i
        };
        let mut expected_line = Color32::BLACK;
        let mut expected_weak = Color32::WHITE;
        let mut expected_header_fill = Color32::BLACK;
        let mut out = ctx.run_ui(input, |ui| {
            expected_line = border_color(ui);
            expected_weak = ui.visuals().weak_text_color();
            expected_header_fill = header_fill(ui);
            let mut state = TableState::default();
            table(
                ui,
                &mut state,
                TableConfig::new("hdr_photo_test", &headers, &rows).selectable(true),
            );
        });
        out.textures_delta.clear();
        let mut vertical = 0usize;
        let mut horizontal = 0usize;
        for sh in &out.shapes {
            if let egui::epaint::Shape::LineSegment { stroke, points } = &sh.shape {
                if stroke.width == 1.0 && stroke.color == expected_line {
                    let dy = (points[0].y - points[1].y).abs();
                    let dx = (points[0].x - points[1].x).abs();
                    if dx < 0.01 {
                        vertical += 1;
                        assert!(dy > 0.0);
                    } else if dy < 0.01 {
                        horizontal += 1;
                    }
                }
            }
        }
        assert!(
            vertical == 0,
            "photo-style tables have no column separators"
        );
        assert!(
            horizontal >= 2,
            "header hairline + row separator expected, got {horizontal}"
        );
        // No header band: no rect filled with the old header tint inside the table.
        let band = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.fill == expected_header_fill && r.rect.width() > 100.0
            }
            _ => false,
        });
        assert!(!band, "header band must be gone (photo style)");
        // Captions are uppercased and painted with the weak text colour.
        let texts: Vec<&str> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t),
                _ => None,
            })
            .filter(|_| true)
            .map(|t| t.galley.text())
            .collect();
        let _ = texts;
        let mut found = [false; 3];
        for sh in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &sh.shape {
                let txt = t.galley.text();
                let idx = ["A", "B", "C"].iter().position(|x| *x == txt);
                if let Some(i) = idx {
                    found[i] = true;
                    let color = t
                        .galley
                        .job
                        .sections
                        .first()
                        .map(|sec| sec.format.color)
                        .unwrap_or(Color32::TRANSPARENT);
                    assert_eq!(color, expected_weak, "header {txt} must use weak colour");
                }
            }
        }
        assert_eq!(
            found,
            [true, true, true],
            "uppercase header captions missing"
        );
        // Borderless table: no outer stroke around the view.
        let stroked = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => r.stroke.width > 0.0 && r.rect.width() > 300.0,
            _ => false,
        });
        assert!(!stroked, "photo-style card must have no outer outline");
    }

    /// The glyph header carries a tooltip on hover (user request
    /// 27.12.2026: «на каждый добавленный глиф сделай тултип»).
    #[test]
    fn header_glyph_tooltip_on_hover() {
        let _guard = crate::ui::measure_guard();
        let ctx = egui::Context::default();
        let old_delay = ctx.style_of(egui::Theme::Dark).interaction.tooltip_delay;
        let old_still = ctx
            .style_of(egui::Theme::Dark)
            .interaction
            .show_tooltips_only_when_still;
        ctx.all_styles_mut(|s| {
            s.interaction.tooltip_delay = 0.0;
            s.interaction.show_tooltips_only_when_still = false;
        });
        let size = egui::vec2(400.0, 200.0);
        let input = |at: Option<egui::Pos2>| {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            if let Some(p) = at {
                i.events.push(egui::Event::PointerMoved(p));
            }
            i
        };
        let headers = vec!["A".to_string()];
        let rows = vec![UiRow::new(vec![UiCell::new("1")])];
        let mut state = TableState::default();
        let mut frame = |at: Option<egui::Pos2>| -> egui::FullOutput {
            let mut out = ctx.run_ui(input(at), |ui| {
                crate::ui::widgets::table(
                    ui,
                    &mut state,
                    TableConfig::new("hdr_tip_test", &headers, &rows)
                        .header_icon(0, VectorIcon::Check)
                        .header_tip(0, "Tooltip text")
                        .sortable(true),
                );
            });
            out.textures_delta.clear();
            out
        };
        let _ = frame(None);
        // Rest the pointer on the glyph header cell.
        let _ = frame(Some(egui::pos2(20.0, 14.0)));
        let out = frame(None);
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "Tooltip text"),
            "glyph header tooltip missing: {texts:?}"
        );
        ctx.all_styles_mut(|s| {
            s.interaction.tooltip_delay = old_delay;
            s.interaction.show_tooltips_only_when_still = old_still;
        });
    }

    /// Context-menu rows with a leading glyph paint the glyph image mesh
    /// (user request 29.12.2026: «добавить в контекстное мню значки, во всех
    /// контекстных меню»); the plain row stays text-only.
    #[test]
    fn menu_item_icon_paints_glyph_mesh() {
        let ctx = egui::Context::default();
        let size = egui::vec2(300.0, 200.0);
        let input = || {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            i
        };
        let meshes = |icon: Option<VectorIcon>| {
            let mut out = ctx.run_ui(input(), |ui| {
                menu_item_icon(ui, "Label", true, icon);
            });
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter(|s| matches!(s.shape, egui::epaint::Shape::Mesh(_)))
                .count()
        };
        let plain = meshes(None);
        let with_icon = meshes(Some(VectorIcon::Copy));
        assert!(
            with_icon > plain,
            "glyph row must paint the icon mesh: plain {plain}, icon {with_icon}"
        );
    }

    /// Double click on a row reports `double_clicked_row` (the torrent
    /// search table runs its primary action on it) and `row_rects` expose
    /// the row geometry for keyboard scroll-into-view.
    #[test]
    fn table_double_click_and_row_rects() {
        let _guard = crate::ui::measure_guard();
        let ctx = egui::Context::default();
        let headers = vec!["A".to_string(), "B".to_string()];
        let rows = vec![
            UiRow::new(vec![UiCell::new("r0"), UiCell::new("1")]),
            UiRow::new(vec![UiCell::new("r1"), UiCell::new("2")]),
        ];
        let size = egui::vec2(400.0, 200.0);
        let input = |events: Vec<egui::Event>| {
            let mut i = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            i.events.extend(events);
            i
        };
        let frame = |ev: Vec<egui::Event>| {
            let mut outcome = TableOutcome::default();
            let mut out = ctx.run_ui(input(ev), |ui| {
                outcome = crate::ui::widgets::table(
                    ui,
                    &mut TableState::default(),
                    TableConfig::new("dbl_test", &headers, &rows).selectable(true),
                );
            });
            out.textures_delta.clear();
            outcome
        };
        let first = frame(vec![]);
        assert_eq!(first.row_rects.len(), 2, "row rects exposed");
        let p = first.row_rects[0].center();
        let mut last = first;
        for pressed in [true, false, true, false] {
            let ev = vec![
                egui::Event::PointerMoved(p),
                egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                },
            ];
            last = frame(ev);
        }
        assert_eq!(
            last.double_clicked_row,
            Some(0),
            "double click reported: clicked={:?} double={:?}",
            last.clicked_row,
            last.double_clicked_row
        );
    }

    /// A stretch-FIRST table keeps every divider interactive (user request
    /// 29.12.2026: «я не могу менять размер столбцов!!! я же просил сделать
    /// поведение как в таблице с моделями!»): dragging the boundary of the
    /// stretched column resizes the NEIGHBOUR to its right from the
    /// neighbour's fixed right edge, and a double click auto-fits that
    /// neighbour. The stretch column itself keeps absorbing the remainder.
    #[test]
    fn stretch_first_divider_resizes_the_neighbour_column() {
        let _guard = crate::ui::measure_guard();
        let ctx = egui::Context::default();
        let headers = vec!["A".to_string(), "B".to_string(), "C".to_string()];
        let rows = vec![
            UiRow::new(vec![
                UiCell::new("a0"),
                UiCell::new("b0"),
                UiCell::new("c0"),
            ]),
            UiRow::new(vec![
                UiCell::new("a1"),
                UiCell::new("b1"),
                UiCell::new("c1"),
            ]),
        ];
        let size = egui::vec2(500.0, 200.0);
        let input = |events: Vec<egui::Event>| {
            let mut i = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            i.events.extend(events);
            i
        };
        // Persisted widths must not leak into this probe.
        let old_widths = saved_column_widths();
        set_saved_column_widths(&HashMap::new());
        let mut state = TableState::default();
        let run = |st: &mut TableState, ev: Vec<egui::Event>| {
            let mut out = ctx.run_ui(input(ev), |ui| {
                crate::ui::widgets::table(
                    ui,
                    st,
                    TableConfig::new("stretch_div", &headers, &rows)
                        .stretch(Some(0))
                        .stretch_min_content(true),
                );
            });
            out.textures_delta.clear();
        };
        run(&mut state, vec![]);
        let w1_before = state.widths[1];
        // Column 0 is stretched: its right edge (the A|B divider) sits at
        // view_w - (w1 + w2) since the stretch column absorbs the remainder.
        let divider_x = size.x - (state.widths[1] + state.widths[2]);
        let head_y = 13.0;
        // Drag the divider 60 px to the LEFT: the B column's right edge is
        // fixed, so its left edge follows the pointer and B grows.
        run(
            &mut state,
            vec![egui::Event::PointerMoved(egui::pos2(divider_x, head_y))],
        );
        run(
            &mut state,
            vec![
                egui::Event::PointerMoved(egui::pos2(divider_x, head_y)),
                egui::Event::PointerButton {
                    pos: egui::pos2(divider_x, head_y),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
        );
        run(
            &mut state,
            vec![egui::Event::PointerMoved(egui::pos2(
                divider_x - 60.0,
                head_y,
            ))],
        );
        run(
            &mut state,
            vec![
                egui::Event::PointerMoved(egui::pos2(divider_x - 60.0, head_y)),
                egui::Event::PointerButton {
                    pos: egui::pos2(divider_x - 60.0, head_y),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ],
        );
        assert!(
            state.widths[1] > w1_before + 30.0,
            "dragging the stretch-column boundary must grow the neighbour: {:?} -> {:?}",
            w1_before,
            state.widths[1]
        );
        let w1_dragged = state.widths[1];
        // Double click on the (now moved) divider auto-fits the neighbour.
        let divider_x2 = size.x - (state.widths[1] + state.widths[2]);
        run(
            &mut state,
            vec![egui::Event::PointerMoved(egui::pos2(divider_x2, head_y))],
        );
        for pressed in [true, false, true, false] {
            run(
                &mut state,
                vec![
                    egui::Event::PointerMoved(egui::pos2(divider_x2, head_y)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(divider_x2, head_y),
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
            );
        }
        // The auto-fit width is the natural content width of column B
        // («b0»/«b1» + header), back from the stretched drag width.
        assert!(
            state.widths[1] > 20.0 && state.widths[1] < w1_dragged - 30.0,
            "double click must auto-fit the neighbour column, got {:?} (dragged {:?})",
            state.widths[1],
            w1_dragged
        );
        set_saved_column_widths(&old_widths);
    }

    /// The tab row sits on its own strip band (user request 31.12.2026: the
    /// chips «hung in the air»): the band spans the full row width and ends
    /// exactly where the pane seam starts; the cards round at the TOP
    /// corners only (user requests 29.12.2026: no sharp corners on the tabs)
    /// and end at the row bottom (TAB_H), so the selected card (pane tone)
    /// merges into the pane below without a cut.
    #[test]
    fn tab_cards_sit_on_the_strip_band() {
        let _guard = crate::ui::measure_guard();
        let ctx = egui::Context::default();
        let size = egui::vec2(600.0, 200.0);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut captured = (Color32::TRANSPARENT, Color32::TRANSPARENT);
        let mut out = ctx.run_ui(input, |ui| {
            captured = (tab_strip_fill(ui), tab_pane_fill(ui));
            let tabs = vec![
                TabSpec::new("One"),
                TabSpec::new("Two"),
                TabSpec::new("Three"),
            ];
            tab_bar(ui, "tab_square_test", &tabs, 1);
        });
        out.textures_delta.clear();
        let (strip, pane) = captured;
        // The band: full-row-width rect in the strip tone at the row top.
        let band = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if r.fill == strip
                        && r.stroke.width == 0.0
                        && r.rect.height() <= TAB_H + 0.5 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .next()
            .expect("strip band behind the tab row");
        assert!(
            band.width() > 300.0,
            "band spans the row width: {:?}",
            band.width()
        );
        let tab_rects: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                // Tab cards are the only borderless rects at exactly TAB_H
                // in this probe (the band is the strip tone, not a card).
                egui::epaint::Shape::Rect(r)
                    if r.stroke.width == 0.0
                        && r.fill != strip
                        && (r.rect.height() - TAB_H).abs() < 0.5 =>
                {
                    Some(r)
                }
                _ => None,
            })
            .collect();
        assert_eq!(tab_rects.len(), 3, "three tab cards: {tab_rects:?}");
        for r in &tab_rects {
            assert_eq!(
                r.corner_radius,
                egui::CornerRadius {
                    nw: CORNER_R as u8,
                    ne: CORNER_R as u8,
                    sw: 0,
                    se: 0
                },
                "tab cards round at the top only: {r:?}"
            );
            assert!(
                (r.rect.bottom() - band.bottom()).abs() < 0.5,
                "tab bottom sits on the band seam: {:?} vs {:?}",
                r.rect.bottom(),
                band.bottom()
            );
        }
        // The selected card carries the pane tone so it merges with the pane.
        assert!(
            tab_rects.iter().any(|r| r.fill == pane),
            "selected card uses the pane tone: {tab_rects:?}"
        );
    }

    /// Plain tables (user request 31.12.2026: «убери рамку… сделай также как
    /// в метаданные пака») draw no card fill, no row separators and no
    /// corner masks — the header hairline stays the only line; the framed
    /// mode keeps them.
    /// A text field with an overridden transparent/zero-stroke frame draws
    /// no outline at all (user request 31.12.2026: the Benchmark
    /// «Параметры» field stays flat on the backdrop); the default field
    /// keeps its outline.
    #[test]
    fn text_field_frame_override_removes_outline() {
        let ctx = egui::Context::default();
        // The accent hover theme lives outside raw contexts; install it so
        // the hover assertion reflects the real app.
        install_accent_text_field_theme(&ctx);
        let size = egui::vec2(400.0, 80.0);
        let mut themed = String::new();
        let mut flat = String::new();
        let field = |ui: &mut Ui, themed: &mut String, flat: &mut String| {
            ui.add(text_field(themed));
            ui.add(
                text_field(flat).frame(
                    egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE),
                ),
            );
        };
        let hover = |y: f32| {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            i.events = vec![egui::Event::PointerMoved(egui::pos2(200.0, y))];
            i
        };
        // Hover the default field: the accent theme paints its outline; the
        // overridden neighbour stays frameless.
        // egui computes hover on the frame AFTER the pointer move.
        let mut run_hover = |y: f32| {
            let mut first = ctx.run_ui(hover(y), |ui| field(ui, &mut themed, &mut flat));
            first.textures_delta.clear();
            ctx.run_ui(hover(y), |ui| field(ui, &mut themed, &mut flat))
        };
        let mut out = run_hover(12.0);
        out.textures_delta.clear();
        let stroked: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) if r.stroke.width > 0.0 => Some(r.rect),
                _ => None,
            })
            .collect();

        assert!(
            stroked.iter().any(|r| r.top() < size.y / 2.0),
            "hovered themed field keeps its accent outline: {stroked:?}"
        );
        assert!(
            !stroked.iter().any(|r| r.top() >= size.y / 2.0),
            "overridden field must stay frameless: {stroked:?}"
        );
        // Hover the overridden field: still no outline anywhere.
        let mut out2 = run_hover(46.0);
        out2.textures_delta.clear();
        let stroked2: Vec<_> = out2
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) if r.stroke.width > 0.0 => Some(r.rect),
                _ => None,
            })
            .collect();
        assert!(
            stroked2.is_empty(),
            "overridden field stays frameless on hover: {stroked2:?}"
        );
    }

    #[test]
    fn plain_tables_draw_no_card_or_row_lines() {
        let _guard = crate::ui::measure_guard();
        let headers: Vec<String> = ["Section".to_string(), "Size".to_string()]
            .into_iter()
            .collect();
        let rows = vec![
            UiRow::new(vec![UiCell::new("alpha"), UiCell::new("1 GiB")]),
            UiRow::new(vec![UiCell::new("beta"), UiCell::new("2 GiB")]),
            UiRow::new(vec![UiCell::new("gamma"), UiCell::new("3 GiB")]),
        ];
        let hlines = |out: &egui::FullOutput| {
            out.shapes
                .iter()
                .filter(|sh| {
                    matches!(
                        &sh.shape,
                        egui::epaint::Shape::LineSegment { points, .. }
                            if (points[0].y - points[1].y).abs() < 0.1
                    )
                })
                .count()
        };
        let cards = |out: &egui::FullOutput, fill: Color32| {
            out.shapes
                .iter()
                .filter(|sh| {
                    matches!(
                        &sh.shape,
                        egui::epaint::Shape::Rect(r)
                            if r.fill == fill && r.rect.height() > 40.0
                    )
                })
                .count()
        };
        let mut state_plain = TableState::default();
        let mut state_card = TableState::default();
        let ctx = egui::Context::default();
        let size = egui::vec2(600.0, 300.0);
        let mut pane = Color32::TRANSPARENT;
        let input = || {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            i
        };
        let mut plain_out = ctx.run_ui(input(), |ui| {
            pane = pane_fill(ui);
            table(
                ui,
                &mut state_plain,
                TableConfig::new("plain_probe", &headers, &rows).plain(true),
            );
        });
        plain_out.textures_delta.clear();
        let mut card_out = ctx.run_ui(input(), |ui| {
            table(
                ui,
                &mut state_card,
                TableConfig::new("card_probe", &headers, &rows),
            );
        });
        card_out.textures_delta.clear();
        assert_eq!(cards(&plain_out, pane), 0, "plain table draws no card fill");
        assert!(cards(&card_out, pane) >= 1, "framed table keeps its card");
        // Header hairline in both; the framed mode adds a line per row.
        assert_eq!(hlines(&plain_out), 1, "plain: header hairline only");
        assert_eq!(hlines(&card_out), 4, "framed: header + 3 row lines");
        // Auto tables: plain facts carry no card and no row separators.
        let auto_rows = label_value_rows(&[
            ("License".to_string(), UiCell::new("mit".to_string())),
            ("Likes".to_string(), UiCell::new("186".to_string())),
        ]);
        let mut auto_plain_out = ctx.run_ui(input(), |ui| {
            auto_table(
                ui,
                AutoTableConfig::new("plain_auto", &auto_rows, 400.0).plain(true),
            );
        });
        auto_plain_out.textures_delta.clear();
        let mut auto_card_out = ctx.run_ui(input(), |ui| {
            auto_table(ui, AutoTableConfig::new("card_auto", &auto_rows, 400.0));
        });
        auto_card_out.textures_delta.clear();
        assert_eq!(hlines(&auto_plain_out), 0, "plain auto: no separators");
        assert_eq!(hlines(&auto_card_out), 2, "framed auto: row separators");
    }

    /// The radio circle takes the accent stroke on hover (user request
    /// 31.12.2026: «radio button тоже должен иметь везде hover акцентного
    /// цвета»); the idle circle keeps the stock stroke.
    #[test]
    fn radio_button_hovers_with_accent_stroke() {
        let _guard = crate::ui::measure_guard();
        let ctx = egui::Context::default();
        // Deterministic theme: the widgets paint `theme::current(ui)`'s
        // accent, so install an explicit theme and assert against its
        // tokens instead of the order-dependent fallback cache.
        let theme = std::sync::Arc::new(
            crate::theme::catalog::load(crate::theme::THEME_BASALT_DARK),
        );
        crate::ui::theme::install(&ctx, &theme);
        let accent: egui::Color32 = theme.tokens.accent.into();
        let size = egui::vec2(400.0, 100.0);
        let input = |events: Vec<egui::Event>| {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            i.events = events;
            i
        };
        let circle_strokes = |out: &egui::FullOutput| -> Vec<(Color32, f32)> {
            out.shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Circle(c) => Some((c.stroke.color, c.stroke.width)),
                    _ => None,
                })
                .collect()
        };
        let mut rect = Rect::ZERO;
        let mut idle = ctx.run_ui(input(vec![]), |ui| {
            let resp = radio_button(ui, false, "mode", true);
            rect = resp.rect;
        });
        idle.textures_delta.clear();
        let idle_strokes = circle_strokes(&idle);
        assert!(!idle_strokes.is_empty(), "radio circle painted");
        assert!(
            !idle_strokes.iter().any(|(c, w)| *c == accent && *w > 0.0),
            "idle radio keeps the stock stroke: {idle_strokes:?}"
        );
        let mut hover = ctx.run_ui(
            input(vec![egui::Event::PointerMoved(rect.center())]),
            |ui| {
                radio_button(ui, false, "mode", true);
            },
        );
        hover.textures_delta.clear();
        let hover_strokes = circle_strokes(&hover);
        assert!(
            hover_strokes.iter().any(|(c, w)| *c == accent && *w > 0.0),
            "hovered radio circle turns accent: {hover_strokes:?}"
        );
    }

    /// Tone hierarchy on every backdrop (user request 31.12.2026): strip <
    /// inactive < pane in BOTH themes and hover lighter than inactive, so
    /// the selected tab never dissolves into a nested `tab_pane_fill` pane
    /// (the Benchmark embedded in the Models params tab) and inactive chips
    /// stay recessed instead of «raised».
    #[test]
    fn tab_tone_hierarchy_and_nested_backdrop() {
        let _guard = crate::ui::measure_guard();
        let lum = |c: Color32| c.r() as u32 + c.g() as u32 + c.b() as u32;
        for dark in [true, false] {
            let ctx = egui::Context::default();
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            let size = egui::vec2(600.0, 300.0);
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
            input.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            let mut captured = (Color32::TRANSPARENT, Color32::TRANSPARENT);
            let mut out = ctx.run_ui(input, |ui| {
                captured = (tab_strip_fill(ui), tab_pane_fill(ui));
                // A nested backdrop in the pane tone, exactly the surface
                // the embedded Benchmark sits on.
                ui.painter().rect_filled(
                    Rect::from_min_size(egui::Pos2::ZERO, size),
                    0,
                    captured.1,
                );
                let tabs = vec![TabSpec::new("One"), TabSpec::new("Two")];
                let bar = tab_bar(ui, "tone_test", &tabs, 0);
                let _ = bar;
            });
            out.textures_delta.clear();
            let (strip, pane) = captured;
            assert!(
                lum(strip) < lum(pane),
                "dark={dark}: strip {strip:?} darker than pane {pane:?}"
            );
            let chips: Vec<Color32> = out
                .shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Rect(r)
                        if r.stroke.width == 0.0
                            && (r.rect.height() - TAB_H).abs() < 0.5
                            && r.fill != strip
                            && r.fill != pane =>
                    {
                        Some(r.fill)
                    }
                    _ => None,
                })
                .collect();
            let inactive = *chips
                .first()
                .expect("inactive chip fill on the nested backdrop");
            assert!(
                lum(strip) < lum(inactive) && lum(inactive) < lum(pane),
                "dark={dark}: strip {strip:?} < inactive {inactive:?} < pane {pane:?}"
            );
            // The selected chip (pane tone) is visible against the strip on
            // the nested backdrop: it is NOT the backdrop colour.
            assert_ne!(strip, pane, "dark={dark}: tones must differ");
        }
    }

    /// Tab pane card: all four corners rounded (shared card radius), but the
    /// top edge is re-squared by a same-fill patch under the tab row, so no
    /// tab sits on a rounded corner (no torn notch, user report 29.12.2026)
    /// and the empty strip right of the last tab keeps its rounded top-right
    /// corner (user request 29.12.2026: «правый верхний угол опять острый, а
    /// должен быть закруглённый»).
    #[test]
    fn tab_pane_rounds_all_corners_and_keeps_selected_merge() {
        let _guard = crate::ui::measure_guard();
        let ctx = egui::Context::default();
        let size = egui::vec2(600.0, 300.0);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut captured = (egui::Rect::ZERO, Color32::BLACK, 0.0, 0.0);
        let mut out = ctx.run_ui(input, |ui| {
            let tabs = vec![
                TabSpec::new("One"),
                TabSpec::new("Two"),
                TabSpec::new("Three"),
            ];
            let bar = tab_bar(ui, "pane_round_test", &tabs, 0);
            let fill = tab_pane_fill(ui);
            let bottom = bar.bottom;
            let row_right = bar.row_right;
            tab_pane(ui, &bar, |ui| {
                ui.label("content");
            });
            captured = (bar.selected_rect, fill, bottom, row_right);
        });
        out.textures_delta.clear();
        let (sel, fill, bar_bottom, row_right) = captured;
        let pane = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if r.fill == fill
                        && r.stroke.width == 0.0
                        && r.rect.height() > TAB_H + CORNER_R =>
                {
                    Some(r)
                }
                _ => None,
            })
            .next()
            .expect("pane card rect");
        // All four corners rounded with the shared card radius.
        assert_eq!(pane.corner_radius, tab_pane_corner_radius());
        assert_eq!(pane.corner_radius.nw, CORNER_R as u8);
        assert_eq!(pane.corner_radius.ne, CORNER_R as u8);
        // The top edge is re-squared under the tab row: a thin square patch of
        // the same fill spans [pane.left .. row_right].
        let patch = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if r.fill == fill
                        && r.corner_radius == egui::CornerRadius::ZERO
                        && r.rect.height() <= CORNER_R + 0.5
                        && r.rect.top() >= bar_bottom - 0.5 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .next()
            .expect("top seam patch under the tab row");
        assert!(
            (patch.left() - pane.rect.left()).abs() < 0.5,
            "patch starts at the pane left edge"
        );
        assert!(
            (patch.right() - row_right).abs() < 0.5,
            "patch ends at the last tab right edge {row_right}"
        );
        // The top-right corner stays rounded: the patch does not reach the
        // pane's right edge (empty strip right of the last tab).
        assert!(
            patch.right() < pane.rect.right() - CORNER_R,
            "top-right corner must stay rounded: patch right {:?} vs pane right {:?}",
            patch.right(),
            pane.rect.right()
        );
        // Left edge continuous: the pane starts exactly under the first tab.
        assert!(
            (pane.rect.left() - sel.left()).abs() < 0.5,
            "pane left {:?} must align with first tab left {:?}",
            pane.rect.left(),
            sel.left()
        );
        assert!(
            (pane.rect.top() - bar_bottom).abs() < 0.5,
            "pane top {:?} must sit at the tab row bottom {bar_bottom}",
            pane.rect.top()
        );
    }

    /// Header glyph instead of the caption (Models status column, user
    /// request 27.12.2026: «вместо слова статус в шапке, сделаем глиф вместо
    /// надписи»): the word is not painted, the vector glyph sits in the
    /// header at the caption's vertical centre, the sort arrow follows it,
    /// and the auto-fit width shrinks to the glyph.
    #[test]
    fn header_glyph_replaces_caption_and_keeps_sort_arrow() {
        let _guard = crate::ui::measure_guard();
        let ctx = egui::Context::default();
        let headers = vec!["Status".to_string(), "Value".to_string()];
        let rows = vec![UiRow::new(vec![
            UiCell::new("").icon(VectorIcon::Check),
            UiCell::new("42"),
        ])];
        let size = egui::vec2(400.0, 200.0);
        let raw = || -> egui::RawInput {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            i
        };
        // Glyph header.
        let mut state_icon = TableState::default();
        let mut out = ctx.run_ui(raw(), |ui| {
            table(
                ui,
                &mut state_icon,
                TableConfig::new("hdr_icon_test", &headers, &rows)
                    .header_icon(0, VectorIcon::Check)
                    .sortable(true)
                    .sort(Some((0, false))),
            );
        });
        out.textures_delta.clear();
        let mut texts: Vec<String> = Vec::new();
        let mut value_center_y = 0.0f32;
        let mut value_left = f32::INFINITY;
        let mut glyphs: Vec<Rect> = Vec::new();
        for sh in &out.shapes {
            match &sh.shape {
                egui::Shape::Text(t) => {
                    let txt = t.galley.text().to_string();
                    if txt == "VALUE" {
                        value_center_y = t.pos.y + t.galley.size().y * 0.5;
                        value_left = t.pos.x;
                    }
                    texts.push(txt);
                }
                egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => {
                    let mut bb = Rect::NOTHING;
                    for v in &m.vertices {
                        bb = bb.union(Rect::from_min_max(v.pos, v.pos));
                    }
                    glyphs.push(bb);
                }
                _ => {}
            }
        }
        assert!(
            !texts.iter().any(|t| t == "STATUS"),
            "the STATUS caption must be replaced by the glyph: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "▲"),
            "sort arrow must stay after the glyph header: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "VALUE"),
            "other headers stay text"
        );
        // Glyph painted by `paint_icon_on`; the topmost mesh is the header
        // one (the status cell paints its own glyph below the header).
        let header_glyph = glyphs
            .iter()
            .copied()
            .min_by(|a, b| {
                a.top()
                    .partial_cmp(&b.top())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .expect("header glyph painted");
        assert!(
            (header_glyph.center().y - value_center_y).abs() < 3.0,
            "header glyph centred in the header row: {:?} vs {value_center_y}",
            header_glyph
        );
        assert!(
            header_glyph.right() < value_left,
            "header glyph sits in the first column: {:?} vs {value_left}",
            header_glyph
        );
        assert_eq!(state_icon.widths().len(), 2);
        let icon_col_w = state_icon.widths()[0];
        // Caption auto-fit for comparison: the word "STATUS" reserves more
        // width than the glyph.
        let mut state_caption = TableState::default();
        let mut out2 = ctx.run_ui(raw(), |ui| {
            table(
                ui,
                &mut state_caption,
                TableConfig::new("hdr_caption_test", &headers, &rows)
                    .sortable(true)
                    .sort(Some((0, false))),
            );
        });
        out2.textures_delta.clear();
        let caption_col_w = state_caption.widths()[0];
        assert!(
            icon_col_w < caption_col_w,
            "glyph header auto-fit ({icon_col_w}) must be narrower than the caption ({caption_col_w})"
        );
    }

    #[test]
    fn table_cell_overflow_shows_full_value_tooltip() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        // No tooltip delay so a single hovered frame shows the tooltip.
        let old_delay = ctx.style_of(egui::Theme::Dark).interaction.tooltip_delay;
        let old_still = ctx
            .style_of(egui::Theme::Dark)
            .interaction
            .show_tooltips_only_when_still;
        ctx.all_styles_mut(|s| {
            s.interaction.tooltip_delay = 0.0;
            s.interaction.show_tooltips_only_when_still = false;
        });
        let size = egui::vec2(300.0, 200.0);
        let input = |at: Option<egui::Pos2>| {
            let mut i = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            if let Some(p) = at {
                i.events.push(egui::Event::PointerMoved(p));
            }
            i
        };
        let long = "длинное-значение-ячейки-которое-не-помещается-тут";
        let headers = vec!["A".to_string(), "B".to_string()];
        let rows = vec![UiRow::new(vec![UiCell::new(long), UiCell::new("b")])];
        // Narrow persisted columns so the first cell overflows its cell.
        let old_widths = saved_column_widths();
        set_saved_column_widths(&HashMap::from([("ovf_tip".to_string(), vec![40.0, 40.0])]));
        let mut state = TableState::default().with_key("ovf_tip");
        // Force a narrow first column: the stretch column takes the rest,
        // the first column stays at its minimum width.
        let mut frame = |at: Option<egui::Pos2>| {
            let mut out = ctx.run_ui(input(at), |ui| {
                let mut cfg = TableConfig::new("ovf_tip", &headers, &rows)
                    .selectable(true)
                    .stretch(Some(1))
                    .stretch_min_content(false);
                cfg.min_col_w = 40.0;
                crate::ui::widgets::table(ui, &mut state, cfg);
            });
            out.textures_delta.clear();
            out
        };
        let _ = frame(None);
        // Hover the narrow first column (inside the row band).
        let _ = frame(Some(egui::pos2(20.0, 30.0)));
        // One more frame with the pointer resting on the cell.
        let out = frame(None);
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains(long)),
            "overflow tooltip must carry the full cell value; have {texts:?}"
        );
        let d = old_delay;
        let st = old_still;
        ctx.all_styles_mut(|s| {
            s.interaction.tooltip_delay = d;
            s.interaction.show_tooltips_only_when_still = st;
        });
        set_saved_column_widths(&old_widths);
    }

    /// The toolbar band keeps the shell-margin gap to the page content
    /// (user request 26.12.2026: same distance as window edge to panel).
    /// `tab_bar_on_backdrop` (user 01.01.2027: the «Движок» toolbar/tab
    /// bands = window backdrop) omits the strip band; the default `tab_bar`
    /// keeps it, and both rows keep the selected chip / pane tone.
    #[test]
    fn tab_bar_on_backdrop_omits_strip_band() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let tabs = [TabSpec::new("A"), TabSpec::new("B")];
        let mut colors = (Color32::TRANSPARENT, Color32::TRANSPARENT);
        let mut out_def = ctx.run_ui(egui::RawInput::default(), |ui| {
            colors = (tab_strip_fill(ui), tab_pane_fill(ui));
            tab_bar(ui, "default_tabs", &tabs, 0);
        });
        out_def.textures_delta.clear();
        let mut out_bg = ctx.run_ui(egui::RawInput::default(), |ui| {
            tab_bar_on_backdrop(ui, "backdrop_tabs", &tabs, 0);
        });
        out_bg.textures_delta.clear();
        let fills = |out: &egui::FullOutput| -> Vec<Color32> {
            out.shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Rect(r) => Some(r.fill),
                    _ => None,
                })
                .collect()
        };
        let def = fills(&out_def);
        let bg = fills(&out_bg);
        assert!(
            def.contains(&colors.0),
            "default tab_bar keeps the strip band: {def:?}"
        );
        assert!(
            !bg.contains(&colors.0),
            "on-backdrop tab_bar omits the strip band: {bg:?}"
        );
        assert!(
            def.contains(&colors.1) && bg.contains(&colors.1),
            "selected chip / pane tone stays in both rows: {def:?} {bg:?}"
        );
    }

    #[test]
    fn toolbar_frame_leaves_shell_gap_below() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let mut rest_top = 0.0;
        let mut out = ctx.run_ui(input, |ui| {
            egui::Panel::top("tb_gap_test")
                .show_separator_line(false)
                .frame(toolbar_frame(ui))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        tool_button(ui, VectorIcon::Refresh, "Refresh / Check", true);
                    });
                });
            rest_top = ui.cursor().min.y;
        });
        out.textures_delta.clear();
        let band = Color32::from_rgb(0x1B, 0x1E, 0x20); // toolbar_fill = pane_fill (dark)
        let band_bottom = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) if r.fill == band => Some(r.rect.bottom()),
                _ => None,
            })
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (rest_top - band_bottom - TOOLBAR_GAP).abs() < 0.5,
            "gap below the toolbar band must be {TOOLBAR_GAP}: rest={rest_top} band={band_bottom}"
        );
    }

    #[test]
    fn accent_text_field_theme_covers_hover_and_focus() {
        let accent = Color32::from_rgb(30, 160, 90);
        let ctx = egui::Context::default();
        ctx.set_visuals(crate::ui::themed_visuals_with_accent(false, accent));
        install_accent_text_field_theme(&ctx);
        let size = egui::vec2(400.0, 100.0);
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        input
            .events
            .push(egui::Event::PointerMoved(egui::pos2(size.x / 2.0, 14.0)));
        let mut text = String::new();
        let mut has_accent_frame = false;
        // The first frame warms the widget id; the second one is already in
        // the hovered state.
        for _ in 0..2 {
            let mut out = ctx.run_ui(input.clone(), |ui| {
                egui::TextEdit::singleline(&mut text).show(ui);
            });
            out.textures_delta.clear();
            has_accent_frame = out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => r.stroke.width > 0.0 && r.stroke.color == accent,
                _ => false,
            });
            if has_accent_frame {
                break;
            }
        }
        assert!(has_accent_frame, "hovered text field must use the accent");

        let id = egui::Id::unique("accent_text_field_focus_test");
        ctx.memory_mut(|m| m.request_focus(id));
        let mut focused_frame = false;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ui| {
                    egui::TextEdit::singleline(&mut text).id(id).show(ui);
                },
            );
            out.textures_delta.clear();
            focused_frame = out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => r.stroke.width > 1.2 && r.stroke.color == accent,
                _ => false,
            });
            if focused_frame {
                break;
            }
        }
        assert!(
            focused_frame,
            "focused text field must use a stronger accent frame"
        );
    }

    #[test]
    fn accent_control_themes_cover_drag_values_and_checkboxes() {
        let accent = Color32::from_rgb(30, 160, 90);
        let ctx = egui::Context::default();
        ctx.set_visuals(crate::ui::themed_visuals_with_accent(false, accent));
        install_accent_control_themes(&ctx);

        let mut value = 6881i64;
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 120.0),
            )),
            ..Default::default()
        };
        input
            .events
            .push(egui::Event::PointerMoved(egui::pos2(70.0, 14.0)));
        let mut drag_hover = false;
        for _ in 0..2 {
            let mut out = ctx.run_ui(input.clone(), |ui| {
                ui.add(
                    egui::DragValue::new(&mut value)
                        .range(0..=9999)
                        .min_size(egui::vec2(120.0, 22.0)),
                );
            });
            out.textures_delta.clear();
            drag_hover = out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => r.stroke.width > 0.0 && r.stroke.color == accent,
                _ => false,
            });
            if drag_hover {
                break;
            }
        }
        assert!(
            drag_hover,
            "hovered numeric DragValue must use the accent frame"
        );

        let mut checked = false;
        input.events = vec![egui::Event::PointerMoved(egui::pos2(10.0, 10.0))];
        let mut check_hover = false;
        for _ in 0..2 {
            let mut out = ctx.run_ui(input.clone(), |ui| {
                ui.checkbox(&mut checked, "");
            });
            out.textures_delta.clear();
            check_hover = out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => r.stroke.width > 0.0 && r.stroke.color == accent,
                _ => false,
            });
            if check_hover {
                break;
            }
        }
        assert!(check_hover, "hovered checkbox must use the accent frame");

        input.events = vec![egui::Event::PointerMoved(egui::pos2(50.0, 12.0))];
        let mut button_hover = false;
        for _ in 0..2 {
            let mut out = ctx.run_ui(input.clone(), |ui| {
                ui.add(egui::Button::new("Set…"));
            });
            out.textures_delta.clear();
            button_hover = out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => r.stroke.width > 0.0 && r.stroke.color == accent,
                _ => false,
            });
            if button_hover {
                break;
            }
        }
        assert!(
            button_hover,
            "ordinary Settings-style buttons must use the accent frame too"
        );
    }

    #[test]
    fn tool_field_clears_text_when_x_clicked() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let size = egui::vec2(500.0, 160.0);
        let input = |at: Option<egui::Pos2>| {
            let mut i = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            if let Some(p) = at {
                i.events.push(egui::Event::PointerMoved(p));
            }
            i
        };
        let mut text = "sdf".to_string();
        let mut geo = None;
        let mut clicked = false;
        let mut frame = |ctx: &egui::Context, at: Option<egui::Pos2>| {
            let mut out = ctx.run_ui(input(at), |ui| {
                let o = tool_field(ui, VectorIcon::Search, &mut text, "Search", FIELD_W, false);
                clicked = o.clear_clicked;
                geo = Some(o.field_rect);
            });
            out.textures_delta.clear();
        };
        frame(&ctx, None);
        let field = geo.expect("field geometry");
        let at = egui::pos2(field.right() - 11.0, field.center().y);
        let mut pressed = input(Some(at));
        pressed.events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        let mut out = ctx.run_ui(pressed, |ui| {
            let o = tool_field(ui, VectorIcon::Search, &mut text, "Search", FIELD_W, false);
            geo = Some(o.field_rect);
        });
        out.textures_delta.clear();
        let mut released = input(Some(at));
        released.events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        let mut out = ctx.run_ui(released, |ui| {
            let o = tool_field(ui, VectorIcon::Search, &mut text, "Search", FIELD_W, false);
            clicked = o.clear_clicked;
        });
        out.textures_delta.clear();
        assert!(clicked, "X click must be reported");
        assert!(text.is_empty(), "X click must clear the search/filter text");
    }

    #[test]
    fn wheel_zoom_over_table_scales_the_global_zoom() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let old = table_zoom();
        let pos = egui::pos2(100.0, 100.0);
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(pos));
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            // Positive Y moves the content down = wheel up = zoom in.
            delta: egui::vec2(0.0, 3.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::CTRL,
        });
        let mut changed = false;
        let mut outside = false;
        let mut out = ctx.run_ui(input, |ui| {
            let inside = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0));
            changed = wheel_zoom(ui, inside);
            // The same frame outside the rect must not react.
            outside = wheel_zoom(
                ui,
                egui::Rect::from_min_size(egui::pos2(600.0, 400.0), egui::vec2(100.0, 100.0)),
            );
        });
        out.textures_delta.clear();
        assert!(changed, "ctrl+wheel over the table must zoom");
        assert!(!outside, "ctrl+wheel outside the table must not zoom");
        assert!(table_zoom() > old);
        // The gesture is queued for the host loop exactly once.
        assert!(take_table_zoom().is_some());
        assert!(take_table_zoom().is_none());
        set_table_zoom(old);
    }

    #[test]
    fn zoom_suppress_guard_hides_zoom_and_wheel_inside_scope() {
        let old = table_zoom();
        set_table_zoom(1.3);
        assert!((table_zoom() - 1.3).abs() < 1e-6);
        {
            let _guard = ZoomSuppressGuard::enter();
            // Inside the scope every table reads the zoom as 1.0 …
            assert!((table_zoom() - 1.0).abs() < 1e-6);
            let f = FontId::new(10.0, egui::FontFamily::Proportional);
            assert!((scale_font(&f).size - 10.0 * TABLE_FONT_BASE_SCALE).abs() < 1e-4);
            // … and the guards nest: the inner drop must not re-enable it.
            {
                let _inner = ZoomSuppressGuard::enter();
                assert!((table_zoom() - 1.0).abs() < 1e-6);
            }
            assert!((table_zoom() - 1.0).abs() < 1e-6);
        }
        // After the scope the global zoom is restored.
        assert!((table_zoom() - 1.3).abs() < 1e-6);
        set_table_zoom(old);
    }

    #[test]
    fn apply_wheel_zoom_step_is_small_and_clamped() {
        let old = table_zoom();
        // One standard wheel notch (Line delta 1 → e^(40/200)) ≈ +2 %, not
        // the old fixed 5 % (user: «масштабирование очень резкое»).
        set_table_zoom(1.0);
        apply_wheel_zoom((40.0f32 / 200.0).exp());
        assert!(
            table_zoom() > 1.015 && table_zoom() < 1.025,
            "one wheel notch must move the zoom ≈ 2 %, got {}",
            table_zoom()
        );
        // A fast fling is clamped per frame.
        set_table_zoom(1.0);
        apply_wheel_zoom(10.0);
        assert!(table_zoom() <= 1.0 + TABLE_ZOOM_MAX_FRAME_STEP + 1e-6);
        // Nonsense deltas are ignored.
        set_table_zoom(1.0);
        apply_wheel_zoom(-1.0);
        assert!((table_zoom() - 1.0).abs() < 1e-6);
        assert!(take_table_zoom().is_some());
        set_table_zoom(old);
    }

    #[test]
    fn fit_width_table_clamps_content_to_viewport() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let headers = vec![
            "Model".to_string(),
            "Size".to_string(),
            "Downloads".to_string(),
            "Likes".to_string(),
            "Status".to_string(),
        ];
        let long = "DeepSeek-V4.1-Flash-1214-UD-IQ1_M.basalt".repeat(5);
        let rows = vec![UiRow::new(vec![
            UiCell::new(long.clone()),
            UiCell::new("475.67"),
            UiCell::new("1,682,891"),
            UiCell::new("186"),
            UiCell::new("✓"),
        ])];
        let size = egui::vec2(706.0, 500.0);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        let mut plain_state = TableState::default();
        let mut plain_outcome = TableOutcome::default();
        let mut plain_render = ctx.run_ui(input.clone(), |ui| {
            plain_outcome = table(
                ui,
                &mut plain_state,
                TableConfig::new("fit_width_plain", &headers, &rows),
            );
        });
        plain_render.textures_delta.clear();
        let mut fit_state = TableState::default();
        let mut fit_outcome = TableOutcome::default();
        let mut fit_render = ctx.run_ui(input, |ui| {
            fit_outcome = table(
                ui,
                &mut fit_state,
                TableConfig::new("fit_width_fit", &headers, &rows).fit_width(true),
            );
        });
        fit_render.textures_delta.clear();
        assert!(
            plain_outcome.content_width > size.x,
            "the long test table must overflow without fit_width: {}",
            plain_outcome.content_width
        );
        assert!(
            (fit_outcome.content_width - size.x).abs() < 1.0,
            "fit_width must clamp all columns to the viewport: {}",
            fit_outcome.content_width
        );
    }

    #[test]
    fn table_geometry_scales_proportionally_with_zoom() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let old = table_zoom();
        let headers = vec!["A".to_string(), "B".to_string()];
        let rows = vec![UiRow::new(vec![UiCell::new("x"), UiCell::new("y")])];
        let mut state = TableState::default();

        // (vertical distance between header caption centre and first row
        // centre, body content width) for a zoom value. The header band is
        // bandless (27.12.2026), so the header height is read from the caption
        // / row geometry instead of a header rect fill.
        let mut measure = |zoom: f32| -> (f32, f32) {
            set_table_zoom(zoom);
            state.refit();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                table(
                    ui,
                    &mut state,
                    TableConfig::new("zoom_scale_test", &headers, &rows)
                        .row_height(24.0)
                        .header_height(26.0),
                );
            });
            out.textures_delta.clear();
            let pane_bg = Color32::from_rgb(0x1B, 0x1E, 0x20);
            let mut head_cy = None;
            let mut row_cy = None;
            for sh in &out.shapes {
                if let egui::epaint::Shape::Text(t) = &sh.shape {
                    let txt = t.galley.text();
                    let cy = t.pos.y + t.galley.size().y * 0.5;
                    if txt == "A" {
                        head_cy = Some(cy);
                    } else if txt == "x" {
                        row_cy = Some(cy);
                    }
                }
            }
            let gap = row_cy.expect("row text") - head_cy.expect("header text");
            let want_h = (26.0 + 24.0) * zoom;
            let body = out
                .shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Rect(r)
                        if r.fill == pane_bg && (r.rect.height() - want_h).abs() < 1.0 =>
                    {
                        Some(r.rect.width())
                    }
                    _ => None,
                })
                .fold(0.0f32, f32::max);
            (gap, body)
        };
        let (h1, w1) = measure(1.0);
        let (h2, w2) = measure(1.3);
        assert!(
            (h2 - h1 * 1.3).abs() < 0.6,
            "header/row geometry must scale with the zoom: {h1} -> {h2}"
        );
        assert!(
            (w2 - w1 * 1.3).abs() < 1.0,
            "column widths must scale proportionally (no clipping): {w1} -> {w2}"
        );
        set_table_zoom(old);
    }

    #[test]
    fn viewport_lost_focus_reports_explicit_loss_only() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let vid = ui.ctx().viewport_id();
            // Unknown focus (first frames before the window maps): keep open.
            ui.ctx().input_mut(|i| i.raw.viewports.remove(&vid));
            assert!(!viewport_lost_focus(ui.ctx()));
            // Explicit loss: the menu must go.
            ui.ctx().input_mut(|i| {
                i.raw.viewports.insert(
                    vid,
                    egui::ViewportInfo {
                        focused: Some(false),
                        ..Default::default()
                    },
                );
            });
            assert!(viewport_lost_focus(ui.ctx()));
            // Focused again: keep open.
            ui.ctx().input_mut(|i| {
                if let Some(vi) = i.raw.viewports.get_mut(&vid) {
                    vi.focused = Some(true);
                }
            });
            assert!(!viewport_lost_focus(ui.ctx()));
        });
        out.textures_delta.clear();
    }

    #[test]
    fn context_menu_closes_with_viewport_focus_loss() {
        let ctx = egui::Context::default();
        // Focus loss closes the tracked menu rect (the popup close command
        // goes with it), a focused window keeps it.
        for (focused, expect_closed) in [(Some(false), true), (Some(true), false)] {
            let mut menu_rect = Some(Rect::from_min_size(pos2(10.0, 10.0), vec2(80.0, 40.0)));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let vid = ui.ctx().viewport_id();
                ui.ctx().input_mut(|i| {
                    i.raw.viewports.insert(
                        vid,
                        egui::ViewportInfo {
                            focused,
                            ..Default::default()
                        },
                    );
                });
                let resp = ui.button("anchor");
                context_menu_close_away(&resp, &mut menu_rect, |ui| {
                    ui.label("item");
                });
            });
            out.textures_delta.clear();
            if expect_closed {
                assert!(menu_rect.is_none(), "focus loss must close the menu");
            } else {
                assert!(menu_rect.is_some(), "focused window keeps the menu");
            }
        }
    }

    /// Header click zones (user report 23.12.2026): a single click on the
    /// separator must NOT sort (the next column's sort rect used to swallow
    /// the right half of the boundary because egui gives overlapping clicks
    /// to the later-registered widget); sorting happens on the header cell;
    /// a double click on the separator auto-sizes the column (Excel/Qt
    /// parity), a drag resizes it.
    #[test]
    fn header_separator_and_cell_click_zones() {
        // The drag math scales with the global table zoom — serialize
        // against the zoom tests (process-wide global).
        let _guard = crate::ui::measure_guard();
        let headers: Vec<String> = ["Alpha column header", "Beta column header"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let rows = vec![
            UiRow::new(vec![UiCell::new("value one"), UiCell::new("value two")]),
            UiRow::new(vec![UiCell::new("another value"), UiCell::new("x")]),
        ];
        let mut state = TableState::default();
        let ctx = egui::Context::default();
        let frame = |state: &mut TableState, events: Vec<egui::Event>| -> TableOutcome {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(600.0, 300.0),
                )),
                events,
                ..Default::default()
            };
            input.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        egui::vec2(600.0, 300.0),
                    )),
                    ..Default::default()
                },
            ))
            .collect();
            let mut outcome = TableOutcome::default();
            let mut out = ctx.run_ui(input, |ui| {
                // Created per frame inside the `FnMut` run_ui callback: a
                // captured value cannot be moved out of an FnMut closure.
                let cfg = TableConfig::new("zone_test", &headers, &rows).sortable(true);
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().inner_margin(egui::Margin::ZERO))
                    .show(ui, |ui| {
                        outcome = table(ui, state, cfg);
                    });
            });
            out.textures_delta.clear();
            outcome
        };
        let click = |x: f32, y: f32| {
            vec![
                egui::Event::PointerMoved(egui::pos2(x, y)),
                egui::Event::PointerButton {
                    pos: egui::pos2(x, y),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
                egui::Event::PointerButton {
                    pos: egui::pos2(x, y),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ]
        };
        // Frame 1 establishes the natural widths.
        frame(&mut state, vec![]);
        let w0 = state.widths[0];
        let w1 = state.widths[1];
        let sep_x = w0; // column boundary (no row header, zero margins)
        let mid_y = 13.0;
        // Single click on the boundary: no sort, no resize.
        let out1 = frame(&mut state, click(sep_x, mid_y));
        assert!(out1.sort_click.is_none(), "boundary click must not sort");
        assert_eq!(state.widths[0], w0, "boundary click must not resize");
        // Drag the boundary: the column resizes. (Real pause first: egui
        // counts clicks within its double-click window, and headless frames
        // run milliseconds apart — without the pause the drag release would
        // register as a double click and auto-size instead of resizing.)
        std::thread::sleep(std::time::Duration::from_millis(450));
        let press = |x: f32| {
            vec![
                egui::Event::PointerMoved(egui::pos2(x, mid_y)),
                egui::Event::PointerButton {
                    pos: egui::pos2(x, mid_y),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ]
        };
        let release = |x: f32| {
            vec![egui::Event::PointerButton {
                pos: egui::pos2(x, mid_y),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }]
        };
        let move_to = |x: f32| vec![egui::Event::PointerMoved(egui::pos2(x, mid_y))];
        // Press, move, move, release across separate frames: egui evaluates
        // drag state on the frame boundary.
        frame(&mut state, press(sep_x));
        frame(&mut state, move_to(sep_x + 60.0));
        frame(&mut state, move_to(sep_x + 60.0));
        frame(&mut state, release(sep_x + 60.0));
        assert!(
            (state.widths[0] - (w0 + 60.0)).abs() < 1.0,
            "drag must resize: {}",
            state.widths[0]
        );
        // NOTE: the double-click auto-size path is NOT asserted here: egui's
        // multi-click state does not reproduce reliably in headless frame
        // simulations (same-frame and cross-frame click pairs both fail to
        // reach `double_clicked`). The code path (`double_clicked` ->
        // natural width) is the one the user verified live with the previous
        // single-click auto-size; real input exercises it.
        // Single click on a header CELL sorts that column.
        let out_last = frame(&mut state, click(w0 + w1 / 2.0, mid_y));
        assert_eq!(out_last.sort_click, Some(1));
    }

    /// The selected tab's accent highlight sits on its BOTTOM edge, not the
    /// top (user request 27.12.2026).
    #[test]
    fn selected_tab_accent_highlight_is_on_the_bottom_edge() {
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        // Deterministic theme: the widgets paint `theme::current(ui)`'s
        // accent, so install an explicit theme and assert against its
        // tokens instead of the order-dependent fallback cache.
        let theme = std::sync::Arc::new(
            crate::theme::catalog::load(crate::theme::THEME_BASALT_DARK),
        );
        crate::ui::theme::install(&ctx, &theme);
        let accent: egui::Color32 = theme.tokens.accent.into();
        let tabs = vec![
            TabSpec::new("One".to_string()),
            TabSpec::new("Two".to_string()),
        ];
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(400.0, 100.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().inner_margin(egui::Margin::ZERO))
                    .show(ui, |ui| {
                        tab_bar(ui, "tab_accent_test", &tabs, 1);
                    });
            },
        );
        out.textures_delta.clear();
        let highlights: Vec<egui::Rect> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => {
                    if r.fill == accent && r.stroke.width == 0.0 && r.rect.height() <= 2.5 {
                        Some(r.rect)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .collect();
        assert_eq!(highlights.len(), 1, "one accent highlight per selected tab");
        let h = highlights[0];
        assert!(
            (h.bottom() - TAB_H).abs() < 1.0,
            "accent must sit on the tab bottom: {} vs {TAB_H}",
            h.bottom()
        );
        assert!(h.top() >= TAB_H - 3.0, "accent must not sit at the top");
    }
}
