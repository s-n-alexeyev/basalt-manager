//! Settings dialog — parity with the Python original's `SettingsDialog`:
//! one flat form (QFormLayout) with the original's rows in the original
//! order, its labels/tooltips and Save/Cancel + "Engine setup wizard…"
//! buttons; fixed 520-px column like the original.

use egui::Ui;

use crate::config::{Config, LAUNCH_MODE_COMMAND, LAUNCH_MODE_DAEMON};
use crate::i18n;
use crate::ui::{DialogKind, Shared};

/// Fixed window width — parity with the original's
/// `setFixedSize(520, sizeHint().height())` (`SettingsDialog` + `_SettingsSizeGuard`).
pub const SETTINGS_WIDTH: f32 = 520.0;
/// Central-panel frame margin: zero — the content aligns with the other
/// pages' margins (user request 26.12.2026: no empty bands between the tab
/// card and the window edges, like on Monitoring).
const FORM_MARGIN: f32 = 0.0;
/// Gap between the label column and the field column (QGridLayout spacing).
const LABEL_FIELD_GAP: f32 = 10.0;
/// Height of one form row (original Qt rows are ~25-26 px tall).
/// Row height matches the models table rows (user request 26.12.2026:
/// «компактные строки как в таблице»).
const ROW_HEIGHT: f32 = 24.0;
/// Vertical gap between rows.
/// No gap between rows: rows run edge-to-edge like table rows.
const ROW_GAP: f32 = 0.0;
/// Moderate cap for the field column (user request 26.12.2026: fields must
/// not stretch across a wide pane — keep the form compact like the narrow
/// window view); applies to every tab and every row type.
const FIELD_MAX_W: f32 = 480.0;
/// Natural width of a spin box (original QSpinBox is ~65-80 px, never the
/// full field column).
const SPIN_W: f32 = 72.0;
/// Field column never collapses below this (labels get truncated instead).
const MIN_FIELD_W: f32 = 96.0;
/// Fixed width of the "…" browse button (original: `setFixedWidth(34)`).
const PATH_BTN_W: f32 = 34.0;
const PATH_BTN_GAP: f32 = 4.0;

/// Settings tab indices. User request 01.01.2027 («давай тему перенесем в
/// отдельную вкладку, кнопки разместим в тулбаре»): the theme moved out of
/// «Interface» into its own tab (order Engine | Interface | Theme |
/// Torrents) and its action buttons live in the page toolbar.
const TAB_INTERFACE: usize = 1;
const TAB_THEME: usize = 2;
const TAB_TORRENTS: usize = 3;

/// Which field a pending file-picker result should fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerTarget {
    ModelsDir,
    Config,
    Locales,
    Theme,
}

/// Local state of the theme editor in the Settings → Theme tab. The
/// selected theme is previewed live in this process; only the normal
/// Settings Save commits `config.theme`, while «Save theme» writes a user
/// `.colors` file. Deletion is armed by the toolbar button and executed
/// only after the inline confirmation (`confirm_delete`, user request
/// 01.01.2027: «спрашивать подтверждение»).
struct ThemeEditorState {
    catalog: Vec<crate::theme::catalog::ThemeEntry>,
    selected: Option<crate::theme::Theme>,
    tokens: Option<crate::theme::ThemeTokens>,
    dirty: bool,
    expanded: bool,
    new_name: String,
    message: Option<String>,
    /// Name of the theme whose deletion is pending confirmation.
    confirm_delete: Option<String>,
}

impl Default for ThemeEditorState {
    fn default() -> Self {
        Self {
            catalog: Vec::new(),
            selected: None,
            tokens: None,
            dirty: false,
            expanded: false,
            new_name: String::new(),
            message: None,
            confirm_delete: None,
        }
    }
}

impl ThemeEditorState {
    fn ensure_for(&mut self, shared: &super::Shared, selected_id: &str) {
        if self.catalog.is_empty() {
            self.catalog = crate::theme::catalog::list();
        }
        if self
            .selected
            .as_ref()
            .map(|t| t.id.as_str())
            .is_some_and(|id| id != selected_id)
        {
            self.load_selected(shared, selected_id);
        }
        if self.selected.is_none() {
            self.load_selected(shared, selected_id);
        }
    }

    fn load_selected(&mut self, shared: &super::Shared, selected_id: &str) {
        let theme = super::theme::resolve_configured(selected_id);
        self.tokens = Some(theme.tokens);
        self.selected = Some(theme);
        self.dirty = false;
        // A theme switch cancels any pending deletion confirmation.
        self.confirm_delete = None;
        self.preview(shared);
    }

    fn preview(&self, shared: &super::Shared) {
        let Some(base) = self.selected.as_ref() else {
            return;
        };
        let Some(tokens) = self.tokens else {
            return;
        };
        let mut preview = base.clone();
        preview.tokens = tokens;
        super::theme::set_preview(shared, Some(preview));
    }

    fn save_theme(&mut self, shared: &super::Shared) {
        let Some((theme, tokens)) = self.selected.as_ref().zip(self.tokens) else {
            return;
        };
        match crate::theme::catalog::save_user_theme(theme, &tokens) {
            Ok(path) => {
                super::theme::invalidate();
                let id = theme.id.clone();
                self.message = Some(i18n::tr_f(
                    "Theme saved: {path}",
                    &[("path", &path.to_string_lossy())],
                ));
                self.load_selected(shared, &id);
            }
            Err(error) => self.message = Some(error),
        }
    }

    fn create_from_current(&mut self, shared: &super::Shared, draft: &mut Config) {
        let Some(tokens) = self.tokens else {
            return;
        };
        let requested = if self.new_name.trim().is_empty() {
            "My theme".to_string()
        } else {
            self.new_name.trim().to_string()
        };
        let stem = theme_stem(&requested);
        match crate::theme::catalog::create_user_theme(&stem, &requested, &tokens) {
            Ok(theme) => {
                self.catalog = crate::theme::catalog::list();
                draft.theme = theme.id.clone();
                self.selected = Some(theme);
                self.tokens = Some(tokens);
                self.dirty = false;
                self.new_name.clear();
                self.preview(shared);
                self.message = Some(i18n::tr("Theme created."));
            }
            Err(error) => self.message = Some(error),
        }
    }

    fn reload(&mut self, shared: &super::Shared, selected_id: &str) {
        self.catalog = crate::theme::catalog::list();
        self.load_selected(shared, selected_id);
        self.message = Some(i18n::tr("Theme catalog reloaded."));
    }

    fn delete_selected(&mut self, shared: &super::Shared, draft: &mut Config) {
        let Some(theme) = self.selected.clone() else {
            return;
        };
        // The confirmation is consumed by the attempt: a failed delete does
        // not leave a stale armed state around.
        self.confirm_delete = None;
        match crate::theme::catalog::delete_user_theme(&theme) {
            Ok(()) => {
                self.catalog = crate::theme::catalog::list();
                draft.theme = crate::theme::THEME_SYSTEM.to_string();
                self.load_selected(shared, crate::theme::THEME_SYSTEM);
                self.message = Some(i18n::tr("Theme deleted."));
            }
            Err(error) => self.message = Some(error),
        }
    }

    /// Arm the deletion confirmation (toolbar «Delete»). No file is touched
    /// until the user confirms in the inline prompt (user request
    /// 01.01.2027).
    fn request_delete(&mut self) {
        self.confirm_delete = self.selected.as_ref().map(|t| t.name.clone());
    }

    /// Disarm the deletion confirmation.
    fn cancel_delete(&mut self) {
        self.confirm_delete = None;
    }

    /// Execute the armed deletion. A no-op when nothing is armed.
    fn confirm_delete_selected(&mut self, shared: &super::Shared, draft: &mut Config) {
        if self.confirm_delete.is_none() {
            return;
        }
        self.delete_selected(shared, draft);
    }
}

fn theme_stem(name: &str) -> String {
    let mut out = String::new();
    let mut previous_dash = true;
    for ch in name.chars() {
        if ch.is_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            previous_dash = false;
        } else if !previous_dash {
            out.push('-');
            previous_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "theme".to_string()
    } else {
        out
    }
}

pub struct SettingsApp {
    shared: Shared,
    draft: Config,
    lang_choices: Vec<(String, String)>,
    /// Aliases of the models in the engine config (for the startup-model combo).
    model_aliases: Vec<String>,
    /// Pending password-prompt result channel (kept alive while the prompt is
    /// open; the Password dialog updates the shared cache/store on success).
    pwd_rx: Option<std::sync::mpsc::Receiver<super::prompt::PromptAnswer>>,
    /// Set after Save accepts the dialog (prevents Cancel's language rollback).
    committed: bool,
    /// The wizard button both accepts the settings and opens the wizard.
    pub open_wizard_after: bool,
    /// Pending file-picker result channel + what it fills.
    picker: Option<(PickerTarget, std::sync::mpsc::Receiver<String>)>,
    /// Theme picker / editor state for the Interface tab.
    theme_editor: ThemeEditorState,
    /// Last content-fit window height (fixed 520-px width, content height).
    desired_h: f32,
    /// Height already communicated to the viewport (refit throttle).
    last_h: f32,
    /// Last applied window title (language changes update it in place).
    last_title: String,
    /// Set by the Cancel button; the host closes the viewport.
    pub should_close: bool,
    /// Hosted as a main-window page: forms scroll inside the page and the
    /// host stays open after save/cancel.
    pub page_mode: bool,
    /// Active settings tab (0 engine, 1 torrents, 2 interface).
    settings_tab: usize,
}

