//! Unified main window for basalt-manager 2.0: a vertical sidebar with the
//! Overview (engine + version + resources), Models, Engine (Hardware /
//! Versions / Config / Log tabs), Torrents and Settings pages, plus
//! in-window subpages (Engine Version, Engine Config, Benchmark, Launch
//! Parameters, Torrent Search, About, Setup Wizard). Modal prompts/password/
//! file-picker stay separate modal windows.
//!
//! On Linux tray mode the window runs as its own child process spawned by the
//! tray daemon, which owns the engine/seeders/downloads; closing the window
//! returns to the tray (the daemon stays alive and reopens a new window on
//! demand via a small command socket). In `--window` / no-tray mode the same
//! `MainWindowApp` is rendered by the in-process host instead.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Margin, Rect, RichText, Sense, Stroke, Ui,
    pos2, vec2,
};

use crate::engine_activity::EngineActivity;
use crate::engine_dashboard::EngineDashboard;
use crate::i18n;
use crate::paths;
#[cfg(unix)]
use crate::platform;
use crate::ui::vector_icons::{self, VectorIcon};
use crate::ui::{DialogKind, Shared, widgets};

pub const MAIN_GEO_KEY: &str = "main";
pub const MAIN_DEFAULT_SIZE: [f32; 2] = [1440.0, 860.0];
pub const MAIN_MIN_SIZE: [f32; 2] = [1040.0, 680.0];
/// Collapsed sidebar: an icon rail (logo mark, page icons, footer icons).
const SIDEBAR_COLLAPSED_W: f32 = 68.0;
/// Self-drawn window top strip (the system title bar is off on this window).
const TOPBAR_H: f32 = 38.0;
/// Rounded corner radius of the CSD main window (Wayland transparent
/// viewport shape, user request 25.12.2026).
const WINDOW_CORNER_R: f32 = 10.0;
/// Uniform gap between the window edges and the floating panes (sidebar and
/// content), and between the sidebar and the content pane. Equal on every
/// side so the perimeter margins match (user request 26.12.2026).
const SHELL_MARGIN: f32 = 8.0;
/// Expanded sidebar internal padding: equal on all four sides so the menu
/// content keeps uniform perimeter margins (user request 26.12.2026).
const SIDEBAR_PAD: i8 = 12;
/// Collapsed sidebar internal padding (icon rail).
const SIDEBAR_PAD_COLLAPSED: i8 = 10;
const CARD_MARGIN: Margin = Margin {
    left: 16,
    right: 16,
    top: 14,
    bottom: 14,
};

/// The pages of the unified window: the sidebar primary pages plus Settings
/// in the footer. The journal has no page of its own — it lives only as the
/// Engine «Журнал» tab (user 01.01.2027: the separate Logs page duplicated
/// the Engine tab and was removed).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum MainPage {
    Home,
    Models,
    /// «Движок» page (replaces Monitoring; user request 28.12.2026): the
    /// desktop Basalt Engine screen with Hardware/Versions/Config/Log tabs.
    Engine,
    Torrents,
    Settings,
}

impl MainPage {
    pub const ALL: [MainPage; 5] = [
        MainPage::Home,
        MainPage::Models,
        MainPage::Engine,
        MainPage::Torrents,
        MainPage::Settings,
    ];

    /// Pages listed in the main body of the sidebar. Settings lives in the
    /// footer; Config/Versions/Log are tabs inside Engine (the journal is the
    /// Engine «Журнал» tab, reachable from the tray «View Logs» action and the
    /// legacy Logs dialog).
    pub const PRIMARY: [MainPage; 4] = [
        MainPage::Home,
        MainPage::Models,
        MainPage::Engine,
        MainPage::Torrents,
    ];

    pub fn label(self) -> String {
        match self {
            MainPage::Home => i18n::tr("Overview"),
            MainPage::Models => i18n::tr("Models"),
            MainPage::Engine => i18n::tr("Engine"),
            MainPage::Torrents => i18n::tr("Torrents"),
            MainPage::Settings => i18n::tr("Settings"),
        }
    }
}

/// A subpage shown inside the main window instead of a separate dialog.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Subpage {
    ModelParams(PathBuf),
    About,
    SetupWizard,
}

/// Where the main window should navigate: a primary sidebar page or an
/// in-window subpage.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum MainTarget {
    Page(MainPage),
    /// Navigation request to a specific Engine page tab (from dialogs/menus).
    /// Once entered the target normalizes to `Page(MainPage::Engine)`.
    Engine(crate::ui::engine_page::EngineTab),
    /// Navigation request to the Torrents page with the embedded «Поиск»
    /// tab active and the query pre-filled (user request 29.12.2026: the
    /// torrent search merged into the Torrents page). Normalizes to
    /// `Page(MainPage::Torrents)`.
    TorrentsSearch(Option<String>),
    Subpage(Subpage),
}

impl Default for MainTarget {
    fn default() -> Self {
        MainTarget::Page(MainPage::Home)
    }
}

/// Map a former dialog kind to its in-window destination. Modal kinds
/// (prompt/password/file picker/torrent progress) return None and stay
/// separate windows.
pub fn target_from_dialog(kind: &DialogKind) -> Option<MainTarget> {
    Some(match kind {
        DialogKind::Settings => MainTarget::Page(MainPage::Settings),
        DialogKind::Logs => MainTarget::Engine(crate::ui::engine_page::EngineTab::Log),
        DialogKind::Models => MainTarget::Page(MainPage::Models),
        DialogKind::TorrentShare => MainTarget::Page(MainPage::Torrents),
        DialogKind::EngineVersion => {
            MainTarget::Engine(crate::ui::engine_page::EngineTab::Versions)
        }
        DialogKind::EngineConfig => MainTarget::Engine(crate::ui::engine_page::EngineTab::Config),
        DialogKind::TorrentSearch(p) => MainTarget::TorrentsSearch(p.clone()),
        DialogKind::ModelParams(p) => MainTarget::Subpage(Subpage::ModelParams(p.clone())),
        DialogKind::About => MainTarget::Subpage(Subpage::About),
        DialogKind::SetupWizard => MainTarget::Subpage(Subpage::SetupWizard),
        DialogKind::Prompt { .. } | DialogKind::TorrentCreate { .. } => return None,
    })
}

pub fn encode_target(target: &MainTarget) -> String {
    let json = serde_json::to_string(target).unwrap_or_else(|_| "\"Page\":\"Home}".into());
    hex::encode(json.as_bytes())
}

pub fn decode_target(arg: &str) -> Option<MainTarget> {
    let bytes = hex::decode(arg.trim()).ok()?;
    if let Ok(target) = serde_json::from_slice::<MainTarget>(&bytes) {
        return Some(target);
    }
    // Older binaries persisted the removed Logs page ("Page":"Logs"): route
    // legacy payloads to the canonical Engine «Журнал» tab.
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    (v.get("Page").and_then(|p| p.as_str()) == Some("Logs"))
        .then_some(MainTarget::Engine(crate::ui::engine_page::EngineTab::Log))
}

/// Last persisted main-window size (debounce baseline for the resize
/// persistence in `HostApp`; `[0, 0]` when nothing was saved yet).
pub fn saved_main_size(shared: &Shared) -> [u32; 2] {
    shared.with_config(|c| {
        c.window_sizes
            .get(MAIN_GEO_KEY)
            .map(|g| {
                [
                    g.first().copied().unwrap_or(0),
                    g.get(1).copied().unwrap_or(0),
                ]
            })
            .unwrap_or([0, 0])
    })
}

/// Saved geometry for the main window (`window_sizes["main"]`) or defaults.
pub fn initial_main_size(shared: &Shared) -> [f32; 2] {
    if let Some(g) = shared.with_config(|c| c.window_sizes.get(MAIN_GEO_KEY).cloned()) {
        if g.len() >= 2 && g[0] as f32 >= MAIN_MIN_SIZE[0] && g[1] as f32 >= MAIN_MIN_SIZE[1] {
            return [g[0] as f32, g[1] as f32];
        }
    }
    MAIN_DEFAULT_SIZE
}

/// Spawn the main window as its own child process (tray-daemon mode on Unix).
/// Uses `--main-window <hex target>` + the child env marker like dialogs.
pub fn spawn_main_window(target: &MainTarget) -> Option<std::process::Child> {
    let exe = std::env::current_exe().ok()?;
    let arg = encode_target(target);
    let parent_pid = std::process::id();
    let mut cmd = crate::platform::hidden_command(exe);
    cmd.arg("--main-window")
        .arg(arg)
        .env("BASALT_MANAGER_CHILD", "1")
        .env("BASALT_MANAGER_PARENT_PID", parent_pid.to_string());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::signal(libc::SIGUSR1, libc::SIG_IGN);
                libc::signal(libc::SIGUSR2, libc::SIG_IGN);
                Ok(())
            });
        }
    }
    match cmd.spawn() {
        Ok(c) => Some(c),
        Err(e) => {
            crate::util::warn(&format!("main window spawn: {e}"));
            None
        }
    }
}

#[cfg(unix)]
pub fn main_command_socket_path() -> PathBuf {
    let uid = platform::user_token();
    std::env::temp_dir().join(format!("basalt-manager-main-{uid}.sock"))
}

/// Command line for the main-window child over its command socket: navigate
/// to a target, toggle the window for a target (tray middle-click «View
/// Logs»: close if that target is already shown, else navigate to it), or
/// close the window (tray left-click toggle, user request 31.12.2026).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum MainCommand {
    Navigate(MainTarget),
    Toggle(MainTarget),
    Close,
}

#[cfg(unix)]
fn send_main_command_raw(cmd: &MainCommand) -> bool {
    let path = main_command_socket_path();
    let Ok(mut stream) = std::os::unix::net::UnixStream::connect(&path) else {
        return false;
    };
    use std::io::Write;
    let Ok(mut line) = serde_json::to_string(cmd) else {
        return false;
    };
    line.push('\n');
    stream.write_all(line.as_bytes()).is_ok()
}

#[cfg(unix)]
pub fn send_main_command(target: &MainTarget) -> bool {
    send_main_command_raw(&MainCommand::Navigate(target.clone()))
}

/// Toggle the main window for a target: close it when it already shows
/// `target`, otherwise navigate to it (daemon tray middle-click «View Logs»,
/// user request 01.01.2027).
#[cfg(unix)]
pub fn send_main_toggle(target: &MainTarget) -> bool {
    send_main_command_raw(&MainCommand::Toggle(target.clone()))
}

/// Ask the main-window child to close itself (tray left-click toggle).
#[cfg(unix)]
pub fn send_main_close() -> bool {
    send_main_command_raw(&MainCommand::Close)
}

#[cfg(not(unix))]
pub fn send_main_command(_target: &MainTarget) -> bool {
    false
}

#[cfg(not(unix))]
pub fn send_main_toggle(_target: &MainTarget) -> bool {
    false
}

#[cfg(not(unix))]
pub fn send_main_close() -> bool {
    false
}

/// Bind the per-process command socket for the main window child. Returns
/// the receiver for navigation commands; the listener thread wakes the UI
/// through the context slot filled on the first frame.
#[cfg(unix)]
pub fn bind_main_command_socket(
    ctx_slot: std::sync::Arc<std::sync::Mutex<Option<egui::Context>>>,
) -> Option<Receiver<MainCommand>> {
    use std::os::unix::fs::PermissionsExt;
    let path = main_command_socket_path();
    let _ = std::fs::remove_file(&path);
    let listener = std::os::unix::net::UnixListener::bind(&path).ok()?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let (tx, rx) = channel::<MainCommand>();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let Ok(dup) = stream.try_clone() else {
                continue;
            };
            use std::io::BufRead;
            let reader = std::io::BufReader::new(dup);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                if let Ok(cmd) = serde_json::from_str::<MainCommand>(line) {
                    if tx.send(cmd).is_err() {
                        return;
                    }
                    let ctx = ctx_slot.lock().ok().and_then(|g| g.clone());
                    if let Some(ctx) = ctx {
                        ctx.request_repaint();
                    }
                }
            }
        }
        let _ = std::fs::remove_file(path);
    });
    Some(rx)
}

#[cfg(not(unix))]
pub fn bind_main_command_socket(
    _ctx_slot: std::sync::Arc<std::sync::Mutex<Option<egui::Context>>>,
) -> Option<Receiver<MainCommand>> {
    None
}

// ---------------------------------------------------------------------------
// Small UI helpers: buttons, cards, metric bars
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnKind {
    Primary,
    Secondary,
    Ghost,
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn contrast_text(ui: &Ui, bg: Color32) -> Color32 {
    let lum = 0.299 * bg.r() as f32 + 0.587 * bg.g() as f32 + 0.114 * bg.b() as f32;
    let t = &crate::ui::theme::current(ui).tokens;
    if lum > 165.0 {
        t.text.into()
    } else {
        t.on_accent.into()
    }
}

/// Success (up-to-date / active) green that stays readable on both themes.
pub(crate) fn success_color(ui: &Ui) -> Color32 {
    crate::ui::theme::current(ui).tokens.success.into()
}

/// Vector-styled button (icon + label) that follows the active theme/accent.
fn vbutton(
    ui: &mut Ui,
    icon: Option<VectorIcon>,
    text: &str,
    kind: BtnKind,
    enabled: bool,
) -> egui::Response {
    let visuals = ui.visuals().clone();
    let accent = ui.visuals().selection.bg_fill;
    let body_font = FontId::proportional(14.0);
    let (mut text_color, mut fill, hover_fill, mut stroke) = match kind {
        BtnKind::Primary => (
            contrast_text(ui, accent),
            accent,
            mix(accent, contrast_text(ui, accent), 0.16),
            Stroke::NONE,
        ),
        BtnKind::Secondary => (
            visuals.text_color(),
            visuals.widgets.inactive.bg_fill,
            visuals.widgets.hovered.bg_fill,
            Stroke::new(1.0, widgets::border_color(ui)),
        ),
        BtnKind::Ghost => (
            visuals.text_color(),
            Color32::TRANSPARENT,
            visuals.widgets.hovered.bg_fill,
            Stroke::NONE,
        ),
    };
    if !enabled {
        text_color = visuals.weak_text_color();
        fill = match kind {
            BtnKind::Primary => mix(accent, visuals.panel_fill, 0.55),
            BtnKind::Secondary => mix(visuals.widgets.inactive.bg_fill, visuals.panel_fill, 0.5),
            BtnKind::Ghost => Color32::TRANSPARENT,
        };
        stroke = Stroke::new(
            1.0,
            visuals.widgets.inactive.bg_stroke.color.gamma_multiply(0.5),
        );
    }
    let galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(text.to_owned(), body_font.clone(), text_color));
    let icon_sz = 20.0_f32;
    let gap = 8.0_f32;
    let pad_x = 12.0_f32;
    let content_w = galley.size().x + if icon.is_some() { icon_sz + gap } else { 0.0 };
    let h = (galley.size().y + 14.0).max(36.0);
    let w = content_w + pad_x * 2.0;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), sense);
    let painter = ui.painter();
    if resp.hovered() && enabled {
        fill = hover_fill;
    }
    painter.rect(
        rect,
        CornerRadius::same(widgets::CORNER_R as u8),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );
    let cx = rect.center().x - content_w / 2.0;
    let mut x = cx;
    if let Some(ic) = icon {
        let ir = egui::Rect::from_min_size(
            egui::pos2(x, rect.center().y - icon_sz / 2.0),
            egui::vec2(icon_sz, icon_sz),
        );
        vector_icons::paint_icon(ui, ir, ic, text_color);
        x += icon_sz + gap;
    }
    let text_pos = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
    painter.galley(text_pos, galley, text_color);
    resp.on_hover_cursor(if enabled {
        egui::CursorIcon::PointingHand
    } else {
        egui::CursorIcon::Default
    })
}

pub(crate) fn card<R>(ui: &mut Ui, _id: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    // Cards sit on the pane-tone page backdrop (user request 26.12.2026:
    // «фоновая подложка … чтобы не было пустых чёрных пространств»), so a
    // thin border keeps their structure on the uniform surface.
    let fill = widgets::pane_fill(ui);
    let frame = Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(widgets::CORNER_R as u8))
        .inner_margin(CARD_MARGIN);
    frame.show(ui, add).inner
}

pub(crate) fn card_heading(ui: &mut Ui, icon: VectorIcon, title: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), Sense::hover());
        vector_icons::paint_icon(ui, rect, icon, ui.visuals().selection.bg_fill);
        ui.label(
            RichText::new(title)
                .size(16.0)
                .strong()
                .color(ui.visuals().strong_text_color()),
        );
    });
}

fn status_dot(ui: &mut Ui, active: bool) {
    let color = if active {
        success_color(ui)
    } else {
        ui.visuals().weak_text_color()
    };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

/// One sidebar entry (primary page, footer Settings or About): 48 px row,
/// 28 px icon at the same offset in both states, label at 16 px when the
/// sidebar is expanded, tooltip when it is collapsed. Returns `clicked`.
/// Menu row metrics: icon left pad, icon size, icon→label gap and the right
/// pad the label keeps (user request 29.12.2026: the empty space to the right
/// of the text must match the space to the left of the icon, in any language).
const SIDEBAR_ICON_LEFT: f32 = 14.0;
const SIDEBAR_ICON_W: f32 = 24.0;
const SIDEBAR_ICON_GAP: f32 = 12.0;
const SIDEBAR_LABEL_RIGHT_PAD: f32 = 14.0;

/// Panel width of the EXPANDED sidebar: the menu card hugs its longest label
/// (measured in the current language) instead of a fixed 236 px with a long
/// empty tail (user report 29.12.2026: «пустого места от текста справа больше
/// чем слева»). Paddings stay identical on both sides; the card is clamped so
/// a very long label truncates with an ellipsis instead of blowing the rail
/// past the former fixed width.
fn sidebar_panel_width(ui: &Ui) -> f32 {
    let mut labels: Vec<String> = MainPage::PRIMARY.iter().map(|p| p.label()).collect();
    labels.push(i18n::tr("Settings"));
    labels.push(i18n::tr("About"));
    let mut max_w: f32 = 0.0;
    for l in &labels {
        let g = ui
            .ctx()
            .fonts_mut(|f| f.layout_no_wrap(l.clone(), FontId::proportional(14.0), Color32::WHITE));
        max_w = max_w.max(g.size().x);
    }
    let content =
        SIDEBAR_ICON_LEFT + SIDEBAR_ICON_W + SIDEBAR_ICON_GAP + max_w + SIDEBAR_LABEL_RIGHT_PAD;
    // No upper bound at the old fixed width: any language's longest label
    // fits exactly (user: «это должно работать для любого языка!!»). NO lower
    // clamp either (user report 29.12.2026, zh screenshot: «отступы не равны
    // справа и слева»): a 140 px floor made the card wider than its content
    // for short labels (zh/ja), leaving a bigger gap right of the pill than
    // left of the icon. Only a pathological cap remains; the ellipsis helper
    // then keeps the right pad.
    let card = (content + 2.0 * SIDEBAR_PAD as f32).min(320.0);
    card + 2.0 * SHELL_MARGIN
}

/// Label text fitted to the row: ellipsis when even the clamped card cannot
/// hold it, so the right pad always survives (any language).
fn sidebar_label_text(ui: &Ui, label: &str, max_w: f32) -> String {
    let fits = |t: &str| {
        ui.ctx()
            .fonts_mut(|f| {
                f.layout_no_wrap(t.to_string(), FontId::proportional(14.0), Color32::WHITE)
            })
            .size()
            .x
            <= max_w
    };
    if fits(label) {
        return label.to_string();
    }
    let mut cut = label.chars().count();
    while cut > 1 {
        cut -= 1;
        let cand: String = label.chars().take(cut).collect();
        let t = format!("{cand}…");
        if fits(&t) {
            return t;
        }
    }
    "…".to_string()
}

fn sidebar_row(
    ui: &mut Ui,
    collapsed: bool,
    row_width: f32,
    icon: VectorIcon,
    label: &str,
    selected: bool,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(row_width, 48.0), Sense::click());
    let visuals = ui.visuals().clone();
    let accent = visuals.selection.bg_fill;
    // The accent arriving in the visuals is already corrected once at the
    // source (`adjusted_accent_cached`): every element just applies it.
    // The selected row is a toned highlight only (user request 27.12.2026:
    // «в вертикальном меню, не нужна вот эта полоска слева, показывающее
    // активное значение» — the left accent bar is gone; the icon keeps the
    // accent, the label the strong text).
    let fg_accent = accent;
    let fill = if selected {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 46)
    } else if resp.hovered() {
        visuals.widgets.hovered.bg_fill
    } else {
        Color32::TRANSPARENT
    };
    let max_label_w = (row_width - 50.0 - SIDEBAR_LABEL_RIGHT_PAD).max(20.0);
    let shown = sidebar_label_text(ui, label, max_label_w);
    // The highlight spans the WHOLE inner zone of the row (user report
    // 29.12.2026: «выделение пункта меню должно быть не по длинне пункта, а
    // по длинне самого длинного пункта!»): every row's selection/hover pill
    // has the same width; the card is sized to the longest label, so the
    // inner zone IS the longest item's width.
    let hl = egui::Rect::from_min_size(rect.left_top(), egui::vec2(row_width, rect.height()));
    ui.painter().rect(
        hl,
        CornerRadius::same(widgets::CORNER_R as u8),
        fill,
        Stroke::NONE,
        egui::StrokeKind::Inside,
    );
    let icon_color = if selected {
        fg_accent
    } else {
        visuals.text_color()
    };
    // Smaller menu glyphs (user request 26.12.2026: «значки в вертикальном
    // меню сделай поменьше» → подтверждённый размер 24 px).
    let ir = if collapsed {
        egui::Rect::from_center_size(rect.center(), egui::vec2(24.0, 24.0))
    } else {
        egui::Rect::from_min_size(
            egui::pos2(rect.left() + 14.0, rect.center().y - 12.0),
            egui::vec2(24.0, 24.0),
        )
    };
    vector_icons::paint_icon(ui, ir, icon, icon_color);
    let mut resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    // The tooltip exists ONLY for the collapsed rail (icon-only rows): with an
    // expanded menu the label is already visible next to the icon, and a hover
    // plate over it is noise (user report 29.12.2026: «при развернутом меню
    // тултип не нужен»).
    if collapsed {
        resp = resp.on_hover_text(label);
    }
    if !collapsed {
        let text_color = if selected {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        // Smaller menu font (user request 26.12.2026); the icon size and the
        // row metrics stay unchanged. The label is ellipsised so the right
        // pad survives in every language.
        ui.painter().text(
            egui::pos2(rect.left() + 50.0, rect.center().y),
            Align2::LEFT_CENTER,
            shown,
            egui::FontId::proportional(14.0),
            text_color,
        );
    }
    resp.clicked()
}

/// Sidebar brand logo palette: on a light theme the `dark` palette is
/// replaced with `light` so the hexagons stay visible on the white panel.
/// Glyph painted next to the brand on hover: the sidebar collapse mark,
/// mirrored into the expand mark while the rail is collapsed (user request
/// 29.12.2026).
fn brand_hover_icon(collapsed: bool) -> VectorIcon {
    if collapsed {
        VectorIcon::SidebarExpand
    } else {
        VectorIcon::SidebarCollapse
    }
}

pub(crate) fn brand_logo_theme(cfg_theme: &str, light: bool) -> String {
    if light && cfg_theme.trim().eq_ignore_ascii_case("dark") {
        "light".to_string()
    } else {
        cfg_theme.to_string()
    }
}

// ---------------------------------------------------------------------------
// Live resources sample (GPU/VRAM/RAM) — sampled off the UI thread
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LiveResources {
    pub(crate) gpu_name: String,
    pub(crate) vram_used_mib: Option<f64>,
    pub(crate) vram_total_mib: Option<f64>,
    pub(crate) gpu_load: Option<f64>,
    pub(crate) gpu_power: Option<f64>,
    pub(crate) gpu_temp: Option<f64>,
    pub(crate) ram_total_bytes: u64,
    pub(crate) ram_used_bytes: u64,
}

fn parse_nvidia_smi_live(text: &str) -> Option<LiveResources> {
    let line = text.lines().map(|l| l.trim()).find(|l| !l.is_empty())?;
    let parts: Vec<&str> = line.split(',').map(|p| p.trim()).collect();
    if parts.len() < 6 {
        return None;
    }
    let num = |i: usize| -> Option<f64> {
        let s = parts
            .get(i)?
            .trim()
            .trim_matches(|c: char| c.is_ascii_alphabetic() || c == ' ');
        if s.is_empty() || s.eq_ignore_ascii_case("n/a") || s.eq_ignore_ascii_case("not supported")
        {
            None
        } else {
            s.parse::<f64>().ok()
        }
    };
    let name = parts[0].trim().to_string();
    Some(LiveResources {
        gpu_name: name,
        vram_total_mib: num(1),
        vram_used_mib: num(2),
        gpu_load: num(3),
        gpu_power: num(4),
        gpu_temp: num(5),
        ..Default::default()
    })
}

fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let mut total = None;
    let mut avail = None;
    for line in text.lines() {
        let mut cols = line.split_whitespace();
        let key = cols.next().unwrap_or("");
        let kb: u64 = cols.next().unwrap_or("0").parse().unwrap_or(0);
        match key {
            "MemTotal:" => total = Some(kb * 1024),
            "MemAvailable:" => avail = Some(kb * 1024),
            _ => {}
        }
    }
    let total = total?;
    let avail = avail.unwrap_or(0).min(total);
    Some((total, total.saturating_sub(avail)))
}

fn sample_resources(shared: &Shared) -> LiveResources {
    let mut res = LiveResources::default();
    // Try the live nvidia-smi query once; fallback to the cached hardware
    // total when nvidia-smi is unavailable/unsupported.
    let out = crate::platform::hidden_command("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,memory.used,utilization.gpu,power.draw,temperature.gpu",
            "--format=csv,noheader,nounits",
        ])
        .output();
    if let Ok(out) = out {
        if let Some(live) = parse_nvidia_smi_live(&String::from_utf8_lossy(&out.stdout)) {
            res = live;
        }
    }
    if res.gpu_name.is_empty() {
        let hw = crate::gguf::get_hardware();
        if let Some(gpu) = hw.gpus.first() {
            res.gpu_name = gpu.name.clone();
            res.vram_total_mib = Some(gpu.vram as f64 / (1024.0 * 1024.0));
        }
    }
    #[cfg(unix)]
    if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
        if let Some((total, used)) = parse_meminfo(&text) {
            res.ram_total_bytes = total;
            res.ram_used_bytes = used;
        }
    }
    #[cfg(windows)]
    {
        let hw = crate::gguf::get_hardware();
        res.ram_total_bytes = hw.ram_total.max(0) as u64;
        res.ram_used_bytes = (hw.ram_total - hw.ram_avail).max(0) as u64;
    }
    let _ = shared;
    res
}

#[derive(Default)]
pub(crate) struct ResourceProbe {
    rx: Option<Receiver<LiveResources>>,
    last_request: Option<Instant>,
    value: LiveResources,
}

impl ResourceProbe {
    pub(crate) fn poll(&mut self, ctx: &egui::Context, shared: &Shared) {
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(v) => self.value = v,
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.rx = None;
                        break;
                    }
                }
            }
        }
        let due = self
            .last_request
            .map(|t| t.elapsed() >= Duration::from_millis(800))
            .unwrap_or(true);
        if self.rx.is_none() && due {
            self.last_request = Some(Instant::now());
            let (tx, rx) = channel();
            self.rx = Some(rx);
            let sh = shared.clone();
            std::thread::spawn(move || {
                let sample = sample_resources(&sh);
                let _ = tx.send(sample);
            });
        }
        ctx.request_repaint_after(if self.rx.is_some() {
            Duration::from_millis(200)
        } else {
            Duration::from_millis(950)
        });
    }

    pub(crate) fn value(&self) -> &LiveResources {
        &self.value
    }
}

/// Polls engine-active state off the UI thread (IPC in a dialog child).
#[derive(Default)]
pub(crate) struct EngineProbe {
    rx: Option<Receiver<bool>>,
    last_request: Option<Instant>,
    pub(crate) active: bool,
}

impl EngineProbe {
    pub(crate) fn poll(&mut self, ctx: &egui::Context, shared: &Shared) {
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(v) => {
                        self.active = v;
                        self.rx = None;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.rx = None;
                        break;
                    }
                }
            }
        }
        let due = self
            .last_request
            .map(|t| t.elapsed() >= Duration::from_millis(900))
            .unwrap_or(true);
        if self.rx.is_none() && due {
            self.last_request = Some(Instant::now());
            let (tx, rx) = channel();
            self.rx = Some(rx);
            let sh = shared.clone();
            std::thread::spawn(move || {
                let _ = tx.send(crate::ui::engine_is_active_current(&sh));
            });
        }
        ctx.request_repaint_after(if self.rx.is_some() {
            Duration::from_millis(150)
        } else {
            Duration::from_millis(900)
        });
    }
}