impl SettingsApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let draft = shared.config();
        let lang_choices = i18n::available_languages();
        let model_aliases = crate::engine::basalt_config_model_aliases(&draft, &shared.sudo);
        // Layout is derived at render time from the actual window width
        // (QGridLayout column-stretch parity), so nothing depends on the
        // config values here.
        let mut app = Self {
            shared,
            draft,
            lang_choices,
            model_aliases,
            pwd_rx: None,
            committed: false,
            open_wizard_after: false,
            picker: None,
            desired_h: 0.0,
            last_h: 0.0,
            last_title: String::new(),
            should_close: false,
            page_mode: false,
            settings_tab: 0,
            theme_editor: ThemeEditorState::default(),
        };
        // Headless measure pass at the exact fixed window width (520): the
        // content height (= original's sizeHint().height()) defines the
        // initial window height; the width is always SETTINGS_WIDTH. The
        // shared measure context builds the font atlas once per process
        // (user request 22.12.2026: memory efficiency).
        let ctx = super::measure_context();
        let _guard = super::measure_guard();
        let mut input = egui::RawInput::default();
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(SETTINGS_WIDTH, 3000.0),
                )),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
        app
    }

    /// Fixed-size window like the original: 520 wide, height = content.
    pub fn auto_size(&self) -> [f32; 2] {
        [SETTINGS_WIDTH, self.desired_h.max(320.0)]
    }

    /// Accept (Save / wizard): persist the draft, apply the language and
    /// notify the tray daemon (dialog children). No status line — the original
    /// simply closes on accept.
    fn accept_settings(&mut self) {
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            *cfg = self.draft.clone();
        }
        self.shared.save_config();
        super::theme::set_preview(&self.shared, None);
        // Windows daemon mode: keep the registered service's runner binPath
        // in sync with the edited launch mode/command/service name. A failed
        // UAC registration is logged; the next Start retries it.
        #[cfg(windows)]
        if self.draft.launch_mode_is_daemon() {
            if let Err(e) = crate::service::ensure_windows_service(&self.draft) {
                crate::util::warn(&format!("Windows service registration failed: {e}"));
            }
        }
        crate::ipc::send(&crate::ipc::Msg::ConfigChanged);
        let lang = self.draft.lang.clone();
        i18n::set_language(&lang, Some(&self.draft));
        self.committed = true;
    }

    /// Reject (Cancel / Esc / X): roll the live language preview back to the
    /// saved config value (original `finish(False)`).
    fn cancel_settings(&mut self) {
        super::theme::set_preview(&self.shared, None);
        if self.committed {
            return;
        }
        let cfg = self.shared.config();
        if self.draft.lang != cfg.lang {
            i18n::set_language(&cfg.lang, Some(&cfg));
            self.draft.lang = cfg.lang;
        }
    }

    /// Apply the icon-style selection immediately (user decision
    /// 27.12.2026): persist only this key, refresh the shared desktop-entry
    /// icon source and notify the tray daemon so tray/sidebar/About update
    /// without waiting for Save.
    fn apply_icon_theme_live(&mut self) {
        let theme = self.draft.icon_theme.clone();
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            cfg.icon_theme = theme.clone();
        }
        self.shared.save_config();
        crate::ipc::send(&crate::ipc::Msg::ConfigChanged);
        #[cfg(unix)]
        let _ = crate::icon::ensure_app_icon_entry(&theme);
    }

    /// Drain the password-prompt result channel so the prompt can finish and
    /// the next frame reflects the updated sudo status.
    fn drain_password(&mut self) {
        let done = match self.pwd_rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(_)) | Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => true,
            _ => false,
        };
        if done {
            self.pwd_rx = None;
        }
    }

    /// sudo row status text, matching `_refresh_sudo_status`: Saved = hash on
    /// disk, Entered = password cached in memory only, Not saved = neither.
    fn sudo_status(&self) -> String {
        let stored = self.shared.with_config(|c| c.sudo_password_stored());
        let entered = !self.shared.sudo.password().is_empty();
        if stored {
            i18n::tr("Saved")
        } else if entered {
            i18n::tr("Entered")
        } else {
            i18n::tr("Not saved")
        }
    }

    /// Drain a picker result (if the picker sent one).
    fn drain_picker(&mut self) {
        if let Some((target, rx)) = self.picker.take() {
            if let Ok(path) = rx.try_recv() {
                match target {
                    PickerTarget::ModelsDir => self.draft.models_dir = path,
                    PickerTarget::Config => self.draft.basalt_config = path,
                    PickerTarget::Locales => self.draft.locales_dir = path,
                    PickerTarget::Theme => {
                        let shared = self.shared.clone();
                        let draft = &mut self.draft;
                        let editor = &mut self.theme_editor;
                        match crate::theme::catalog::import_kde_scheme(std::path::Path::new(&path))
                        {
                            Ok(theme) => {
                                editor.catalog = crate::theme::catalog::list();
                                draft.theme = theme.id.clone();
                                editor.selected = Some(theme);
                                editor.tokens = editor.selected.as_ref().map(|t| t.tokens);
                                editor.dirty = false;
                                editor.preview(&shared);
                                editor.message = Some(i18n::tr("KDE theme imported."));
                            }
                            Err(error) => editor.message = Some(error),
                        }
                    }
                }
            } else {
                self.picker = Some((target, rx));
            }
        }
    }
}

impl SettingsApp {
    /// Render the dialog into `ui` (host viewport). The unified main window
    /// drives the same phases through its single page menu instead; this
    /// method remains the standalone dialog composition.
    pub fn render(&mut self, ui: &mut Ui) {
        if self.prepare_frame(ui) {
            return;
        }
        // Unified top toolbar (user request 26.12.2026): wizard left,
        // Save/Cancel on the same row — the old bottom bar is gone.
        let bar_ir = egui::Panel::top("settings_toolbar")
            .show_separator_line(false)
            .frame(crate::ui::widgets::toolbar_frame(ui))
            .show(ui, |ui| self.render_toolbar_cells(ui));
        if bar_ir.inner {
            return;
        }
        self.render_form(ui, bar_ir.response.rect.height());
    }

    /// Phase 1 of the unified page contract. `true` means the frame is
    /// already completed (Escape closed/cancelled the page) and the menu and
    /// body must not run.
    pub(crate) fn prepare_frame(&mut self, ui: &Ui) -> bool {
        // Escape closes the dialog (Qt QDialog reject parity), rolling the
        // live language preview back like the original's reject().
        if super::esc_pressed(ui) {
            self.cancel_settings();
            self.should_close = true;
            return true;
        }
        self.drain_picker();
        self.drain_password();
        self.should_close
    }