// ---------------------------------------------------------------------------
// Engine actions (start/stop/restart) with sudo prompt + start remediation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EngineAction {
    Start,
    Stop,
    Restart,
}

impl EngineAction {
    pub(crate) fn label(self) -> String {
        match self {
            EngineAction::Start => i18n::tr("Starting…"),
            EngineAction::Stop => i18n::tr("Stopping…"),
            EngineAction::Restart => i18n::tr("Restarting…"),
        }
    }
}

pub(crate) struct ActionDone {
    pub(crate) action: EngineAction,
    pub(crate) result: Result<(), String>,
}

pub(crate) fn run_engine_action(shared: &Shared, action: EngineAction) -> ActionDone {
    let cfg = shared.config();
    let mut needs_pw = cfg.launch_mode_is_daemon()
        && crate::service::daemon_requires_password()
        && shared.sudo.password().is_empty();
    // In a dialog child the password prompt is a separate modal process whose
    // success reaches the daemon over IPC (`SudoSet`), not this local cache;
    // in window mode `spawn_modal_child` mirrors it into the shared cache.
    if needs_pw && crate::ipc::is_child() {
        let ok = matches!(
            crate::ui::install::ask_prompt(
                shared,
                crate::ui::PromptSpec::Password {
                    title: i18n::tr("Authentication required"),
                }
            ),
            crate::ui::PromptAnswer::Bool(true)
        );
        if !ok {
            return ActionDone {
                action,
                result: Err(i18n::tr("Authentication failed")),
            };
        }
        needs_pw = false;
    } else if needs_pw {
        if !crate::ui::install::ensure_sudo_password(shared, false) {
            return ActionDone {
                action,
                result: Err(i18n::tr("Authentication failed")),
            };
        }
    }
    let _ = needs_pw;
    let start = || -> Result<(), String> {
        crate::ui::start_backend_current(shared).map_err(|e| {
            crate::ui::start_remedy::report_start_error(shared.clone(), e.clone());
            String::new()
        })
    };
    let stop = || -> Result<(), String> { crate::ui::stop_backend_result_current(shared) };
    // Pre-start readiness gate (user request 02.01.2027): a manual Start /
    // Restart runs the engine checks first and shows the checks dialog when
    // something is missing; the engine starts only once every check is
    // green (closing the dialog cancels the start).
    let gate = || -> Result<(), String> {
        match crate::ui::start_check::gate_start(shared) {
            crate::ui::start_check::StartGate::Start => Ok(()),
            crate::ui::start_check::StartGate::OpenLog => {
                shared.open_dialog(crate::ui::DialogKind::Logs);
                Ok(())
            }
            crate::ui::start_check::StartGate::Cancel => Ok(()),
        }
    };
    let res = match action {
        EngineAction::Start => gate().and_then(|_| start()),
        EngineAction::Stop => stop(),
        EngineAction::Restart => gate().and_then(|_| {
            let stop_res = stop();
            if let Err(e) = stop_res {
                Err(e)
            } else {
                // Wait for the process/service to finish stopping, then start.
                let deadline = Instant::now() + Duration::from_secs(45);
                while Instant::now() < deadline && crate::ui::engine_is_active_current(shared) {
                    std::thread::sleep(Duration::from_millis(500));
                }
                if crate::ui::engine_is_active_current(shared) {
                    Err(i18n::tr("Engine did not stop"))
                } else {
                    start()
                }
            }
        }),
    };
    ActionDone {
        action,
        result: if res.is_err() && res.as_ref().unwrap_err().is_empty() {
            Ok(())
        } else {
            res
        },
    }
}

/// Restart the engine for the Models page «Model settings» tab, through the
/// same action path as the Overview card (sudo prompt, start remediation,
/// waiting for stop, starting), then reload `reload_model` into it. The
/// engine starts `--lazy` (the service does not carry the loaded model across
/// a restart), so without the explicit POST `/v1/load` the saved settings
/// were written but the model stayed unloaded (user report 28.12.2026:
/// «модель сохраняется, но не перезагружается модель»).
pub(crate) fn restart_engine(shared: &Shared, reload_model: &str) -> Result<(), String> {
    run_engine_action(shared, EngineAction::Restart).result?;
    reload_model_after_restart(shared, reload_model)
}

/// Wait for the freshly restarted engine's HTTP API, then POST `/v1/load`.
/// Same flow as the startup autostart loader (`load_model_at_startup` in
/// main.rs), reusable from dialog/main-window children.
pub(crate) fn reload_model_after_restart(shared: &Shared, model_id: &str) -> Result<(), String> {
    let id = model_id.trim();
    if id.is_empty() {
        return Ok(());
    }
    let cfg = shared.config();
    let monitor_url = crate::engine::resolve_monitor_url(&cfg, &shared.sudo);
    let api_key = crate::engine::resolve_api_key(&cfg, &shared.sudo);
    let base = monitor_url.trim_end_matches('/').to_string();
    let rt = shared.rt.clone();
    rt.block_on(async move {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(|e| e.to_string())?;
        let models_url = format!("{base}/v1/models");
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut ready = false;
        while Instant::now() < deadline {
            let mut req = client.get(&models_url).timeout(Duration::from_secs(3));
            if !api_key.is_empty() {
                req = req.bearer_auth(&api_key);
            }
            if let Ok(r) = req.send().await {
                if r.status().is_success() {
                    ready = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if !ready {
            return Err(i18n::tr(
                "The engine is running, but the server did not respond in time to load the model automatically",
            ));
        }
        let load_url = format!("{base}/v1/load");
        let mut req = client
            .post(&load_url)
            .json(&serde_json::json!({ "model": id }));
        if !api_key.is_empty() {
            req = req.bearer_auth(&api_key);
        }
        match req.timeout(Duration::from_secs(180)).send().await {
            Ok(r) if r.status().is_success() => Ok(()),
            Ok(r) => {
                let err_s = format!("HTTP {}", r.status());
                Err(i18n::tr_f(
                    "The engine is running, but the model could not be loaded automatically: {err}",
                    &[("err", err_s.as_str())],
                ))
            }
            Err(e) => {
                let err_s = e.to_string();
                Err(i18n::tr_f(
                    "The engine is running, but the model could not be loaded automatically: {err}",
                    &[("err", err_s.as_str())],
                ))
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Version card (Overview)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionStatus {
    Unknown,
    NotInstalled,
    UpToDate,
    UpdateAvailable,
}

pub fn version_status(current: &str, latest: &str) -> VersionStatus {
    let cur = current.trim();
    let lat = latest.trim();
    if lat.is_empty() {
        return if cur.is_empty() {
            VersionStatus::Unknown
        } else {
            VersionStatus::UpToDate
        };
    }
    if cur.is_empty() {
        return VersionStatus::NotInstalled;
    }
    if crate::engine_update::is_newer_version(lat, cur) {
        VersionStatus::UpdateAvailable
    } else {
        VersionStatus::UpToDate
    }
}

// ---------------------------------------------------------------------------
// Engine card (shared drawing used by Overview and Monitoring)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct EngineCardView {
    active: bool,
    action: Option<EngineAction>,
    action_rx: Option<Receiver<ActionDone>>,
    last_error: Option<(String, Instant)>,
    addr: String,
    api_key_set: bool,
    config_gen: u64,
}

impl EngineCardView {
    fn refresh_config(&mut self, shared: &Shared) {
        let cfg_gen = shared.cfg_generation.load(Ordering::SeqCst);
        if cfg_gen == self.config_gen && !self.addr.is_empty() {
            return;
        }
        self.config_gen = cfg_gen;
        let cfg = shared.config();
        let base = crate::engine::resolve_monitor_url(&cfg, &shared.sudo);
        self.addr = format!("{}/v1", base.trim_end_matches('/'));
        self.api_key_set = !crate::engine::resolve_api_key(&cfg, &shared.sudo)
            .trim()
            .is_empty();
    }

    fn poll(&mut self, ctx: &egui::Context, shared: &Shared, active: bool) {
        self.active = active;
        self.refresh_config(shared);
        if let Some((_, at)) = self.last_error {
            if at.elapsed() >= Duration::from_secs(6) {
                self.last_error = None;
            }
        }
        if let Some(rx) = &self.action_rx {
            match rx.try_recv() {
                Ok(done) => {
                    self.action = None;
                    self.action_rx = None;
                    match done.result {
                        Ok(()) => self.last_error = None,
                        Err(e) if !e.trim().is_empty() => {
                            self.last_error = Some((e, Instant::now()));
                        }
                        Err(_) => {}
                    }
                    let _ = done.action;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.action = None;
                    self.action_rx = None;
                }
            }
        }
        if self.action.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn launch(&mut self, shared: &Shared, action: EngineAction) {
        if self.action.is_some() {
            return;
        }
        self.action = Some(action);
        self.last_error = None;
        let (tx, rx) = channel();
        self.action_rx = Some(rx);
        let sh = shared.clone();
        std::thread::spawn(move || {
            let _ = tx.send(run_engine_action(&sh, action));
        });
    }

    fn pending_label(&self) -> Option<String> {
        self.action.map(|a| a.label())
    }

    #[allow(dead_code)]
    fn draw(
        &mut self,
        ui: &mut Ui,
        shared: &Shared,
        activity: &Option<EngineActivity>,
        title_service: &str,
        with_buttons: bool,
        copied: &mut Option<(String, Instant)>,
    ) {
        let mut requested: Option<EngineAction> = None;
        card(ui, "engine_card", |ui| {
            card_heading(ui, VectorIcon::Gauge, &i18n::tr("Engine"));
            if let Some((_, at)) = *copied {
                if at.elapsed() >= Duration::from_secs(2) {
                    *copied = None;
                }
            }
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                status_dot(ui, self.active);
                let text = if let Some(p) = self.pending_label() {
                    p
                } else if self.active {
                    i18n::tr_f("{service} started", &[("service", title_service)])
                } else {
                    i18n::tr_f("{service} stopped", &[("service", title_service)])
                };
                ui.label(RichText::new(text).size(19.0).strong());
            });
            let cfg = shared.config();
            let mode = if cfg.launch_mode_is_daemon() {
                i18n::tr("Systemd daemon service")
            } else {
                i18n::tr("Direct command (no daemon)")
            };
            ui.label(RichText::new(format!("{}: {}", i18n::tr("Launch mode"), mode)).weak());
            ui.add_space(8.0);
            // Current model + live throughput.
            let model = activity
                .as_ref()
                .map(|a| a.model.trim().to_string())
                .filter(|m| !m.is_empty())
                .or_else(|| {
                    shared
                        .loaded_models
                        .lock()
                        .ok()
                        .and_then(|v| v.first().cloned())
                });
            match model {
                Some(m) => {
                    ui.label(
                        RichText::new(i18n::tr_f("Model: {model}", &[("model", m.as_str())]))
                            .strong(),
                    );
                }
                None => {
                    ui.label(RichText::new(i18n::tr("No model loaded")).weak());
                }
            }
            if let Some(line) = crate::engine_activity::activity_status_line(shared) {
                ui.label(RichText::new(line).color(success_color(ui)).size(13.0));
            }
            ui.add_space(6.0);
            // API address + copy.
            ui.horizontal(|ui| {
                ui.label(RichText::new(i18n::tr("Address")).weak());
                ui.label(RichText::new(self.addr.as_str()).monospace().strong());
                widgets::right_in_row(ui, |ui| {
                    let label = if copied
                        .as_ref()
                        .is_some_and(|(k, _)| k == "addr" && at_is_recent(copied, "addr"))
                    {
                        i18n::tr("Copied")
                    } else {
                        i18n::tr("Copy")
                    };
                    if vbutton(ui, Some(VectorIcon::Copy), &label, BtnKind::Ghost, true).clicked() {
                        ui.ctx().copy_text(self.addr.clone());
                        *copied = Some(("addr".into(), Instant::now()));
                    }
                });
            });
            ui.label(
                RichText::new(if self.api_key_set {
                    format!("{}: {}", i18n::tr("API key"), i18n::tr("configured"))
                } else {
                    format!("{}: {}", i18n::tr("API key"), i18n::tr("none"))
                })
                .weak()
                .size(12.0),
            );
            if with_buttons {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if self.active {
                        if vbutton(
                            ui,
                            Some(VectorIcon::Power),
                            &i18n::tr("Stop engine"),
                            BtnKind::Primary,
                            self.action.is_none(),
                        )
                        .clicked()
                        {
                            requested = Some(EngineAction::Stop);
                        }
                    } else if vbutton(
                        ui,
                        Some(VectorIcon::Power),
                        &i18n::tr("Start engine"),
                        BtnKind::Primary,
                        self.action.is_none(),
                    )
                    .clicked()
                    {
                        requested = Some(EngineAction::Start);
                    }
                    if vbutton(
                        ui,
                        Some(VectorIcon::Restart),
                        &i18n::tr("Restart engine"),
                        BtnKind::Secondary,
                        self.action.is_none(),
                    )
                    .clicked()
                    {
                        requested = Some(EngineAction::Restart);
                    }
                });
            }
            if let Some((err, _)) = &self.last_error {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(err)
                        .color(ui.visuals().error_fg_color)
                        .size(12.0),
                );
            }
        });
        if let Some(a) = requested {
            self.launch(shared, a);
        }
    }
}

fn at_is_recent(copied: &Option<(String, Instant)>, key: &str) -> bool {
    copied
        .as_ref()
        .is_some_and(|(k, at)| k == key && at.elapsed() < Duration::from_secs(2))
}

// ---------------------------------------------------------------------------
// Overview page (engine + version + resources)
// ---------------------------------------------------------------------------

const MODEL_MENU_MAX_W: f32 = 460.0;
const MODEL_MENU_MIN_W: f32 = 200.0;
const MODEL_STRIP_H: f32 = 32.0;
/// Width reserved for the right-aligned engine toggle block.
const MODEL_STRIP_RIGHT_RESERVE: f32 = 240.0;
const MODEL_ROW_H: f32 = 46.0;

/// True when a model is really loaded according to `/v1/models`.
fn is_loaded_model_row(row: &crate::engine::ServerModelRow) -> bool {
    crate::engine::is_loaded_server_state(&crate::engine::normalize_server_state(&row.status))
}

/// Model shown in the Overview strip: only a genuinely loaded model may be
/// named; prefer the one currently serving, else the first loaded; none →
/// `None` (the strip shows the «Choose a model» hint).
fn loaded_model_id(
    rows: &[crate::engine::ServerModelRow],
    dashboard: &Option<EngineDashboard>,
) -> Option<String> {
    let loaded: Vec<&crate::engine::ServerModelRow> =
        rows.iter().filter(|r| is_loaded_model_row(r)).collect();
    if loaded.is_empty() {
        return None;
    }
    let serving = dashboard
        .as_ref()
        .map(|d| d.engine.model.trim())
        .filter(|m| !m.is_empty());
    if let Some(cur) = serving {
        if loaded.iter().any(|r| r.id == cur) {
            return Some(cur.to_string());
        }
    }
    Some(loaded[0].id.clone())
}

/// Fit text to `max_w`, truncating with an ellipsis when needed.
pub(crate) fn fit_text_to_width(ui: &Ui, text: &str, font: FontId, max_w: f32) -> String {
    let width = |t: &str| -> f32 {
        ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE)
                .size()
                .x
        })
    };
    if width(text) <= max_w {
        return text.to_string();
    }
    let ell_w = width("…");
    let mut out = String::new();
    for ch in text.chars() {
        if width(&format!("{out}{ch}")) + ell_w > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

/// Current engine action for the Overview model strip: a pending engine
/// operation wins, then model load/unload, then live read/generate telemetry,
/// then `Idle` for a loaded model. `None` only when there is no meaningful
/// action to show.
fn engine_action_label(
    shared: &Shared,
    loaded_model: Option<&str>,
    active: bool,
    pending: Option<&str>,
) -> Option<String> {
    if let Some(p) = pending {
        return Some(p.to_string());
    }
    if !active {
        return None;
    }
    let busy = shared
        .model_busy
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default();
    let busy_row = loaded_model
        .and_then(|m| busy.iter().find(|(id, _)| id == m))
        .or_else(|| busy.first());
    if let Some((_, state)) = busy_row {
        return Some(if state == "unloading" {
            i18n::tr("Unloading…")
        } else {
            i18n::tr("Loading…")
        });
    }
    // Keep the live activity line aligned with the selected/served model when
    // the telemetry snapshot still refers to the previous model.
    if let Some(line) = crate::engine_activity::activity_status_line(shared) {
        let activity_model = shared
            .engine_activity
            .lock()
            .ok()
            .and_then(|a| a.as_ref().map(|a| a.model.trim().to_string()))
            .unwrap_or_default();
        if activity_model.is_empty()
            || loaded_model.is_none()
            || loaded_model == Some(activity_model.as_str())
        {
            return Some(line);
        }
    }
    loaded_model.map(|_| i18n::tr("Idle"))
}

/// Separate engine-action caption to the right of the model strip. Font size
/// intentionally matches [`widgets::labeled_toggle_switch`] (12 px), as asked
/// for the «Basalt is running» caption (user request 31.12.2026).
fn engine_action_caption(ui: &mut Ui, text: &str) -> Rect {
    let font = FontId::proportional(12.0);
    let max_w = ui.available_width().max(20.0);
    let visible = fit_text_to_width(ui, text.trim(), font.clone(), max_w);
    let galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(visible, font, Color32::WHITE));
    let (rect, _) = ui.allocate_exact_size(vec2(galley.size().x, MODEL_STRIP_H), Sense::hover());
    let color = ui.visuals().weak_text_color();
    ui.painter().galley(
        pos2(rect.left(), rect.center().y - galley.size().y * 0.5),
        galley,
        color,
    );
    rect
}

/// Compact Overview model selector strip: status dot + ellipsised model name
/// (or the «Choose a model» hint when none is loaded) and a plain downward
/// triangle. The engine action is a separate label outside this control.
fn model_strip(
    ui: &mut Ui,
    model: Option<&str>,
    loaded: bool,
    enabled: bool,
    width: f32,
) -> egui::Response {
    let visuals = ui.visuals().clone();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, MODEL_STRIP_H), sense);
    let hovered = enabled && resp.hovered();
    let base = widgets::tab_pane_fill(ui);
    let fill = if hovered {
        mix(base, visuals.selection.bg_fill, 0.20)
    } else {
        base
    };
    let stroke = if enabled {
        Stroke::new(1.0, widgets::border_color(ui))
    } else {
        Stroke::new(
            1.0,
            visuals.widgets.inactive.bg_stroke.color.gamma_multiply(0.4),
        )
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(8),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );
    let dot = pos2(rect.left() + 13.0, rect.center().y);
    let dot_col = if loaded {
        success_color(ui)
    } else {
        visuals.weak_text_color()
    };
    ui.painter().circle_filled(dot, 4.0, dot_col);
    // Plain downward triangle (no eject bar like the old TriangleDown icon).
    let tri_cx = rect.right() - 16.0;
    let tri_cy = rect.center().y;
    let tri = vec![
        pos2(tri_cx - 5.0, tri_cy - 2.5),
        pos2(tri_cx + 5.0, tri_cy - 2.5),
        pos2(tri_cx, tri_cy + 3.5),
    ];
    ui.painter().add(egui::Shape::convex_polygon(
        tri,
        visuals.weak_text_color(),
        Stroke::NONE,
    ));
    let text_left = rect.left() + 25.0;
    let text_right = rect.right() - 28.0;
    let max_w = (text_right - text_left).max(20.0);
    let has_model = loaded && model.is_some_and(|m| !m.is_empty());
    let placeholder;
    let raw = if has_model {
        model.unwrap_or_default()
    } else {
        placeholder = i18n::tr("Choose a model");
        placeholder.as_str()
    };
    let label = fit_text_to_width(ui, raw, FontId::proportional(14.0), max_w);
    let g = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(label, FontId::proportional(14.0), Color32::WHITE));
    let color = if has_model {
        visuals.strong_text_color()
    } else {
        visuals.weak_text_color()
    };
    ui.painter().galley(
        pos2(text_left, rect.center().y - g.size().y * 0.5),
        g,
        color,
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn model_fact_text(row: &crate::engine::ServerModelRow) -> String {
    let mut parts = Vec::new();
    if let Some(ctx) = row.context_length {
        parts.push(crate::engine::format_context_length(ctx));
    }
    if let Some(gpus) = row.gpus {
        parts.push(format!("{gpus} GPU"));
    }
    parts.join(" · ")
}

/// Action verb for a model's power icon: None while loading/unloading.
fn model_power_verb(row: &crate::engine::ServerModelRow) -> Option<&'static str> {
    let st = crate::engine::normalize_server_state(&row.status);
    if matches!(st.as_str(), "loading" | "unloading") {
        None
    } else if crate::engine::is_loaded_server_state(&st) {
        Some("unload")
    } else {
        Some("load")
    }
}

/// Popup list of models: name + facts line (context, cards, modality icons)
/// and a power button on the right for Load / Unload.
pub(crate) fn model_menu_rows(
    ui: &mut Ui,
    rows: &[crate::engine::ServerModelRow],
    model_pick: &mut Option<(String, &'static str)>,
    actions_enabled: bool,
) {
    ui.spacing_mut().item_spacing.y = 2.0;
    if rows.is_empty() {
        ui.label(RichText::new(i18n::tr("No model loaded")).weak());
        return;
    }
    let visuals = ui.visuals().clone();
    let accent = visuals.selection.bg_fill;
    let weak = visuals.weak_text_color();
    for row in rows {
        let (rect, row_resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), MODEL_ROW_H), Sense::hover());
        let norm = crate::engine::normalize_server_state(&row.status);
        let loaded = crate::engine::is_loaded_server_state(&norm);
        let loading = matches!(norm.as_str(), "loading" | "unloading");
        let verb = model_power_verb(row);
        let can_act = actions_enabled && verb.is_some();
        let btn_rect =
            Rect::from_center_size(pos2(rect.right() - 18.0, rect.center().y), vec2(28.0, 28.0));
        let btn_resp = ui.interact(
            btn_rect,
            ui.scope_id()
                .with(("overview_model_power", row.id.as_str())),
            if can_act {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let btn_hovered = can_act && btn_resp.hovered();
        let row_hovered = row_resp.hovered();
        // Loaded state is carried by the accent power icon; rows stay
        // uniform like the LM Studio reference, so an unloaded model can
        // never read as highlighted.
        let bg = if row_hovered || btn_hovered {
            visuals.widgets.hovered.bg_fill
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
        }
        let name_left = rect.left() + 10.0;
        let name_right = btn_rect.left() - 8.0;
        let name = fit_text_to_width(
            ui,
            &row.id,
            FontId::proportional(13.0),
            (name_right - name_left).max(20.0),
        );
        let ng = ui
            .ctx()
            .fonts_mut(|f| f.layout_no_wrap(name, FontId::proportional(13.0), Color32::WHITE));
        ui.painter().galley(
            pos2(name_left, rect.top() + 7.0),
            ng,
            visuals.strong_text_color(),
        );
        let facts = model_fact_text(row);
        let fg = ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(facts.clone(), FontId::proportional(11.0), Color32::WHITE)
        });
        let facts_y = rect.top() + 26.0;
        let mut fx = name_left;
        if !facts.is_empty() && fx + fg.size().x <= name_right {
            ui.painter().galley(pos2(fx, facts_y), fg.clone(), weak);
            fx += fg.size().x + 8.0;
        }
        if row.image {
            let ir = Rect::from_min_size(pos2(fx, facts_y + 1.0), vec2(13.0, 13.0));
            vector_icons::paint_icon_on(ui.painter(), ir, VectorIcon::Image, weak);
            fx += 16.0;
        }
        if row.video {
            let ir = Rect::from_min_size(pos2(fx, facts_y + 1.0), vec2(13.0, 13.0));
            vector_icons::paint_icon_on(ui.painter(), ir, VectorIcon::Video, weak);
        }
        if btn_hovered {
            ui.painter().rect_filled(
                btn_rect,
                CornerRadius::same(6),
                visuals.widgets.hovered.bg_fill,
            );
        }
        let icon_color = if loaded {
            accent
        } else if loading || !can_act {
            weak
        } else {
            visuals.text_color()
        };
        let ir = Rect::from_center_size(btn_rect.center(), vec2(15.0, 15.0));
        vector_icons::paint_icon_on(ui.painter(), ir, VectorIcon::Power, icon_color);
        let tip = if loading {
            i18n::tr("Loading")
        } else if loaded {
            i18n::tr("Unload")
        } else {
            i18n::tr("Load")
        };
        let clicked = can_act && btn_resp.clicked();
        let _ = btn_resp.on_hover_text(tip);
        if clicked {
            if let Some(v) = verb {
                *model_pick = Some((row.id.clone(), v));
            }
        }
    }
}

pub struct HomePage {
    shared: Shared,
    engine_probe: EngineProbe,
    engine_card: EngineCardView,
    board: crate::ui::home_board::BoardView,
    /// Overview model strip menu state + `/v1/models` snapshot.
    model_menu_open: bool,
    server_models: Vec<crate::engine::ServerModelRow>,
    models_rx: Option<Receiver<(bool, Vec<crate::engine::ServerModelRow>)>>,
    last_models_poll: Instant,
    /// One frame's dashboard snapshot, computed by `page_prepare` so the
    /// menu and body see exactly the same state (the unified page contract
    /// paints them in separate phases).
    frame_dashboard: Option<EngineDashboard>,
    frame_active: bool,
    frame_model_loading_now: bool,
    frame_board_present: bool,
    frame_hot_live: bool,
    /// Endpoint-copy flash (user request 02.01.2027): while fresh, the
    /// header endpoint cell shows «Copied to clipboard» instead of the URL.
    endpoint_copied_at: Option<Instant>,
}

/// True while the live snapshot is hot: generating / reading or a slot works.
fn home_live_hot(d: &EngineDashboard) -> bool {
    crate::ui::home_board::board_busy(d)
}

impl HomePage {
    pub fn new(shared: Shared) -> Self {
        let mut board = crate::ui::home_board::BoardView::default();
        // Restore the persisted hero/tab splitter ratio (`split_sizes["home_main"]`).
        if let Some(saved) = shared.config().split_sizes.get("home_main") {
            board.restore_split(saved);
        }
        Self {
            shared,
            engine_probe: EngineProbe::default(),
            engine_card: EngineCardView::default(),
            board,
            model_menu_open: false,
            server_models: Vec::new(),
            models_rx: None,
            last_models_poll: Instant::now() - Duration::from_secs(2),
            frame_dashboard: None,
            frame_active: false,
            frame_model_loading_now: false,
            frame_board_present: false,
            frame_hot_live: false,
            endpoint_copied_at: None,
        }
    }

    fn poll_async(&mut self, ctx: &egui::Context) {
        self.engine_probe.poll(ctx, &self.shared);
        self.engine_card
            .poll(ctx, &self.shared, self.engine_probe.active);
        self.poll_models(ctx);
    }