    /// Phase 2: menu CONTENT only. Returns `true` when Save/Cancel or the
    /// wizard ended the frame and the body must be skipped.
    pub(crate) fn render_toolbar_cells(&mut self, ui: &mut Ui) -> bool {
        if self.should_close {
            return true;
        }
        let mut save_clicked = false;
        let mut wizard_clicked = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            use crate::ui::vector_icons::VectorIcon;
            // Save first, wizard second (user request 26.12.2026:
            // «сохранить и мастер настройки поменяй местами»).
            if crate::ui::widgets::tool_button(
                ui,
                VectorIcon::Save,
                &i18n::tr("Save"),
                true,
            )
            .clicked()
            {
                save_clicked = true;
            }
            if crate::ui::widgets::tool_button(
                ui,
                VectorIcon::Wand,
                &i18n::tr("Engine setup wizard…"),
                true,
            )
            .on_hover_text(i18n::wrap_tip(
                &i18n::tr(
                    "Re-run the setup wizard: engine directory, launch mode, config file, models directory and global engine parameters.",
                ),
                50,
            ))
            .clicked()
            {
                wizard_clicked = true;
            }
            // Theme actions (user request 01.01.2027: «кнопки разместим в
            // тулбаре»): right of the global buttons, only on the Theme tab.
            // The editor is (re)loaded here so the buttons know the selected
            // theme and its editability before the body renders.
            if self.settings_tab == TAB_THEME {
                self.theme_editor
                    .ensure_for(&self.shared, &self.draft.theme);
                let editable = self
                    .theme_editor
                    .selected
                    .as_ref()
                    .map(|t| t.editable())
                    .unwrap_or(false);
                ui.separator();
                if crate::ui::widgets::tool_button(
                    ui,
                    VectorIcon::Plus,
                    &i18n::tr("Create from current"),
                    true,
                )
                .on_hover_text(i18n::wrap_tip(
                    &i18n::tr(
                        "Create an editable user theme from the currently previewed colors.",
                    ),
                    50,
                ))
                .clicked()
                {
                    self.theme_editor.create_from_current(&self.shared, &mut self.draft);
                }
                if crate::ui::widgets::tool_button(
                    ui,
                    VectorIcon::Save,
                    &i18n::tr("Save theme"),
                    editable,
                )
                .on_hover_text(i18n::wrap_tip(
                    &i18n::tr("Write the edited user theme to its .colors file."),
                    50,
                ))
                .clicked()
                {
                    self.theme_editor.save_theme(&self.shared);
                }
                if crate::ui::widgets::tool_button(
                    ui,
                    VectorIcon::Refresh,
                    &i18n::tr("Reload"),
                    true,
                )
                .on_hover_text(i18n::wrap_tip(
                    &i18n::tr("Rescan user and KDE themes and reread the selected file."),
                    50,
                ))
                .clicked()
                {
                    self.theme_editor.reload(&self.shared, &self.draft.theme);
                }
                if crate::ui::widgets::tool_button(
                    ui,
                    VectorIcon::Folder,
                    &i18n::tr("Import KDE…"),
                    true,
                )
                .on_hover_text(i18n::wrap_tip(
                    &i18n::tr(
                        "Copy an arbitrary KDE .colors file into the application theme directory.",
                    ),
                    50,
                ))
                .clicked()
                {
                    let (tx, rx) = std::sync::mpsc::channel();
                    self.picker = Some((PickerTarget::Theme, rx));
                    super::native_file_dialog::open(
                        false,
                        &i18n::tr("Import KDE theme…"),
                        &crate::theme::themes_dir().to_string_lossy(),
                        tx,
                    );
                }
                if crate::ui::widgets::tool_button(
                    ui,
                    VectorIcon::Trash,
                    &i18n::tr("Delete"),
                    editable,
                )
                .on_hover_text(i18n::wrap_tip(
                    &i18n::tr("Delete the selected user theme file."),
                    50,
                ))
                .clicked()
                {
                    // Confirmation first (user decision 01.01.2027): the
                    // file is only removed after the inline «Delete» confirm.
                    self.theme_editor.request_delete();
                }
            }
        });
        if save_clicked {
            self.accept_settings();
            self.should_close = true;
            return true;
        }
        if wizard_clicked {
            // Original `_on_wizard_btn`: accept the settings first, close the
            // dialog, then open the setup wizard. Route through the opener so
            // legacy dialog hosts also open the wizard; an in-window main page
            // additionally observes `open_wizard_after` and navigates at once.
            self.accept_settings();
            self.should_close = true;
            self.open_wizard_after = true;
            self.shared.open_dialog(DialogKind::SetupWizard);
            return true;
        }
        false
    }

    /// Phase 3: the form below the menu. `toolbar_h` is the dialog toolbar's
    /// measured height (the unified page menu owns its own frame and passes 0;
    /// the value is only used by the dialog's fixed-size refit).
    pub(crate) fn render_form(&mut self, ui: &mut Ui, toolbar_h: f32) {
        let mut content_h = 0.0;
        let mut forget_sudo = false;
        let mut set_sudo = false;
        let mut icon_theme_changed = false;
        let mut new_pwd_rx: Option<std::sync::mpsc::Receiver<super::prompt::PromptAnswer>> = None;
        let sudo_status = self.sudo_status();
        // No page backdrop on settings (user request 26.12.2026:
        // «подложка не нужна в настройки») — the tabs and rows sit on the
        // plain page background.
        // Tab selection lives outside the panel closure (the draft borrow
        // inside forbids touching `self` there).
        let mut tab_sel = self.settings_tab;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(FORM_MARGIN))
            .show(ui, |ui| {
                // Qt QGridLayout parity (`setColumnStretch(0, 0)`,
                // `setColumnStretch(1, 1)`): column 0 is the natural width of
                // the widest label in the current language, column 1 is
                // EVERYTHING that remains of the window width. Every field
                // gets exactly that column width, so they are uniform and can
                // never overflow to the right (the original's 520-px dialog).
                let inner_w = if self.page_mode {
                    ui.available_width().min(760.0)
                } else {
                    ui.available_width()
                };
                let labels = row_labels();
                let label_meas = measure_labels(ui, &labels) + 1.0;
                // field_w is derived per group card (inner width minus the
                // shared label column); the outer tuple keeps only label_w.
                let (label_w, _) = column_widths(inner_w, label_meas);

                let shared = &self.shared;
                let draft = &mut self.draft;
                let picker = &mut self.picker;
                let theme_editor = &mut self.theme_editor;
                let model_aliases = self.model_aliases.clone();
                let lang_choices = self.lang_choices.clone();

                let content_ir = egui::ScrollArea::vertical()
                    .id_salt("settings_form_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = ROW_GAP;

                let tab_specs: Vec<crate::ui::widgets::TabSpec> = [
                    i18n::tr("Engine"),
                    i18n::tr("Interface"),
                    i18n::tr("Theme"),
                    i18n::tr("Torrents"),
                ]
                .iter()
                .map(|t| crate::ui::widgets::TabSpec::new(t.clone()))
                .collect();
                // User request 01.01.2027 («в настройках то же самое»): the
                // strip sits on the page backdrop — no lighter band over the
                // window backdrop.
                let bar = crate::ui::widgets::tab_bar_on_backdrop(
                    ui,
                    "settings_tabs",
                    &tab_specs,
                    tab_sel,
                );
                if let Some(i) = bar.clicked {
                    tab_sel = i.min(TAB_TORRENTS);
                }
                let tab = tab_sel;
                crate::ui::widgets::tab_pane(ui, &bar, |ui| {
                    ui.spacing_mut().item_spacing.y = ROW_GAP;
                    let field_w = (ui.available_width() - label_w)
                        .min(FIELD_MAX_W)
                        .max(40.0);
                    match tab {
                        // Tab order: Engine, Interface, Theme, Torrents (user
                        // request 01.01.2027: the theme moved out of the
                        // interface tab into its own one; before that —
                        // 26.12.2026: «интерфейс и торренты поменяй местами»).
                        TAB_INTERFACE => {
                    // 15. tray icon style
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Tray icon style:"),
                        None,
                        |ui| {
                            // Live apply (user decision 27.12.2026): choosing
                            // an icon style takes effect everywhere at once,
                            // independently of the Save button.
                            let old_icon_theme = draft.icon_theme.clone();
                            combo(
                                ui,
                                field_w,
                                "icon_theme",
                                i18n::tr(match draft.icon_theme.as_str() {
                                    "dark" => "Dark theme",
                                    "light" => "Light theme",
                                    _ => "Color",
                                }),
                                |ui| {
                                    ui.selectable_value(
                                        &mut draft.icon_theme,
                                        "color".to_string(),
                                        i18n::tr("Color"),
                                    );
                                    ui.selectable_value(
                                        &mut draft.icon_theme,
                                        "dark".to_string(),
                                        i18n::tr("Dark theme"),
                                    );
                                    ui.selectable_value(
                                        &mut draft.icon_theme,
                                        "light".to_string(),
                                        i18n::tr("Light theme"),
                                    );
                                },
                            );
                            if draft.icon_theme != old_icon_theme {
                                icon_theme_changed = true;
                            }
                        },
                    );

                    // 16-17. icon animation / menu icons
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Icon animation:"),
                        Some(i18n::tr("Show a spinning progress badge on the tray icon during downloads, engine install or start and model load/unload; turn off to keep the icon static.")),
                        |ui| {
                            ui.checkbox(&mut draft.icon_animation, "");
                        },
                    );
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Show menu item icons:"),
                        None,
                        |ui| {
                            ui.checkbox(&mut draft.show_menu_icons, "");
                        },
                    );

                    // 18. tray click behaviour (middle only; the left click
                    // toggles the manager window, user request 31.12.2026)
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Middle mouse button click:"),
                        None,
                        |ui| {
                            click_combo(ui, field_w, "click_middle", &mut draft.click_middle);
                        },
                    );

                    // 22. interface language (applied on Save only)
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Interface language:"),
                        None,
                        |ui| {
                            combo(
                                ui,
                                field_w,
                                "lang",
                                lang_choices
                                    .iter()
                                    .find(|(c, _)| *c == draft.lang)
                                    .map(|(_, n)| n.clone())
                                    .unwrap_or_else(|| {
                                        if draft.lang == "auto" {
                                            i18n::tr("Auto-detect")
                                        } else {
                                            draft.lang.clone()
                                        }
                                    }),
                                |ui| {
                                    ui.selectable_value(
                                        &mut draft.lang,
                                        "auto".to_string(),
                                        i18n::tr("Auto-detect"),
                                    );
                                    // Every available language, English (the
                                    // base language) included — the old skip
                                    // hid it from the choice (user report
                                    // 29.12.2026: «в выборе языка его нет!»).
                                    for (code, name) in lang_combo_items(&lang_choices) {
                                        ui.selectable_value(
                                            &mut draft.lang,
                                            code.clone(),
                                            name.clone(),
                                        );
                                    }
                                },
                            );
                            // No live retranslation any more (user request
                            // 26.12.2026: «в настройках не применяй язык
                            // сразу, только после того как нажать сохранить»):
                            // the draft language lands on Save only.
                        },
                    );

                    // 23. translations folder (+ browse)
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Translations folder:"),
                        None,
                        |ui| {
                            let initial = draft.locales_dir.clone();
                            path_row_hint(
                                ui,
                                field_w,
                                &mut draft.locales_dir,
                                i18n::tr("Built into the executable").as_str(),
                                PickerTarget::Locales,
                                true,
                                i18n::tr("Translations folder:").as_str(),
                                initial,
                                picker,
                                Some(i18n::tr(
                                    "If set, <lang>.json files from this folder override built-in translations key by key (edit a language without rebuilding); invalid files are ignored. Env BASALT_LOCALES takes priority.",
                                )),
                            );
                        },
                    );
                        }
                        TAB_THEME => {
                    // Theme picker + inline deletion confirmation; the action
                    // buttons live in the page toolbar (see
                    // `render_toolbar_cells`).
                    render_theme_tab(ui, theme_editor, draft, shared, label_w, field_w);
                        }
                        TAB_TORRENTS => {
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Seeding port:"),
                        Some(i18n::tr("Listening port for incoming torrent peers; applies to newly started seeders.")),
                        |ui| {
                            spin_u16(ui, SPIN_W, &mut draft.seeding_port, 1024);
                        },
                    );
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Web seed port:"),
                        Some(i18n::tr("Listen port of the built-in HTTP web seed server; the .torrent with web seed downloads straight from your machine.")),
                        |ui| {
                            spin_u16(ui, SPIN_W, &mut draft.webseed_port, 1024);
                        },
                    );
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Advertised external port:"),
                        Some(i18n::tr("Port announced to trackers and DHT when your router forwards an external port to this machine; 0 announces the listening port.")),
                        |ui| {
                            spin_u16(ui, SPIN_W, &mut draft.external_port, 0);
                        },
                    );

                    // 14. DHT
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Use DHT:"),
                        Some(i18n::tr("Peer discovery and torrent indexing via the DHT network: seeders announce their torrents so DHT crawlers can index them.")),
                        |ui| {
                            ui.checkbox(&mut draft.dht_enabled, "");
                        },
                    );

                        }
                        _ => {
                    // 1. service name
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr(service_name_label()),
                        None,
                        |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut draft.service)
                                    .align(egui::Align2::new(egui::Align::Min, egui::Align::Center))
                                    .desired_width(field_w),
                            );
                        },
                    );

                    // 2. sudo password: inline Saved / Entered / Not saved
                    // status + Set…/Forget buttons, exactly like the original
                    // `_refresh_sudo_status` row (no bottom status line).
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("sudo password:"),
                        None,
                        |ui| {
                            let stored = shared.with_config(|c| c.sudo_password_stored());
                            let entered = !shared.sudo.password().is_empty();
                            let row_h = ROW_HEIGHT;
                            // Original layout (`sudo_row` QHBoxLayout): the
                            // status label stretches from the LEFT edge of the
                            // field column (like every other field value),
                            // Set…/Forget buttons at the right end (original
                            // `addWidget(sudo_status_lbl, 1)` + buttons; user
                            // request 23.12.2026).
                            let set_text = i18n::tr("Set…");
                            let forget_text = i18n::tr("Forget");
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let label_w = sudo_row_label_width(ui, &set_text, &forget_text);
                            // Painted galley (not `Label` in `add_sized`): the
                            // label widget centres its galley inside the
                            // allocated rect; the status must start at the
                            // field column's left edge like every other value
                            // (user screenshot 23.12.2026).
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(label_w, row_h),
                                egui::Sense::hover(),
                            );
                            let galley = ui.ctx().fonts_mut(|f| {
                                let mut job = egui::text::LayoutJob::default();
                                job.text = sudo_status.clone();
                                job.wrap = egui::text::TextWrapping {
                                    max_width: label_w,
                                    max_rows: 1, // truncate with ellipsis
                                    ..Default::default()
                                };
                                job.sections.push(egui::text::LayoutSection {
                                    leading_space: 0.0,
                                    wrap_indent: 0.0,
                                    byte_range: egui::text::ByteIndex::from(0)
                                        ..egui::text::ByteIndex::from(job.text.len()),
                                    format: egui::TextFormat {
                                        font_id: egui::TextStyle::Body.resolve(ui.style()),
                                        color: ui.visuals().text_color(),
                                        ..Default::default()
                                    },
                                });
                                f.layout_job(job)
                            });
                            ui.painter().galley(
                                egui::pos2(
                                    rect.left(),
                                    rect.center().y - galley.size().y * 0.5,
                                ),
                                galley,
                                ui.visuals().text_color(),
                            );
                            if ui
                                .add(
                                    egui::Button::new(set_text)
                                        .min_size(egui::vec2(0.0, row_h)),
                                )
                                .clicked()
                            {
                                set_sudo = true;
                            }
                            if ui
                                .add_enabled(
                                    stored || entered,
                                    egui::Button::new(forget_text)
                                        .min_size(egui::vec2(0.0, row_h)),
                                )
                                .clicked()
                            {
                                forget_sudo = true;
                            }
                        },
                    );

                    // 3. launch mode
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Launch mode:"),
                        None,
                        |ui| {
                            combo(
                                ui,
                                field_w,
                                "launch_mode",
                                if draft.launch_mode == LAUNCH_MODE_DAEMON {
                                    // Translated like the menu entries below
                                    // (user request 26.12.2026: «режим
                                    // запуска не переведен»).
                                    i18n::tr(daemon_label())
                                } else {
                                    i18n::tr("local command")
                                },
                                |ui| {
                                    ui.selectable_value(
                                        &mut draft.launch_mode,
                                        LAUNCH_MODE_DAEMON.to_string(),
                                        i18n::tr(daemon_label()),
                                    );
                                    ui.selectable_value(
                                        &mut draft.launch_mode,
                                        LAUNCH_MODE_COMMAND.to_string(),
                                        i18n::tr("local command"),
                                    );
                                },
                            );
                        },
                    );

                    // 4. launch command (enabled in command mode only)
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Launch command:"),
                        None,
                        |ui| {
                            ui.add_enabled_ui(draft.launch_mode == LAUNCH_MODE_COMMAND, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut draft.launch_command)
                                        .align(egui::Align2::new(egui::Align::Min, egui::Align::Center))
                                        .desired_width(field_w),
                                );
                            });
                        },
                    );

                    // 5. load engine on start
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Load the engine on app start:"),
                        Some(i18n::tr("Start the engine automatically when the app launches.")),
                        |ui| {
                            ui.checkbox(&mut draft.autostart_on_launch, "");
                        },
                    );

                    // 6. model at startup
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Model at startup:"),
                        Some(i18n::tr("Which model the engine loads at startup: the first in its config, a chosen one, or none.")),
                        |ui| {
                            combo(
                                ui,
                                field_w,
                                "autostart_model",
                                {
                                    let cur = draft.autostart_model.trim();
                                    if cur.is_empty() {
                                        i18n::tr("First in config")
                                    } else if cur == "none" {
                                        i18n::tr("Don't load")
                                    } else {
                                        cur.to_string()
                                    }
                                },
                                |ui| {
                                    ui.selectable_value(
                                        &mut draft.autostart_model,
                                        String::new(),
                                        i18n::tr("First in config"),
                                    );
                                    ui.selectable_value(
                                        &mut draft.autostart_model,
                                        "none".to_string(),
                                        i18n::tr("Don't load"),
                                    );
                                    for alias in model_aliases.iter() {
                                        ui.selectable_value(
                                            &mut draft.autostart_model,
                                            alias.clone(),
                                            alias.clone(),
                                        );
                                    }
                                },
                            );
                        },
                    );

                    // 7. models directory (+ browse)
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Models directory:"),
                        None,
                        |ui| {
                            let initial = draft.models_dir.clone();
                            path_row(
                                ui,
                                field_w,
                                &mut draft.models_dir,
                                PickerTarget::ModelsDir,
                                true,
                                i18n::tr("Models directory:").as_str(),
                                initial,
                                picker,
                            );
                        },
                    );

                    // 8. engine config file (+ browse)
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Engine config file:"),
                        None,
                        |ui| {
                            let initial = draft.basalt_config.clone();
                            path_row(
                                ui,
                                field_w,
                                &mut draft.basalt_config,
                                PickerTarget::Config,
                                false,
                                i18n::tr("Engine config file:").as_str(),
                                initial,
                                picker,
                            );
                        },
                    );

                    // 9. poll interval
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Status poll interval (ms):"),
                        Some(i18n::tr("How often the app refreshes the engine and service status, in milliseconds.")),
                        |ui| {
                            let mut poll = draft.poll_ms as i64;
                            if ui
                                .add(
                                    egui::DragValue::new(&mut poll)
                                        .range(500..=60000)
                                        .speed(100)
                                        .min_size(egui::vec2(SPIN_W, 0.0)),
                                )
                                .changed()
                            {
                                draft.poll_ms = poll.max(500) as u64;
                            }
                        },
                    );

                    // 10. initial log lines
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Initial log lines:"),
                        Some(i18n::tr("How many recent log lines the log window loads when it opens.")),
                        |ui| {
                            spin(ui, SPIN_W, &mut draft.log_lines, 10, 10000, 10);
                        },
                    );

                    // 11-13. ports
                    // 20. basalt update interval
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Basalt update:"),
                        Some(i18n::tr(
                            "How often the app checks for a newer engine version (Never disables all checks).",
                        )),
                        |ui| {
                            combo(
                                ui,
                                field_w,
                                "update_interval",
                                i18n::tr(update_interval_label(draft.update_check_interval_h)),
                                |ui| {
                                    for hours in [0i64, 6, 12, 24, 72, 168] {
                                        ui.selectable_value(
                                            &mut draft.update_check_interval_h,
                                            hours,
                                            i18n::tr(update_interval_label(hours)),
                                        );
                                    }
                                },
                            );
                        },
                    );

                    // 21. keep old versions
                    form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Keep old versions:"),
                        Some(i18n::tr(
                            "How many copies of the previous model version to keep after an update (0 = keep none, saves disk space)",
                        )),
                        |ui| {
                            combo(
                                ui,
                                field_w,
                                "keep_prev",
                                i18n::tr(keep_prev_label(draft.keep_prev_versions)),
                                |ui| {
                                    ui.selectable_value(
                                        &mut draft.keep_prev_versions,
                                        0,
                                        i18n::tr("None (no backups)"),
                                    );
                                    ui.selectable_value(
                                        &mut draft.keep_prev_versions,
                                        1,
                                        i18n::tr("Last version (1)"),
                                    );
                                    ui.selectable_value(
                                        &mut draft.keep_prev_versions,
                                        2,
                                        i18n::tr("Last 2 versions"),
                                    );
                                },
                            );
                        },
                    );

                        }
                    }
                });
                        })
                    })
                    .inner;

                content_h = content_ir.response.rect.height();
            });
        self.settings_tab = tab_sel;
        if icon_theme_changed {
            self.apply_icon_theme_live();
        }

        if forget_sudo {
            {
                let mut cfg = self.shared.cfg.lock().unwrap();
                cfg.sudo_pass_hash = String::new();
                cfg.sudo_pass_salt = String::new();
                cfg.sudo_pass_enc = String::new();
            }
            self.shared.sudo.set_password("");
            self.shared.save_config();
        }
        if set_sudo {
            // Unified modal family: the sudo password is a `Password` prompt
            // spec; the channel only signals completion (the password itself
            // is cached in `Shared::sudo` by the dialog).
            let (tx, rx) = std::sync::mpsc::channel();
            new_pwd_rx = Some(rx);
            self.shared.open_dialog(DialogKind::Prompt {
                id: super::prompt::next_prompt_id(),
                spec: super::prompt::PromptSpec::Password {
                    title: i18n::tr("Authentication required"),
                },
                tx,
                reply: None,
            });
        }
        if let Some(rx) = new_pwd_rx {
            self.pwd_rx = Some(rx);
        }

        // Fixed width, content-driven height (original: setFixedSize(520,
        // sizeHint().height())). The central frame contributes FORM_MARGIN on
        // top and bottom; the bottom bar owns its own 12-px bottom margin and
        // the controls height (no extra slack — equal top/bottom spacing).
        self.desired_h = (content_h + toolbar_h + FORM_MARGIN * 2.0).max(320.0);
        // Parity with retranslate(): the title follows the language, and a
        // changed content height refits the fixed-size window. As a page of
        // the unified main window neither the title nor the size is touched.
        if !self.page_mode {
            let title = DialogKind::Settings.title(&self.shared.config());
            if !self.last_title.is_empty() && self.last_title != title {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            }
            self.last_title = title;
            let actual = ui.ctx().input(|i| i.viewport_rect().size());
            if self.last_h == 0.0 {
                self.last_h = self.desired_h;
            } else if crate::ui::fixed_size_refit_needed(
                SETTINGS_WIDTH,
                self.desired_h,
                self.last_h,
                actual.x,
                actual.y,
            ) {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                        SETTINGS_WIDTH,
                        self.desired_h,
                    )));
                self.last_h = self.desired_h;
            }
        }
        if self.open_wizard_after {
            self.open_wizard_after = false;
            // Dialog child (tray daemon): ask the daemon to spawn the wizard
            // after this process exits; in-process host opens a viewport.
            if crate::ipc::is_child() {
                crate::ipc::send(&crate::ipc::Msg::OpenWizard);
            } else {
                self.shared.open_dialog(DialogKind::SetupWizard);
            }
        }
    }
}