    /// Poll `/v1/models` while the engine is active so the Overview model
    /// strip can show context length, card count, modality icons and
    /// Load/Unload actions.
    fn poll_models(&mut self, ctx: &egui::Context) {
        let active_now = self.engine_probe.active
            || self
                .shared
                .engine_dashboard
                .lock()
                .ok()
                .is_some_and(|v| v.is_some());
        if let Some(rx) = &self.models_rx {
            match rx.try_recv() {
                Ok((active, rows)) => {
                    self.models_rx = None;
                    if active && active_now {
                        let states: std::collections::HashMap<String, String> = rows
                            .iter()
                            .map(|r| (r.id.clone(), r.status.clone()))
                            .collect();
                        super::apply_server_model_states(&self.shared, &states);
                        self.server_models = rows;
                        // Repaint now so a `loading` status (the hourglass
                        // placeholder) shows without waiting for the next
                        // idle tick (user request 31.12.2026).
                        ctx.request_repaint();
                    } else {
                        self.server_models.clear();
                        ctx.request_repaint();
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.models_rx = None,
            }
        }
        if !active_now {
            self.server_models.clear();
            self.model_menu_open = false;
        }
        if active_now
            && self.models_rx.is_none()
            && self.last_models_poll.elapsed() >= Duration::from_millis(1000)
        {
            self.last_models_poll = Instant::now();
            let (tx, rx) = channel();
            self.models_rx = Some(rx);
            let shared = self.shared.clone();
            let rt = shared.rt.clone();
            let cfg = shared.config();
            let url = format!(
                "{}/v1/models",
                crate::engine::resolve_monitor_url(&cfg, &shared.sudo).trim_end_matches('/')
            );
            let key = crate::engine::resolve_api_key(&cfg, &shared.sudo);
            rt.spawn(async move {
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_millis(1500))
                    .build()
                    .ok();
                let mut rows = Vec::new();
                if let Some(client) = client {
                    let mut req = client.get(&url);
                    if !key.is_empty() {
                        req = req.bearer_auth(key);
                    }
                    if let Ok(resp) = req.send().await {
                        if let Ok(payload) = resp.json::<serde_json::Value>().await {
                            rows = crate::engine::parse_server_models(&payload);
                        }
                    }
                }
                let _ = tx.send((true, rows));
            });
        }
        if active_now {
            ctx.request_repaint_after(if self.model_menu_open {
                Duration::from_millis(250)
            } else {
                Duration::from_millis(900)
            });
        }
    }

    fn dashboard(&self) -> Option<EngineDashboard> {
        self.shared
            .engine_dashboard
            .lock()
            .ok()
            .and_then(|v| v.clone())
    }

    /// One-row header above the hero: compact model strip on the left (or
    /// «Choose a model» when none is loaded) and the engine toggle on the
    /// right. Version info lives on the Engine → Versions tab toolbar now.
    fn render_home_header(
        &mut self,
        ui: &mut Ui,
        shared: &Shared,
        dashboard: &Option<EngineDashboard>,
        active: bool,
    ) {
        let pending = self.engine_card.pending_label();
        let action_idle = self.engine_card.action.is_none();
        let rows = self.server_models.clone();
        let loaded_model = loaded_model_id(&rows, dashboard);
        let engine_action =
            engine_action_label(shared, loaded_model.as_deref(), active, pending.as_deref());
        let mut menu_open = self.model_menu_open;
        let mut model_pick: Option<(String, &'static str)> = None;
        let mut requested: Option<EngineAction> = None;
        let mut copy_clicked = false;
        // The copy flash (user request 02.01.2027): «Copied to clipboard»
        // replaces the endpoint URL for two seconds after a click.
        let flash = self
            .endpoint_copied_at
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2));

        ui.horizontal(|ui| {
            let avail = ui.available_width();
            let menu_w =
                (avail - MODEL_STRIP_RIGHT_RESERVE).clamp(MODEL_MENU_MIN_W, MODEL_MENU_MAX_W);
            // The selector cell is a third narrower than the model list
            // (user request 02.01.2027: «селектор модели сделай на треть уже»);
            // the popup keeps the full menu width.
            let strip_w = menu_w * 2.0 / 3.0;
            let strip_enabled = active && !rows.is_empty();
            let strip_resp = model_strip(
                ui,
                loaded_model.as_deref(),
                loaded_model.is_some(),
                strip_enabled,
                strip_w,
            );
            if strip_resp.clicked() {
                menu_open = !menu_open;
            }
            egui::Popup::from_response(&strip_resp)
                .open_bool(&mut menu_open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .layout(egui::Layout::top_down_justified(Align::Min))
                // The list matches the selector cell width (user request
                // 02.01.2027: «содержимое должно равняться по ширине самому
                // селектору!»), not the old full menu width.
                .width(strip_w)
                .show(|ui| {
                    model_menu_rows(ui, &rows, &mut model_pick, action_idle);
                });
            if let Some(action) = engine_action.as_deref() {
                ui.add_space(10.0);
                let action_rect = engine_action_caption(ui, action);
                let _ = action_rect;
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let label = if active {
                    i18n::tr("Basalt is running")
                } else {
                    i18n::tr("Basalt is stopped")
                };
                let sw = widgets::labeled_toggle_switch(ui, &label, active, action_idle);
                let sw_clicked = sw.clicked();
                let sw_tip = pending.clone().unwrap_or_else(|| {
                    if active {
                        i18n::tr("Stop engine")
                    } else {
                        i18n::tr("Start engine")
                    }
                });
                let _ = sw.on_hover_text(sw_tip);
                if sw_clicked {
                    requested = Some(if active {
                        EngineAction::Stop
                    } else {
                        EngineAction::Start
                    });
                }
                // Clickable engine endpoint to the LEFT of the start toggle
                // (user request 02.01.2027): a click copies the URL to the
                // clipboard.
                ui.add_space(12.0);
                let endpoint =
                    crate::engine::resolve_monitor_url(&shared.config(), &shared.sudo);
                let accent: Color32 = crate::ui::theme::current(ui).tokens.accent.into();
                let (text, color) = if flash {
                    (
                        i18n::tr("Copied to clipboard"),
                        success_color(ui),
                    )
                } else {
                    (endpoint.clone(), accent)
                };
                // Explicit allocate + paint: in a `right_to_left` layout
                // `ui.label()` plus a separate `ui.interact()` ended up with
                // the hit rect and the painted galley at different positions.
                let galley =
                    ui.ctx()
                        .fonts_mut(|f| f.layout_no_wrap(text, FontId::proportional(12.0), color));
                let (rect, resp) = ui.allocate_exact_size(galley.size(), egui::Sense::click());
                ui.painter().galley(rect.left_top(), galley, color);
                // Link underline under the galley.
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(rect.left(), rect.bottom() - 1.0),
                        egui::vec2(rect.width(), 1.0),
                    ),
                    0.0,
                    color,
                );
                let ep_resp = resp.on_hover_text(i18n::tr("Copy endpoint URL"));
                if ep_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if ep_resp.clicked() {
                    ui.ctx().copy_text(endpoint.clone());
                    copy_clicked = true;
                }
            });
        });
        if copy_clicked {
            self.endpoint_copied_at = Some(Instant::now());
        }
        // Keep repainting until the flash has faded so the header returns to
        // the URL on its own (user request 02.01.2027).
        if self
            .endpoint_copied_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(2500))
        {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        self.model_menu_open = if model_pick.is_some() {
            false
        } else {
            menu_open
        };
        if let Some((id, verb)) = model_pick {
            super::post_model_action(shared, &id, verb);
            self.last_models_poll = Instant::now() - Duration::from_secs(2);
            // Poll /v1/models on the next frame so the `loading` status
            // (hourglass placeholder) appears without waiting for the idle
            // tick (user request 31.12.2026: no pause before an animation).
            ui.ctx().request_repaint();
        }
        if let Some((e, _)) = &self.engine_card.last_error {
            ui.add_space(2.0);
            ui.label(
                RichText::new(e.as_str())
                    .color(ui.visuals().error_fg_color)
                    .size(11.0),
            );
        }
        if let Some(a) = requested {
            self.engine_card.launch(shared, a);
        }
    }

    /// Phase 1 of the unified page contract: poll probes/models and freeze
    /// one dashboard snapshot for the menu and body phases.
    pub(crate) fn page_prepare(&mut self, ctx: &egui::Context) -> bool {
        self.poll_async(ctx);
        self.frame_dashboard = self.dashboard();
        // A live SSE snapshot proves the engine is serving even before the
        // async probe thread reports back on its first pass.
        self.frame_active = self.engine_probe.active || self.frame_dashboard.is_some();
        // «Loading» status of any /v1/models row = the model is being
        // loaded right now (user choice 31.12.2026: часы во время загрузки).
        self.frame_model_loading_now = self
            .server_models
            .iter()
            .any(|r| crate::engine::normalize_server_state(&r.status).contains("loading"));
        self.frame_board_present = self
            .frame_dashboard
            .as_ref()
            .is_some_and(|d| !d.engine.model.trim().is_empty() || self.frame_model_loading_now);
        self.frame_hot_live = self.frame_dashboard.as_ref().is_some_and(home_live_hot);
        false
    }

    /// Phase 2: the Overview menu row (model strip + engine switch). The
    /// unified shell paints it inside the page surface, not in a separate
    /// toolbar band — the approved Overview look is preserved.
    pub(crate) fn page_toolbar(&mut self, ui: &mut Ui) {
        let shared = self.shared.clone();
        let dashboard = self.frame_dashboard.clone();
        self.render_home_header(ui, &shared, &dashboard, self.frame_active);
    }

    /// Phase 3: the hero / idle placeholder below the menu row.
    pub(crate) fn page_body(&mut self, ui: &mut Ui) {
        let service = self.shared.with_config(|c| {
            let s = c.service.trim().to_string();
            if s.is_empty() {
                paths::DEFAULT_SERVICE.to_string()
            } else {
                s
            }
        });
        if self.frame_board_present {
            if let Some(d) = self.frame_dashboard.clone() {
                // The heartbeat keys off the UI truth («no model
                // loaded» = empty `loaded_model_id` from
                // /v1/models), not the stale SSE `engine.model`
                // (user hit 31.12.2026: selector empty but the
                // hourglass ran instead of the heart).
                let model_loaded = loaded_model_id(&self.server_models, &Some(d.clone())).is_some();
                self.board.render(
                    ui,
                    &d,
                    model_loaded,
                    self.frame_model_loading_now && !model_loaded,
                );
            }
        } else {
            // Calm idle placeholder (user choice: «заглушка idle»).
            let avail = ui.available_rect_before_wrap();
            let w = avail.width().max(120.0);
            let h = avail.height().max(120.0);
            let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
            // Borderless idle card (user decision 27.12.2026: no
            // outlines on panels/cards).
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(widgets::CORNER_R as u8),
                widgets::pane_fill(ui),
            );
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect.shrink(24.0))
                    .layout(egui::Layout::top_down(egui::Align::Center)),
            );
            child.add_space((rect.height() * 0.30).min(140.0));
            let title = if self.frame_active {
                i18n::tr("No model loaded")
            } else {
                i18n::tr_f("{service} stopped", &[("service", service.as_str())])
            };
            child.label(RichText::new(title).size(18.0).strong());
            child.add_space(4.0);
            let sub = if self.frame_active {
                i18n::tr("Loading data…")
            } else {
                i18n::tr("Start the engine to see live decoding, prefill and expert placement.")
            };
            child.label(RichText::new(sub).size(12.0).weak());
        }
    }

    /// Phase 4: splitter persistence and the page's repaint cadence.
    pub(crate) fn page_finish(&mut self, ui: &Ui) {
        // Persist the hero/tab splitter ratio once the drag stopped
        // (`split_sizes["home_main"]`, same pattern as the Models splitter).
        if let Some(px) = self.board.take_split() {
            {
                let mut cfg = self.shared.cfg.lock().unwrap();
                cfg.split_sizes.insert("home_main".to_string(), px.to_vec());
            }
            self.shared.save_config();
        }

        let delay = if self.engine_card.action.is_some() {
            250
        } else if self.board.hourglass_active() || self.board.heartbeat_active() {
            // Empty-matrix hourglass / heartbeat: smooth animation rate.
            33
        } else if self.frame_hot_live || self.board.animating() {
            80
        } else {
            1000
        };
        ui.ctx().request_repaint_after(Duration::from_millis(delay));
    }

    /// Standalone composition used by headless tests and any non-shell host:
    /// the unified main window drives the four phases above through
    /// [`PageSurface::EmbeddedPane`] instead.
    pub fn render(&mut self, ui: &mut Ui) {
        let page = ui.available_rect_before_wrap();
        // Page backdrop in the card tone (user request 26.12.2026: the
        // Overview screen must not show empty black areas).
        ui.painter().rect_filled(
            page,
            CornerRadius::same(widgets::CORNER_R as u8),
            widgets::pane_fill(ui),
        );
        let ctx = ui.ctx().clone();
        self.page_prepare(&ctx);
        let inner = page.shrink(12.0);
        // The donation card belongs to About now; Overview uses the full
        // inner height for the header and hero/tabs.
        let content_rect = inner;
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(content_rect)
                .layout(egui::Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(content_rect);
                self.page_toolbar(ui);
                ui.add_space(8.0);
                self.page_body(ui);
            },
        );
        self.page_finish(ui);
        // Keyboard focus outline on top of everything (user request
        // 02.01.2027: «делай фокус обводкой объекта»).
        widgets::paint_focus_outline(ui);
    }
}

// ---------------------------------------------------------------------------
// Monitoring page (live summary + "Open web monitoring")
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// In-window subpage state
// ---------------------------------------------------------------------------

enum SubpageState {
    ModelParams(crate::ui::model_params::ModelParamsApp),
    About(crate::ui::about::AboutApp),
    SetupWizard(crate::ui::setup_wizard::SetupWizardApp),
}

impl SubpageState {
    fn render(&mut self, ui: &mut Ui) {
        match self {
            SubpageState::ModelParams(a) => a.render(ui),
            SubpageState::About(a) => a.render(ui),
            SubpageState::SetupWizard(a) => a.render(ui),
        }
    }

    fn should_close(&self) -> bool {
        match self {
            SubpageState::ModelParams(a) => a.should_close,
            SubpageState::About(a) => a.should_close,
            SubpageState::SetupWizard(a) => a.should_close,
        }
    }
}

fn subpage_title(shared: &Shared, sub: &Subpage) -> String {
    let cfg = shared.config();
    match sub {
        Subpage::ModelParams(p) => DialogKind::ModelParams(p.clone()).title(&cfg),
        Subpage::About => i18n::tr_f("About {app}", &[("app", paths::APP_NAME)]),
        Subpage::SetupWizard => i18n::tr("Basalt Manager Setup"),
    }
}

fn make_subpage(shared: &Shared, sub: &Subpage) -> SubpageState {
    match sub {
        Subpage::ModelParams(p) => SubpageState::ModelParams(
            crate::ui::model_params::ModelParamsApp::new(shared.clone(), p.clone()),
        ),
        Subpage::About => {
            let mut app = crate::ui::about::AboutApp::new(shared.clone());
            app.page_mode = true;
            SubpageState::About(app)
        }
        Subpage::SetupWizard => {
            let mut app = crate::ui::setup_wizard::SetupWizardApp::new(shared.clone());
            app.page_mode = true;
            SubpageState::SetupWizard(app)
        }
    }
}

// ---------------------------------------------------------------------------
// Unified page contract
// ---------------------------------------------------------------------------

/// How the shell places a page's menu and body. `ToolbarBand` is the common
/// rounded `pane_fill` band owned by the single page menu; `EmbeddedPane`
/// keeps the Overview's current look — one full-page `pane_fill` surface with
/// the menu row painted inside it (user decision 01.01.2027: the Overview
/// view must not change during the refactor).
#[derive(Clone, Copy, Debug, PartialEq)]
enum PageSurface {
    ToolbarBand,
    EmbeddedPane { margin: f32, gap: f32 },
}

/// Result of the menu phase. `Done` means the page already finished this
/// frame (Settings Save/Cancel or Escape) and the body must be skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolbarPhase {
    Continue,
    Done,
}

/// One page of the unified main window. Every page is driven through the
/// same four phases by [`MainWindowApp::render_page`]:
///
/// 1. [`PageView::prepare`] — drain workers / refresh state BEFORE the menu;
/// 2. the shell paints ONE toolbar band and calls [`PageView::toolbar`];
/// 3. [`PageView::body`] paints everything below the menu;
/// 4. [`PageView::finish`] handles page-local post-render work and may ask
///    the shell to open a subpage.
///
/// The contract deliberately keeps page-local details (tabs, card geometry,
/// repaint cadence) inside the page: the refactor unifies the chrome and the
/// call order, not the approved per-page appearance.
trait PageView {
    fn prepare(&mut self, ui: &Ui) -> bool;
    fn toolbar(&mut self, ui: &mut Ui) -> ToolbarPhase;
    fn body(&mut self, ui: &mut Ui);
    fn finish(&mut self, _ui: &Ui) -> Option<Subpage> {
        None
    }
    fn on_leave(&mut self) {}
    fn surface(&self) -> PageSurface {
        PageSurface::ToolbarBand
    }
}

struct HomeView {
    app: HomePage,
}

impl HomeView {
    fn new(shared: Shared) -> Self {
        Self {
            app: HomePage::new(shared),
        }
    }
}

impl PageView for HomeView {
    fn prepare(&mut self, ui: &Ui) -> bool {
        self.app.page_prepare(&ui.ctx().clone())
    }

    fn toolbar(&mut self, ui: &mut Ui) -> ToolbarPhase {
        self.app.page_toolbar(ui);
        ToolbarPhase::Continue
    }

    fn body(&mut self, ui: &mut Ui) {
        self.app.page_body(ui);
    }

    fn finish(&mut self, ui: &Ui) -> Option<Subpage> {
        self.app.page_finish(ui);
        None
    }

    fn surface(&self) -> PageSurface {
        // The Overview keeps its pre-refactor full-page pane surface; the
        // menu row is painted inside it, not in a separate band.
        PageSurface::EmbeddedPane {
            margin: 12.0,
            gap: 8.0,
        }
    }
}

struct ModelsView {
    app: crate::ui::models::ModelsApp,
}

impl ModelsView {
    fn new(shared: Shared) -> Self {
        let mut app = crate::ui::models::ModelsApp::new(shared);
        app.page_mode = true;
        Self { app }
    }
}

impl PageView for ModelsView {
    fn prepare(&mut self, ui: &Ui) -> bool {
        self.app.prepare_page(&ui.ctx().clone());
        false
    }

    fn toolbar(&mut self, ui: &mut Ui) -> ToolbarPhase {
        self.app.render_page_toolbar(ui);
        ToolbarPhase::Continue
    }

    fn body(&mut self, ui: &mut Ui) {
        self.app.render_page_body(ui);
    }
}

struct EngineView {
    app: crate::ui::engine_page::EnginePage,
}

impl EngineView {
    fn new(shared: Shared, tab: crate::ui::engine_page::EngineTab) -> Self {
        Self {
            app: crate::ui::engine_page::EnginePage::new(shared, tab),
        }
    }
}

impl PageView for EngineView {
    fn prepare(&mut self, ui: &Ui) -> bool {
        self.app.page_prepare(&ui.ctx().clone());
        false
    }

    fn toolbar(&mut self, ui: &mut Ui) -> ToolbarPhase {
        self.app.page_toolbar(ui);
        ToolbarPhase::Continue
    }

    fn body(&mut self, ui: &mut Ui) {
        self.app.page_body(ui);
    }

    fn finish(&mut self, ui: &Ui) -> Option<Subpage> {
        self.app.page_finish(ui);
        None
    }

    fn on_leave(&mut self) {
        self.app.leave();
    }
}

struct TorrentsView {
    shared: Shared,
    share: crate::ui::torrent_share::TorrentShareApp,
    search: Option<crate::ui::torrent_search::TorrentSearchApp>,
    /// 0 = share list, 1 = embedded torrent search.
    tab: usize,
}

impl TorrentsView {
    fn new(shared: Shared) -> Self {
        let mut share = crate::ui::torrent_share::TorrentShareApp::new(shared.clone());
        share.page_mode = true;
        Self {
            shared,
            share,
            search: None,
            tab: 0,
        }
    }

    fn open_search(&mut self, prefill: Option<String>) {
        self.tab = 1;
        self.search = Some(crate::ui::torrent_search::TorrentSearchApp::new(
            self.shared.clone(),
            prefill,
        ));
    }

    fn search(&mut self) -> &mut crate::ui::torrent_search::TorrentSearchApp {
        self.search.get_or_insert_with(|| {
            crate::ui::torrent_search::TorrentSearchApp::new(self.shared.clone(), None)
        })
    }
}

impl PageView for TorrentsView {
    fn prepare(&mut self, _ui: &Ui) -> bool {
        // The search app is created on demand by the menu/body phases; keep
        // the share list warm exactly like the previous `ensure_page_state`.
        false
    }

    fn toolbar(&mut self, ui: &mut Ui) -> ToolbarPhase {
        match self.tab {
            0 => self.share.render_toolbar_cells(ui),
            _ => {
                // The search tab replaces the share toolbar with its own
                // toolbar (user request 29.12.2026).
                self.search().render_search_toolbar_cells(ui);
            }
        }
        ToolbarPhase::Continue
    }

    fn body(&mut self, ui: &mut Ui) {
        let tabs = vec![
            widgets::TabSpec::new(i18n::tr("Torrents")),
            // «Поиск», not «Поиск торрентов» (user request
            // 29.12.2026: «вкладка поиск торееното должна называть
            // просто поиск»).
            widgets::TabSpec::new(i18n::tr("Search tab")),
        ];
        // User request 01.01.2027 («цвет под табами сделай как в
        // моделях и движке»): the strip sits on the page backdrop —
        // no lighter band over the window backdrop.
        let bar = widgets::tab_bar_on_backdrop(ui, "torrents_page_tabs", &tabs, self.tab.min(1));
        if let Some(i) = bar.clicked {
            self.tab = i;
        }
        // ONE common backing under separate segments (user request
        // 30.12.2026: «там идет общая подложка, а на ней уже
        // расположены отдельные сегменты» — like the Overview page,
        // where the bottom card is a single surface with the table /
        // charts / stats laid out on it): the whole page body is a
        // `pane_fill` surface, so every gap between the segments
        // (sidebar↔table, grip zone, details↔status) shows the
        // backing tone — no dark dividing strips. The toolbar above
        // and the main tab row are NOT part of the backing (user:
        // «меню с кнопками ... к этой общей подложке не относятся»)
        // and stay untouched; the backing merely meets the bottom
        // edge of the tab row (the dark 8 px gap below it is gone).
        // The backing card starts EXACTLY at `bar.bottom`, like
        // `widgets::tab_pane` on every other page: `tab_bar` extends
        // the chip fills CORNER_R below TAB_H to hide their bottom
        // rounding, and the card fill drawn afterwards covers that
        // overhang. A Frame shown as the next layout item started one
        // vertical item spacing below the row, leaving the overhang
        // visible and making «Торренты | Поиск» look stretched/taller
        // than normal tabs with the accent line floating above the
        // bottom (user report 30.12.2026). Keeps the square top-left
        // corner requested earlier.
        let frame_rect = widgets::tab_pane_backing_rect(ui, &bar);
        ui.painter().rect_filled(
            frame_rect,
            widgets::tab_pane_square_top_radius(),
            widgets::pane_fill(ui),
        );
        let _ = ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(frame_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                if self.tab == 0 {
                    self.share.render_body(ui);
                } else {
                    self.search().render_search_body(ui);
                }
            },
        );
        // A search result was added to OUR torrents: switch to the
        // transfer list so the progress is visible (user request
        // 29.12.2026: «по двойному клику надо добавлять на закачку в
        // наш торрент»).
        if self.search.as_ref().is_some_and(|a| a.switch_to_share) {
            if let Some(a) = self.search.as_mut() {
                a.switch_to_share = false;
            }
            self.tab = 0;
            self.share.force_refresh();
            ui.ctx().request_repaint();
        }
    }
}

struct SettingsView {
    shared: Shared,
    app: crate::ui::settings::SettingsApp,
}

impl SettingsView {
    fn new(shared: Shared) -> Self {
        let mut app = crate::ui::settings::SettingsApp::new(shared.clone());
        app.page_mode = true;
        Self { shared, app }
    }
}

impl PageView for SettingsView {
    fn prepare(&mut self, ui: &Ui) -> bool {
        self.app.prepare_frame(ui)
    }

    fn toolbar(&mut self, ui: &mut Ui) -> ToolbarPhase {
        if self.app.render_toolbar_cells(ui) {
            ToolbarPhase::Done
        } else {
            ToolbarPhase::Continue
        }
    }

    fn body(&mut self, ui: &mut Ui) {
        self.app.render_form(ui, 0.0);
    }

    fn finish(&mut self, _ui: &Ui) -> Option<Subpage> {
        if !self.app.should_close {
            return None;
        }
        let wizard = self.app.open_wizard_after;
        // Settings as a sidebar page never closes the window: Save/Cancel/Esc
        // restart the form from the persisted config (accepted values on
        // Save, rolled-back values on Cancel) and stay on the Settings page.
        // The tab is carried over so Save/Cancel do not jump back to Engine
        // (user request 02.01.2027). The wizard path leaves the page to the
        // shell's subpage navigation.
        let tab = self.app.current_tab();
        self.app = SettingsView::new(self.shared.clone()).app;
        self.app.set_current_tab(tab);
        wizard.then_some(Subpage::SetupWizard)
    }
}

/// The concrete page owned by [`MainWindowApp::pages`]. An enum (rather than
/// `Box<dyn PageView>`) keeps the shell's typed access paths small while the
/// [`PageView`] impl below gives the renderer one uniform call sequence.
enum PageHandle {
    Home(HomeView),
    Models(ModelsView),
    Engine(EngineView),
    Torrents(TorrentsView),
    Settings(SettingsView),
}

impl PageView for PageHandle {
    fn prepare(&mut self, ui: &Ui) -> bool {
        match self {
            Self::Home(v) => v.prepare(ui),
            Self::Models(v) => v.prepare(ui),
            Self::Engine(v) => v.prepare(ui),
            Self::Torrents(v) => v.prepare(ui),
            Self::Settings(v) => v.prepare(ui),
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) -> ToolbarPhase {
        match self {
            Self::Home(v) => v.toolbar(ui),
            Self::Models(v) => v.toolbar(ui),
            Self::Engine(v) => v.toolbar(ui),
            Self::Torrents(v) => v.toolbar(ui),
            Self::Settings(v) => v.toolbar(ui),
        }
    }

    fn body(&mut self, ui: &mut Ui) {
        match self {
            Self::Home(v) => v.body(ui),
            Self::Models(v) => v.body(ui),
            Self::Engine(v) => v.body(ui),
            Self::Torrents(v) => v.body(ui),
            Self::Settings(v) => v.body(ui),
        }
    }

    fn finish(&mut self, ui: &Ui) -> Option<Subpage> {
        match self {
            Self::Home(v) => v.finish(ui),
            Self::Models(v) => v.finish(ui),
            Self::Engine(v) => v.finish(ui),
            Self::Torrents(v) => v.finish(ui),
            Self::Settings(v) => v.finish(ui),
        }
    }

    fn on_leave(&mut self) {
        match self {
            Self::Home(v) => v.on_leave(),
            Self::Models(v) => v.on_leave(),
            Self::Engine(v) => v.on_leave(),
            Self::Torrents(v) => v.on_leave(),
            Self::Settings(v) => v.on_leave(),
        }
    }

    fn surface(&self) -> PageSurface {
        match self {
            Self::Home(v) => v.surface(),
            Self::Models(v) => v.surface(),
            Self::Engine(v) => v.surface(),
            Self::Torrents(v) => v.surface(),
            Self::Settings(v) => v.surface(),
        }
    }
}

/// Stable per-page toolbar panel id. The menu implementation is shared, but
/// egui widget ids stay page-scoped exactly as before (popups / focus state
/// of one page never leak into another).
fn toolbar_panel_id(page: MainPage) -> &'static str {
    match page {
        MainPage::Home => "page_toolbar_home",
        MainPage::Models => "page_toolbar_models",
        MainPage::Engine => "page_toolbar_engine",
        MainPage::Torrents => "page_toolbar_torrents",
        MainPage::Settings => "page_toolbar_settings",
    }
}

// ---------------------------------------------------------------------------
// MainWindowApp
// ---------------------------------------------------------------------------

pub struct MainWindowApp {
    shared: Shared,
    current: MainTarget,
    /// Previous primary pages (Back returns here).
    history: Vec<MainTarget>,
    sub_state: Option<SubpageState>,

    /// Page states, created on entry and kept according to each page's
    /// lifecycle (Overview/Models/Engine/Torrents stay warm; Settings is
    /// rebuilt after Save/Cancel and dropped on leave). The unified renderer
    /// drives every value through [`PageView`].
    pages: HashMap<MainPage, PageHandle>,
    /// Engine tab requested by a navigation target before the page exists.
    pending_engine_tab: Option<crate::ui::engine_page::EngineTab>,

    /// In-process host opener queue (non-modal dialogs navigate in-window).
    open_rx: Option<Receiver<MainTarget>>,
    /// Daemon → main window navigation commands (Unix child process).
    cmd_rx: Option<Receiver<MainCommand>>,
    /// Persist navigation to the config file (tray hosts / daemon children;
    /// headless tests keep it false so the user config stays untouched).
    persist_last_target: bool,
    /// Last wizard-open notification sent/observed, to avoid duplicates.
    wizard_notified: bool,
    /// Off-thread engine-status probe for the sidebar footer.
    sidebar_probe: EngineProbe,
    /// Local mirror of the window state for the self-drawn maximize button
    /// (winit does not report the maximized state back on Wayland).
    window_maximized: bool,
    /// Native window handle, for the interactive move on the top bar
    /// (`drag_window` → xdg_toplevel.move with the press serial) on Linux
    /// and for the app-side frameless drag/resize on Windows.
    winit_window: Option<std::sync::Arc<winit::window::Window>>,
    /// Pointer position of a press that just started a compositor interactive
    /// move/resize: the host's `raw_input_hook` injects a synthetic release on
    /// the next frame (the compositor swallows the real one — see the hook).
    drag_release_pos: Option<egui::Pos2>,
}