impl Drop for SettingsApp {
    fn drop(&mut self) {
        // A window-X close never reaches render's Esc/Cancel path; roll back
        // the live language preview there too (original reject handler).
        self.cancel_settings();
    }
}

/// Splits the CentralPanel's inner width into the QGridLayout columns:
/// labels get their measured natural width (bounded so the field column
/// keeps `MIN_FIELD_W`), fields get the whole remainder.
fn column_widths(inner_w: f32, label_meas: f32) -> (f32, f32) {
    let label_w = label_meas.min((inner_w - MIN_FIELD_W - LABEL_FIELD_GAP).max(0.0));
    let field_w = (inner_w - label_w - LABEL_FIELD_GAP).max(0.0);
    (label_w, field_w)
}

/// Width of the widest translated row label in the current language/theme
/// (QGridLayout column 0 natural width).
fn measure_labels(ui: &Ui, labels: &[String]) -> f32 {
    let font_id = egui::TextStyle::Body.resolve(ui.style());
    let mut w = 0.0f32;
    ui.ctx().fonts_mut(|f| {
        for s in labels {
            let galley = f.layout_no_wrap(s.clone(), font_id.clone(), egui::Color32::WHITE);
            w = w.max(galley.size().x);
        }
    });
    w
}

/// All row labels of the form in the order they are rendered (used to
/// measure the label column like the original's QGridLayout does).
fn row_labels() -> Vec<String> {
    const KEYS: [&str; 23] = [
        "sudo password:",
        "Launch mode:",
        "Launch command:",
        "Load the engine on app start:",
        "Model at startup:",
        "Models directory:",
        "Engine config file:",
        "Status poll interval (ms):",
        "Initial log lines:",
        "Seeding port:",
        "Web seed port:",
        "Advertised external port:",
        "Use DHT:",
        "Color theme:",
        "New theme name:",
        "Tray icon style:",
        "Icon animation:",
        "Show menu item icons:",
        "Middle mouse button click:",
        "Basalt update:",
        "Keep old versions:",
        "Interface language:",
        "Translations folder:",
    ];
    let mut out = Vec::with_capacity(KEYS.len() + 1);
    out.push(i18n::tr(service_name_label()));
    for k in KEYS {
        out.push(i18n::tr(k));
    }
    out
}

/// Canonical theme token editor metadata: `(group, [(key, English label)])`.
/// The group and label are translation keys; unknown languages fall back to
/// the English label.
fn theme_token_groups() -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
    &[
        (
            "Surfaces",
            &[
                ("page", "Page"),
                ("pane", "Pane"),
                ("tab_pane", "Tab pane"),
                ("tab_strip", "Tab strip"),
                ("tab_inactive", "Inactive tab"),
                ("tab_hover", "Tab hover"),
                ("tab_disabled", "Disabled tab"),
                ("legacy_tab_inactive", "Legacy inactive tab"),
                ("legacy_tab_hover", "Legacy tab hover"),
                ("legacy_tab_disabled", "Legacy disabled tab"),
                ("header", "Header"),
                ("field", "Field"),
                ("table_hover", "Table row hover"),
                ("bench_page", "Benchmark page"),
                ("tooltip", "Tooltip"),
                ("border", "Border"),
                ("pane_border", "Pane border"),
                ("window_frame", "Window frame"),
            ],
        ),
        (
            "Text",
            &[
                ("text", "Text"),
                ("strong_text", "Strong text"),
                ("weak_text", "Weak text"),
                ("disabled_text", "Disabled text"),
                ("on_accent", "Text on accent"),
                ("link", "Link"),
            ],
        ),
        (
            "Accent and status",
            &[
                ("accent", "Accent"),
                ("accent_hover", "Accent hover"),
                ("accent_pressed", "Accent pressed"),
                ("success", "Success"),
                ("warning", "Warning"),
                ("error", "Error"),
                ("info", "Info"),
                ("danger_hover", "Danger hover"),
                ("danger_hover_text", "Danger hover text"),
                ("toggle_track_off", "Toggle track (off)"),
                ("row_update", "Update available"),
                ("row_dup_hash", "Duplicate hash"),
                ("row_downloading", "Downloading"),
                ("row_partial", "Partial file"),
            ],
        ),
        (
            "Overview",
            &[
                ("tier_vram", "VRAM tier"),
                ("tier_peer", "Peer / PCIe tier"),
                ("tier_cpu", "CPU tier"),
                ("ssd_fill", "SSD cell fill"),
                ("ssd_outline", "SSD cell outline"),
                ("heat_0", "Heat 0%"),
                ("heat_1", "Heat 30%"),
                ("heat_2", "Heat 48%"),
                ("heat_3", "Heat 64%"),
                ("heat_4", "Heat 82%"),
                ("heat_5", "Heat 100%"),
            ],
        ),
        (
            "JSON syntax",
            &[
                ("json_key", "Key"),
                ("json_string", "String"),
                ("json_number", "Number"),
                ("json_literal", "Literal"),
                ("json_punctuation", "Punctuation"),
                ("json_text", "Default text"),
            ],
        ),
    ]
}

/// The Settings → Theme tab body (user request 01.01.2027): theme picker,
/// new-theme name and the collapsible color editor. The action buttons
/// (create / save / reload / import / delete) live in the page toolbar —
/// `render_toolbar_cells`.
fn render_theme_tab(
    ui: &mut Ui,
    editor: &mut ThemeEditorState,
    draft: &mut Config,
    shared: &super::Shared,
    label_w: f32,
    field_w: f32,
) {
    editor.ensure_for(shared, &draft.theme);

    // Inline deletion confirmation armed by the toolbar «Delete» button
    // (user decision 01.01.2027): the file is removed only here.
    if let Some(name) = editor.confirm_delete.clone() {
        let warning = crate::ui::theme::current(ui).tokens.warning;
        ui.group(|ui| {
            ui.colored_label(
                warning,
                i18n::tr_f(
                    "Delete the theme {name}? Its .colors file will be removed.",
                    &[("name", &name)],
                ),
            );
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(i18n::tr("Delete"))).clicked() {
                    editor.confirm_delete_selected(shared, draft);
                }
                if ui.add(egui::Button::new(i18n::tr("Cancel"))).clicked() {
                    editor.cancel_delete();
                }
            });
        });
    }

    let old_id = draft.theme.clone();
    let selected_name = editor
        .selected
        .as_ref()
        .map(|t| t.name.clone())
        .unwrap_or_else(|| crate::theme::theme_label(&old_id));
    let mut picked = None;
    form_row(
        ui,
        label_w,
        field_w,
        &i18n::tr("Color theme:"),
        Some(i18n::tr(
            "Built-in Basalt themes and installed KDE Color Schemes can be selected directly. User themes are stored as KDE .colors files in the application theme directory.",
        )),
        |ui| {
            egui::ComboBox::from_id_salt("color_theme")
                .selected_text(selected_name)
                .width(field_w)
                .show_ui(ui, |ui| {
                    for entry in &editor.catalog {
                        if ui
                            .selectable_value(&mut picked, Some(entry.id.clone()), &entry.name)
                            .clicked()
                        {
                            // Applied after the row so the editor can load it.
                        }
                    }
                });
        },
    );
    if let Some(id) = picked {
        draft.theme = id;
        editor.load_selected(shared, &draft.theme);
    }
    if let Some(warning) = editor.selected.as_ref().and_then(|t| t.warning.as_ref()) {
        ui.colored_label(
            crate::ui::theme::current(ui).tokens.warning,
            format!("{}: {warning}", i18n::tr("Theme fallback")),
        );
    }

    form_row(
        ui,
        label_w,
        field_w,
        &i18n::tr("New theme name:"),
        Some(i18n::tr(
            "Creates an editable KDE .colors theme from the currently previewed colors.",
        )),
        |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut editor.new_name)
                    .desired_width(field_w)
                    .hint_text(i18n::tr("My theme")),
            );
        },
    );

    if let Some(message) = editor.message.take() {
        ui.colored_label(crate::ui::theme::current(ui).tokens.text, message);
    }

    ui.group(|ui| {
        let header = egui::CollapsingHeader::new(i18n::tr("Edit theme colors"))
            .id_salt("theme_colors_editor")
            .default_open(editor.expanded);
        let response = header.show(ui, |ui| {
            let editable = editor
                .selected
                .as_ref()
                .map(|t| t.editable())
                .unwrap_or(false);
            egui::ScrollArea::vertical()
                .id_salt("theme_colors_scroll")
                .max_height(260.0)
                .show(ui, |ui| {
                    let Some(tokens) = editor.tokens.as_mut() else {
                        return;
                    };
                    let mut tokens_changed = false;
                    for (group, entries) in theme_token_groups() {
                        ui.add_space(4.0);
                        ui.colored_label(
                            crate::ui::theme::current(ui).tokens.strong_text,
                            i18n::tr(group),
                        );
                        for (key, label) in entries.iter() {
                            theme_color_row(ui, tokens, key, &i18n::tr(label), editable, || {
                                tokens_changed = true;
                            });
                        }
                    }
                    if tokens_changed {
                        editor.dirty = true;
                        editor.preview(shared);
                    }
                });
        });
        if response.body_response.is_some() {
            editor.expanded = true;
        } else if response.fully_closed() {
            editor.expanded = false;
        }
    });
}