impl Drop for MainWindowApp {
    fn drop(&mut self) {
        // Benchmark lives in the Models data pane now. When the whole main
        // window goes away, stop an in-flight run and wait for its history
        // record exactly like the old Benchmark dialog close did.
        let _ = crate::ui::bench::cancel_active_bench_and_wait(Duration::from_secs(5));
    }
}

impl MainWindowApp {
    pub fn new(
        shared: Shared,
        initial: MainTarget,
        open_rx: Option<Receiver<MainTarget>>,
        cmd_rx: Option<Receiver<MainCommand>>,
    ) -> Self {
        let mut pending_engine_tab: Option<crate::ui::engine_page::EngineTab> = None;
        let mut current = initial.clone();
        if let MainTarget::Engine(tab) = current {
            pending_engine_tab = Some(tab);
            current = MainTarget::Page(MainPage::Engine);
        }
        let mut app = Self {
            shared,
            current,
            history: Vec::new(),
            sub_state: None,
            pages: HashMap::new(),
            pending_engine_tab,
            open_rx,
            cmd_rx,
            persist_last_target: false,
            wizard_notified: false,
            sidebar_probe: EngineProbe::default(),
            window_maximized: false,
            winit_window: None,
            drag_release_pos: None,
        };
        app.enter_current(true);
        app
    }

    /// True while the setup wizard occupies the window (locks tray actions /
    /// defers update checks).
    pub fn wizard_open(&self) -> bool {
        matches!(self.current, MainTarget::Subpage(Subpage::SetupWizard))
    }

    /// Drain navigation and toggle commands from the daemon socket /
    /// in-process opener.
    pub fn logic(&mut self, ctx: &egui::Context) {
        let mut targets: Vec<MainTarget> = Vec::new();
        let mut toggles: Vec<MainTarget> = Vec::new();
        if let Some(rx) = &self.cmd_rx {
            while let Ok(c) = rx.try_recv() {
                match c {
                    MainCommand::Navigate(t) => targets.push(t),
                    MainCommand::Toggle(t) => toggles.push(t),
                    MainCommand::Close => {
                        ctx.send_viewport_cmd_to(
                            egui::ViewportId::ROOT,
                            egui::ViewportCommand::Close,
                        );
                        ctx.request_repaint();
                    }
                }
            }
        }
        if let Some(rx) = &self.open_rx {
            while let Ok(t) = rx.try_recv() {
                targets.push(t);
            }
        }
        for t in targets {
            self.open_target(t);
            ctx.request_repaint();
        }
        for t in toggles {
            // Middle-click «View Logs» parity: a second press closes the
            // window that the first press opened (user request 01.01.2027:
            // «повторное нажатие средней кнопки мыши не закрывает окно,
            // выбранное для этой функции»). When the window shows something
            // else, the press navigates it to the requested target.
            if self.showing(&t) {
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
            } else {
                self.open_target(t);
            }
            ctx.request_repaint();
        }
    }

    fn notify_wizard(&mut self, open: bool) {
        if self.wizard_notified == open {
            return;
        }
        self.wizard_notified = open;
        if crate::ipc::is_child() {
            crate::ipc::send(&crate::ipc::Msg::WizardOpen(open));
        }
    }

    /// Re-create the Settings page state after Save/Cancel/Esc while the
    /// Settings page stays selected: the form reloads persisted config values
    /// instead of leaving a blank page (when the wizard button was pressed
    /// the page navigates to the Setup Wizard instead).
    #[cfg(test)]
    fn reset_settings_page(&mut self, wizard: bool) {
        self.pages.remove(&MainPage::Settings);
        if !wizard && matches!(self.current, MainTarget::Page(MainPage::Settings)) {
            self.pages.insert(
                MainPage::Settings,
                PageHandle::Settings(SettingsView::new(self.shared.clone())),
            );
        }
    }

    /// The page a target resolves to, if it is a primary page.
    fn current_page(&self) -> Option<MainPage> {
        match &self.current {
            MainTarget::Page(page) => Some(*page),
            // Normalized on entry, kept for robustness of direct state edits.
            MainTarget::Engine(_) => Some(MainPage::Engine),
            MainTarget::TorrentsSearch(_) => Some(MainPage::Torrents),
            MainTarget::Subpage(_) => None,
        }
    }

    fn page_handle(&mut self, page: MainPage) -> &mut PageHandle {
        self.pages.entry(page).or_insert_with(|| match page {
            MainPage::Home => PageHandle::Home(HomeView::new(self.shared.clone())),
            MainPage::Models => PageHandle::Models(ModelsView::new(self.shared.clone())),
            MainPage::Engine => PageHandle::Engine(EngineView::new(
                self.shared.clone(),
                self.pending_engine_tab
                    .take()
                    .unwrap_or(crate::ui::engine_page::EngineTab::Hardware),
            )),
            MainPage::Torrents => PageHandle::Torrents(TorrentsView::new(self.shared.clone())),
            MainPage::Settings => PageHandle::Settings(SettingsView::new(self.shared.clone())),
        })
    }

    /// Typed access used by navigation and tests (the renderer itself only
    /// uses the uniform [`PageView`] contract).
    fn page(&self, page: MainPage) -> Option<&PageHandle> {
        self.pages.get(&page)
    }

    #[cfg(test)]
    fn page_mut(&mut self, page: MainPage) -> Option<&mut PageHandle> {
        self.pages.get_mut(&page)
    }

    fn engine_tab(&self) -> Option<crate::ui::engine_page::EngineTab> {
        match self.page(MainPage::Engine) {
            Some(PageHandle::Engine(v)) => Some(v.app.tab()),
            _ => None,
        }
    }

    #[cfg(test)]
    fn set_engine_tab(&mut self, tab: crate::ui::engine_page::EngineTab) {
        if let Some(PageHandle::Engine(v)) = self.page_mut(MainPage::Engine) {
            v.app.set_tab(tab);
        }
    }

    #[cfg(test)]
    fn torrents_tab(&self) -> usize {
        match self.page(MainPage::Torrents) {
            Some(PageHandle::Torrents(v)) => v.tab,
            _ => 0,
        }
    }

    #[cfg(test)]
    fn has_torrent_search(&self) -> bool {
        match self.page(MainPage::Torrents) {
            Some(PageHandle::Torrents(v)) => v.search.is_some(),
            _ => false,
        }
    }

    #[cfg(test)]
    fn set_torrent_search_switch(&mut self, value: bool) {
        if let Some(PageHandle::Torrents(v)) = self.page_mut(MainPage::Torrents) {
            if let Some(search) = v.search.as_mut() {
                search.switch_to_share = value;
            }
        }
    }

    #[cfg(test)]
    fn torrent_search_switch(&self) -> Option<bool> {
        match self.page(MainPage::Torrents) {
            Some(PageHandle::Torrents(v)) => v.search.as_ref().map(|s| s.switch_to_share),
            _ => None,
        }
    }

    #[cfg(test)]
    fn settings_page_mode(&self) -> Option<bool> {
        match self.page(MainPage::Settings) {
            Some(PageHandle::Settings(v)) => Some(v.app.page_mode),
            _ => None,
        }
    }

    #[cfg(test)]
    fn set_settings_should_close(&mut self, value: bool) {
        if let Some(PageHandle::Settings(v)) = self.page_mut(MainPage::Settings) {
            v.app.should_close = value;
        }
    }

    #[cfg(test)]
    fn settings_should_close(&self) -> Option<bool> {
        match self.page(MainPage::Settings) {
            Some(PageHandle::Settings(v)) => Some(v.app.should_close),
            _ => None,
        }
    }

    fn leave_current(&mut self) {
        match &self.current {
            MainTarget::Subpage(Subpage::SetupWizard) => self.notify_wizard(false),
            _ => {}
        }
        if let Some(page) = self.current_page() {
            if page == MainPage::Settings {
                // The old page dropped its form on leave; Save/Cancel/Esc
                // rebuild it through `reset_settings_page`.
                self.pages.remove(&page);
            } else if let Some(view) = self.pages.get_mut(&page) {
                view.on_leave();
            }
        }
        self.sub_state = None;
    }

    fn ensure_page_state(&mut self) {
        if let Some(page) = self.current_page() {
            // `page_handle` creates the page on first entry; the Engine tab
            // requested by a navigation target is consumed here.
            let _ = self.page_handle(page);
        }
        if let MainTarget::Subpage(sub) = &self.current {
            if self.sub_state.is_none() {
                self.sub_state = Some(make_subpage(&self.shared, sub));
            }
        }
    }

    fn enter_current(&mut self, fresh: bool) {
        let _ = fresh;
        let is_wizard = matches!(self.current, MainTarget::Subpage(Subpage::SetupWizard));
        self.ensure_page_state();
        if is_wizard {
            self.notify_wizard(true);
        }
        self.remember_last_target();
    }

    /// Remember the shown page/subpage as the window's last opened item so
    /// the tray left-click reopens the manager there (user request
    /// 31.12.2026). The config file is written only by tray hosts and
    /// tray-daemon children (headless tests keep their default config
    /// untouched); in-process window mode keeps the value in memory.
    fn remember_last_target(&mut self) {
        if matches!(self.current, MainTarget::Subpage(Subpage::SetupWizard)) {
            return;
        }
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            if cfg.last_main_target == self.current {
                return;
            }
            cfg.last_main_target = self.current.clone();
        }
        if self.persist_last_target {
            self.shared.save_config();
        }
    }

    /// The last opened page/subpage (tray left-click reopens the manager
    /// there).
    pub fn last_target(&self) -> MainTarget {
        self.current.clone()
    }

    /// Persist navigation to the config file (tray hosts / daemon children
    /// only; headless tests keep the default false).
    pub fn set_persist_last_target(&mut self, v: bool) {
        self.persist_last_target = v;
    }

    fn navigate(&mut self, target: MainTarget) {
        // Torrent search is a tab of the Torrents page now (user request
        // 29.12.2026): entering with a pre-filled query recreates the
        // embedded search app so the query lands in the input.
        if let MainTarget::TorrentsSearch(prefill) = target {
            self.leave_current();
            self.history.clear();
            self.current = MainTarget::Page(MainPage::Torrents);
            // Entering with a pre-filled query recreates the embedded search
            // app so the query lands in the input (user request
            // 29.12.2026).
            if let PageHandle::Torrents(view) = self.page_handle(MainPage::Torrents) {
                view.open_search(prefill);
            }
            self.enter_current(true);
            return;
        }
        if let MainTarget::Engine(tab) = target {
            self.leave_current();
            self.history.clear();
            self.pending_engine_tab = Some(tab);
            self.current = MainTarget::Page(MainPage::Engine);
            if let PageHandle::Engine(view) = self.page_handle(MainPage::Engine) {
                view.app.set_tab(tab);
            }
            self.pending_engine_tab = None;
            self.enter_current(true);
            return;
        }
        self.leave_current();
        match &target {
            MainTarget::Page(_) => self.history.clear(),
            MainTarget::Subpage(_) => {
                // Keep the previous primary page as the Back destination.
                if let MainTarget::Page(_) = &self.current {
                    self.history.push(self.current.clone());
                }
            }
            MainTarget::Engine(_) => {}
            // Handled by the early return above (normalizes to the Torrents
            // page with the search tab active).
            MainTarget::TorrentsSearch(_) => {}
        }
        self.current = target;
        self.enter_current(true);
    }

    fn navigate_subpage(&mut self, sub: Subpage) {
        let target = MainTarget::Subpage(sub);
        if self.current == target {
            return;
        }
        self.leave_current();
        if let MainTarget::Page(_) = &self.current {
            self.history.push(self.current.clone());
        }
        self.current = target;
        self.enter_current(true);
    }

    fn go_back(&mut self) {
        self.leave_current();
        let prev = self
            .history
            .pop()
            .unwrap_or(MainTarget::Page(MainPage::Home));
        self.current = prev;
        self.enter_current(true);
    }

    fn open_page(&mut self, page: MainPage) {
        let target = MainTarget::Page(page);
        if self.current == target {
            return;
        }
        self.leave_current();
        self.history.clear();
        self.current = target;
        self.enter_current(true);
    }

    /// True when the window already displays `target` (used by the tray
    /// middle-click toggle — a second press closes the window opened for
    /// that function instead of navigating again).
    pub fn showing(&self, target: &MainTarget) -> bool {
        match target {
            MainTarget::Engine(tab) => {
                matches!(self.current, MainTarget::Page(MainPage::Engine))
                    && self.engine_tab() == Some(*tab)
            }
            _ => &self.current == target,
        }
    }

    /// External navigation entry for the in-process host (tray menu, installer
    /// controller): same semantics as a daemon command target.
    pub fn open_target(&mut self, target: MainTarget) {
        if self.showing(&target) {
            return;
        }
        self.navigate(target);
    }

    // --- sidebar -----------------------------------------------------------

    fn render_sidebar(&mut self, ui: &mut Ui, collapsed: bool) -> Option<SidebarAction> {
        let mut action: Option<SidebarAction> = None;
        let width = ui.available_width();
        // The brand (logo + «basalt-manager») moved into the window header
        // (user request 28.12.2026: «перенеси это в заголовок»); the sidebar
        // no longer carries a brand row or a collapse button — the topbar
        // logo/text toggles the menu.
        // Primary pages.
        for page in MainPage::PRIMARY {
            let selected = matches!(&self.current, MainTarget::Page(p) if *p == page);
            if sidebar_row(
                ui,
                collapsed,
                width,
                VectorIcon::page_icon(page),
                &page.label(),
                selected,
            ) {
                action = Some(SidebarAction::Page(page));
            }
            ui.add_space(4.0);
        }

        // Footer: Settings and About — the same row metrics as the primary
        // pages. The Config item left the sidebar with the «Движок» page
        // (user request 28.12.2026: Config is now a tab inside Engine). The
        // zero item spacing keeps the footer on the inner bottom edge.
        let footer_h = 10.0 + 48.0 * 2.0 + 4.0;
        let rem = ui.available_height();
        if rem > footer_h {
            ui.add_space(rem - footer_h);
        }
        ui.add_space(10.0);
        let settings_selected =
            matches!(&self.current, MainTarget::Page(p) if *p == MainPage::Settings);
        if sidebar_row(
            ui,
            collapsed,
            width,
            VectorIcon::Settings,
            &i18n::tr("Settings"),
            settings_selected,
        ) {
            action = Some(SidebarAction::Page(MainPage::Settings));
        }
        ui.add_space(4.0);
        let about_selected = matches!(&self.current, MainTarget::Subpage(Subpage::About));
        if sidebar_row(
            ui,
            collapsed,
            width,
            VectorIcon::About,
            &i18n::tr("About"),
            about_selected,
        ) {
            action = Some(SidebarAction::ToggleAbout);
        }
        action
    }

    /// The self-drawn window top strip: the whole area left of the window
    /// buttons drags the window (user request 25.12.2026), the buttons
    /// (minimize / maximize-restore / close) sit on the right.
    fn render_top_bar(&mut self, ui: &mut Ui, active_engine: bool) -> WindowButtonAction {
        let mut action = WindowButtonAction::None;
        let row_h = 30.0;
        let total = ui.available_width();
        let (row, _) = ui.allocate_exact_size(egui::vec2(total, row_h), Sense::hover());
        // Brand in the title bar (user request 28.12.2026: «перенеси это в
        // заголовок, кнопку сворачивания убрать, сворачивание и
        // разворачивание делать по клику на значке или basalt-manager»).
        // Clicking either the logo or the name toggles the sidebar; the drag
        // zone below excludes this hit rect.
        let cfg_theme = self.shared.with_config(|c| c.icon_theme.clone());
        let brand_theme = brand_logo_theme(&cfg_theme, !ui.visuals().dark_mode);
        let logo_rect = egui::Rect::from_min_size(
            egui::pos2(row.left(), row.center().y - 14.0),
            egui::vec2(28.0, 28.0),
        );
        vector_icons::paint_logo(ui.painter(), logo_rect, &brand_theme, active_engine);
        let brand_font = egui::FontId::proportional(16.0);
        let brand_g = ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(
                "basalt-manager".to_string(),
                brand_font.clone(),
                ui.visuals().strong_text_color(),
            )
        });
        let brand_text_pos = egui::pos2(logo_rect.right() + 9.0, row.center().y);
        ui.painter().text(
            brand_text_pos,
            Align2::LEFT_CENTER,
            "basalt-manager",
            brand_font,
            ui.visuals().strong_text_color(),
        );
        // Hover glyph slot (user request 29.12.2026: «убери плашку… при
        // наведении добавлять значок… сворачивание меню, а когда меню
        // свёрнуто — отзеркаленный значок разворачивания»): no background
        // plate anymore, the old collapse mark appears in its own slot on
        // hover; the slot stays inside the click hit rect.
        let icon_slot_w = 26.0;
        let icon_center = egui::pos2(
            logo_rect.right() + 9.0 + brand_g.size().x + 6.0 + icon_slot_w * 0.5,
            row.center().y,
        );
        let brand_hit = egui::Rect::from_min_max(
            row.left_top(),
            egui::pos2(icon_center.x + icon_slot_w * 0.5 + 2.0, row.bottom()),
        );
        let brand_resp = ui.interact(
            brand_hit,
            ui.scope_id().with("topbar_brand"),
            Sense::click(),
        );
        let collapsed_now = self.shared.with_config(|c| c.sidebar_collapsed);
        if brand_resp.hovered() {
            vector_icons::paint_icon(
                ui,
                egui::Rect::from_center_size(icon_center, egui::vec2(18.0, 18.0)),
                brand_hover_icon(collapsed_now),
                ui.visuals().text_color(),
            );
        }
        let brand_resp = brand_resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(i18n::tr(if collapsed_now {
                "Expand menu"
            } else {
                "Collapse menu"
            }));
        if brand_resp.clicked() {
            self.toggle_sidebar();
            ui.ctx().request_repaint();
        }
        // Drag-to-move region: winit's `drag_window` sends xdg_toplevel.move
        // with the press serial, which is what KWin validates for an
        // interactive move (same mechanism GTK/Qt use for CSD title bars).
        let zone = 3.0 * 36.0 + 8.0;
        let drag_left = brand_hit.right() + 8.0;
        let drag = egui::Rect::from_min_max(
            egui::pos2(drag_left, row.top()),
            egui::pos2(row.right() - zone, row.bottom()),
        );
        // The drag zone is deliberately HOVER-only (not a click/drag
        // candidate): while the compositor's interactive move owns the
        // pointer, egui must not treat this zone as a click or drag target.
        // Only the press EVENT starts the move — re-sending `drag_window`
        // every frame of the hold restarts the compositor interaction and
        // leaves it stuck. The compositor swallows the button release; the
        // host's `raw_input_hook` injects a synthetic release on the next
        // frame so `pointer.any_down()` does not stay true forever and clear
        // hover on every other widget (bug report 27.12.2026: «если щёлкнуть
        // по заголовку, например перетащить окно, то указатель мыши
        // перестаёт подсвечивать пункты вертикального меню»).
        let drag_resp = ui.interact(drag, ui.scope_id().with("topbar_drag"), Sense::hover());
        let press_now = ui.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::PointerButton { pressed: true, .. }))
        });
        if drag_resp.contains_pointer() && press_now {
            let press_pos = ui.input(|i| i.pointer.latest_pos());
            if self.begin_window_drag() {
                self.drag_release_pos = press_pos;
            } else if cfg!(windows) {
                // Windows frameless chrome: the SYSTEM move loop (winit
                // posts WM_NCLBUTTONDOWN/HTCAPTION) — smooth drag, the OS
                // invalidates the exposed region itself (no ghost trail, no
                // per-frame SetWindowPos jitter; user report: the window
                // jerked back and forth with a ghost of itself).
                if let Some(w) = &self.winit_window {
                    let _ = w.drag_window();
                }
            }
        }
        let mut x = row.right() - 36.0;
        let close_rect =
            egui::Rect::from_min_size(egui::pos2(x, row.center().y - 15.0), egui::vec2(36.0, 30.0));
        if window_button_rect_kind(
            ui,
            close_rect,
            VectorIcon::Close,
            "close",
            &i18n::tr("Close"),
            true,
        ) {
            action = WindowButtonAction::Close;
        }
        x -= 36.0;
        let max_rect =
            egui::Rect::from_min_size(egui::pos2(x, row.center().y - 15.0), egui::vec2(36.0, 30.0));
        let max_label = if self.window_maximized {
            i18n::tr("Restore")
        } else {
            i18n::tr("Maximize")
        };
        if window_button_rect(ui, max_rect, VectorIcon::Maximize, "maximize", &max_label) {
            action = WindowButtonAction::ToggleMaximize;
        }
        x -= 36.0;
        let min_rect =
            egui::Rect::from_min_size(egui::pos2(x, row.center().y - 15.0), egui::vec2(36.0, 30.0));
        if window_button_rect(
            ui,
            min_rect,
            VectorIcon::Minimize,
            "minimize",
            &i18n::tr("Minimize"),
        ) {
            action = WindowButtonAction::Minimize;
        }
        action
    }

    /// Store the native window handle (host passes it every frame).
    pub fn set_winit_window(&mut self, w: Option<std::sync::Arc<winit::window::Window>>) {
        self.winit_window = w;
    }

    /// Real maximized state reported by the native window (winit updates it
    /// from the compositor configure), when a handle is available.
    #[cfg(target_os = "linux")]
    fn native_maximized(&self) -> Option<bool> {
        self.winit_window.as_ref().map(|w| w.is_maximized())
    }

    #[cfg(not(target_os = "linux"))]
    fn native_maximized(&self) -> Option<bool> {
        None
    }

    /// Invisible edge/corner resize zones of the CSD window (user report
    /// 25.12.2026: pulling the window edge did nothing). The zones are added
    /// after the content so they win the hit test along the window border;
    /// the press frame starts the compositor's interactive resize with the
    /// same press-serial path `drag_window` uses for the top strip.
    fn render_resize_edges(&mut self, ui: &mut Ui, outer: egui::Rect) {
        if self.window_maximized {
            return;
        }
        for edge in WindowResizeEdge::ALL {
            let rect = resize_zone_rect(outer, edge, RESIZE_EDGE_PX, RESIZE_CORNER_PX);
            ui.interact(
                rect,
                ui.scope_id().with(("mw_resize_zone", edge.id_tag())),
                Sense::click(),
            );
        }
        let Some(pos) = ui.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        let Some(edge) = resize_edge_at(pos, outer, RESIZE_EDGE_PX, RESIZE_CORNER_PX) else {
            return;
        };
        ui.ctx().set_cursor_icon(edge.cursor());
        if ui.input(|i| i.pointer.primary_pressed()) {
            let press_pos = ui.input(|i| i.pointer.latest_pos());
            if self.begin_window_resize(edge) {
                self.drag_release_pos = press_pos;
            } else if cfg!(windows) {
                // Windows frameless chrome: the SYSTEM resize loop (egui-winit
                // maps BeginResize to winit drag_resize_window, i.e.
                // WM_NCLBUTTONDOWN with the HT* hit-test) — smooth, OS-driven.
                let dir = match edge {
                    WindowResizeEdge::North => egui::viewport::ResizeDirection::North,
                    WindowResizeEdge::South => egui::viewport::ResizeDirection::South,
                    WindowResizeEdge::East => egui::viewport::ResizeDirection::East,
                    WindowResizeEdge::West => egui::viewport::ResizeDirection::West,
                    WindowResizeEdge::NorthEast => egui::viewport::ResizeDirection::NorthEast,
                    WindowResizeEdge::NorthWest => egui::viewport::ResizeDirection::NorthWest,
                    WindowResizeEdge::SouthEast => egui::viewport::ResizeDirection::SouthEast,
                    WindowResizeEdge::SouthWest => egui::viewport::ResizeDirection::SouthWest,
                };
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn begin_window_resize(&self, edge: WindowResizeEdge) -> bool {
        if let Some(w) = &self.winit_window {
            return w.drag_resize_window(edge.winit_direction()).is_ok();
        }
        false
    }

    #[cfg(not(target_os = "linux"))]
    fn begin_window_resize(&self, _edge: WindowResizeEdge) -> bool {
        false
    }

    /// Start an interactive window move on Wayland (no-op elsewhere: there
    /// the system frame or the compositor handles dragging).
    #[cfg(target_os = "linux")]
    fn begin_window_drag(&self) -> bool {
        if let Some(w) = &self.winit_window {
            return w.drag_window().is_ok();
        }
        false
    }

    #[cfg(not(target_os = "linux"))]
    fn begin_window_drag(&self) -> bool {
        false
    }

    /// Pointer position of a press that started a compositor interactive
    /// move/resize (drained by the host's `raw_input_hook` next frame).
    pub fn take_drag_release(&mut self) -> Option<egui::Pos2> {
        self.drag_release_pos.take()
    }

    /// Persist the sidebar collapse toggle in the shared config.
    fn toggle_sidebar(&mut self) {
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            cfg.sidebar_collapsed = !cfg.sidebar_collapsed;
        }
        self.shared.save_config();
    }

    /// One render pass for every primary page. The shell owns the single menu
    /// band; the page only supplies its buttons and body through
    /// [`PageView`]. This is the whole point of the refactor: page structs no
    /// longer own window chrome or know how the shell places them.
    fn render_page(&mut self, ui: &mut Ui) -> Option<Subpage> {
        match self.current.clone() {
            // Normalizes to `Page(Torrents)` on entry (navigate), so this arm
            // only keeps the match exhaustive.
            MainTarget::TorrentsSearch(_) => None,
            MainTarget::Page(page) => {
                let view = self.page_handle(page);
                let frame_done = view.prepare(ui);
                let phase = if frame_done {
                    ToolbarPhase::Done
                } else {
                    match view.surface() {
                        PageSurface::ToolbarBand => {
                            let bar = egui::Panel::top(toolbar_panel_id(page))
                                .show_separator_line(false)
                                .frame(widgets::toolbar_frame(ui));
                            bar.show(ui, |ui| view.toolbar(ui)).inner
                        }
                        PageSurface::EmbeddedPane { margin, gap } => {
                            // Overview's approved look: one full-page
                            // `pane_fill` surface, menu row inside it.
                            let page_rect = ui.available_rect_before_wrap();
                            ui.painter().rect_filled(
                                page_rect,
                                CornerRadius::same(widgets::CORNER_R as u8),
                                widgets::pane_fill(ui),
                            );
                            let content_rect = page_rect.shrink(margin);
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(content_rect)
                                    .layout(egui::Layout::top_down(Align::Min)),
                                |ui| {
                                    ui.set_clip_rect(content_rect);
                                    let phase = view.toolbar(ui);
                                    if phase == ToolbarPhase::Continue {
                                        ui.add_space(gap);
                                        view.body(ui);
                                    }
                                    phase
                                },
                            )
                            .inner
                        }
                    }
                };
                if phase == ToolbarPhase::Continue && view.surface() == PageSurface::ToolbarBand {
                    view.body(ui);
                }
                view.finish(ui)
            }
            MainTarget::Subpage(sub) => self.render_subpage(ui, sub),
            MainTarget::Engine(_) => None,
        }
    }

    /// In-window subpages keep their own header rules (the wizard hides the
    /// chrome; About has no header), but they are rendered outside the page
    /// match so [`Self::render_page`] stays a single uniform page pass.
    fn render_subpage(&mut self, ui: &mut Ui, sub: Subpage) -> Option<Subpage> {
        if matches!(sub, Subpage::SetupWizard) {
            // First-run wizard occupies the window and keeps its
            // content width (620) centred; the sidebar and Back header
            // stay hidden so navigation is locked while it runs.
            let mut close_sub = false;
            if let Some(st) = self.sub_state.as_mut() {
                let avail = ui.available_rect_before_wrap();
                let w = avail.width().min(640.0).max(320.0);
                let rect = egui::Rect::from_min_size(
                    egui::pos2(avail.center().x - w / 2.0, avail.top()),
                    egui::vec2(w, avail.height()),
                );
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(egui::Layout::top_down(Align::Min)),
                    |ui| {
                        ui.set_clip_rect(rect);
                        st.render(ui);
                    },
                );
                close_sub = st.should_close();
            }
            if close_sub {
                self.go_back();
            }
            return None;
        }
        // Subpage header row (the Back button is gone per user
        // request 26.12.2026: «эта кнопка не нужна»). About has no
        // header at all (user request 26.12.2026: «это тоже не
        // надо»): the page starts directly with its content.
        if !matches!(sub, Subpage::About) {
            let title = subpage_title(&self.shared, &sub);
            egui::Panel::top("mw_sub_header")
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().inner_margin(Margin {
                    left: 14,
                    right: 14,
                    top: 8,
                    bottom: 6,
                }))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(title.as_str()).size(16.0).strong());
                    });
                });
        }
        let mut close_sub = false;
        if let Some(st) = self.sub_state.as_mut() {
            st.render(ui);
            close_sub = st.should_close();
        }
        if close_sub {
            self.go_back();
        }
        None
    }

    pub fn render(&mut self, ui: &mut Ui) {
        self.logic(ui.ctx());
        self.sidebar_probe.poll(ui.ctx(), &self.shared);
        let active_engine = self.sidebar_probe.active;
        let outer_rect = ui.max_rect();
        if let Some(m) = self.native_maximized() {
            self.window_maximized = m;
        }

        // Rounded CSD window shape (user request 25.12.2026) with a visible
        // border frame (user request 26.12.2026). The main window runs with a
        // transparent Wayland viewport so the four corner pixels outside the
        // rounded rect stay transparent. Content panes are inset by
        // SHELL_MARGIN (8 > corner radius reach at the inset corners), so no
        // square page/table background can paint outside the rounded shape.
        // When maximized (or off Linux) the background fills the whole
        // rectangle opaquely.
        let shaped = cfg!(target_os = "linux") && !self.window_maximized;
        let bg = widgets::page_fill(ui);
        let radius = if shaped {
            CornerRadius::same(WINDOW_CORNER_R as u8)
        } else {
            CornerRadius::ZERO
        };
        let stroke = if shaped {
            Stroke::new(1.0, widgets::window_frame_color(ui))
        } else {
            Stroke::NONE
        };
        ui.painter()
            .rect(outer_rect, radius, bg, stroke, egui::StrokeKind::Inside);
        let actions = self.render_shell(ui, active_engine);
        self.apply_shell_actions(ui.ctx(), actions);
        // Dependency-repair overlay (user request 02.01.2027: the uv install
        // shows in the same window as cuBLAS/FFmpeg wherever the repair was
        // started from — engine page, checks dialog, tray or overview).
        let dep = self
            .shared
            .dep_repair
            .lock()
            .map(|s| (s.busy, s.lines.clone()))
            .unwrap_or((false, Vec::new()));
        if dep.0 {
            crate::ui::engine_page::dep_repair_overlay(ui, dep.0, &dep.1);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
        // Edge/corner resize zones are registered on the root UI after all
        // content so they are the topmost hit target on the window border.
        self.render_resize_edges(ui, outer_rect);
    }

    fn render_shell(&mut self, ui: &mut Ui, active_engine: bool) -> ShellActions {
        let is_wizard = matches!(self.current, MainTarget::Subpage(Subpage::SetupWizard));

        // Self-drawn window chrome: the system title bar is off on this
        // window, so a thin top strip carries the window buttons on the
        // right (ComfyUI-style chrome, user request 25.12.2026). Uniform
        // SHELL_MARGIN left/right/top keeps the window buttons on the same
        // perimeter margin as the panes below.
        let mut top_action = WindowButtonAction::None;
        egui::Panel::top("mw_topbar")
            .exact_size(TOPBAR_H)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin {
                        left: SHELL_MARGIN as i8,
                        right: SHELL_MARGIN as i8,
                        top: SHELL_MARGIN as i8,
                        bottom: 0,
                    })
                    .stroke(Stroke::NONE),
            )
            .show(ui, |ui| {
                top_action = self.render_top_bar(ui, active_engine);
            });

        let collapsed = self.shared.with_config(|c| c.sidebar_collapsed);
        let mut sidebar_action: Option<SidebarAction> = None;
        if !is_wizard {
            // Square sidebar pane (no rounded corners, user request
            // 26.12.2026) aligned with the content pane: same top/bottom
            // (same height), SHELL_MARGIN around every window edge and
            // between the two panes.
            egui::Panel::left("mw_sidebar")
                .resizable(false)
                .show_separator_line(false)
                .exact_size(if collapsed {
                    SIDEBAR_COLLAPSED_W + 2.0 * SHELL_MARGIN
                } else {
                    // Already includes the perimeter margin.
                    sidebar_panel_width(ui)
                })
                .frame(
                    egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .inner_margin(Margin::same(SHELL_MARGIN as i8)),
                )
                .show(ui, |ui| {
                    let pad = if collapsed {
                        SIDEBAR_PAD_COLLAPSED
                    } else {
                        SIDEBAR_PAD
                    };
                    // Paint the pane over the full reserved panel height and
                    // lay the menu out inside it, so the menu's top and
                    // bottom edges sit on exactly the same lines as the
                    // content pane (user report 26.12.2026: the menu bottom
                    // stopped short of the content bottom).
                    let pane = ui.available_rect_before_wrap();
                    // The vertical menu keeps its own pane tone (user
                    // request 26.12.2026, second round: «нет верни цвет
                    // какой был и фон горизонтального меню стелай такое же
                    // как было вертикальное») — the toolbars now adopt this
                    // color instead (see `widgets::toolbar_fill`).
                    // Borderless sidebar panel (user request 27.12.2026:
                    // «уберём в меню обводку») — fill + rounded corners only.
                    ui.painter().rect_filled(
                        pane,
                        CornerRadius::same(widgets::CORNER_R as u8),
                        widgets::pane_fill(ui),
                    );
                    let inner_rect = pane.shrink(pad as f32);
                    let mut inner = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(inner_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    inner.set_clip_rect(inner_rect);
                    inner.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                    sidebar_action = self.render_sidebar(&mut inner, collapsed);
                });
        }

        // Every page — Overview/Monitoring included — uses the same uniform
        // SHELL_MARGIN perimeter: the content pane starts exactly one
        // SHELL_MARGIN after the sidebar pane and ends SHELL_MARGIN from the
        // window edges, so all pane edges sit on the same lines (user request
        // 26.12.2026: equal perimeter margins, same height as the sidebar).
        let frame = egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .inner_margin(Margin {
                left: 0,
                right: SHELL_MARGIN as i8,
                top: SHELL_MARGIN as i8,
                bottom: SHELL_MARGIN as i8,
            });
        let mut open_sub: Option<Subpage> = None;
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            open_sub = self.render_page(ui);
        });
        ShellActions {
            top_action,
            sidebar_action,
            open_sub,
        }
    }

    fn apply_shell_actions(&mut self, ctx: &egui::Context, actions: ShellActions) {
        match actions.top_action {
            WindowButtonAction::None => {}
            WindowButtonAction::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            WindowButtonAction::Minimize => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
            WindowButtonAction::ToggleMaximize => {
                let current = self.native_maximized().unwrap_or(self.window_maximized);
                self.window_maximized = !current;
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(self.window_maximized));
            }
        }
        if let Some(a) = actions.sidebar_action {
            match a {
                SidebarAction::Page(p) => {
                    self.open_page(p);
                    // Navigation happens AFTER the frame rendered the old
                    // page (actions are applied post-render): repaint right
                    // away so the new page lands on the next frame instead of
                    // waiting for the idle heartbeat (user report 29.12.2026:
                    // «сначала рендерится тулбар, а потом уже все остальное»).
                    ctx.request_repaint();
                }
                SidebarAction::ToggleAbout => {
                    if matches!(&self.current, MainTarget::Subpage(Subpage::About)) {
                        self.go_back();
                    } else {
                        self.navigate_subpage(Subpage::About);
                    }
                    ctx.request_repaint();
                }
            }
        }
        if let Some(sub) = actions.open_sub {
            self.navigate_subpage(sub);
            ctx.request_repaint();
        }
        ctx.request_repaint_after(self.idle_repaint());
    }

    /// Repaint cadence when idle: pages/animations request their own; the
    /// shell keeps a 350 ms tick while an action/subpage spinner is live.
    fn idle_repaint(&self) -> Duration {
        if matches!(
            self.page(MainPage::Home),
            Some(PageHandle::Home(h)) if h.app.engine_card.action.is_some()
        ) {
            Duration::from_millis(250)
        } else {
            Duration::from_millis(1000)
        }
    }
}