fn theme_color_row<R>(
    ui: &mut Ui,
    tokens: &mut crate::theme::ThemeTokens,
    key: &str,
    label: &str,
    editable: bool,
    mut changed: R,
) where
    R: FnMut(),
{
    let Some(mut value) = tokens.get(key) else {
        return;
    };
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.allocate_ui_with_layout(
            egui::vec2(180.0, ROW_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(label);
            },
        );
        let mut egui_value = egui::Color32::from(value);
        let picker = ui
            .add_enabled_ui(editable, |ui| {
                egui::color_picker::color_edit_button_srgba(
                    ui,
                    &mut egui_value,
                    egui::color_picker::Alpha::Opaque,
                )
            })
            .inner;
        if picker.changed() {
            value = crate::theme::Rgb(egui_value.r(), egui_value.g(), egui_value.b());
            tokens.set(key, value);
            changed();
        }
        let mut hex = value.to_hex();
        let hex_response = ui.add_enabled(
            editable,
            egui::TextEdit::singleline(&mut hex).desired_width(90.0),
        );
        if hex_response.changed() {
            if let Some(parsed) = crate::theme::Rgb::from_hex(&hex) {
                value = parsed;
                tokens.set(key, parsed);
                changed();
            }
        }
    });
}

/// One QGridLayout row: label right-aligned in column 0 (`label_w`), field
/// left-aligned in column 1 (`field_w`) — every field has the same width.
fn form_row<R>(
    ui: &mut Ui,
    label_w: f32,
    field_w: f32,
    label: &str,
    tip: Option<String>,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let mut result = None;
    let tip_wrapped = tip.map(|t| i18n::wrap_tip(&t, 50));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = LABEL_FIELD_GAP;
        let label_resp = ui
            .allocate_ui_with_layout(
                egui::vec2(label_w, ROW_HEIGHT),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| ui.add(egui::Label::new(label).truncate()),
            )
            .inner;
        let field_ir = ui.allocate_ui_with_layout(
            egui::vec2(field_w, ROW_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            body,
        );
        // Original `add_row`: the wrapped tooltip is installed on the label AND
        // every widget of the field cell.
        if let Some(t) = &tip_wrapped {
            label_resp.on_hover_text(t);
            ui.interact(
                field_ir.response.rect,
                ui.scope_id().with(("settings_tip", label)),
                egui::Sense::hover(),
            )
            .on_hover_text(t);
        }
        result = Some(field_ir.inner);
    });
    result.expect("form_row body runs immediately")
}

/// A generic combo cell.
/// Entries of the interface-language popup: every available language in
/// list order. English (the base language) is NOT filtered out — the old
/// `if code == "en" { continue; }` skip hid the app's primary language from
/// the choice (user report 29.12.2026: «в выборе языка его нет!»). Extracted
/// as a pure helper so the regression test can pin it.
fn lang_combo_items(choices: &[(String, String)]) -> Vec<(String, String)> {
    choices.to_vec()
}

fn combo(ui: &mut Ui, w: f32, id: &str, selected: impl AsRef<str>, body: impl FnOnce(&mut Ui)) {
    // Choice fields take about a third of the field column (user request
    // 26.12.2026: «поля с выбором … не нужны такие длинные! оставь где-то
    // треть»).
    let w = (w / 3.0).max(120.0);
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected.as_ref())
        .width(w)
        .show_ui(ui, body);
}

/// An integer drag-value cell.
fn spin(ui: &mut Ui, w: f32, value: &mut i64, lo: i64, hi: i64, speed: i64) {
    let mut v = *value;
    if ui
        .add(
            egui::DragValue::new(&mut v)
                .range(lo..=hi)
                .speed(speed as f64)
                .min_size(egui::vec2(w, 0.0)),
        )
        .changed()
    {
        *value = v;
    }
}

/// A port drag-value cell (u16).
fn spin_u16(ui: &mut Ui, w: f32, value: &mut u16, lo: u16) {
    let mut v = *value as i64;
    if ui
        .add(
            egui::DragValue::new(&mut v)
                .range(lo as i64..=65535)
                .speed(1)
                .min_size(egui::vec2(w, 0.0)),
        )
        .changed()
    {
        *value = v.clamp(lo as i64, 65535) as u16;
    }
}

/// A text-edit + "…" browse button cell.
#[allow(clippy::too_many_arguments)]
fn path_row(
    ui: &mut Ui,
    w: f32,
    value: &mut String,
    target: PickerTarget,
    dir: bool,
    title: &str,
    initial: String,
    slot: &mut Option<(PickerTarget, std::sync::mpsc::Receiver<String>)>,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = PATH_BTN_GAP;
        let edit_w = (w - PATH_BTN_W - PATH_BTN_GAP).max(40.0);
        ui.add(
            egui::TextEdit::singleline(value)
                .desired_width(edit_w)
                .align(egui::Align2::new(egui::Align::Min, egui::Align::Center)),
        );
        if ui
            .add(egui::Button::new("…").min_size(egui::vec2(PATH_BTN_W, ROW_HEIGHT)))
            .clicked()
        {
            let (tx, rx) = std::sync::mpsc::channel();
            *slot = Some((target, rx));
            super::native_file_dialog::open(dir, title, &initial, tx);
        }
    });
}

/// Like [`path_row`] but with a placeholder hint.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn path_row_hint(
    ui: &mut Ui,
    w: f32,
    value: &mut String,
    hint: &str,
    target: PickerTarget,
    dir: bool,
    title: &str,
    initial: String,
    slot: &mut Option<(PickerTarget, std::sync::mpsc::Receiver<String>)>,
    tip: Option<String>,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = PATH_BTN_GAP;
        let edit_w = (w - PATH_BTN_W - PATH_BTN_GAP).max(40.0);
        let resp = ui.add(
            egui::TextEdit::singleline(value)
                .align(egui::Align2::new(egui::Align::Min, egui::Align::Center))
                .hint_text(hint)
                .desired_width(edit_w),
        );
        if let Some(t) = tip {
            resp.on_hover_text(i18n::wrap_tip(&t, 50));
        }
        if ui
            .add(egui::Button::new("…").min_size(egui::vec2(PATH_BTN_W, ROW_HEIGHT)))
            .clicked()
        {
            let (tx, rx) = std::sync::mpsc::channel();
            *slot = Some((target, rx));
            super::native_file_dialog::open(dir, title, &initial, tx);
        }
    });
}

/// The tray click-behaviour combo (original's `_fill_click_combo`).
fn click_combo(ui: &mut Ui, w: f32, id: &str, value: &mut String) {
    let items = [
        ("window", i18n::tr("Main window")),
        ("monitor", i18n::tr("Engine")),
        ("log", i18n::tr("View Logs")),
        ("toggle", i18n::tr("Start / stop service")),
        ("models", i18n::tr("Models Manager")),
        ("settings", i18n::tr("Settings")),
    ];
    let selected = items
        .iter()
        .find(|(v, _)| v == value)
        .map(|(_, l)| l.clone())
        .unwrap_or_else(|| value.clone());
    combo(ui, w, id, selected, |ui| {
        for (v, l) in items {
            ui.selectable_value(value, v.to_string(), l);
        }
    });
}

fn update_interval_label(hours: i64) -> &'static str {
    match hours {
        0 => "Never",
        6 => "Every 6 hours",
        12 => "Every 12 hours",
        24 => "Every day",
        72 => "Every 3 days",
        _ => "Every week",
    }
}

fn keep_prev_label(n: i64) -> &'static str {
    match n {
        1 => "Last version (1)",
        2 => "Last 2 versions",
        _ => "None (no backups)",
    }
}