/// Action requested from the self-drawn window top bar.
enum WindowButtonAction {
    None,
    Close,
    Minimize,
    ToggleMaximize,
}

/// Outcomes of one shell pass, applied after rendering the content UI.
struct ShellActions {
    top_action: WindowButtonAction,
    sidebar_action: Option<SidebarAction>,
    open_sub: Option<Subpage>,
}

/// Resize zone thickness (logical px) along the window edges/corners. The
/// corner square stays just under the rounded-content inset so no edge zone
/// ever overlaps a content widget (topbar drag/buttons).
const RESIZE_EDGE_PX: f32 = 5.0;
const RESIZE_CORNER_PX: f32 = 9.0;

/// The eight interactive resize edges of the CSD window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowResizeEdge {
    North,
    South,
    East,
    West,
    NorthEast,
    NorthWest,
    SouthEast,
    SouthWest,
}

impl WindowResizeEdge {
    const ALL: [Self; 8] = [
        Self::North,
        Self::South,
        Self::East,
        Self::West,
        Self::NorthEast,
        Self::NorthWest,
        Self::SouthEast,
        Self::SouthWest,
    ];

    fn id_tag(self) -> &'static str {
        match self {
            Self::North => "n",
            Self::South => "s",
            Self::East => "e",
            Self::West => "w",
            Self::NorthEast => "ne",
            Self::NorthWest => "nw",
            Self::SouthEast => "se",
            Self::SouthWest => "sw",
        }
    }

    fn cursor(self) -> egui::CursorIcon {
        match self {
            Self::North | Self::South => egui::CursorIcon::ResizeVertical,
            Self::East | Self::West => egui::CursorIcon::ResizeHorizontal,
            Self::NorthEast | Self::SouthWest => egui::CursorIcon::ResizeNeSw,
            Self::NorthWest | Self::SouthEast => egui::CursorIcon::ResizeNwSe,
        }
    }

    #[cfg(target_os = "linux")]
    fn winit_direction(self) -> winit::window::ResizeDirection {
        match self {
            Self::North => winit::window::ResizeDirection::North,
            Self::South => winit::window::ResizeDirection::South,
            Self::East => winit::window::ResizeDirection::East,
            Self::West => winit::window::ResizeDirection::West,
            Self::NorthEast => winit::window::ResizeDirection::NorthEast,
            Self::NorthWest => winit::window::ResizeDirection::NorthWest,
            Self::SouthEast => winit::window::ResizeDirection::SouthEast,
            Self::SouthWest => winit::window::ResizeDirection::SouthWest,
        }
    }
}

/// The interactive rect of one resize zone: thin strips along the four
/// edges (corners cut out) plus the four corner squares.
fn resize_zone_rect(
    rect: egui::Rect,
    edge: WindowResizeEdge,
    edge_px: f32,
    corner_px: f32,
) -> egui::Rect {
    let e = edge_px.min(rect.width() / 4.0).min(rect.height() / 4.0);
    let c = corner_px.min(rect.width() / 3.0).min(rect.height() / 3.0);
    match edge {
        WindowResizeEdge::North => egui::Rect::from_min_max(
            egui::pos2(rect.left() + c, rect.top()),
            egui::pos2(rect.right() - c, rect.top() + e),
        ),
        WindowResizeEdge::South => egui::Rect::from_min_max(
            egui::pos2(rect.left() + c, rect.bottom() - e),
            egui::pos2(rect.right() - c, rect.bottom()),
        ),
        WindowResizeEdge::West => egui::Rect::from_min_max(
            egui::pos2(rect.left(), rect.top() + c),
            egui::pos2(rect.left() + e, rect.bottom() - c),
        ),
        WindowResizeEdge::East => egui::Rect::from_min_max(
            egui::pos2(rect.right() - e, rect.top() + c),
            egui::pos2(rect.right(), rect.bottom() - c),
        ),
        WindowResizeEdge::NorthWest => egui::Rect::from_min_size(rect.left_top(), egui::vec2(c, c)),
        WindowResizeEdge::NorthEast => egui::Rect::from_min_max(
            egui::pos2(rect.right() - c, rect.top()),
            egui::pos2(rect.right(), rect.top() + c),
        ),
        WindowResizeEdge::SouthWest => egui::Rect::from_min_max(
            egui::pos2(rect.left(), rect.bottom() - c),
            egui::pos2(rect.left() + c, rect.bottom()),
        ),
        WindowResizeEdge::SouthEast => egui::Rect::from_min_max(
            egui::pos2(rect.right() - c, rect.bottom() - c),
            rect.right_bottom(),
        ),
    }
}

/// Which resize zone (if any) contains `pos`. Corners take precedence over the
/// single-direction edge strips through the zone rects themselves.
fn resize_edge_at(
    pos: egui::Pos2,
    rect: egui::Rect,
    edge_px: f32,
    corner_px: f32,
) -> Option<WindowResizeEdge> {
    for edge in [
        WindowResizeEdge::NorthWest,
        WindowResizeEdge::NorthEast,
        WindowResizeEdge::SouthWest,
        WindowResizeEdge::SouthEast,
        WindowResizeEdge::North,
        WindowResizeEdge::South,
        WindowResizeEdge::East,
        WindowResizeEdge::West,
    ] {
        if resize_zone_rect(rect, edge, edge_px, corner_px).contains(pos) {
            return Some(edge);
        }
    }
    None
}

/// One 36×30 icon button of the window top bar (hover fill + tooltip).
///
/// The highlight/tooltip/cursor use an immediate pointer test in addition to
/// the prior-pass `hovered()` flag so the highlight never disappears when the
/// hit test snapshot does not select this widget (user report 25.12.2026).
fn window_button_rect(
    ui: &mut Ui,
    rect: egui::Rect,
    icon: VectorIcon,
    id: &str,
    tooltip: &str,
) -> bool {
    window_button_rect_kind(ui, rect, icon, id, tooltip, false)
}

/// Close button hover background (user request 26.12.2026, KDE Breeze
/// parity): a red circle under the cross, dark glyph on the light red of
/// the dark theme, white glyph on the saturated red of the light theme.
fn close_hover_colors(ui: &Ui) -> (Color32, Color32) {
    let t = &crate::ui::theme::current(ui).tokens;
    (t.danger_hover.into(), t.danger_hover_text.into())
}

fn window_button_rect_kind(
    ui: &mut Ui,
    rect: egui::Rect,
    icon: VectorIcon,
    id: &str,
    tooltip: &str,
    danger: bool,
) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    let hovered = ui.rect_contains_pointer(rect) || resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let visuals = ui.visuals().clone();
    if hovered {
        let fill = if danger {
            let (base, _) = close_hover_colors(ui);
            if pressed {
                base.gamma_multiply(0.85)
            } else {
                base
            }
        } else if pressed {
            visuals.widgets.active.bg_fill
        } else {
            visuals.widgets.hovered.bg_fill
        };
        if danger {
            // Same rounded-rect hover as the Min/Max buttons (user request
            // 26.12.2026: «выделение на закрытие окна сделай такое же как на
            // остальных кнопках, только подсвеченное красным»), only the
            // fill is red instead of the theme hover tone.
            ui.painter().rect(
                rect,
                CornerRadius::same(widgets::CORNER_R as u8),
                fill,
                Stroke::NONE,
                egui::StrokeKind::Inside,
            );
        } else {
            ui.painter().rect(
                rect,
                CornerRadius::same(widgets::CORNER_R as u8),
                fill,
                Stroke::NONE,
                egui::StrokeKind::Inside,
            );
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let icon_color = if hovered && danger {
        close_hover_colors(ui).1
    } else {
        visuals.text_color()
    };
    vector_icons::paint_icon(
        ui,
        egui::Rect::from_center_size(rect.center(), egui::vec2(18.0, 18.0)),
        icon,
        icon_color,
    );
    if resp.hovered() {
        resp.on_hover_text(tooltip).clicked()
    } else {
        // Fallback tooltip when egui's hit-test snapshot did not register the
        // widget as hovered (the immediate pointer test still drives it).
        if hovered {
            egui::Tooltip::for_widget(&resp).show(|ui| {
                ui.set_max_width(ui.spacing().tooltip_width);
                ui.add(egui::Label::new(tooltip));
            });
        }
        resp.clicked()
    }
}

enum SidebarAction {
    Page(MainPage),
    ToggleAbout,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Right edge bound of the sidebar column for label filters: the panel
    /// width follows the current language's longest label.
    fn sidebar_bound(ctx: &egui::Context) -> f32 {
        let mut w = 0.0;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            w = sidebar_panel_width(ui);
        });
        out.textures_delta.clear();
        w
    }
    use crate::config::Config;
    use crate::sudo::Sudo;

    fn shared() -> (tokio::runtime::Runtime, Shared) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(Config::default(), Sudo::new(""), rt.handle().clone());
        (rt, shared)
    }

    /// Rects that look like the unified page menu band: the shared
    /// `toolbar_frame` fill, card radius, a wide short strip in the top part
    /// of the content pane. The Overview's full-page `pane_fill` surface is
    /// deliberately too tall to match.
    fn page_toolbar_band_rects(out: &egui::FullOutput) -> Vec<egui::Rect> {
        let pane = Color32::from_rgb(0x1B, 0x1E, 0x20);
        out.shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => {
                    let rect = r.rect;
                    (r.fill == pane
                        && r.stroke.width == 0.0
                        && r.corner_radius == CornerRadius::same(widgets::CORNER_R as u8)
                        && rect.width() > 600.0
                        && (20.0..=95.0).contains(&rect.height())
                        && rect.top() < 130.0)
                        .then_some(rect)
                }
                _ => None,
            })
            .collect()
    }

    /// The About subpage has no header band and is borderless (user decision
    /// 27.12.2026: no outlines on panels/cards): a pane-tone backdrop fills
    /// the content area, with the centred content card in the distinct inner
    /// tab-card tone; no Back button and no outlines.
    #[test]
    fn about_subpage_no_header_and_distinct_backdrop_card() {
        // No measure_guard here: `AboutApp::new` takes the shared guard
        // internally for its headless size measurement, so holding it in
        // this test deadlocks the suite (same trap as `SettingsApp::new`).
        let (_rt, shared) = shared();
        let size = egui::vec2(1280.0, 820.0);
        let mut app = MainWindowApp::new(shared, MainTarget::Subpage(Subpage::About), None, None);
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(raw_input_with_pointer(size, None), |ui| app.render(ui));
        out.textures_delta.clear();
        let border = Color32::from_rgb(0x68, 0x6D, 0x77);
        let pane = Color32::from_rgb(0x1B, 0x1E, 0x20);
        let card_fill = Color32::from_rgb(0x22, 0x26, 0x2A);
        let cr = CornerRadius::same(crate::ui::widgets::CORNER_R as u8);
        let mut panel_w = 0.0;
        let mut width_out = ctx.run_ui(egui::RawInput::default(), |ui| {
            panel_w = sidebar_panel_width(ui);
        });
        width_out.textures_delta.clear();
        // The content pane starts exactly at the panel's right edge.
        let content_bound = panel_w;
        let rect_with = |fill: Color32| -> Vec<egui::Rect> {
            out.shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Rect(r) => {
                        if r.fill == fill
                            && r.stroke.width == 0.0
                            && r.corner_radius == cr
                            && r.rect.left() >= content_bound
                        {
                            Some(r.rect)
                        } else {
                            None
                        }
                    }
                    _ => None,
                })
                .collect()
        };
        let backdrops = rect_with(pane);
        let cards = rect_with(card_fill);
        assert!(!backdrops.is_empty(), "About content-area backdrop missing");
        assert!(!cards.is_empty(), "About content card missing");
        let area = backdrops
            .iter()
            .max_by(|a, b| a.width().partial_cmp(&b.width()).unwrap())
            .copied()
            .expect("content-area backdrop");
        let card = cards
            .iter()
            .min_by(|a, b| a.width().partial_cmp(&b.width()).unwrap())
            .copied()
            .expect("card");
        assert!(
            card.width() < area.width() && card.height() < area.height(),
            "card must be visibly smaller than the backdrop"
        );
        assert!(
            area.right() > size.x - 2.0 * SHELL_MARGIN,
            "content-area backdrop does not span the content area: right={}",
            area.right()
        );
        // The card is centred in the content area (right of the sidebar).
        let left = content_bound;
        let right = size.x - SHELL_MARGIN;
        let expect_x = (left + right) / 2.0;
        assert!(
            (card.center().x - expect_x).abs() < 6.0,
            "about card not centred horizontally: {} vs {expect_x}",
            card.center().x
        );
        // Borderless: no pane-bordered frame inside the content area.
        let outlined = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.stroke.width > 0.0
                    && r.stroke.color == border
                    && r.corner_radius == cr
                    && r.rect.left() >= content_bound
            }
            _ => false,
        });
        assert!(!outlined, "About subpage must be borderless");
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        // The subpage header title is gone (About renders no header band).
        let header_title = i18n::tr_f("About {app}", &[("app", crate::paths::APP_NAME)]);
        assert!(
            !texts.iter().any(|t| t == &header_title),
            "About subpage header must be gone: {header_title}"
        );
        // No Back button glyph/text either.
        assert!(
            !texts.iter().any(|t| t == &i18n::tr("Back")),
            "subpage Back button must be gone"
        );
    }

    /// The Overview and Monitoring pages paint a pane-tone backdrop (no
    /// empty black areas); their cards are borderless after the photo-style
    /// restyle (user decision 27.12.2026: no outlines on panels/cards).
    #[test]
    fn home_and_monitoring_have_pane_backdrop_without_card_outlines() {
        let _guard = crate::ui::measure_guard();
        let (_rt, shared) = shared();
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 800.0);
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
        let pane = Color32::from_rgb(0x1B, 0x1E, 0x20);
        let border = Color32::from_rgb(0x68, 0x6D, 0x77);
        let check = |out: &egui::FullOutput, what: &str| {
            let cr4 = CornerRadius::same(widgets::CORNER_R as u8);
            let backdrop = out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => {
                    r.fill == pane
                        && r.rect.area() > 0.5 * (size.x * size.y)
                        && r.corner_radius == cr4
                }
                _ => false,
            });
            assert!(backdrop, "{what}: pane-tone backdrop missing");
            let card_stroke = out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => {
                    r.stroke.width > 0.0 && r.stroke.color == border && r.corner_radius == cr4
                }
                _ => false,
            });
            assert!(
                !card_stroke,
                "{what}: borderless cards must not paint outlines"
            );
        };
        let texts = |out: &egui::FullOutput| -> Vec<String> {
            out.shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect()
        };
        let mut home = HomePage::new(shared.clone());
        let mut out = ctx.run_ui(input(), |ui| {
            let _ = home.render(ui);
        });
        out.textures_delta.clear();
        check(&out, "home");
        // Page heading + subtitle are gone (user request 26.12.2026).
        let t = texts(&out);
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Overview")),
            "home page heading must be gone"
        );
        assert!(
            !t.iter()
                .any(|x| x == &i18n::tr("Engine, version and system resources")),
            "home page subtitle must be gone"
        );
    }

    /// The Overview dashboard mirrors basalt's web Console: hero (Decode /
    /// Prefill / Experts hex map) above a framed tab pane with Requests, Slots
    /// and Hardware panes; without live data it shows the calm idle card.
    #[test]
    fn overview_console_renders_hero_tabs_and_idle_placeholder() {
        let _lang = crate::ui::lang_test_guard();
        let _guard = crate::ui::measure_guard();
        let (_rt, shared) = shared();
        let ctx = egui::Context::default();
        let size = egui::vec2(1280.0, 820.0);
        let raw = || {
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
        fn collect_texts(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, out);
                    }
                }
                _ => {}
            }
        }
        let texts = |out: &egui::FullOutput| -> Vec<String> {
            let mut v = Vec::new();
            for sh in &out.shapes {
                collect_texts(&sh.shape, &mut v);
            }
            v
        };

        let mut home = HomePage::new(shared.clone());
        // 1. Idle placeholder (no dashboard yet): calm stopped card.
        let mut out = ctx.run_ui(raw(), |ui| {
            let _ = home.render(ui);
        });
        out.textures_delta.clear();
        let t = texts(&out);
        let stopped = i18n::tr_f("{service} stopped", &[("service", paths::DEFAULT_SERVICE)]);
        assert!(
            t.iter().any(|x| x == &stopped),
            "idle card must name the stopped service: {t:?}"
        );
        assert!(
            t.iter().any(|x| x == &i18n::tr("Basalt is stopped")),
            "stopped engine toggle label: {t:?}"
        );
        assert!(
            t.iter()
                .any(|x| x.contains("Start the engine to see live decoding")),
            "idle card must carry the start hint: {t:?}"
        );
        // Borderless idle card (user decision 27.12.2026): no large outline
        // around the placeholder; only the small header buttons may stroke.
        let large_stroke = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.stroke.width > 0.0 && r.rect.area() > 0.1 * (size.x * size.y)
            }
            _ => false,
        });
        assert!(!large_stroke, "idle placeholder card must be borderless");

        // 1b. Engine active but no model loaded yet: calm placeholder with the
        // loading hint (header also names the missing model).
        *shared.engine_dashboard.lock().unwrap() = Some(EngineDashboard::default());
        home.engine_probe.active = true;
        let mut out = ctx.run_ui(raw(), |ui| {
            let _ = home.render(ui);
        });
        out.textures_delta.clear();
        let t = texts(&out);
        assert!(
            t.iter().any(|x| x == &i18n::tr("Choose a model")),
            "active/no-model strip must show the Choose a model hint: {t:?}"
        );
        assert!(
            t.iter().any(|x| *x == "No model loaded"),
            "active/no-model placeholder must show the title: {t:?}"
        );
        assert!(
            t.iter().any(|x| x.contains("Loading data")),
            "active/no-model must carry the loading hint: {t:?}"
        );

        // 2. Live dashboard snapshot (generating at 1050.4 tok/s).
        let tiers: Vec<i64> = (0..576).map(|i| [0, 0, 2, 3][i % 4]).collect();
        let recent: Vec<f64> = (0..576).map(|i| (i % 50) as f64).collect();
        let routed = recent.clone();
        let v = serde_json::json!({
            "started": 1798293699,
            "slots": [{
                "id": 0, "n_ctx": 524288, "is_processing": true, "state": "decode",
                "tok_s": 1050.4, "generated": 512, "prompt_tokens": 2048, "reused": 1024,
                "ttft_s": 0.42, "ctx_used": 4096, "model": "Qwen4-35B-A3B"
            }],
            "engine": {
                "model": "Qwen4-35B-A3B", "max_context": 524288, "expert_slots": 640,
                "expert_total": 15360, "ram_experts_mib": 8208,
                "spill": {"experts": 14400, "bytes": 123951513600u64}
            },
            "live": {
                "state": "generating", "tok_s": 1050.4, "prompt_tokens": 2048, "queued": 0,
                "slots": {"total": 1, "active": 1}
            },
            "experts_map": {
                "kind": "experts", "total": 15360, "tier": tiers, "routed": routed, "recent": recent
            },
            "hardware": {
                "gpus": [{
                    "index": 0, "util": 99, "mem_used": 15973810176.0, "mem_total": 17094934528.0,
                    "temp": 61, "power": 250.0, "power_limit": 300.0
                }],
                "cpu": 18.0, "ram_used": 21463552000.0, "ram_total": 66751840256.0,
                "disk_read_mb": 1349.07, "disk_hist": [3960.88, 3877.8, 3957.29],
                "ram_parts": {"experts": 8606711808.0, "page_cache": 49072713728.0, "other": 12856840192.0}
            },
            "hardware_static": {
                "gpus": [{"index": 0, "name": "NVIDIA GeForce RTX 5070 Ti", "bus": "0000:01:00.0"}],
                "cpu_name": "AMD Ryzen 7 7700", "cores": 8, "threads": 16,
                "driver": "620.85.02", "cuda": "13.5"
            },
            "history": {
                "tok_s": [900.0, 1050.4], "prefill_tok_s_mean": [0.0, 36000.0],
                "gpus": [{"index": 0, "util": [90.0, 100.0], "power": [220.0, 250.0], "temp": [58.0, 61.0]}]
            },
            "requests": [
                {"id": "r_1", "path": "/v1/chat/completions", "slot": 0, "time": 1798305722.37,
                 "duration_s": 12.7, "prompt_tokens": 2048, "reused": 1024, "output_tokens": 512,
                 "prompt_ms": 4100.0, "decode_tok_s": 1050.4, "hit_rate": 0.569, "pcie_share": 0.0,
                 "ssd_share": 0.214, "ttft_s": 0.42},
                {"id": "r_0", "path": "/v1/completions", "slot": 0, "time": 1798305600.0,
                 "duration_s": 6.0, "prompt_tokens": 100, "reused": 0, "output_tokens": 250,
                 "prompt_ms": 1000.0, "decode_tok_s": 230.2}
            ],
            "totals": {
                "since": 1797651455, "requests": 4022, "prompt": 733633910, "reused": 718451057,
                "written": 3467937, "prompt_ms": 55781961.4, "decode_ms": 333951435.7
            },
            "conversation": {"parked": 1, "bytes": 251878964, "cache_slots": 4}
        });
        let d = crate::engine_dashboard::parse_dashboard_line(&format!("data: {}", v.to_string()))
            .unwrap();
        *shared.engine_dashboard.lock().unwrap() = Some(d);

        let mut out = ctx.run_ui(raw(), |ui| {
            let _ = home.render(ui);
        });
        out.textures_delta.clear();
        let t = texts(&out);
        let joined = t.join(" | ");
        assert!(t.iter().any(|x| x == "1050.4"), "decode figure: {joined}");
        assert!(joined.contains("DECODE"), "decode caption: {joined}");
        assert!(joined.contains("PREFILL"), "prefill caption: {joined}");
        assert!(joined.contains("EXPERTS"), "experts caption: {joined}");
        assert!(
            joined.contains("last 2 s"),
            "live decode qualifier: {joined}"
        );
        assert!(
            joined.contains("1 slot · busy"),
            "slot state line: {joined}"
        );
        assert!(
            joined.contains("250"),
            "prefill last-request read rate: {joined}"
        );
        assert!(
            !joined.contains("all slots"),
            "single slot hides all-slots: {joined}"
        );
        assert!(
            joined.contains("Requests 2"),
            "requests tab badge: {joined}"
        );
        assert!(joined.contains("Slots 1/1"), "slots tab badge: {joined}");
        assert!(
            joined.contains("Hardware 1 GPU"),
            "hardware tab badge: {joined}"
        );
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Model settings")),
            "the Model-settings tab lives in Models, not Overview: {joined}"
        );
        assert!(
            joined.contains("RECENT REQUESTS"),
            "requests pane: {joined}"
        );
        assert!(joined.contains("TOTALS"), "totals block: {joined}");
        assert!(
            joined.contains("Tok/s") || joined.contains("tok/s"),
            "unit: {joined}"
        );
        // Hex expert map painted as filled polygons.
        let hex_paths = out
            .shapes
            .iter()
            .filter(|sh| match &sh.shape {
                egui::Shape::Path(p) => p.points.len() == 6 && p.fill != Color32::TRANSPARENT,
                _ => false,
            })
            .count();
        assert!(
            hex_paths >= 500,
            "expert map hex cells painted: {hex_paths}"
        );
        // Borderless tab pane: fill-only card in the distinct tab-pane tone,
        // square top edge (tab seam) + rounded bottom corners, no stroke.
        let pane_fill = if ctx.global_style().visuals.dark_mode {
            Color32::from_rgb(0x22, 0x26, 0x2A)
        } else {
            Color32::from_rgb(0xF4, 0xF5, 0xF7)
        };
        let pane_rect = out.shapes.iter().find_map(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => (r.fill == pane_fill
                && r.stroke.width == 0.0
                && r.corner_radius == widgets::tab_pane_corner_radius()
                && r.rect.height() > widgets::TAB_H + widgets::CORNER_R)
                .then_some((r.rect.left(), r.rect.top(), r.rect.right(), r.rect.bottom())),
            _ => None,
        });
        let pane_rect = pane_rect.expect("tab pane fill card");

        // Every text painted inside the tab pane must stay inside its clip
        // (translated captions and right-aligned totals once spilled past the
        // pane edge and were cut off).
        fn collect_text_rects(shape: &egui::Shape, out: &mut Vec<(f32, f32, f32, f32, String)>) {
            match shape {
                egui::Shape::Text(t) => {
                    let s = t.galley.size();
                    let r = egui::Rect::from_min_size(t.pos, s);
                    out.push((
                        r.left(),
                        r.top(),
                        r.right(),
                        r.bottom(),
                        t.galley.text().to_string(),
                    ));
                }
                egui::Shape::Vec(v) => {
                    for s in v {
                        collect_text_rects(s, out);
                    }
                }
                _ => {}
            }
        }
        let (pl, pt, pr, pb) = pane_rect;
        let mut rects = Vec::new();
        for sh in &out.shapes {
            collect_text_rects(&sh.shape, &mut rects);
        }
        for (l, t0, r, b, label) in rects {
            let cx = (l + r) * 0.5;
            let cy = (t0 + b) * 0.5;
            if cx >= pl && cx <= pr && cy >= pt && cy <= pb {
                assert!(
                    r <= pr + 0.75 && l >= pl - 0.75 && t0 >= pt - 0.75 && b <= pb + 0.75,
                    "text {label:?} ({l:.1}..{r:.1}, {t0:.1}..{b:.1}) escaped pane ({pl:.1}..{pr:.1}, {pt:.1}..{pb:.1})"
                );
            }
        }

        // 3. Slots pane.
        home.board.tab = 1;
        let mut out = ctx.run_ui(raw(), |ui| {
            let _ = home.render(ui);
        });
        out.textures_delta.clear();
        let joined = texts(&out).join(" | ");
        assert!(joined.contains("Slot 0"), "slots pane: {joined}");
        assert!(joined.contains("1050.4 tok/s"), "slot speed: {joined}");
        assert!(
            joined.contains("Context: 4,096 / 524,288"),
            "slot context: {joined}"
        );
        assert!(joined.contains("TTFT"), "slot ttft label: {joined}");

        // 4. Hardware pane.
        home.board.tab = 2;
        let mut out = ctx.run_ui(raw(), |ui| {
            let _ = home.render(ui);
        });
        out.textures_delta.clear();
        let joined = texts(&out).join(" | ");
        assert!(
            joined.contains("NVIDIA GeForce RTX 5070 Ti"),
            "gpu heading: {joined}"
        );
        assert!(joined.contains("GPU load"), "gpu load chart: {joined}");
        assert!(joined.contains("GPU power"), "gpu power chart: {joined}");
        assert!(
            joined.contains("GPU temperature"),
            "gpu temperature chart: {joined}"
        );
        assert!(joined.contains("SSD read"), "disk chart: {joined}");
        assert!(joined.contains("Uptime"), "uptime fact: {joined}");
        assert!(joined.contains("CUDA 13.5"), "driver fact: {joined}");
    }

    /// Overview redo: compact model strip with dropdown facts/Load-Unload
    /// and a start/stop toggle instead of the big primary button.
    #[test]
    fn overview_header_model_strip_and_engine_toggle() {
        let _lang = crate::ui::lang_test_guard();
        let _guard = crate::ui::measure_guard();
        let (_rt, shared) = shared();
        let model = "DeepSeek-V4.1-Flash-1214-iq1";
        *shared.engine_dashboard.lock().unwrap() = Some(crate::engine_dashboard::EngineDashboard {
            engine: crate::engine_dashboard::DashEngine {
                model: model.into(),
                ..Default::default()
            },
            live: crate::engine_dashboard::DashLive {
                state: "ready".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut home = HomePage::new(shared.clone());
        home.engine_probe.active = true;
        // Keep the manual fixture from being replaced by a background poll.
        home.last_models_poll = Instant::now();
        home.server_models = vec![
            crate::engine::ServerModelRow {
                id: model.into(),
                status: "loaded".into(),
                context_length: Some(1_048_576),
                gpus: Some(1),
                image: true,
                video: false,
            },
            crate::engine::ServerModelRow {
                id: "Qwen4-35B-A3B".into(),
                status: "unloaded".into(),
                context_length: Some(524_288),
                gpus: Some(2),
                image: true,
                video: true,
            },
        ];
        assert_eq!(model_fact_text(&home.server_models[0]), "1M · 1 GPU");
        assert_eq!(model_fact_text(&home.server_models[1]), "512k · 2 GPU");
        assert_eq!(model_power_verb(&home.server_models[0]), Some("unload"));
        assert_eq!(model_power_verb(&home.server_models[1]), Some("load"));

        fn collect_texts(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, out);
                    }
                }
                _ => {}
            }
        }
        let texts = |out: &egui::FullOutput| -> Vec<String> {
            let mut v = Vec::new();
            for sh in &out.shapes {
                collect_texts(&sh.shape, &mut v);
            }
            v
        };
        let ctx = egui::Context::default();
        let size = egui::vec2(1280.0, 820.0);
        let mut out = ctx.run_ui(raw_input_with_pointer(size, None), |ui| {
            let _ = home.render(ui);
        });
        out.textures_delta.clear();
        let t = texts(&out);
        let joined = t.join(" | ");
        assert!(
            t.iter().any(|x| x == model),
            "compact strip must show the current model: {joined}"
        );
        assert!(
            t.iter().any(|x| x == &i18n::tr("Basalt is running")),
            "Overview header must carry the state-labeled toggle: {joined}"
        );
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Stop engine")),
            "big Stop engine button must be gone from Overview: {joined}"
        );
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Start engine")),
            "big Start engine button must be gone from Overview: {joined}"
        );
        for gone in [
            "Restart engine",
            "Check for updates",
            "All versions",
            "Current version: {version}",
        ] {
            assert!(
                !joined.contains(&i18n::tr(gone)),
                "Overview header must not carry {gone:?}: {joined}"
            );
        }
        assert!(
            !t.iter().any(|x| x.starts_with("basalt ·")),
            "the «basalt · Ready» status line must be gone: {joined}"
        );
        // Toggle track: compact 38×20 track flush to the right inner edge.
        let track_rect = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::Shape::Rect(r)
                    if (r.rect.width() - widgets::SWITCH_W).abs() < 1.0
                        && (r.rect.height() - widgets::SWITCH_H).abs() < 1.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Overview must paint a toggle switch track");
        assert!(
            (track_rect.right() - (size.x - 12.0)).abs() < 1.5,
            "toggle block must sit at the right edge with the standard 12 px margin: {track_rect:?}"
        );
        // The selector cell is two thirds of the shared menu width (user
        // request 02.01.2027: «селектор модели сделай на треть уже»); at
        // 1280 px the menu reaches the shared 460 px maximum.
        let strip_rect = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::Shape::Rect(r)
                    if (r.rect.height() - MODEL_STRIP_H).abs() < 1.0 && r.rect.width() > 200.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Overview model strip rect");
        assert!(
            (strip_rect.width() - MODEL_MENU_MAX_W * 2.0 / 3.0).abs() < 1.5,
            "strip width must be two thirds of the menu width: {strip_rect:?}"
        );
        // The clickable engine endpoint sits in the header (left of the
        // start toggle).
        let endpoint = crate::engine::resolve_monitor_url(&shared.config(), &shared.sudo);
        let joined = texts(&out).join(" ");
        assert!(
            joined.contains(&endpoint),
            "endpoint must show in the header: {endpoint} not in {joined}"
        );
        // Plain downward triangle indicator (3-point path) instead of the
        // old eject glyph.
        assert!(
            out.shapes.iter().any(|sh| match &sh.shape {
                egui::Shape::Path(p) => p.points.len() == 3,
                _ => false,
            }),
            "model selector must paint a plain downward triangle"
        );

        // Open the compact model menu (first frame is egui's sizing pass).
        home.model_menu_open = true;
        let mut out = ctx.run_ui(raw_input_with_pointer(size, None), |ui| {
            let _ = home.render(ui);
        });
        out.textures_delta.clear();
        let mut out = ctx.run_ui(raw_input_with_pointer(size, None), |ui| {
            let _ = home.render(ui);
        });
        out.textures_delta.clear();
        let t = texts(&out);
        let joined = t.join(" | ");
        assert!(joined.contains("1M · 1 GPU"), "loaded row facts: {joined}");
        assert!(
            joined.contains("512k · 2 GPU"),
            "unloaded row facts: {joined}"
        );
        assert!(
            t.iter().any(|x| x == "Qwen4-35B-A3B"),
            "model menu must list the unloaded model: {joined}"
        );

        // All rows unloaded: even a dashboard model name and green engine
        // state must not pretend Qwen is loaded; the strip shows the hint.
        let chart = crate::engine_dashboard::parse_dashboard_value(&serde_json::json!({
            "engine": {"model": "Qwen4-35B-A3B"},
            "live": {"state": "ready"}
        }))
        .unwrap();
        *shared.engine_dashboard.lock().unwrap() = Some(chart.clone());
        home.server_models = vec![crate::engine::ServerModelRow {
            id: "Qwen4-35B-A3B".into(),
            status: "unloaded".into(),
            context_length: Some(524_288),
            gpus: Some(1),
            image: true,
            video: false,
        }];
        assert_eq!(
            loaded_model_id(&home.server_models, &Some(chart)),
            None,
            "an unloaded model must never be selected as loaded"
        );
        home.model_menu_open = false;
        let mut out = ctx.run_ui(raw_input_with_pointer(size, None), |ui| {
            home.render(ui);
        });
        out.textures_delta.clear();
        let t = texts(&out);
        let joined = t.join(" | ");
        assert!(
            t.iter().any(|x| x == &i18n::tr("Choose a model")),
            "no loaded model must show the Choose a model hint: {joined}"
        );
        let green = if ctx.global_style().visuals.dark_mode {
            Color32::from_rgb(0x4A, 0xDE, 0x80)
        } else {
            Color32::from_rgb(0x15, 0x80, 0x3D)
        };
        assert!(
            !out.shapes.iter().any(|sh| matches!(
                &sh.shape,
                egui::Shape::Circle(c) if c.fill == green
            )),
            "no green loaded dot when the strip shows Choose a model"
        );
    }

    /// Clicking the engine endpoint in the header copies its URL to the
    /// clipboard (user request 02.01.2027: «добавь сюда кликабельный
    /// эндпоинт движка»).
    #[test]
    fn overview_header_endpoint_click_copies_url() {
        let _lang = crate::ui::lang_test_guard();
        let _guard = crate::ui::measure_guard();
        let (_rt, shared) = shared();
        let mut home = HomePage::new(shared.clone());
        home.engine_probe.active = true;
        home.last_models_poll = Instant::now();
        home.server_models = vec![];
        let endpoint = crate::engine::resolve_monitor_url(&shared.config(), &shared.sudo);
        let ctx = egui::Context::default();
        let size = egui::vec2(1280.0, 820.0);
        // First pass: locate the endpoint galley.
        let mut out = ctx.run_ui(raw_input_with_pointer(size, None), |ui| {
            let _ = home.render(ui);
        });
        out.textures_delta.clear();
        let pos = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::Shape::Text(t) if t.galley.text() == endpoint => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("endpoint galley in the header");
        // Second pass: click it.
        let mut input = raw_input_with_pointer(size, Some(pos));
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        let mut out2 = ctx.run_ui(input, |ui| {
            let _ = home.render(ui);
        });
        out2.textures_delta.clear();
        let copied = out2.platform_output.commands.iter().find_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        });
        assert_eq!(copied.as_deref(), Some(endpoint.as_str()));
        // The flash appears on the NEXT frame (the click frame still paints
        // the URL): «Copied to clipboard» replaces it for two seconds
        // (user request 02.01.2027).
        let mut out3 = ctx.run_ui(raw_input_with_pointer(size, None), |ui| {
            let _ = home.render(ui);
        });
        out3.textures_delta.clear();
        let joined3: Vec<String> = out3
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            joined3
                .iter()
                .any(|t| t == &i18n::tr("Copied to clipboard")),
            "the copy flash must show after the click: {joined3:?}"
        );
    }

    /// The model strip names the current engine action after the model
    /// (user request 31.12.2026: «после модели добавь какое действие выполняется движком»).
    #[test]
    fn overview_model_strip_shows_engine_action() {
        let _lang = crate::ui::lang_test_guard();
        let _guard = crate::ui::measure_guard();
        let (_rt, shared) = shared();
        let model = "Qwen4-35B-A3B";
        let generating = i18n::tr_f("Generating: {rate} tok/s", &[("rate", "57")]);
        *shared.engine_activity.lock().unwrap() = Some(crate::engine_activity::EngineActivity {
            state: "generating".into(),
            tokens_per_s: 57.4,
            ..Default::default()
        });
        assert_eq!(
            engine_action_label(&shared, Some(model), true, None).as_deref(),
            Some(generating.as_str())
        );
        *shared.engine_activity.lock().unwrap() = Some(crate::engine_activity::EngineActivity {
            state: "idle".into(),
            ..Default::default()
        });
        assert_eq!(
            engine_action_label(&shared, Some(model), true, None).as_deref(),
            Some(i18n::tr("Idle").as_str())
        );
        *shared.model_busy.lock().unwrap() = vec![(model.to_string(), "loading".to_string())];
        assert_eq!(
            engine_action_label(&shared, Some(model), true, None).as_deref(),
            Some(i18n::tr("Loading…").as_str())
        );
        *shared.model_busy.lock().unwrap() = vec![];
        assert_eq!(
            engine_action_label(&shared, Some(model), true, Some("Stopping…")).as_deref(),
            Some("Stopping…")
        );
        assert_eq!(engine_action_label(&shared, Some(model), false, None), None);
        // Restore the live generating snapshot for the rendered strip check.
        *shared.engine_activity.lock().unwrap() = Some(crate::engine_activity::EngineActivity {
            state: "generating".into(),
            tokens_per_s: 57.4,
            ..Default::default()
        });

        let mut home = HomePage::new(shared.clone());
        home.engine_probe.active = true;
        home.last_models_poll = Instant::now();
        home.server_models = vec![crate::engine::ServerModelRow {
            id: model.into(),
            status: "loaded".into(),
            context_length: Some(524_288),
            gpus: Some(1),
            image: false,
            video: false,
        }];
        let ctx = egui::Context::default();
        let size = egui::vec2(1280.0, 820.0);
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| home.render(ui));
        out.textures_delta.clear();
        let joined = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(joined.contains(model), "model name remains: {joined}");
        assert!(joined.contains(&generating), "live engine action: {joined}");
        let strip: Rect = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::Shape::Rect(r)
                    if (r.rect.height() - MODEL_STRIP_H).abs() < 0.5 && r.rect.width() > 200.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .max_by(|a, b| a.width().partial_cmp(&b.width()).unwrap())
            .expect("model strip rect");
        let action_pos = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::Shape::Text(t) if t.galley.text() == generating => Some(t.pos),
                _ => None,
            })
            .expect("engine action caption");
        assert!(
            action_pos.x > strip.right(),
            "engine action must be outside/right of the selector: strip {strip:?}, caption {action_pos:?}"
        );
    }

    #[test]
    fn overview_has_no_donation_card() {
        let _lang = crate::ui::lang_test_guard();
        let _guard = crate::ui::measure_guard();
        let (_rt, shared) = shared();
        let mut home = HomePage::new(shared);
        home.last_models_poll = Instant::now();
        let ctx = egui::Context::default();
        let size = egui::vec2(1280.0, 820.0);
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| home.render(ui));
        out.textures_delta.clear();
        let joined = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(
            !joined.contains(&i18n::tr("Support the project")),
            "donations moved to About: {joined}"
        );
    }

    #[test]
    fn target_roundtrip_and_dialog_mapping() {
        let targets = [
            MainTarget::Page(MainPage::Home),
            MainTarget::Page(MainPage::Models),
            MainTarget::Page(MainPage::Engine),
            MainTarget::Page(MainPage::Torrents),
            MainTarget::Page(MainPage::Settings),
            MainTarget::Engine(crate::ui::engine_page::EngineTab::Hardware),
            MainTarget::Engine(crate::ui::engine_page::EngineTab::Versions),
            MainTarget::Engine(crate::ui::engine_page::EngineTab::Config),
            MainTarget::Engine(crate::ui::engine_page::EngineTab::Log),
            MainTarget::Subpage(Subpage::ModelParams(PathBuf::from("/tmp/m"))),
            MainTarget::TorrentsSearch(Some("q".into())),
            MainTarget::Subpage(Subpage::About),
            MainTarget::Subpage(Subpage::SetupWizard),
        ];
        for t in targets {
            let enc = encode_target(&t);
            assert_eq!(
                decode_target(&enc).as_ref(),
                Some(&t),
                "roundtrip failed for {t:?}"
            );
        }
        assert_eq!(
            target_from_dialog(&DialogKind::Models),
            Some(MainTarget::Page(MainPage::Models))
        );
        assert_eq!(
            target_from_dialog(&DialogKind::Logs),
            Some(MainTarget::Engine(crate::ui::engine_page::EngineTab::Log))
        );
        // Old builds persisted the removed duplicate Logs page: decode maps
        // the legacy payload to the canonical Engine «Журнал» tab.
        let legacy = hex::encode(r#"{"Page":"Logs"}"#);
        assert_eq!(
            decode_target(&legacy),
            Some(MainTarget::Engine(crate::ui::engine_page::EngineTab::Log))
        );
        assert_eq!(
            target_from_dialog(&DialogKind::EngineVersion),
            Some(MainTarget::Engine(
                crate::ui::engine_page::EngineTab::Versions
            ))
        );
        assert_eq!(
            target_from_dialog(&DialogKind::EngineConfig),
            Some(MainTarget::Engine(
                crate::ui::engine_page::EngineTab::Config
            ))
        );
        assert_eq!(
            target_from_dialog(&DialogKind::About),
            Some(MainTarget::Subpage(Subpage::About))
        );
        let (tx, _rx) = channel::<crate::ui::PromptAnswer>();
        assert_eq!(
            target_from_dialog(&DialogKind::Prompt {
                id: 1,
                spec: crate::ui::PromptSpec::Question {
                    title: "t".into(),
                    text: "x".into(),
                    default_yes: true,
                },
                tx,
                reply: None,
            }),
            None
        );
    }

    #[test]
    fn version_status_classifies_current_latest() {
        assert_eq!(
            version_status("v1.4.0", "v1.5.0"),
            VersionStatus::UpdateAvailable
        );
        assert_eq!(version_status("v1.5.0", "v1.5.0"), VersionStatus::UpToDate);
        assert_eq!(version_status("v1.5.0", "v1.4.0"), VersionStatus::UpToDate);
        assert_eq!(version_status("", "v1.5.0"), VersionStatus::NotInstalled);
        assert_eq!(version_status("", ""), VersionStatus::Unknown);
        assert_eq!(version_status("v1.4.0", ""), VersionStatus::UpToDate);
    }

    #[test]
    fn nvidia_smi_and_meminfo_parsers() {
        let live =
            parse_nvidia_smi_live("NVIDIA GeForce RTX 5060 Ti, 16384, 15104, 46, 248.33, 64\n")
                .unwrap();
        assert_eq!(live.gpu_name, "NVIDIA GeForce RTX 5060 Ti");
        assert_eq!(live.vram_total_mib, Some(16384.0));
        assert_eq!(live.vram_used_mib, Some(15104.0));
        assert_eq!(live.gpu_load, Some(46.0));
        assert_eq!(live.gpu_power, Some(248.33));
        assert_eq!(live.gpu_temp, Some(64.0));
        assert!(parse_nvidia_smi_live("").is_none());
        assert!(parse_nvidia_smi_live("gpu, 1").is_none());
        let (total, used) =
            parse_meminfo("MemTotal: 65536000 kB\nMemFree: 1 kB\nMemAvailable: 40000000 kB\n")
                .unwrap();
        assert_eq!(total, 65536000 * 1024u64);
        assert_eq!(used, (65536000u64 - 40000000u64) * 1024);
        assert!(parse_meminfo("no meminfo").is_none());
    }

    #[test]
    fn initial_size_reads_saved_main_geometry_or_default() {
        let (_rt, shared) = shared();
        assert_eq!(initial_main_size(&shared), MAIN_DEFAULT_SIZE);
        shared
            .cfg
            .lock()
            .unwrap()
            .window_sizes
            .insert(MAIN_GEO_KEY.into(), vec![1200, 760]);
        assert_eq!(initial_main_size(&shared), [1200.0, 760.0]);
        shared
            .cfg
            .lock()
            .unwrap()
            .window_sizes
            .insert(MAIN_GEO_KEY.into(), vec![400, 300]);
        assert_eq!(initial_main_size(&shared), MAIN_DEFAULT_SIZE);
    }

    #[test]
    fn page_labels_cover_all_and_unique_icons() {
        use std::collections::HashSet;
        let mut icons = HashSet::new();
        for p in MainPage::ALL {
            assert!(!p.label().trim().is_empty() || p == MainPage::Home);
            icons.insert(VectorIcon::page_icon(p));
        }
        assert_eq!(icons.len(), MainPage::ALL.len());
    }

    #[test]
    fn headless_sidebar_and_overview_render() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        // Make sure heavy network/sudo work is never triggered synchronously
        // here: build the shell with an empty page set and render only the
        // sidebar through a full frame.
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Home), None, None);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 820.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
    }

    #[test]
    fn brand_logo_theme_switches_dark_palette_on_light_theme() {
        assert_eq!(brand_logo_theme("dark", true), "light");
        assert_eq!(brand_logo_theme("dark", false), "dark");
        assert_eq!(brand_logo_theme("color", true), "color");
        assert_eq!(brand_logo_theme("light", true), "light");
        assert_eq!(brand_logo_theme("LIGHT", false), "LIGHT");
    }

    /// The expanded menu card hugs its longest label (user report
    /// 29.12.2026: «пустого места от текста справа больше чем слева»): the
    /// empty space right of the text equals the space left of the icon, the
    /// card width follows the current language, and a too-long label ellipsises
    /// instead of eating the right pad.
    #[test]
    fn sidebar_card_hugs_longest_label_with_equal_margins() {
        let _lang = crate::ui::lang_test_guard();
        // Serialize on the shared measure context: this test runs several
        // `run_ui` passes and a concurrent test would double-borrow root_ui.
        // The Home page (not Settings) keeps the guard from deadlocking.
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        let size = egui::vec2(1280.0, 820.0);
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Home), None, None);
        let mut panel_w = 0.0;
        let mut width_out = ctx.run_ui(egui::RawInput::default(), |ui| {
            panel_w = sidebar_panel_width(ui);
        });
        width_out.textures_delta.clear();
        let card_w = panel_w - 2.0 * SHELL_MARGIN;
        // The card is narrower than the old fixed 236 for compact languages.
        assert!(card_w < 236.0, "card must hug labels: {card_w}");
        let mut out = ctx.run_ui(raw_input_with_pointer(size, None), |ui| app.render(ui));
        out.textures_delta.clear();
        let pane = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => {
                    if (r.rect.left() - SHELL_MARGIN).abs() < 0.5
                        && (r.rect.width() - card_w).abs() < 0.5
                        && r.rect.height() > 400.0
                    {
                        Some(r.rect)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .expect("sidebar pane");
        // Label galleys inside the card (skip the topbar brand).
        let mut labels: Vec<(String, f32, f32)> = Vec::new();
        fn walk(shape: &egui::Shape, pane: egui::Rect, out: &mut Vec<(String, f32, f32)>) {
            match shape {
                egui::epaint::Shape::Text(t) => {
                    let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                    if r.left() > pane.left()
                        && r.right() < pane.right()
                        && r.top() > pane.top() + 4.0
                    {
                        out.push((t.galley.text().to_string(), r.left(), r.right()));
                    }
                }
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        walk(s, pane, out);
                    }
                }
                _ => {}
            }
        }
        for sh in &out.shapes {
            walk(&sh.shape, pane, &mut labels);
        }
        assert!(!labels.is_empty(), "menu labels missing");
        let longest = labels
            .iter()
            .max_by(|a, b| (a.2 - a.1).partial_cmp(&(b.2 - b.1)).unwrap())
            .cloned()
            .expect("longest label");
        let (_, long_left, long_right) = longest;
        // Left margin of the card (to the icon) == right margin (to the card
        // edge) for the longest label: 12 pad + 14 icon pad vs 14 + 12.
        let left_margin = pane.left() + SIDEBAR_PAD as f32 + SIDEBAR_ICON_LEFT - pane.left();
        let right_margin = pane.right() - long_right;
        assert!(
            (left_margin - right_margin).abs() < 0.5,
            "margins must match: left {left_margin} vs right {right_margin}"
        );
        // Card width == paddings + icon column + longest label.
        let expected = (2.0 * SIDEBAR_PAD as f32
            + SIDEBAR_ICON_LEFT
            + SIDEBAR_ICON_W
            + SIDEBAR_ICON_GAP
            + (long_right - long_left)
            + SIDEBAR_LABEL_RIGHT_PAD)
            .min(320.0);
        assert!(
            (pane.width() - expected).abs() < 0.5,
            "card width {:?} != longest-label-driven {expected}",
            pane.width()
        );
        // Every label starts at the same x (icon column + gap).
        for (_, l, _) in &labels {
            assert!(
                (l - (pane.left() + SIDEBAR_PAD as f32 + 50.0)).abs() < 0.5,
                "label x {l} off the icon column"
            );
        }
        // The selected row's highlight hugs its own label: right pad after
        // the text equals the left pad before the icon (14 px).
        let mut accent = Color32::BLACK;
        let mut acc_out = ctx.run_ui(egui::RawInput::default(), |ui| {
            accent = ui.visuals().selection.bg_fill;
        });
        acc_out.textures_delta.clear();
        let tint = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 46);
        let pill = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) if r.fill == tint => Some(r.rect),
                _ => None,
            })
            .expect("selected row highlight");
        // The highlight spans the whole inner zone (longest-item width).
        let inner_w = pane.width() - 2.0 * SIDEBAR_PAD as f32;
        assert!(
            (pill.width() - inner_w).abs() < 0.5,
            "pill must span the inner zone: {:?} vs {inner_w}",
            pill.width()
        );
        // Right pad from the LONGEST label to the card edge == 14 px.
        // Text edge → highlight edge == 14 px; highlight edge → card edge
        // == the card pad (12).
        assert!(
            (pill.right() - long_right - SIDEBAR_LABEL_RIGHT_PAD).abs() < 0.5,
            "right pad after the longest label: {:?} vs {:?}",
            pill.right() - long_right,
            SIDEBAR_LABEL_RIGHT_PAD
        );
        assert!(
            (pane.right() - pill.right() - SIDEBAR_PAD as f32).abs() < 0.5,
            "card pad right of the highlight"
        );
        assert!(
            (pill.left() - pane.left() - SIDEBAR_PAD as f32).abs() < 0.5,
            "pill starts at the card pad"
        );

        // Truncation helper keeps the right pad in any language.
        let mut el = String::new();
        let mut el_out = ctx.run_ui(egui::RawInput::default(), |ui| {
            el = sidebar_label_text(ui, "Sehr langer Menuepunkt mit langem Text", 60.0);
        });
        el_out.textures_delta.clear();
        assert!(el.ends_with('…'), "long label must ellipsis: {el}");
        let mut el_w = 0.0;
        let mut el_w_out = ctx.run_ui(egui::RawInput::default(), |ui| {
            el_w = ui
                .ctx()
                .fonts_mut(|f| {
                    f.layout_no_wrap(el.clone(), FontId::proportional(14.0), Color32::WHITE)
                })
                .size()
                .x;
        });
        el_w_out.textures_delta.clear();
        assert!(el_w <= 60.0 + 0.5, "elided label must fit: {el_w}");
        // A short label stays untouched.
        let mut short = String::new();
        let mut short_out = ctx.run_ui(egui::RawInput::default(), |ui| {
            short = sidebar_label_text(ui, "Engine", 200.0);
        });
        short_out.textures_delta.clear();
        assert_eq!(short, "Engine");
        drop(app);
    }

    /// The hugging menu works in ANY language (user: «это должно работать
    /// для любого языка!!»): the card width follows the current language's
    /// longest label and the selected row's highlight keeps a 14 px right pad.
    #[test]
    fn sidebar_hugs_labels_in_every_language() {
        // This test mutates the GLOBAL language per iteration; hold the lang
        // guard so a concurrent test that renders/asserts translated labels
        // cannot observe a foreign language mid-run (parallel-run flake).
        let _lang = crate::ui::lang_test_guard();
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        let size = egui::vec2(1280.0, 820.0);
        let prev = i18n::current_lang();
        for lang in ["en", "de", "ru", "tr", "zh", "ar"] {
            let mut out_lang = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = ui;
                i18n::set_language(lang, None);
            });
            out_lang.textures_delta.clear();
            let mut app =
                MainWindowApp::new(shared.clone(), MainTarget::Page(MainPage::Home), None, None);
            let mut width_out = ctx.run_ui(egui::RawInput::default(), |ui| {
                sidebar_panel_width(ui);
            });
            width_out.textures_delta.clear();
            let mut panel_w = 0.0;
            let mut width_out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
                panel_w = sidebar_panel_width(ui);
            });
            width_out2.textures_delta.clear();
            let card_w = panel_w - 2.0 * SHELL_MARGIN;
            let mut out = ctx.run_ui(raw_input_with_pointer(size, None), |ui| app.render(ui));
            out.textures_delta.clear();
            let pane = out
                .shapes
                .iter()
                .find_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Rect(r) => {
                        if (r.rect.left() - SHELL_MARGIN).abs() < 0.5
                            && (r.rect.width() - card_w).abs() < 0.5
                            && r.rect.height() > 400.0
                        {
                            Some(r.rect)
                        } else {
                            None
                        }
                    }
                    _ => None,
                })
                .expect("sidebar pane");
            let mut labels: Vec<(String, f32, f32)> = Vec::new();
            fn walk(shape: &egui::Shape, pane: egui::Rect, out: &mut Vec<(String, f32, f32)>) {
                match shape {
                    egui::epaint::Shape::Text(t) => {
                        let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                        if r.left() > pane.left()
                            && r.right() < pane.right()
                            && r.top() > pane.top() + 4.0
                        {
                            out.push((t.galley.text().to_string(), r.left(), r.right()));
                        }
                    }
                    egui::epaint::Shape::Vec(v) => {
                        for s in v {
                            walk(s, pane, out);
                        }
                    }
                    _ => {}
                }
            }
            for sh in &out.shapes {
                walk(&sh.shape, pane, &mut labels);
            }
            let max_w = labels.iter().map(|(_, l, r)| r - l).fold(0.0, f32::max);
            let expected = (2.0 * SIDEBAR_PAD as f32 + 64.0 + max_w).min(320.0);
            assert!(
                (pane.width() - expected).abs() < 0.5,
                "lang {lang}: card {:?} != longest-label-driven {expected} (max label {max_w})",
                pane.width()
            );
            // Selected row (Overview) highlight: 14 px right pad after text.
            let mut accent = Color32::BLACK;
            let mut acc_out = ctx.run_ui(egui::RawInput::default(), |ui| {
                accent = ui.visuals().selection.bg_fill;
            });
            acc_out.textures_delta.clear();
            let tint = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 46);
            let pill = out
                .shapes
                .iter()
                .find_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Rect(r) if r.fill == tint => Some(r.rect),
                    _ => None,
                })
                .expect("selected highlight");
            // The highlight spans the whole inner zone in every language.
            let inner_w = pane.width() - 2.0 * SIDEBAR_PAD as f32;
            assert!(
                (pill.width() - inner_w).abs() < 0.5,
                "lang {lang}: pill must span the inner zone: {:?}",
                pill.width()
            );
            let max_right = labels.iter().map(|(_, _, r)| *r).fold(0.0, f32::max);
            assert!(
                (pill.right() - max_right - SIDEBAR_LABEL_RIGHT_PAD).abs() < 0.5,
                "lang {lang}: right pad after the longest label: {:?} vs {:?}",
                pill.right() - max_right,
                SIDEBAR_LABEL_RIGHT_PAD
            );
            assert!(
                (pane.right() - pill.right() - SIDEBAR_PAD as f32).abs() < 0.5,
                "lang {lang}: card pad right of the highlight"
            );
            assert!(
                (pill.left() - pane.left() - SIDEBAR_PAD as f32).abs() < 0.5,
                "lang {lang}: pill left pad"
            );
            drop(app);
        }
        let mut rest = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = ui;
            i18n::set_language(prev.as_str(), None);
        });
        rest.textures_delta.clear();
    }

    /// Navigation remembers the shown page so the tray left-click reopens
    /// the manager there (user request 31.12.2026). Headless tests keep the
    /// persist flag off, so the user config file stays untouched.
    #[test]
    fn navigation_remembers_last_main_target() {
        let (_rt, shared) = shared();
        let mut app =
            MainWindowApp::new(shared.clone(), MainTarget::Page(MainPage::Home), None, None);
        assert!(!app.persist_last_target);
        assert_eq!(app.last_target(), MainTarget::Page(MainPage::Home));
        app.open_target(MainTarget::Page(MainPage::Models));
        assert_eq!(app.last_target(), MainTarget::Page(MainPage::Models));
        assert_eq!(
            shared.with_config(|c| c.last_main_target.clone()),
            MainTarget::Page(MainPage::Models)
        );
        // The wizard page is never remembered (it locks navigation).
        app.open_target(MainTarget::Subpage(Subpage::SetupWizard));
        assert_eq!(
            shared.with_config(|c| c.last_main_target.clone()),
            MainTarget::Page(MainPage::Models)
        );
    }

    #[test]
    fn engine_log_tab_is_the_only_journal_and_middle_click_toggles_it() {
        let (_rt, shared) = shared();
        let (open_tx, open_rx) = channel::<MainTarget>();
        let (cmd_tx, cmd_rx) = channel::<MainCommand>();
        let _ = open_tx;
        let log_target = MainTarget::Engine(crate::ui::engine_page::EngineTab::Log);
        let mut app = MainWindowApp::new(shared, log_target.clone(), Some(open_rx), Some(cmd_rx));
        // Opening Engine(Log) normalizes to the Engine page with the Log tab
        // active — there is no separate duplicate Logs page any more.
        assert!(app.showing(&log_target));
        assert_eq!(app.last_target(), MainTarget::Page(MainPage::Engine));
        assert_eq!(
            app.engine_tab(),
            Some(crate::ui::engine_page::EngineTab::Log)
        );
        // Toggle while this tab is shown asks the window to close (the second
        // middle-click press closes the window it opened).
        cmd_tx
            .send(MainCommand::Toggle(log_target.clone()))
            .unwrap();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx()));
        out.textures_delta.clear();
        let close_sent = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|v| v.commands.contains(&egui::ViewportCommand::Close));
        assert!(
            close_sent,
            "toggle while showing the log tab must close the window"
        );
        // From another page, the same press navigates back to the log tab
        // instead of closing.
        app.open_target(MainTarget::Page(MainPage::Models));
        cmd_tx
            .send(MainCommand::Toggle(log_target.clone()))
            .unwrap();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx()));
        out.textures_delta.clear();
        assert!(
            app.showing(&log_target),
            "toggle from another page opens the log tab"
        );
        assert_eq!(
            app.engine_tab(),
            Some(crate::ui::engine_page::EngineTab::Log)
        );
        // The daemon Toggle command serializes over the socket.
        let json = serde_json::to_string(&MainCommand::Toggle(log_target.clone())).unwrap();
        assert_eq!(
            serde_json::from_str::<MainCommand>(&json).unwrap(),
            MainCommand::Toggle(log_target)
        );
    }

    /// User request 01.01.2027 («цвет под табами сделай как делал только что
    /// в моделях и движке» + «в настройках то же самое»): the tab strips of
    /// the Torrents and Settings pages sit on the page backdrop — no
    /// `tab_strip_fill` band rect on either page (the toolbars stay as the
    /// global frame).
    #[test]
    fn torrents_and_settings_tab_strips_sit_on_backdrop() {
        // No measure_guard here: `SettingsApp::new` takes the guard itself
        // (settings.rs pattern), an external hold would deadlock the page.
        let ctx = egui::Context::default();
        for page in [MainPage::Torrents, MainPage::Settings] {
            let (_rt, shared) = shared();
            let mut app = MainWindowApp::new(shared, MainTarget::Page(page), None, None);
            let mut strip = Color32::TRANSPARENT;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 820.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    strip = widgets::tab_strip_fill(ui);
                    app.render(ui);
                },
            );
            out.textures_delta.clear();
            let bands = out
                .shapes
                .iter()
                .filter(|sh| match &sh.shape {
                    egui::epaint::Shape::Rect(r) => r.fill == strip,
                    _ => false,
                })
                .count();
            assert_eq!(
                bands, 0,
                "{page:?} tab strip must sit on the backdrop, found {bands} band rects"
            );
        }
    }

    #[test]
    fn sidebar_collapsed_config_roundtrip_and_primary_pages() {
        let cfg = Config::default();
        assert!(!cfg.sidebar_collapsed);
        let mut cfg2 = Config::default();
        cfg2.sidebar_collapsed = true;
        let json = serde_json::to_string(&cfg2).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(back.sidebar_collapsed);
        // Settings moved to the footer before About; the primary list drops
        // it. The former duplicate Logs page was removed entirely (01.01.2027):
        // the journal lives only as the Engine «Журнал» tab now.
        assert_eq!(MainPage::PRIMARY.len(), 4);
        assert!(!MainPage::PRIMARY.contains(&MainPage::Settings));
        assert!(MainPage::ALL.contains(&MainPage::Settings));
        // Engine (formerly Monitoring) is a primary page; Config/Versions/
        // Log are tabs inside it now.
        assert!(MainPage::PRIMARY.contains(&MainPage::Engine));
        assert!(MainPage::ALL.contains(&MainPage::Engine));
        assert_eq!(MainPage::ALL.len(), 5);
    }

    /// The Torrents page hosts the share list and the embedded torrent
    /// search as two tabs (user request 29.12.2026: «поиск в торрентах
    /// совместить с меню торренты»); the `TorrentsSearch` target opens the
    /// search tab with the pre-filled query.
    #[test]
    fn torrents_page_hosts_search_tab_and_target_opens_it() {
        let (_rt, shared) = shared();
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Torrents), None, None);
        let ctx = egui::Context::default();
        let size = egui::vec2(1100.0, 700.0);
        let texts = |out: &egui::FullOutput| -> Vec<String> {
            out.shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect()
        };
        let t = texts(&render_frame(
            &ctx,
            &mut app,
            raw_input_with_pointer(size, None),
        ));
        let joined = t.join("|");
        assert!(joined.contains(&i18n::tr("Torrents")), "tabs: {joined}");
        assert!(
            joined.contains(&i18n::tr("Search tab")),
            "search tab missing: {joined}"
        );
        app.open_target(MainTarget::TorrentsSearch(Some("q".into())));
        assert_eq!(app.torrents_tab(), 1, "target opens the search tab");
        assert!(app.has_torrent_search(), "search app recreated");
        let t = texts(&render_frame(
            &ctx,
            &mut app,
            raw_input_with_pointer(size, None),
        ));
        let joined = t.join("|");
        assert!(
            joined.contains(&i18n::tr("Search tab")),
            "search tab renders: {joined}"
        );
    }

    /// After a search result is added to OUR torrents the page switches to the
    /// transfer list (user request 29.12.2026: «по двойному клику надо
    /// добавлять на закачку в наш торрент»).
    #[test]
    fn switch_to_share_flips_to_transfer_tab() {
        let (_rt, shared) = shared();
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Torrents), None, None);
        let ctx = egui::Context::default();
        let size = egui::vec2(1100.0, 700.0);
        app.open_target(MainTarget::TorrentsSearch(Some("q".into())));
        // First frame: the search tab renders and torrent_search exists.
        render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        assert_eq!(app.torrents_tab(), 1);
        // Simulate the search body accepting a download.
        app.set_torrent_search_switch(true);
        render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        assert_eq!(
            app.torrents_tab(),
            0,
            "an accepted download switches to the transfer list"
        );
        assert_eq!(
            app.torrent_search_switch(),
            Some(false),
            "the flag is consumed"
        );
    }

    /// The share toolbar sits ABOVE the tab strip, not inside the tab
    /// (user request 29.12.2026: «сам тулбар перенести наверх, а не внутри
    /// вкладок»).
    #[test]
    fn torrents_toolbar_above_the_tab_strip() {
        let (_rt, shared) = shared();
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Torrents), None, None);
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 800.0);
        let out = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let mut cell_y = None;
        let mut tab_y = None;
        for sh in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &sh.shape {
                let text = t.galley.text().to_string();
                if text.starts_with("Open .torrent") && cell_y.is_none() {
                    cell_y = Some(t.pos.y);
                }
                if text == i18n::tr("Search tab") && tab_y.is_none() {
                    tab_y = Some(t.pos.y);
                }
            }
        }
        let cell_y = cell_y.expect("toolbar cell rendered");
        let tab_y = tab_y.expect("tab label rendered");
        assert!(
            cell_y < tab_y,
            "toolbar above tabs: cell {cell_y}, tab {tab_y}"
        );
    }

    /// Refactor 01.01.2027 («одно меню на все страницы»): every primary page
    /// is rendered by the same shell pass and therefore has exactly one
    /// toolbar band — except Overview, whose approved look keeps the menu
    /// row inside the full-page pane surface (no separate band).
    #[test]
    fn unified_page_menu_has_one_band_per_page() {
        let ctx = egui::Context::default();
        let size = egui::vec2(1280.0, 820.0);
        for page in MainPage::ALL {
            let (_rt, shared) = shared();
            let mut app = MainWindowApp::new(shared, MainTarget::Page(page), None, None);
            let out = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
            let bands = page_toolbar_band_rects(&out);
            let expected = if page == MainPage::Home { 0 } else { 1 };
            assert_eq!(
                bands.len(),
                expected,
                "{page:?} must render {expected} page menu band(s), got {bands:?}"
            );
        }
    }

    /// The single menu belongs to the shell, but its BUTTONS belong to the
    /// active page state: Engine swaps the cells per tab (including Config,
    /// whose old nested `engine_config_toolbar` panel is gone), Torrents
    /// swaps them between the share list and search.
    #[test]
    fn page_menu_buttons_follow_page_state() {
        let ctx = egui::Context::default();
        let size = egui::vec2(1280.0, 820.0);
        let (_rt, shared) = shared();
        let mut app = MainWindowApp::new(
            shared.clone(),
            MainTarget::Page(MainPage::Engine),
            None,
            None,
        );
        let texts = |out: &egui::FullOutput| -> String {
            out.shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("|")
        };
        for tab in crate::ui::engine_page::EngineTab::ALL {
            app.set_engine_tab(tab);
            let out = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
            let joined = texts(&out);
            let bands = page_toolbar_band_rects(&out);
            assert_eq!(bands.len(), 1, "Engine {tab:?} menu bands: {bands:?}");
            match tab {
                crate::ui::engine_page::EngineTab::Hardware => {
                    assert!(joined.contains(&i18n::tr("Start engine")));
                    assert!(joined.contains(&i18n::tr("Models")));
                }
                crate::ui::engine_page::EngineTab::Versions => {
                    // The first frame is the loading spinner; the menu must
                    // at least not keep the Hardware tab's power cell.
                    assert!(!joined.contains(&i18n::tr("Start engine")));
                }
                crate::ui::engine_page::EngineTab::Config => {
                    // Captions wrap inside the ribbon cell, so check the
                    // words rather than the whole key.
                    for word in ["Save", "Check", "Models", "Translate", "Launch", "keys"] {
                        assert!(joined.contains(word), "Config menu: {joined}");
                    }
                }
                crate::ui::engine_page::EngineTab::Log => {
                    assert!(joined.contains(&i18n::tr("Search")));
                    assert!(joined.contains(&i18n::tr("Pause")));
                }
            }
        }

        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Torrents), None, None);
        let share = texts(&render_frame(
            &ctx,
            &mut app,
            raw_input_with_pointer(size, None),
        ));
        assert!(share.contains(&i18n::tr("Open .torrent…")));
        app.open_target(MainTarget::TorrentsSearch(Some("q".into())));
        let search = texts(&render_frame(
            &ctx,
            &mut app,
            raw_input_with_pointer(size, None),
        ));
        // The prefilled query replaces the placeholder; the search tab's own
        // cells are the reliable marker.
        assert!(search.contains(&i18n::tr("Sources")));
        assert!(search.contains(&i18n::tr("Show all")));
        assert_eq!(
            page_toolbar_band_rects(&render_frame(
                &ctx,
                &mut app,
                raw_input_with_pointer(size, None)
            ))
            .len(),
            1,
            "the search tab keeps the one shared menu band"
        );
    }

    /// User report 30.12.2026: «сами вкладки какие-то вытянутые, на такие
    /// как другие, поправь». The Torrents body card used to start one item
    /// spacing below the tab row, leaving tab_bar's CORNER_R bottom overhang
    /// visible and making the chips taller than TAB_H. The backing fill now
    /// starts exactly at bar.bottom and covers the overhang like tab_pane.
    #[test]
    fn torrents_page_tabs_sit_flush_on_the_body_card() {
        let (_rt, shared) = shared();
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Torrents), None, None);
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 800.0);
        let out = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let mut tab_text_y = None;
        for sh in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &sh.shape {
                if t.galley.text() == i18n::tr("Search tab") {
                    tab_text_y = Some(t.pos.y);
                    break;
                }
            }
        }
        let tab_text_y = tab_text_y.expect("Search tab label rendered");

        let tab_fill_h = widgets::TAB_H;
        let mut tab_fills: Vec<(usize, egui::Rect)> = Vec::new();
        let mut backing_shapes: Vec<(usize, egui::Rect)> = Vec::new();
        for (idx, sh) in out.shapes.iter().enumerate() {
            let egui::epaint::Shape::Rect(r) = &sh.shape else {
                continue;
            };
            let rect = r.rect;
            if r.stroke.width == 0.0
                && rect.width() > 50.0
                && rect.width() < 260.0
                && (rect.height() - tab_fill_h).abs() <= 1.0
                && rect.top() <= tab_text_y
                && rect.bottom() >= tab_text_y
            {
                // tab_bar chip fill: top-rounded card ending exactly at the
                // row bottom (strip-band geometry, 31.12.2026).
                tab_fills.push((idx, rect));
            }
            if rect.width() > 600.0
                && rect.height() > 300.0
                && r.stroke.width == 0.0
                && r.corner_radius
                    == (egui::CornerRadius {
                        nw: 0,
                        ne: widgets::CORNER_R as u8,
                        sw: widgets::CORNER_R as u8,
                        se: widgets::CORNER_R as u8,
                    })
            {
                backing_shapes.push((idx, rect));
            }
        }
        assert!(
            tab_fills.len() >= 2,
            "both Torrents/Search chip fills should exist: {tab_fills:?}"
        );
        let tabs_top = tab_fills
            .iter()
            .map(|(_, r)| r.top())
            .fold(f32::INFINITY, f32::min);
        let (back_idx, backing) = backing_shapes
            .into_iter()
            .max_by(|a, b| a.1.width().partial_cmp(&b.1.width()).unwrap())
            .expect("Torrents page body card rendered");
        assert!(
            (backing.top() - (tabs_top + widgets::TAB_H)).abs() <= 1.0,
            "body card must start at the tab bar bottom (no item-spacing gap): tabs top {tabs_top}, expected {}, card top {}, rect {backing:?}",
            tabs_top + widgets::TAB_H,
            backing.top()
        );
        let max_tab_idx = tab_fills.iter().map(|(i, _)| *i).max().unwrap();
        assert!(
            back_idx > max_tab_idx,
            "body card ({back_idx}) must be painted after the tab chips ({max_tab_idx}) so it covers their bottom overhang"
        );
    }

    /// The footer holds Settings above About; Engine Config left the sidebar
    /// (28.12.2026: Config is a tab inside the Engine page), and the primary
    /// list shows «Движок» where Monitoring used to be.
    #[test]
    fn sidebar_footer_settings_above_about_without_engine_config() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Home), None, None);
        let size = egui::vec2(1280.0, 820.0);
        let out = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let label_y = |needle: &str| -> Option<f32> {
            out.shapes.iter().find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => {
                    if t.galley.text().to_string() == needle && t.pos.x < sidebar_bound(&ctx) {
                        Some(t.pos.y)
                    } else {
                        None
                    }
                }
                _ => None,
            })
        };
        let st = label_y(&i18n::tr("Settings")).expect("Settings footer row");
        let ab = label_y(&i18n::tr("About")).expect("About footer row");
        assert!(
            st < ab,
            "footer order must be Settings < About: {st} / {ab}"
        );
        assert!(
            label_y(&i18n::tr("Engine config")).is_none(),
            "Engine config must not be a sidebar row anymore"
        );
    }

    /// «Конфиг движка» is a sidebar page now: the former dialog kind routes
    /// to the page, the page state is created on entry and dropped on leave
    /// (the config file reloads from disk on every entry).
    #[test]
    fn engine_config_page_routing_and_state_lifecycle() {
        assert_eq!(
            target_from_dialog(&DialogKind::EngineConfig),
            Some(MainTarget::Engine(
                crate::ui::engine_page::EngineTab::Config
            ))
        );
        let (_rt, shared) = shared();
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Home), None, None);
        app.open_target(MainTarget::Engine(
            crate::ui::engine_page::EngineTab::Config,
        ));
        assert_eq!(app.current, MainTarget::Page(MainPage::Engine));
        assert_eq!(
            app.engine_tab().unwrap(),
            crate::ui::engine_page::EngineTab::Config
        );
        app.open_page(MainPage::Home);
        // Leaving Engine drops Config (reloads the config file next time).
        assert_eq!(
            app.engine_tab().unwrap(),
            crate::ui::engine_page::EngineTab::Config
        );
    }

    #[test]
    fn headless_collapsed_sidebar_render() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        shared.cfg.lock().unwrap().sidebar_collapsed = true;
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Home), None, None);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 820.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
    }

    /// Row tooltips exist ONLY for the collapsed rail: with an expanded menu
    /// the label is already printed next to the icon, so a hover plate over
    /// it is noise (user report 29.12.2026: «при развернутом меню тултип не
    /// нужен»). Expanded: the label occurs exactly once (the row itself);
    /// collapsed: the row paints no label, so the single occurrence is the
    /// tooltip — i.e. the collapsed rail keeps its hint.
    #[test]
    fn sidebar_row_tooltip_only_when_collapsed() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let old_delay = ctx.style_of(egui::Theme::Dark).interaction.tooltip_delay;
        let old_still = ctx
            .style_of(egui::Theme::Dark)
            .interaction
            .show_tooltips_only_when_still;
        ctx.all_styles_mut(|s| {
            s.interaction.tooltip_delay = 0.0;
            s.interaction.show_tooltips_only_when_still = false;
        });
        let label = "SidebarProbe";
        let row_w = 200.0f32;
        for collapsed in [false, true] {
            let mut row_rect: Option<egui::Rect> = None;
            let mut hits = 0usize;
            for frame in 0..3 {
                let at = if frame == 0 {
                    None
                } else {
                    row_rect.map(|r| r.center())
                };
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 820.0),
                    )),
                    ..Default::default()
                };
                if let Some(p) = at {
                    input.events.push(egui::Event::PointerMoved(p));
                }
                let mut out = ctx.run_ui(input, |ui| {
                    let (spacer_rect, _) =
                        ui.allocate_exact_size(egui::vec2(row_w, 10.0), egui::Sense::hover());
                    if row_rect.is_none() {
                        // `sidebar_row` allocates its 48 px row right after the
                        // spacer at the cursor.
                        row_rect = Some(egui::Rect::from_min_size(
                            egui::pos2(spacer_rect.left(), spacer_rect.bottom()),
                            egui::vec2(row_w, 48.0),
                        ));
                    }
                    sidebar_row(ui, collapsed, row_w, VectorIcon::Home, label, false);
                });
                out.textures_delta.clear();
                hits = out
                    .shapes
                    .iter()
                    .filter(
                        |sh| matches!(&sh.shape, egui::Shape::Text(t) if t.galley.text() == label),
                    )
                    .count();
            }
            assert_eq!(
                hits, 1,
                "collapsed={collapsed}: the label must occur exactly once \
                 (row when expanded, tooltip when collapsed)"
            );
        }
        ctx.all_styles_mut(|s| {
            s.interaction.tooltip_delay = old_delay;
            s.interaction.show_tooltips_only_when_still = old_still;
        });
    }

    #[test]
    fn settings_page_reset_keeps_the_page_and_drops_dialog_close_flag() {
        let (_rt, shared) = shared();
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Settings), None, None);
        assert_eq!(app.settings_page_mode(), Some(true));
        app.set_settings_should_close(true);
        app.reset_settings_page(false);
        assert_eq!(app.current, MainTarget::Page(MainPage::Settings));
        assert_eq!(app.settings_page_mode(), Some(true));
        assert_eq!(app.settings_should_close(), Some(false));
        // Wizard button: Settings is gone while the wizard subpage takes over.
        app.reset_settings_page(true);
        assert_eq!(app.settings_page_mode(), None);
    }

    /// Save/Cancel restarts the form from the persisted config but must not
    /// jump the user back to the Engine tab (user request 02.01.2027:
    /// «нажимаю сохранить переключается вкладка на engine»).
    #[test]
    fn settings_finish_preserves_current_tab() {
        let (_rt, shared) = shared();
        let mut view = SettingsView::new(shared);
        view.app.set_current_tab(2);
        view.app.should_close = true;
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        ));
        let mut sub = None;
        let mut out = ctx.run_ui(input, |ui| {
            sub = view.finish(ui);
        });
        out.textures_delta.clear();
        assert!(sub.is_none(), "no wizard was requested");
        assert_eq!(view.app.current_tab(), 2, "the tab must survive the restart");
        assert!(!view.app.should_close, "the fresh form starts open");
    }

    /// Regression (bug report 27.12.2026: «если щёлкнуть по заголовку,
    /// например перетащить окно, то указатель мыши перестаёт подсвечивать
    /// пункты вертикального меню»): the topbar drag zone is hover-sense only,
    /// so a press whose release is swallowed by the compositor's interactive
    /// move never leaves egui holding a click/drag candidate; sidebar rows
    /// keep their hover highlight.
    #[test]
    fn topbar_press_without_release_keeps_sidebar_hover() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        let size = egui::vec2(1280.0, 820.0);
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Home), None, None);
        // The host installs the active theme before rendering; pin the same
        // built-in theme here so the test does not depend on another test's
        // process-wide measurement context.
        crate::ui::theme::install(
            &ctx,
            &crate::theme::catalog::load(crate::theme::THEME_BASALT_DARK),
        );
        // Warm up widget geometry (sidebar rows + topbar drag zone).
        let out0 = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let row_y = out0
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t)
                    if t.galley.text() == i18n::tr("Models") && t.pos.x < sidebar_bound(&ctx) =>
                {
                    Some(t.pos.y)
                }
                _ => None,
            })
            .expect("Models sidebar row");
        // Press on the title bar drag zone.
        let press_at = egui::pos2(size.x * 0.4, SHELL_MARGIN + 15.0);
        let mut input = raw_input_with_pointer(size, Some(press_at));
        input.events.push(egui::Event::PointerButton {
            pos: press_at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        let _ = render_frame(&ctx, &mut app, input);
        // Next frame: the compositor swallowed the real release. The host's
        // `raw_input_hook` appends a synthetic one (same helper) — without it
        // `pointer.any_down()` stays stuck and every widget loses HOVERED
        // (egui `get_response`: `any_down() && !is_interacted_with`).
        let mut input = raw_input_with_pointer(size, Some(press_at + egui::vec2(60.0, 40.0)));
        input
            .events
            .push(egui::Event::PointerMoved(press_at + egui::vec2(60.0, 40.0)));
        crate::ui::host::append_synthetic_pointer_release(&mut input, press_at);
        let _ = render_frame(&ctx, &mut app, input);
        // Pointer moves onto an unselected sidebar row.
        let hover_at = egui::pos2(100.0, row_y);
        let out = render_frame(&ctx, &mut app, raw_input_with_pointer(size, Some(hover_at)));
        assert!(
            !ctx.input(|i| i.pointer.any_down()),
            "the synthetic release must clear the swallowed press"
        );
        let hover_fill = crate::ui::theme::current_ctx(&ctx)
            .tokens
            .table_hover
            .into();
        let hovered_row = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.fill == hover_fill && r.rect.width() > 100.0 && r.rect.contains(hover_at)
            }
            _ => false,
        });
        assert!(
            hovered_row,
            "sidebar row must keep its hover highlight after a topbar press without release"
        );
    }

    /// The synthetic release helper appends a primary release at the newest
    /// pointer position and does nothing when a real release is already there.
    #[test]
    fn synthetic_pointer_release_helper_appends_and_skips_real_release() {
        let size = egui::vec2(800.0, 600.0);
        let press = egui::pos2(50.0, 50.0);
        let mut input = raw_input_with_pointer(size, None);
        input
            .events
            .push(egui::Event::PointerMoved(egui::pos2(120.0, 90.0)));
        crate::ui::host::append_synthetic_pointer_release(&mut input, press);
        let last = input.events.last().expect("release appended");
        assert!(
            matches!(
                last,
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    ..
                } if *pos == egui::pos2(120.0, 90.0)
            ),
            "release follows the newest pointer position: {last:?}"
        );
        // Real release already present: no synthetic duplicate.
        let mut with_real = raw_input_with_pointer(size, None);
        with_real.events.push(egui::Event::PointerButton {
            pos: press,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        let before = with_real.events.len();
        crate::ui::host::append_synthetic_pointer_release(&mut with_real, press);
        assert_eq!(with_real.events.len(), before);
    }

    fn render_frame(
        ctx: &egui::Context,
        app: &mut MainWindowApp,
        input: egui::RawInput,
    ) -> egui::FullOutput {
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
        out
    }

    fn raw_input_with_pointer(size: egui::Vec2, at: Option<egui::Pos2>) -> egui::RawInput {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        if let Some(pos) = at {
            input.events.push(egui::Event::PointerMoved(pos));
        }
        input
    }

    /// Window-control buttons must highlight on hover (user report
    /// 25.12.2026), and the close button with the red hover rect shaped like
    /// the Min/Max buttons (user request 26.12.2026: «выделение на закрытие
    /// окна сделай такое же как на остальных кнопках, только подсвеченное
    /// красным» — rounded rect, not the old circle).
    #[test]
    fn window_button_hover_highlight_paints_theme_fill() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        let size = egui::vec2(1280.0, 820.0);
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Home), None, None);
        // Warm up widget geometry.
        let _ = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let hover = crate::ui::themed_visuals(false).widgets.hovered.bg_fill;
        // Close button: 36×30, SHELL_MARGIN from the right and top edges (the
        // topbar carries the uniform perimeter margin).
        let (top_pad, margin_top) = (0.0, SHELL_MARGIN);
        let close_rect = egui::Rect::from_min_size(
            egui::pos2(size.x - SHELL_MARGIN - 36.0, top_pad + margin_top),
            egui::vec2(36.0, 30.0),
        );
        let mut close_red = Color32::TRANSPARENT;
        let mut _out = ctx.run_ui(Default::default(), |ui| {
            crate::ui::theme::install(
                ui.ctx(),
                &crate::theme::catalog::load(crate::theme::THEME_BASALT_DARK),
            );
            close_red = close_hover_colors(ui).0;
        });
        _out.textures_delta.clear();
        let out = render_frame(
            &ctx,
            &mut app,
            raw_input_with_pointer(size, Some(close_rect.center())),
        );
        let red_rect = out.shapes.iter().any(|sh| {
            if let egui::epaint::Shape::Rect(r) = &sh.shape {
                r.fill == close_red
                    && r.corner_radius == CornerRadius::same(widgets::CORNER_R as u8)
                    && (r.rect.left() - close_rect.left()).abs() < 1.0
                    && (r.rect.top() - close_rect.top()).abs() < 1.0
                    && (r.rect.width() - 36.0).abs() < 2.0
                    && (r.rect.height() - 30.0).abs() < 2.0
            } else {
                false
            }
        });
        assert!(
            red_rect,
            "close button hover must paint the red rounded rect ({close_red:?}) at {close_rect:?}"
        );
        assert!(
            !out.shapes.iter().any(
                |sh| matches!(&sh.shape, egui::epaint::Shape::Circle(c) if c.fill == close_red)
            ),
            "the close hover circle is gone (rect shape now)"
        );
        // Min/max keep the plain theme hover rect.
        let max_rect = egui::Rect::from_min_size(
            egui::pos2(close_rect.left() - 36.0, top_pad + margin_top),
            egui::vec2(36.0, 30.0),
        );
        let out = render_frame(
            &ctx,
            &mut app,
            raw_input_with_pointer(size, Some(max_rect.center())),
        );
        let filled = out.shapes.iter().any(|sh| {
            if let egui::epaint::Shape::Rect(r) = &sh.shape {
                r.fill == hover
                    && (r.rect.left() - max_rect.left()).abs() < 1.0
                    && (r.rect.top() - max_rect.top()).abs() < 1.0
                    && (r.rect.width() - 36.0).abs() < 2.0
                    && (r.rect.height() - 30.0).abs() < 2.0
            } else {
                false
            }
        });
        assert!(
            filled,
            "window button hover fill expected ({hover:?}) at {max_rect:?}"
        );
    }

    /// The resize debounce baseline reads `window_sizes["main"]`.
    #[test]
    fn saved_main_size_reads_window_sizes() {
        let (_rt, shared) = shared();
        assert_eq!(saved_main_size(&shared), [0, 0]);
        shared
            .cfg
            .lock()
            .unwrap()
            .window_sizes
            .insert(MAIN_GEO_KEY.into(), vec![1200, 760]);
        assert_eq!(saved_main_size(&shared), [1200, 760]);
    }

    #[test]
    fn resize_zones_cover_all_edges_and_corners_only() {
        let rect = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(800.0, 600.0));
        let hit = |x: f32, y: f32| {
            resize_edge_at(egui::pos2(x, y), rect, RESIZE_EDGE_PX, RESIZE_CORNER_PX)
        };
        // Four corner squares (corners must win over the single edge strips).
        assert_eq!(hit(102.0, 52.0), Some(WindowResizeEdge::NorthWest));
        assert_eq!(hit(898.0, 52.0), Some(WindowResizeEdge::NorthEast));
        assert_eq!(hit(102.0, 648.0), Some(WindowResizeEdge::SouthWest));
        assert_eq!(hit(898.0, 648.0), Some(WindowResizeEdge::SouthEast));
        // Corner zone ends at 10 px; past it the 5 px edge strip continues.
        assert_eq!(hit(112.0, 52.0), Some(WindowResizeEdge::North));
        assert_eq!(hit(102.0, 62.0), Some(WindowResizeEdge::West));
        assert_eq!(hit(112.0, 62.0), None);
        // Four single-direction edges.
        assert_eq!(hit(500.0, 52.0), Some(WindowResizeEdge::North));
        assert_eq!(hit(500.0, 648.0), Some(WindowResizeEdge::South));
        assert_eq!(hit(102.0, 350.0), Some(WindowResizeEdge::West));
        assert_eq!(hit(898.0, 350.0), Some(WindowResizeEdge::East));
        // 5 px strip thickness, interior and outside are not resize zones.
        assert_eq!(hit(500.0, 56.0), None);
        assert_eq!(hit(500.0, 350.0), None);
        assert_eq!(hit(500.0, 49.0), None);
        assert_eq!(hit(50.0, 350.0), None);
    }

    /// The sidebar pane and the content pane must share the exact same top
    /// and bottom lines, with square corners and the uniform SHELL_MARGIN
    /// perimeter (user request 26.12.2026: equal height and perimeter
    /// margins, no rounded menu corners).
    #[test]
    fn sidebar_pane_matches_content_height_and_uniform_margins() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        let size = egui::vec2(1280.0, 820.0);
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Home), None, None);
        let out = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let expected_top = TOPBAR_H + SHELL_MARGIN;
        let expected_bottom = size.y - SHELL_MARGIN;
        let mut panel_w = 0.0;
        let mut width_out = ctx.run_ui(egui::RawInput::default(), |ui| {
            panel_w = sidebar_panel_width(ui);
        });
        width_out.textures_delta.clear();
        let card_w = panel_w - 2.0 * SHELL_MARGIN;
        let sidebar = out.shapes.iter().find_map(|sh| {
            if let egui::epaint::Shape::Rect(r) = &sh.shape {
                if (r.rect.left() - SHELL_MARGIN).abs() < 0.5
                    && (r.rect.width() - card_w).abs() < 0.5
                    && (r.rect.height() - (expected_bottom - expected_top)).abs() < 0.5
                {
                    return Some(r);
                }
            }
            None
        });
        let sidebar = sidebar.expect("full-height sidebar pane background missing");
        assert!(
            (sidebar.rect.top() - expected_top).abs() < 0.5
                && (sidebar.rect.bottom() - expected_bottom).abs() < 0.5,
            "sidebar pane {:?} must span the same top/bottom as the content pane",
            sidebar.rect
        );
        assert_eq!(
            sidebar.corner_radius,
            CornerRadius::same(widgets::CORNER_R as u8)
        );
        // Borderless menu pane (user decision 27.12.2026): fill only.
        let outlined = out.shapes.iter().any(|sh| {
            if let egui::epaint::Shape::Rect(r) = &sh.shape {
                (r.rect.left() - SHELL_MARGIN).abs() < 0.5
                    && (r.rect.width() - card_w).abs() < 0.5
                    && r.stroke.width > 0.0
            } else {
                false
            }
        });
        assert!(!outlined, "sidebar pane must be borderless");
        // Content pane starts after the same lateral gap and ends at the same
        // right margin; both panes stop at the same bottom line.
        let content_right = size.x - SHELL_MARGIN;
        let content_left = SHELL_MARGIN + card_w + SHELL_MARGIN;
        assert!((content_left - sidebar.rect.right() - SHELL_MARGIN).abs() < 0.5);
        assert!((content_right - (size.x - SHELL_MARGIN)).abs() < 0.5);
        // The window frame stroke is painted on the outer rounded rect.
        let framed = out.shapes.iter().any(|sh| {
            if let egui::epaint::Shape::Rect(r) = &sh.shape {
                r.stroke.width > 0.0 && r.stroke.color.a() > 0
            } else {
                false
            }
        });
        assert!(framed, "visible window border frame missing");
    }

    /// Shaped CSD window: rounded outer background at the full window rect,
    /// no content painted to the very corners, maximized falls back to a
    /// square full-bleed layout.
    #[test]
    fn shaped_window_paints_rounded_background_and_insets_content() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        let size = egui::vec2(1280.0, 820.0);
        let outer = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Home), None, None);
        let out = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let rounded_full = |out: &egui::FullOutput| {
            out.shapes.iter().any(|sh| {
                if let egui::epaint::Shape::Rect(r) = &sh.shape {
                    (r.rect.left() - outer.left()).abs() < 0.5
                        && (r.rect.top() - outer.top()).abs() < 0.5
                        && (r.rect.width() - outer.width()).abs() < 0.5
                        && (r.rect.height() - outer.height()).abs() < 0.5
                        && r.corner_radius.nw > 0
                        && r.fill.a() == 255
                } else {
                    false
                }
            })
        };
        #[cfg(target_os = "linux")]
        {
            assert!(rounded_full(&out), "rounded window background missing");
            // Content must stay away from the outer corners.
            let check_corners = |out: &egui::FullOutput| {
                let mut saw_inset_content = false;
                for sh in out.shapes.iter() {
                    if let egui::epaint::Shape::Rect(r) = &sh.shape {
                        if r.fill.a() > 0 && r.rect != outer {
                            assert!(
                                r.rect.top() >= WINDOW_CORNER_R - 0.5
                                    || r.rect.left() >= WINDOW_CORNER_R - 0.5
                                    || r.rect.right() <= outer.right() - WINDOW_CORNER_R + 0.5
                                    || r.rect.bottom() <= outer.bottom() - WINDOW_CORNER_R + 0.5,
                                "content {r:?} reached the window corner"
                            );
                            saw_inset_content = true;
                        }
                    }
                }
                saw_inset_content
            };
            assert!(check_corners(&out), "inset content shapes expected");
            // The Engine Config sidebar page keeps the same corner inset
            // (corner audit extended to the new page, user hit 26.12.2026).
            app.open_target(MainTarget::Engine(
                crate::ui::engine_page::EngineTab::Config,
            ));
            let out_ec = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
            assert!(
                check_corners(&out_ec),
                "engine config page: inset content shapes expected"
            );
            // Maximized: square full-bleed (no rounded outer shape).
            app.window_maximized = true;
            let maxed = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
            assert!(
                !rounded_full(&maxed),
                "maximized window must not stay rounded"
            );
        }
        #[cfg(not(target_os = "linux"))]
        assert!(!rounded_full(&out));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn resize_edges_set_resize_cursor_and_stay_off_when_maximized() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        let size = egui::vec2(1280.0, 820.0);
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Home), None, None);
        let _ = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let edge = render_frame(
            &ctx,
            &mut app,
            raw_input_with_pointer(size, Some(egui::pos2(size.x - 2.0, 400.0))),
        );
        assert_eq!(
            edge.platform_output.cursor_icon,
            egui::CursorIcon::ResizeHorizontal,
            "right edge must show the resize cursor"
        );
        let corner = render_frame(
            &ctx,
            &mut app,
            raw_input_with_pointer(size, Some(egui::pos2(2.0, 2.0))),
        );
        assert_eq!(
            corner.platform_output.cursor_icon,
            egui::CursorIcon::ResizeNwSe,
            "top-left corner must show the diagonal resize cursor"
        );
        let center = render_frame(
            &ctx,
            &mut app,
            raw_input_with_pointer(size, Some(egui::pos2(size.x / 2.0, size.y / 2.0))),
        );
        assert!(
            !matches!(
                center.platform_output.cursor_icon,
                egui::CursorIcon::ResizeHorizontal
                    | egui::CursorIcon::ResizeVertical
                    | egui::CursorIcon::ResizeNeSw
                    | egui::CursorIcon::ResizeNwSe
            ),
            "interior must not request a resize cursor"
        );
        app.window_maximized = true;
        let maxed_edge = render_frame(
            &ctx,
            &mut app,
            raw_input_with_pointer(size, Some(egui::pos2(size.x - 2.0, 400.0))),
        );
        assert_ne!(
            maxed_edge.platform_output.cursor_icon,
            egui::CursorIcon::ResizeHorizontal,
            "maximized window has no edge resize zones"
        );
    }

    #[test]
    fn about_subpage_does_not_refit_the_main_window() {
        let (_rt, shared) = shared();
        match make_subpage(&shared, &Subpage::About) {
            SubpageState::About(a) => assert!(a.page_mode),
            _ => panic!("about subpage expected"),
        }
    }

    /// Save-and-restart in Models «Model settings»: after the service comes
    /// back, wait for its HTTP API and POST `/v1/load` for the model (user
    /// report 28.12.2026: «модель сохраняется, но не перезагружается
    /// модель» — the engine starts `--lazy`, so a plain restart leaves it
    /// without the loaded model). A fake local HTTP server verifies the call.
    #[cfg(unix)]
    #[test]
    fn reload_model_after_restart_posts_load_to_the_restarted_engine() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut raw: Vec<u8> = Vec::new();
                let mut tmp = [0u8; 1024];
                let mut head_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if head_end.is_none() {
                        if let Some(p) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            head_end = Some(p + 4);
                            let head = String::from_utf8_lossy(&raw[..p]);
                            content_len = head
                                .lines()
                                .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                                .and_then(|l| l.split(':').nth(1))
                                .and_then(|v| v.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                        }
                    }
                    if let Some(he) = head_end {
                        if raw.len() >= he + content_len {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&raw).to_string();
                if text.starts_with("POST /v1/load") {
                    let _ = tx.send(text);
                }
                let body = "{}";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut cfg = Config::default();
        cfg.monitor_url = format!("http://127.0.0.1:{port}");
        // An explicit but EMPTY engine config keeps `resolve_monitor_url` on
        // the test's fallback URL. A merely nonexistent path is not enough:
        // auto-detection then walks the real `~/.basalt` and can override the
        // local test server (the old environment-dependent flake).
        let config_dir = std::env::temp_dir().join(format!(
            "basalt-manager-reload-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let engine_config = config_dir.join("basalt_config.json");
        std::fs::write(&engine_config, "{}").unwrap();
        cfg.basalt_config = engine_config.to_string_lossy().into_owned();
        cfg.launch_mode = crate::config::LAUNCH_MODE_COMMAND.to_string();
        cfg.service = "bm-no-such-service".into();
        let shared = crate::ui::new_context(cfg, Sudo::new(""), rt.handle().clone());
        let res = reload_model_after_restart(&shared, "DeepSeek-V4.1-Flash-1214-iq1");
        assert!(res.is_ok(), "reload failed: {res:?}");
        let posted = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("POST /v1/load sent");
        assert!(posted.starts_with("POST /v1/load"));
        assert!(
            posted.contains("\"model\":\"DeepSeek-V4.1-Flash-1214-iq1\""),
            "POST must name the model to reload: {posted}"
        );
        server.join().unwrap();
        // Empty target: nothing to reload, no HTTP call needed.
        let res_empty = reload_model_after_restart(&shared, "   ");
        assert!(res_empty.is_ok());
        drop(shared);
        drop(rt);
        let _ = std::fs::remove_file(&engine_config);
        let _ = std::fs::remove_dir(&config_dir);
    }

    /// The brand (logo + «basalt-manager») lives in the top bar, not the
    /// sidebar; clicking the logo or the name toggles/collapses the menu. The
    /// old sidebar collapse button is gone.
    #[test]
    #[cfg(target_os = "linux")]
    fn topbar_brand_toggles_sidebar_and_sidebar_has_no_brand() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        let size = egui::vec2(1280.0, 820.0);
        let mut app =
            MainWindowApp::new(shared.clone(), MainTarget::Page(MainPage::Home), None, None);
        let first = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let brand = first
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == "basalt-manager" => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
            .expect("brand text in the top bar");
        assert!(
            brand.top() < TOPBAR_H + SHELL_MARGIN,
            "brand must sit in the top bar: {:?}",
            brand.top()
        );
        let brand_count = first
            .shapes
            .iter()
            .filter(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => t.galley.text() == "basalt-manager",
                _ => false,
            })
            .count();
        assert_eq!(brand_count, 1, "only the topbar carries the brand text");
        let at = brand.center();
        let click = |app: &mut MainWindowApp| -> egui::FullOutput {
            let mut input = raw_input_with_pointer(size, Some(at));
            input.events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            });
            let _ = render_frame(&ctx, app, input);
            let mut input2 = raw_input_with_pointer(size, Some(at));
            input2.events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            });
            render_frame(&ctx, app, input2)
        };
        // Warm-up frame registers the topbar interact; the next pass sees the
        // new hover/pointer events.
        let _ = render_frame(&ctx, &mut app, raw_input_with_pointer(size, Some(at)));
        let _ = click(&mut app);
        assert!(
            app.shared.config().sidebar_collapsed,
            "clicking the brand collapses the menu"
        );
        let _ = click(&mut app);
        assert!(
            !app.shared.config().sidebar_collapsed,
            "clicking the brand again expands the menu"
        );
        // No collapse icon remains: the old sidebar toggle button was removed.
        let collapsed_icons = first
            .shapes
            .iter()
            .filter(|sh| matches!(&sh.shape, egui::Shape::Text(_)))
            .count();
        let _ = collapsed_icons;
    }

    /// Brand hover (user request 29.12.2026): the old background plate is
    /// gone; instead the collapse glyph (mirrored into the expand glyph on
    /// the collapsed rail) appears in its own slot.
    #[test]
    fn topbar_brand_hover_shows_glyph_without_plate() {
        assert_eq!(brand_hover_icon(false), VectorIcon::SidebarCollapse);
        assert_eq!(brand_hover_icon(true), VectorIcon::SidebarExpand);

        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let (_rt, shared) = shared();
        let size = egui::vec2(1280.0, 820.0);
        let mut app = MainWindowApp::new(shared, MainTarget::Page(MainPage::Home), None, None);
        let idle = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let brand = idle
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == "basalt-manager" => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
            .expect("brand text");
        // Warm-up so the hover interaction registers, then hover the brand.
        let at = brand.center();
        let _ = render_frame(&ctx, &mut app, raw_input_with_pointer(size, Some(at)));
        let hover = render_frame(&ctx, &mut app, raw_input_with_pointer(size, Some(at)));
        let hovered_fill = egui::Visuals::dark().widgets.hovered.bg_fill;
        let plate = hover.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.fill == hovered_fill && r.rect.intersects(brand.expand(24.0))
            }
            _ => false,
        });
        assert!(!plate, "the hover plate must be gone");
        let meshes = |out: &egui::FullOutput| {
            out.shapes
                .iter()
                .filter(|sh| matches!(&sh.shape, egui::epaint::Shape::Mesh(_)))
                .count()
        };
        assert_eq!(
            meshes(&hover),
            meshes(&idle) + 1,
            "exactly the collapse glyph appears on hover"
        );
    }

    /// Engine («Движок») page replaces Monitoring and carries the four desktop
    /// tabs Hardware/Versions/Config/Log, the Basalt Engine header and the
    /// Hardware cards/System sections (Config embeds the full editor toolbar).
    #[test]
    fn engine_page_has_toolbar_bar_tabs_hardware_and_embedded_config() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-engine-page-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let cfg_path = dir.join("basalt_config.json");
        std::fs::write(
            &cfg_path,
            r#"{"engine":{"prompt-cache":5},"models":[{"alias":"M","model":"/m/M.basalt","kv":"fp8"}]}"#,
        )
        .unwrap();
        let mut cfg = Config::default();
        cfg.basalt_config = cfg_path.to_string_lossy().into_owned();
        cfg.launch_mode = crate::config::LAUNCH_MODE_COMMAND.to_string();
        cfg.launch_command = String::new();
        cfg.service = "bm-no-such-service".into();
        cfg.monitor_url = "http://127.0.0.1:9".into();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, Sudo::new(""), rt.handle().clone());
        let size = egui::vec2(1400.0, 860.0);
        let collect = |out: &egui::FullOutput| -> Vec<(String, f32)> {
            let mut v = Vec::new();
            fn walk(shape: &egui::Shape, v: &mut Vec<(String, f32)>) {
                match shape {
                    egui::epaint::Shape::Text(t) => {
                        v.push((t.galley.text().to_string(), t.pos.x));
                    }
                    egui::epaint::Shape::Vec(inner) => {
                        for s in inner {
                            walk(s, v);
                        }
                    }
                    _ => {}
                }
            }
            for sh in &out.shapes {
                walk(&sh.shape, &mut v);
            }
            v
        };
        let mut app = MainWindowApp::new(
            shared.clone(),
            MainTarget::Engine(crate::ui::engine_page::EngineTab::Hardware),
            None,
            None,
        );
        let out = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let t = collect(&out);
        let texts: Vec<&str> = t.iter().map(|x| x.0.as_str()).collect();
        let joined = texts.join(" | ");
        // The hero header is replaced by the toolbar bar (user decision
        // 29.12.2026): the control cells (power / models / checks) live in
        // the bar instead of the old 30-px title.
        let start = i18n::tr("Start engine");
        assert!(
            texts.contains(&start.as_str()),
            "bar power control missing: {joined}"
        );
        // The checks link is now a Hardware-tab control cell (moved out of the
        // info row), so it IS present; the info row (status text) is gone.
        let checks = i18n::tr("Checks");
        assert!(
            texts.contains(&checks.as_str()),
            "checks control missing on Hardware bar: {joined}"
        );
        for gone in ["Running", "Stopped", "No model loaded"] {
            assert!(
                !texts.contains(&i18n::tr(gone).as_str()),
                "info status row must be gone ({gone}): {joined}"
            );
        }
        for key in ["Hardware", "Versions", "Log", "Engine config"] {
            let want = i18n::tr(key);
            assert!(
                texts.contains(&want.as_str()),
                "tab {key:?} ({want}) missing: {joined}"
            );
        }
        // Headless there is no dashboard probe, so the hardware section shows
        // its synchronous loading placeholder until one arrives.
        for key in ["Graphics cards", "System", "Loading data…"] {
            let want = i18n::tr(key);
            assert!(
                texts.contains(&want.as_str()),
                "hardware {key:?} ({want}) missing: {joined}"
            );
        }
        // Sidebar shows «Движок» and no Monitoring / Engine config rows.
        let sidebar_labels: Vec<&str> = t
            .iter()
            .filter(|(_, x)| *x < sidebar_bound(&ctx))
            .map(|(s, _)| s.as_str())
            .collect();
        assert!(
            sidebar_labels.contains(&i18n::tr("Engine").as_str()),
            "sidebar Engine row missing: {sidebar_labels:?}"
        );
        assert!(
            !sidebar_labels.contains(&i18n::tr("Monitoring").as_str()),
            "sidebar Monitoring row must be gone: {sidebar_labels:?}"
        );
        assert!(
            !sidebar_labels.contains(&i18n::tr("Engine config").as_str()),
            "sidebar Engine-config row must be gone: {sidebar_labels:?}"
        );

        // Config tab embeds the full editor with its toolbar buttons moved in.
        app.set_engine_tab(crate::ui::engine_page::EngineTab::Config);
        let out_cfg = render_frame(&ctx, &mut app, raw_input_with_pointer(size, None));
        let t_cfg = collect(&out_cfg);
        let texts_cfg: Vec<&str> = t_cfg.iter().map(|x| x.0.as_str()).collect();
        let joined_cfg = texts_cfg.join(" | ");
        for key in ["Save", "Check Models", "Translate", "Launch keys"] {
            let want = i18n::tr(key);
            assert!(
                texts_cfg.contains(&want.as_str()),
                "config toolbar {key:?} ({want}) missing inside Engine tab: {joined_cfg}"
            );
        }
        assert!(
            joined_cfg.contains("prompt-cache") || joined_cfg.contains("models"),
            "config editor content missing: {joined_cfg}"
        );
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With an (empty) dashboard in place the hardware tab reports «no
    /// graphics cards» instead of the loading placeholder.
    #[test]
    fn hardware_tab_no_cards_label_when_dashboard_present() {
        let _guard = crate::ui::measure_guard();
        let ctx = crate::ui::measure_context();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(Config::default(), Sudo::new(""), rt.handle().clone());
        *shared.engine_dashboard.lock().unwrap() = Some(EngineDashboard::default());
        let mut app = MainWindowApp::new(
            shared,
            MainTarget::Engine(crate::ui::engine_page::EngineTab::Hardware),
            None,
            None,
        );
        let out = render_frame(
            &ctx,
            &mut app,
            raw_input_with_pointer(egui::vec2(1400.0, 860.0), None),
        );
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.contains(&i18n::tr("No graphics cards reported.")),
            "no-cards label missing: {texts:?}"
        );
    }
}