/// Label for the service-name field: a systemd unit on Unix, a Windows
/// service on Windows.
fn service_name_label() -> &'static str {
    #[cfg(windows)]
    {
        "Service name:"
    }
    #[cfg(unix)]
    {
        "Systemd service name:"
    }
}

/// Label for the daemon launch mode: systemd units on Unix, Windows services
/// (SCM) on Windows.
fn daemon_label() -> &'static str {
    #[cfg(windows)]
    {
        "Windows service"
    }
    #[cfg(unix)]
    {
        "systemd service"
    }
}

/// Width of the sudo-row status label: the remaining column width minus the
/// measured Set…/Forget button widths and the two inter-widget spacings,
/// clamped to zero (the label truncates; buttons always keep their width).
/// Mirrors the original `sudo_row` QHBoxLayout: label with stretch = 1 from
/// the left edge, buttons at the right end.
fn sudo_row_label_width(ui: &egui::Ui, set_text: &str, forget_text: &str) -> f32 {
    let pad = ui.spacing().button_padding.x * 2.0 + 2.0; // frame stroke
    let galley_w = |s: &str| {
        ui.fonts_mut(|f| {
            f.layout_no_wrap(
                s.to_owned(),
                egui::TextStyle::Body.resolve(ui.style()),
                egui::Color32::WHITE,
            )
            .size()
            .x
        })
    };
    // The 8 px of inter-widget spacing is subtracted inside sudo_label_width.
    sudo_label_width(
        ui.available_width(),
        galley_w(set_text) + pad,
        galley_w(forget_text) + pad,
    )
}

/// Pure half of [`sudo_row_label_width`]: remaining width minus both buttons
/// and the gaps, clamped to zero (testable without a UI).
fn sudo_label_width(avail: f32, set_w: f32, forget_w: f32) -> f32 {
    (avail - set_w - forget_w - 8.0).max(0.0)
}
#[cfg(test)]
mod tests {
    use super::*;

    /// The interface-language popup must list English (the base language)
    /// like any other language (user report 29.12.2026: «в выборе языка его
    /// нет!»): the helper keeps every entry, and the opened combo really
    /// paints the English item.
    #[test]
    fn theme_stem_and_token_groups_are_sane() {
        assert_eq!(theme_stem("My Night Theme"), "my-night-theme");
        assert_eq!(theme_stem("///"), "theme");
        let groups = theme_token_groups();
        let mut keys = std::collections::HashSet::new();
        for (_, entries) in groups {
            for (key, _) in entries.iter() {
                assert!(keys.insert(*key), "duplicate theme token `{key}`");
                assert!(
                    crate::theme::ThemeTokens::basalt_dark(crate::theme::Rgb(1, 2, 3))
                        .get(key)
                        .is_some()
                );
            }
        }
        assert!(keys.len() >= 45);
    }

    #[test]
    fn theme_preview_is_local_until_settings_save() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let light = crate::theme::catalog::load(crate::theme::THEME_BASALT_LIGHT);
        crate::ui::theme::set_preview(&shared, Some(light));
        let active = crate::ui::theme::active(&shared);
        assert_eq!(active.id, crate::theme::THEME_BASALT_LIGHT);
        assert!(active.light);
        crate::ui::theme::set_preview(&shared, None);
        let active = crate::ui::theme::active(&shared);
        assert_eq!(active.id, crate::theme::THEME_SYSTEM);
    }

    #[test]
    fn lang_popup_lists_english() {
        let choices = vec![
            ("en".to_string(), "English".to_string()),
            ("ru".to_string(), "Русский".to_string()),
        ];
        assert!(lang_combo_items(&choices).iter().any(|(c, _)| c == "en"));
        let _lang = crate::ui::lang_test_guard();
        let _ = i18n::load_languages(None);
        let loaded = i18n::available_languages();
        assert!(
            loaded.iter().any(|(c, n)| c == "en" && n == "English"),
            "available languages miss English: {loaded:?}"
        );

        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut cfg = Config::default();
        cfg.lang = "ru".into();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = SettingsApp::new(shared);
        // Interface tab (Движок → Интерфейс → Тема → Торренты).
        app.settings_tab = 1;
        let ctx = egui::Context::default();
        let size = egui::vec2(SETTINGS_WIDTH, 1200.0);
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
        let texts = |out: &egui::FullOutput| -> Vec<String> {
            let mut v = Vec::new();
            fn walk(shape: &egui::Shape, v: &mut Vec<String>) {
                match shape {
                    egui::epaint::Shape::Text(t) => v.push(t.galley.text().to_string()),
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
        let sel_name = i18n::available_languages()
            .iter()
            .find(|(c, _)| c == "ru")
            .map(|(_, n)| n.clone())
            .expect("ru present");
        let mut out0 = ctx.run_ui(input(), |ui| app.render(ui));
        out0.textures_delta.clear();
        let sel = out0
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == sel_name => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
            .expect("selected language label painted");
        let at = sel.center();
        let mut press = input();
        press.events.push(egui::Event::PointerMoved(at));
        press.events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        let mut out_press = ctx.run_ui(press, |ui| app.render(ui));
        out_press.textures_delta.clear();
        let mut release = input();
        release.events.push(egui::Event::PointerMoved(at));
        release.events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        let mut out_release = ctx.run_ui(release, |ui| app.render(ui));
        out_release.textures_delta.clear();
        // Popup sizing pass, then the item list.
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let t = texts(&out);
        assert!(
            t.iter().any(|x| x == "English"),
            "English missing from the language popup: {t:?}"
        );
        assert!(
            t.iter().any(|x| x == &sel_name),
            "other languages must stay listed: {t:?}"
        );
        drop(app);
        drop(rt);
    }

    #[test]
    fn sudo_row_label_width_reserves_buttons_and_clamps() {
        // Buttons keep their measured widths; the label takes the rest from
        // the left edge (original QHBoxLayout stretch), clamped at zero.
        assert!((sudo_label_width(400.0, 60.0, 70.0) - 262.0).abs() < 1e-6);
        assert_eq!(sudo_label_width(50.0, 60.0, 70.0), 0.0);
        assert_eq!(sudo_label_width(100.0, 0.0, 0.0), 92.0);
    }

    /// The sudo status text must start at the field column's LEFT edge like
    /// every other field value (original `sudo_row` QHBoxLayout with the
    /// status label stretched), not hug the buttons at the right (user
    /// screenshot 23.12.2026).
    #[test]
    fn sudo_row_status_aligns_with_other_field_values() {
        // Asserts translated strings: the i18n state is process-global, a
        // concurrent language-switch test would race the painted text.
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = SettingsApp::new(shared);
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        let size = egui::vec2(SETTINGS_WIDTH, 1200.0);
        input.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
        let not_saved = i18n::tr("Not saved");
        let set_text = i18n::tr("Set…");
        // Anchor for the field column's left edge: the service field's text
        // (TextEdit left margin is 8 px).
        let svc = app.shared.with_config(|c| c.service.trim().to_string());
        let mut status_x: Option<f32> = None;
        let mut set_x: Option<f32> = None;
        let mut svc_x: Option<f32> = None;
        for sh in out.shapes.iter() {
            if let egui::Shape::Text(t) = &sh.shape {
                let text = t.galley.text();
                if status_x.is_none() && text.contains(&not_saved) {
                    status_x = Some(t.pos.x);
                }
                if set_x.is_none() && text.contains(&set_text) {
                    set_x = Some(t.pos.x);
                }
                if svc_x.is_none() && !svc.is_empty() && text == svc {
                    svc_x = Some(t.pos.x);
                }
            }
        }
        let status_x = status_x.expect("sudo status text painted");
        let set_x = set_x.expect("Set… button painted");
        let svc_x = svc_x.expect("service field text painted");
        // Status starts at the field column's left edge (service text sits
        // 8 px inside its TextEdit margin), buttons to its right.
        assert!(
            (status_x - (svc_x - 8.0)).abs() < 2.0,
            "status x {status_x} vs field column left ~{}",
            svc_x - 8.0
        );
        assert!(set_x > status_x + 50.0, "buttons must sit right of status");
    }

    /// QGridLayout parity: label column + gap + field column always equals
    /// the CentralPanel's inner width (520 - 2*margin), so fields are one
    /// uniform width and never overflow the fixed 520-px dialog.
    #[test]
    fn settings_columns_fill_fixed_width() {
        let inner = SETTINGS_WIDTH - FORM_MARGIN * 2.0;
        // FORM_MARGIN is 0 now (content aligns with the other pages), so the
        // inner width equals the fixed window width.
        assert!((inner - 520.0).abs() < 1e-3);

        // Short labels (English/Russian): fields get the wide remainder.
        let (l, f) = column_widths(inner, 200.0);
        assert_eq!(l, 200.0);
        assert!((l + LABEL_FIELD_GAP + f - inner).abs() < 1e-3);

        // Long-word languages (Italian/Kazakh): label column grows, field
        // column shrinks, total still exactly the 520-px window.
        let (l2, f2) = column_widths(inner, 320.0);
        assert_eq!(l2, 320.0);
        assert!(f2 < f);
        assert!((l2 + LABEL_FIELD_GAP + f2 - inner).abs() < 1e-3);

        // Absurd labels are truncated instead of collapsing the field column.
        let (l3, f3) = column_widths(inner, 900.0);
        assert_eq!(f3, MIN_FIELD_W);
        assert!((l3 + LABEL_FIELD_GAP + f3 - inner).abs() < 1e-3);
    }

    /// The measured label list covers every form row (service + 22 keys).
    /// The settings page carries the shared page styling: pane-tone
    /// backdrop and bordered group cards with headings (user request
    /// 26.12.2026: «в настройки тоже примени такое оформление … логические
    /// группы»).
    #[test]
    fn settings_page_tabs_and_rows() {
        // Renders translated labels against the GLOBAL language; serialize
        // with the language-mutating tests (parallel-run flake).
        let _lang = crate::ui::lang_test_guard();
        // No measure_guard here: `SettingsApp::new` takes the guard itself
        // for its headless measure pass (non-reentrant mutex — taking it in
        // the test deadlocks the run).
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = SettingsApp::new(shared);
        app.page_mode = true;
        let ctx = egui::Context::default();
        // Tall viewport: egui culls shapes below the scroll fold, so a short
        // frame would miss the lower tab content.
        let size = egui::vec2(1000.0, 2400.0);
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
        let texts = |out: &egui::FullOutput| -> Vec<String> {
            let mut v = Vec::new();
            fn walk(shape: &egui::Shape, v: &mut Vec<String>) {
                match shape {
                    egui::epaint::Shape::Text(t) => v.push(t.galley.text().to_string()),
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
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        // Borderless tab card (user decision 27.12.2026): the pane is a
        // fill-only card in the distinct tab-pane tone with all four corners
        // rounded; its top edge is re-squared under the tab row by a seam
        // patch (user reports 29.12.2026: rounded top-right corner wanted,
        // but no torn notch under the tabs).
        let pane_cr = crate::ui::widgets::tab_pane_corner_radius();
        let pane_fill = if ctx.global_style().visuals.dark_mode {
            egui::Color32::from_rgb(0x22, 0x26, 0x2A)
        } else {
            egui::Color32::from_rgb(0xF4, 0xF5, 0xF7)
        };
        let pane = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.fill == pane_fill
                    && r.stroke.width == 0.0
                    && r.corner_radius == pane_cr
                    && r.rect.height() > crate::ui::widgets::TAB_H + crate::ui::widgets::CORNER_R
            }
            _ => false,
        });
        assert!(pane, "tab pane fill card missing");
        // The four groups live as tabs (user request 01.01.2027: the theme
        // moved out of «Interface» into its own tab).
        let t = texts(&out);
        for key in ["Engine", "Torrents", "Interface", "Theme"] {
            assert!(t.iter().any(|x| x == &i18n::tr(key)), "tab {key} missing");
        }
        // No Cancel button any more (user request 26.12.2026).
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Cancel")),
            "cancel button must be gone"
        );
        // Default tab shows the engine rows, not the torrent ones.
        assert!(
            t.iter().any(|x| x == &i18n::tr("Systemd service name:")),
            "engine rows missing on the default tab"
        );
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Seeding port:")),
            "torrent rows must not show on the engine tab"
        );
        // Fields stay moderate-width: no text-edit fill wider than the cap
        // (user request 26.12.2026: «не надо так растягивать поля»).
        let field_bg = ctx.global_style().visuals.extreme_bg_color;
        let widest = |out: &egui::FullOutput| -> f32 {
            out.shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Rect(r) => {
                        if r.fill == field_bg && r.rect.width() > 60.0 {
                            Some(r.rect.width())
                        } else {
                            None
                        }
                    }
                    _ => None,
                })
                .fold(0.0, f32::max)
        };
        let w0 = widest(&out);
        assert!(w0 > 60.0, "engine tab must show a field");
        assert!(
            w0 <= FIELD_MAX_W + 2.0,
            "engine tab field stretched to {w0} (cap {FIELD_MAX_W})"
        );
        // Tab 1 is the interface tab (order Engine/Interface/Theme/Torrents).
        app.settings_tab = TAB_INTERFACE;
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let w2 = widest(&out);
        assert!(w2 > 60.0, "interface tab must show a field");
        assert!(
            w2 <= FIELD_MAX_W + 2.0,
            "interface tab field stretched to {w2} (cap {FIELD_MAX_W})"
        );
        let t = texts(&out);
        assert!(
            t.iter().any(|x| x == &i18n::tr("Tray icon style:")),
            "interface rows missing on tab {TAB_INTERFACE}"
        );
        // The theme lives on its own tab now: neither the picker nor the
        // editor nor the theme toolbar buttons belong on «Interface».
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Color theme:")),
            "theme picker must not show on the interface tab"
        );
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Edit theme colors")),
            "theme editor must not show on the interface tab"
        );
        // Toolbar captions wrap onto several lines, so the negative check
        // runs against the line-joined text (a wrap only splits at spaces).
        let joined = t.join(" ");
        assert!(
            !joined.contains(&i18n::tr("Save theme")),
            "theme toolbar buttons must not show on the interface tab"
        );
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Seeding port:")),
            "torrent rows must not show on the interface tab"
        );
        // Tab 2 is the theme tab: picker, collapsed editor and the toolbar
        // action buttons (user request 01.01.2027: «кнопки разместим в тулбаре»).
        app.settings_tab = TAB_THEME;
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let t = texts(&out);
        assert!(
            t.iter().any(|x| x == &i18n::tr("Color theme:")),
            "theme picker missing on the theme tab"
        );
        assert!(
            t.iter().any(|x| x == &i18n::tr("Edit theme colors")),
            "collapsed theme editor control missing"
        );
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Page")),
            "theme token rows must stay collapsed by default"
        );
        // Toolbar action buttons (user request 01.01.2027: «кнопки разместим в
        // тулбаре»). Captions wrap onto several lines — check the joined text.
        let joined = t.join(" ");
        for key in [
            "Create from current",
            "Save theme",
            "Reload",
            "Import KDE…",
            "Delete",
        ] {
            assert!(
                joined.contains(&i18n::tr(key)),
                "theme toolbar button {key} missing on the theme tab"
            );
        }
        app.theme_editor.expanded = true;
        // Fresh context: the previous frames registered the header as closed,
        // and `default_open` intentionally does not fight an existing memory.
        let expanded_ctx = egui::Context::default();
        let mut out = expanded_ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let t = texts(&out);
        for key in ["Surfaces", "Page"] {
            assert!(
                t.iter().any(|x| x == &i18n::tr(key)),
                "expanded theme editor is missing group {key}"
            );
        }
        // The remaining groups are inside the editor's 260px scroll area; their
        // existence and token coverage are pinned by `theme_stem_and_token_groups_are_sane`.
        app.theme_editor.expanded = false;
        // Tab 3 is the torrents tab now.
        app.settings_tab = TAB_TORRENTS;
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let t = texts(&out);
        assert!(
            t.iter().any(|x| x == &i18n::tr("Seeding port:")),
            "torrent rows missing on tab {TAB_TORRENTS}"
        );
    }

    /// Theme deletion asks for confirmation first (user decision
    /// 01.01.2027): the toolbar button only arms the inline prompt, the
    /// file is removed only by the confirmed «Delete», and Cancel keeps it.
    #[test]
    fn theme_delete_requires_confirmation() {
        let _lang = crate::ui::lang_test_guard();
        let root = std::env::temp_dir().join(format!(
            "basalt-manager-theme-confirm-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("themes");
        let _guard = crate::theme::set_test_themes_dir(Some(dir.clone()));
        std::fs::create_dir_all(&dir).unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = SettingsApp::new(shared);
        app.page_mode = true;
        app.settings_tab = TAB_THEME;

        // A user theme becomes the selected one (draft and editor together,
        // like the picker row does).
        let tokens = crate::theme::ThemeTokens::basalt_dark(crate::theme::Rgb(139, 92, 246));
        let theme =
            crate::theme::catalog::create_user_theme("confirm-demo", "Confirm demo", &tokens)
                .unwrap();
        let file = dir.join("confirm-demo.colors");
        assert!(file.is_file());
        app.draft.theme = theme.id.clone();
        app.theme_editor
            .load_selected(&app.shared, &app.draft.theme);
        assert!(app.theme_editor.confirm_delete.is_none());

        // Nothing armed: a confirm click is a no-op, the file stays.
        app.theme_editor
            .confirm_delete_selected(&app.shared, &mut app.draft);
        assert!(file.is_file(), "unarmed confirm must not delete");

        // Arming (the toolbar «Delete» path) shows the prompt but keeps the
        // file; the prompt text renders inside the theme tab.
        app.theme_editor.request_delete();
        assert_eq!(
            app.theme_editor.confirm_delete.as_deref(),
            Some("Confirm demo")
        );
        assert!(file.is_file(), "arming must not delete the file");
        let ctx = egui::Context::default();
        let size = egui::vec2(1000.0, 1600.0);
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
        let texts = |out: &egui::FullOutput| -> Vec<String> {
            let mut v = Vec::new();
            fn walk(shape: &egui::Shape, v: &mut Vec<String>) {
                match shape {
                    egui::epaint::Shape::Text(t) => v.push(t.galley.text().to_string()),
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
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let expected = i18n::tr_f(
            "Delete the theme {name}? Its .colors file will be removed.",
            &[("name", "Confirm demo")],
        );
        assert!(
            texts(&out).iter().any(|x| x == &expected),
            "armed deletion prompt missing"
        );

        // Cancel disarms and keeps the file.
        app.theme_editor.cancel_delete();
        assert!(app.theme_editor.confirm_delete.is_none());
        assert!(file.is_file(), "cancel must keep the file");

        // Armed again, the confirm click removes the file and falls back to
        // the system theme.
        app.theme_editor.request_delete();
        app.theme_editor
            .confirm_delete_selected(&app.shared, &mut app.draft);
        assert!(!file.exists(), "confirmed delete must remove the file");
        assert_eq!(app.draft.theme, crate::theme::THEME_SYSTEM);
        assert!(app.theme_editor.confirm_delete.is_none());

        drop(_guard);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn row_labels_match_form_rows() {
        assert_eq!(row_labels().len(), 24);
    }
}
