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

/// Kind of a theme-editor status message; drives its colour and whether it
/// auto-hides (user request 01.01.2027: the old `message.take()` rendered the
/// status for a single frame, so «Theme saved» was never readable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThemeMessageKind {
    Info,
    Success,
    Error,
}

/// A theme-editor status line with the moment it was set.
struct ThemeMessage {
    text: String,
    kind: ThemeMessageKind,
    shown_at: std::time::Instant,
}

/// Lifetime of Info/Success messages; Error stays until the next theme
/// action replaces it.
const THEME_MESSAGE_SECS: f64 = 4.0;

/// Local state of the theme editor in the Settings → Theme tab. A theme is a
/// real KDE scheme (user decision 01.01.2027: «в теме KDE нет таких параметров
/// — не надо изобретать новые цвета параметров»), so the editor holds the
/// selected user theme's `KdeScheme` and edits its standard KDE roles; every
/// other application color is derived from them by `crate::theme::kde::
/// resolve`. The selected theme is previewed live in this process; only the
/// normal Settings Save commits `config.theme`, while «Save theme» writes the
/// edited `.colors` file. Deletion goes through the toolbar and a modal
/// confirmation owned by `SettingsApp`.
/// Which entry of the editor's vertical menu is selected (user request
/// 02.01.2027: the theme editor becomes a three-column workspace —
/// menu → role list → live preview).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ThemeMenuView {
    /// Curated key roles across all KDE sections (KDE «Common Colors»).
    Common,
    /// One KDE section (index into [`theme_kde_roles`]).
    Section(usize),
    /// Every role that differs from the saved file.
    Modified,
}

/// Curated «common colors» shown under the menu's first entry (the KDE color
/// editor's «Common Colors» idea): the roles a user touches first when
/// re-skinning a whole scheme.
const THEME_COMMON_ROLES: [(&str, &str); 9] = [
    ("Colors:Window", "BackgroundNormal"),
    ("Colors:Window", "ForegroundNormal"),
    ("Colors:View", "BackgroundNormal"),
    ("Colors:Button", "BackgroundNormal"),
    ("Colors:Selection", "BackgroundNormal"),
    ("Colors:Selection", "ForegroundNormal"),
    ("Colors:Header", "BackgroundNormal"),
    ("Colors:Tooltip", "BackgroundNormal"),
    ("WM", "activeBlend"),
];

/// Translated label of a KDE role (falls back to the section/key).
fn theme_role_label(section: &str, key: &str) -> &'static str {
    theme_kde_roles()
        .iter()
        .flat_map(|(_, roles)| roles.iter())
        .find(|(s, k, _)| *s == section && *k == key)
        .map(|(_, _, l)| *l)
        .unwrap_or("")
}

/// The common-colors roles as `(section, key, label)`.
fn theme_common_roles() -> Vec<(&'static str, &'static str, &'static str)> {
    THEME_COMMON_ROLES
        .iter()
        .map(|(s, k)| (*s, *k, theme_role_label(s, k)))
        .collect()
}

struct ThemeEditorState {
    catalog: Vec<crate::theme::catalog::ThemeEntry>,
    selected: Option<crate::theme::Theme>,
    /// The editable KDE scheme of the selected user theme.
    scheme: Option<crate::theme::kde::KdeScheme>,
    /// The scheme as loaded/saved — the baseline for the modified counter and
    /// the per-role / all resets.
    saved_scheme: Option<crate::theme::kde::KdeScheme>,
    /// Tokens resolved from `scheme` (live preview); recomputed on every edit.
    tokens: Option<crate::theme::ThemeTokens>,
    /// Selected vertical-menu entry.
    view: ThemeMenuView,
    /// Search string; non-empty searches every section.
    search: String,
    /// Whether the live-preview column is shown; `None` = auto (open on wide
    /// windows, collapsed on narrow), `Some` = the user's explicit toggle.
    preview_open: Option<bool>,
    /// Whether the secondary «full sample» demo block is expanded.
    preview_full: bool,
    /// The role whose swatch picker popup is open (`"Section/Key"`).
    picker_open: Option<String>,
    /// The role whose row the pointer hovers this frame (drives the inverse
    /// preview highlight).
    role_hover_id: Option<String>,
    /// Per-section collapse state of the search result groups.
    search_folded: Vec<bool>,
    /// The search string the fold state was last auto-expanded for.
    fold_query: String,
    /// The hex field being edited (`"Section/Key"` + typed buffer): partial
    /// input is kept while focused instead of being overwritten every frame.
    hex_edit: Option<(String, String)>,
    /// Pending modal name prompt answer channel (create / rename), owned by
    /// `SettingsApp` and drained on a later frame.
    theme_name_rx: Option<std::sync::mpsc::Receiver<Option<String>>>,
    theme_name_pending: Option<ThemeNamePrompt>,
    /// Content key of the last preview installed into the UI context this
    /// frame (`(theme id, tokens)`): [`Self::install_preview_now`] is called
    /// every frame while the tab is on screen and must be a no-op unless the
    /// preview actually changed.
    preview_key: Option<(String, crate::theme::ThemeTokens)>,
    /// Keyboard cursor over the theme combo entries while its popup is open.
    theme_combo_kbd: Option<usize>,
    /// The cursor index the popup list was scrolled to on the previous frame:
    /// the list follows the cursor (`Ui::scroll_to_rect`) only on the frame
    /// the cursor changed or the list re-opened, so mouse-wheel scrolling is
    /// never fought over.
    theme_combo_kbd_shown: Option<usize>,
    /// Keyboard cursor over the theme editor role list rows (arrows move it,
    /// the list scrolls to follow) and whether the pointer was over the list
    /// on the previous frame (the arrow gate).
    role_kbd: Option<usize>,
    role_hover: bool,
    /// Role id waiting for its hex field to take focus (Space/Enter on the
    /// cursor row), consumed by the row render.
    role_activate: Option<String>,
    /// Whether the theme combo popup was open on the previous frame: the
    /// arrow-key gate is «popup open OR the combo button has keyboard
    /// focus», and the previous frame's open state is the only way to know
    /// it before `show_ui` runs.
    theme_combo_open: bool,
    /// Live «try-on» preview theme while the pointer (or the keyboard
    /// cursor) hovers a theme combo entry: hovering previews without
    /// selecting; leaving reverts to the selected theme.
    hover_preview: Option<crate::theme::Theme>,
    message: Option<ThemeMessage>,
}

/// Which modal name prompt is waiting for its answer (user request
/// 01.01.2027: the theme name is asked in a modal window, not a form field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThemeNamePrompt {
    Create,
    Rename,
}

impl Default for ThemeEditorState {
    fn default() -> Self {
        Self {
            catalog: Vec::new(),
            selected: None,
            scheme: None,
            saved_scheme: None,
            tokens: None,
            view: ThemeMenuView::Common,
            search: String::new(),
            preview_open: None,
            preview_full: false,
            picker_open: None,
            role_hover_id: None,
            search_folded: Vec::new(),
            fold_query: String::new(),
            hex_edit: None,
            theme_name_rx: None,
            theme_name_pending: None,
            preview_key: None,
            theme_combo_kbd: None,
            theme_combo_kbd_shown: None,
            role_kbd: None,
            role_hover: false,
            role_activate: None,
            theme_combo_open: false,
            hover_preview: None,
            message: None,
        }
    }
}

impl ThemeEditorState {
    fn ensure_for(&mut self, shared: &super::Shared, draft: &mut Config) {
        if self.catalog.is_empty() {
            self.catalog = crate::theme::catalog::list();
        }
        let selected_id = draft.theme.clone();
        if self
            .selected
            .as_ref()
            .map(|t| t.id.as_str())
            .is_some_and(|id| id != selected_id)
        {
            self.load_selected(shared, &selected_id);
        }
        if self.selected.is_none() {
            self.load_selected(shared, &selected_id);
        }
        // A selected theme whose file vanished (deleted/cleaned outside the
        // app) must not keep the form stuck on a broken id with the orange
        // «cannot read …» line (user report 01.01.2027: «зачем эта надпись
        // тут появляется»): fall back to the system theme quietly and say so
        // with a short info message. Corrupt-but-present files keep their
        // diagnostic warning.
        let stale = self
            .selected
            .as_ref()
            .is_some_and(|t| t.warning.is_some() && theme_file_missing(&t.id));
        if stale {
            draft.theme = crate::theme::THEME_SYSTEM.to_string();
            self.load_selected(shared, &draft.theme);
            self.set_message(
                ThemeMessageKind::Info,
                i18n::tr("Selected theme is missing — fallback theme enabled."),
            );
        }
    }

    fn load_selected(&mut self, shared: &super::Shared, selected_id: &str) {
        let theme = super::theme::resolve_configured(selected_id);
        // A user theme edits its KDE scheme directly; drop any legacy
        // `[Basalt:Palette]` extension so it never comes back on save.
        let mut scheme = theme.scheme.clone().unwrap_or_default();
        scheme.remove_section("Basalt:Palette");
        self.saved_scheme = Some(scheme.clone());
        self.scheme = Some(scheme);
        // The preview tokens are the fully resolved theme (a ready-made KDE
        // scheme may carry the global accent override); role edits below
        // recompute them from the scheme via [`Self::refresh_tokens`].
        self.tokens = Some(theme.tokens);
        self.selected = Some(theme);
        self.hex_edit = None;
        self.preview(shared);
    }

    /// Re-derive the preview tokens from the edited scheme.
    fn refresh_tokens(&mut self) {
        self.tokens = self.scheme.as_ref().map(crate::theme::kde::resolve);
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

    /// Apply the live preview to the UI context IN THE SAME FRAME (user
    /// request 02.01.2027: «при выборе темы и акцента я должен сразу видеть,
    /// как изменится облик приложения»). The host `theme::sync` would apply
    /// it one logic tick later; installing here makes the choice visible
    /// immediately. Guarded by [`Self::preview_key`]: called every frame
    /// while the theme tab is on screen, it is a no-op unless the preview
    /// content changed.
    fn install_preview_now(&mut self, ui: &mut Ui) {
        // While a theme combo entry is hovered (mouse or keyboard cursor)
        // the try-on theme is the preview base; otherwise the selected one.
        let (base_id, tokens) = match self.hover_preview.as_ref() {
            Some(hover) => (hover.id.clone(), hover.tokens),
            None => {
                let Some(base) = self.selected.as_ref() else {
                    return;
                };
                let Some(tokens) = self.tokens else {
                    return;
                };
                (base.id.clone(), tokens)
            }
        };
        let key = (base_id, tokens);
        if self.preview_key.as_ref() == Some(&key) {
            return;
        }
        self.preview_key = Some(key);
        let preview = match self.hover_preview.clone() {
            Some(hover) => hover,
            None => {
                let Some(base) = self.selected.as_ref() else {
                    return;
                };
                let mut preview = base.clone();
                preview.tokens = tokens;
                preview
            }
        };
        super::theme::install(ui.ctx(), &preview);
        ui.ctx().request_repaint();
    }

    fn set_message(&mut self, kind: ThemeMessageKind, text: String) {
        self.message = Some(ThemeMessage {
            text,
            kind,
            shown_at: std::time::Instant::now(),
        });
    }

    /// Whether the status line should render this frame.
    fn message_visible(&self) -> bool {
        match &self.message {
            None => false,
            Some(m) => {
                m.kind == ThemeMessageKind::Error
                    || m.shown_at.elapsed().as_secs_f64() < THEME_MESSAGE_SECS
            }
        }
    }

    fn editable(&self) -> bool {
        self.selected
            .as_ref()
            .map(|t| t.editable())
            .unwrap_or(false)
    }

    /// Number of KDE roles differing from the saved file (card header counter).
    fn modified_count(&self) -> usize {
        let (Some(cur), Some(saved)) = (self.scheme.as_ref(), self.saved_scheme.as_ref()) else {
            return 0;
        };
        theme_kde_roles()
            .iter()
            .flat_map(|(_, roles)| roles.iter())
            .filter(|(section, key, _)| {
                cur.get_rgb(section, key) != saved.get_rgb(section, key)
            })
            .count()
    }

    /// Restore one KDE role to its saved value.
    fn reset_role(&mut self, shared: &super::Shared, section: &str, key: &str) {
        let Some(saved) = self.saved_scheme.clone() else {
            return;
        };
        if let Some(cur) = self.scheme.as_mut() {
            match saved.get_rgb(section, key) {
                Some(value) => cur.set(section, key, value.to_string()),
                None => cur.remove_value(section, key),
            }
            self.refresh_tokens();
            self.preview(shared);
        }
    }

    /// Restore every role to the saved file (card header «Revert changes»).
    fn revert_all(&mut self, shared: &super::Shared) {
        if let Some(saved) = self.saved_scheme.clone() {
            self.scheme = Some(saved);
            self.hex_edit = None;
            self.refresh_tokens();
            self.preview(shared);
        }
    }

    fn save_theme(&mut self, shared: &super::Shared) -> bool {
        let Some((theme, scheme)) = self.selected.as_ref().zip(self.scheme.as_ref()) else {
            return false;
        };
        match crate::theme::catalog::save_user_scheme(theme, scheme) {
            Ok(path) => {
                super::theme::invalidate();
                let id = theme.id.clone();
                self.set_message(
                    ThemeMessageKind::Success,
                    i18n::tr_f("Theme saved: {path}", &[("path", &path.to_string_lossy())]),
                );
                self.load_selected(shared, &id);
                true
            }
            Err(error) => {
                self.set_message(ThemeMessageKind::Error, error);
                false
            }
        }
    }

    /// Create a user theme from the currently previewed colors under `name`.
    /// The name comes from the modal prompt (user request 01.01.2027: «имя
    /// новой темы не надо, должно появлятся модальное окно»).
    fn create_named(&mut self, shared: &super::Shared, draft: &mut Config, name: &str) {
        let Some(tokens) = self.tokens else {
            return;
        };
        let stem = theme_stem(name);
        match crate::theme::catalog::create_user_theme(&stem, name, &tokens) {
            Ok(theme) => {
                self.catalog = crate::theme::catalog::list();
                draft.theme = theme.id.clone();
                // Load the fresh theme so its scheme/tokens become the edit
                // baseline (instead of hand-copying the source tokens).
                self.load_selected(shared, &theme.id);
                self.set_message(ThemeMessageKind::Success, i18n::tr("Theme created."));
            }
            Err(error) => self.set_message(ThemeMessageKind::Error, error),
        }
    }

    /// Rename the selected user theme. The display name lives in the file's
    /// `General/Name`; the file stem (and the theme id) stays put.
    fn rename_theme(&mut self, shared: &super::Shared, name: &str) {
        let Some(theme) = self.selected.clone() else {
            return;
        };
        let Some(scheme) = self.scheme.clone() else {
            return;
        };
        let mut renamed = theme;
        renamed.name = name.to_string();
        match crate::theme::catalog::save_user_scheme(&renamed, &scheme) {
            Ok(_) => {
                self.catalog = crate::theme::catalog::list();
                super::theme::invalidate();
                let id = renamed.id.clone();
                self.load_selected(shared, &id);
                self.set_message(ThemeMessageKind::Success, i18n::tr("Theme renamed."));
            }
            Err(error) => self.set_message(ThemeMessageKind::Error, error),
        }
    }

    /// Open the modal name prompt for creating a user theme.
    fn request_theme_create(&mut self, shared: &super::Shared) {
        if self.theme_name_rx.is_some() {
            return;
        }
        let shared = shared.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let answer = super::install::ask_text(
                &shared,
                &i18n::tr("New theme"),
                &i18n::tr("Theme name:"),
                &i18n::tr("My theme"),
            );
            let _ = tx.send(answer);
        });
        self.theme_name_pending = Some(ThemeNamePrompt::Create);
        self.theme_name_rx = Some(rx);
    }

    /// Open the modal name prompt pre-filled with the current theme name.
    fn request_theme_rename(&mut self, shared: &super::Shared) {
        if self.theme_name_rx.is_some() {
            return;
        }
        let Some(name) = self.selected.as_ref().map(|t| t.name.clone()) else {
            return;
        };
        let shared = shared.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let answer = super::install::ask_text(
                &shared,
                &i18n::tr("Rename theme"),
                &i18n::tr("New name:"),
                &name,
            );
            let _ = tx.send(answer);
        });
        self.theme_name_pending = Some(ThemeNamePrompt::Rename);
        self.theme_name_rx = Some(rx);
    }

    /// Apply (or drop) the modal name-prompt answer on a later frame.
    fn drain_theme_name(&mut self, shared: &super::Shared, draft: &mut Config) {
        let Some(rx) = self.theme_name_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Some(name)) => {
                let name = name.trim().to_string();
                let pending = self.theme_name_pending.take();
                // An empty name cancels instead of creating «»-themed files.
                if !name.is_empty() {
                    match pending {
                        Some(ThemeNamePrompt::Create) => {
                            self.create_named(shared, draft, &name);
                        }
                        Some(ThemeNamePrompt::Rename) => {
                            self.rename_theme(shared, &name);
                        }
                        None => {}
                    }
                }
            }
            Ok(_) => self.theme_name_pending = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => self.theme_name_rx = Some(rx),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.theme_name_pending = None,
        }
    }

    /// Re-preview the selected theme under the draft accent source (the
    /// config row changes live before «Save» commits them).
    fn refresh_accent(
        &mut self,
        shared: &super::Shared,
        mode: &str,
        custom: Option<crate::theme::Rgb>,
    ) {
        let Some(base) = self.selected.as_ref() else {
            return;
        };
        let mut tokens = self.tokens.unwrap_or(base.tokens);
        match mode {
            "custom" => {
                if let Some(a) = custom {
                    crate::theme::apply_accent_override(&mut tokens, a);
                }
            }
            "theme" => {
                // The scheme's own accent: recompute from the (possibly
                // edited) scheme instead of keeping the committed override.
                if let Some(scheme) = self.scheme.as_ref() {
                    tokens = crate::theme::kde::resolve(scheme);
                }
            }
            _ => {
                // «auto» = the system accent currently in use (user decision
                // 02.01.2027), applied on top of any theme.
                if let Some(a) =
                    crate::config::detect_accent_color().map(|a| crate::theme::Rgb(a[0], a[1], a[2]))
                {
                    crate::theme::apply_accent_override(&mut tokens, a);
                }
            }
        }
        self.tokens = Some(tokens);
        if let Some(theme) = self.selected.as_mut() {
            theme.tokens = tokens;
        }
        self.preview(shared);
    }

    fn reload(&mut self, shared: &super::Shared, selected_id: &str) {
        self.catalog = crate::theme::catalog::list();
        self.load_selected(shared, selected_id);
        self.set_message(ThemeMessageKind::Info, i18n::tr("Theme catalog reloaded."));
    }

    /// Delete a confirmed user theme. The theme is captured by the caller
    /// (the modal dialog runs on its own thread), so a failed delete never
    /// leaves stale armed state and switching themes mid-dialog is safe.
    fn delete_theme(&mut self, shared: &super::Shared, draft: &mut Config, theme: &crate::theme::Theme) {
        match crate::theme::catalog::delete_user_theme(theme) {
            Ok(()) => {
                self.catalog = crate::theme::catalog::list();
                if draft.theme == theme.id {
                    draft.theme = crate::theme::THEME_SYSTEM.to_string();
                    self.load_selected(shared, crate::theme::THEME_SYSTEM);
                }
                self.set_message(ThemeMessageKind::Success, i18n::tr("Theme deleted."));
            }
            Err(error) => self.set_message(ThemeMessageKind::Error, error),
        }
    }
}

/// True when a theme id points at a file that is no longer on disk (the id
/// went stale after the file was deleted outside the app).
fn theme_file_missing(id: &str) -> bool {
    if let Some(stem) = id.strip_prefix("user:") {
        !crate::theme::themes_dir()
            .join(format!("{stem}.colors"))
            .exists()
    } else if let Some(path) = id.strip_prefix("kde:") {
        !std::path::Path::new(path).exists()
    } else {
        false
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
    /// Pending modal delete confirmation: the answer channel plus the theme
    /// captured when the dialog was requested (user request 01.01.2027:
    /// deletion asks through the app's modal confirm dialog, not an inline
    /// panel).
    theme_delete_rx: Option<std::sync::mpsc::Receiver<Option<bool>>>,
    theme_delete_pending: Option<crate::theme::Theme>,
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
            theme_delete_rx: None,
            theme_delete_pending: None,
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

    /// Request the modal deletion confirmation for the selected user theme
    /// (user decision 01.01.2027: «подтверждение модальным диалогом»). The
    /// question runs on its own thread through the app's standard confirm
    /// dialog; the answer arrives over `theme_delete_rx` and is applied by
    /// [`Self::drain_theme_delete`] on a later frame. While a request is open
    /// the toolbar button stays disabled.
    fn request_theme_delete(&mut self) {
        if self.theme_delete_rx.is_some() {
            return;
        }
        let Some(theme) = self.theme_editor.selected.clone() else {
            return;
        };
        let shared = self.shared.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let title = i18n::tr("Delete theme");
        let text = i18n::tr_f(
            "Delete the theme {name}? Its .colors file will be removed.",
            &[("name", &theme.name)],
        );
        std::thread::spawn(move || {
            let answer = super::install::ask_confirm(
                &shared,
                &title,
                &text,
                None,
                &i18n::tr("Delete"),
                &i18n::tr("Cancel"),
            );
            let _ = tx.send(answer);
        });
        self.theme_delete_pending = Some(theme);
        self.theme_delete_rx = Some(rx);
    }

    /// Apply (or drop) the modal delete answer. Non-blocking: the receiver is
    /// kept alive while the dialog is still open.
    fn drain_theme_delete(&mut self) {
        let Some(rx) = self.theme_delete_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Some(true)) => {
                if let Some(theme) = self.theme_delete_pending.take() {
                    self.theme_editor
                        .delete_theme(&self.shared, &mut self.draft, &theme);
                }
            }
            Ok(_) => self.theme_delete_pending = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => self.theme_delete_rx = Some(rx),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.theme_delete_pending = None,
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
                                // Load the imported theme so its scheme becomes
                                // the edit baseline.
                                editor.load_selected(&shared, &theme.id);
                                editor.set_message(
                                    ThemeMessageKind::Info,
                                    i18n::tr("KDE theme imported."),
                                );
                            }
                            Err(error) => {
                                editor.set_message(ThemeMessageKind::Error, error)
                            }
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
        self.drain_theme_delete();
        self.theme_editor.drain_theme_name(&self.shared, &mut self.draft);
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
                self.theme_editor.ensure_for(&self.shared, &mut self.draft);
                let editable = self
                    .theme_editor
                    .selected
                    .as_ref()
                    .map(|t| t.editable())
                    .unwrap_or(false);
                // Only one modal prompt at a time: while the delete
                // confirmation or a name prompt is open, the theme buttons
                // stay disabled.
                let modal_busy =
                    self.theme_delete_rx.is_some() || self.theme_editor.theme_name_rx.is_some();
                ui.separator();
                if crate::ui::widgets::tool_button(
                    ui,
                    VectorIcon::Plus,
                    &i18n::tr("Create from current"),
                    !modal_busy,
                )
                .on_hover_text(i18n::wrap_tip(
                    &i18n::tr(
                        "Create an editable user theme from the currently previewed colors.",
                    ),
                    50,
                ))
                .clicked()
                {
                    // The name is asked in a modal window (user request
                    // 01.01.2027), not in a form field.
                    self.theme_editor.request_theme_create(&self.shared);
                }
                if crate::ui::widgets::tool_button(
                    ui,
                    VectorIcon::Save,
                    &i18n::tr("Save theme"),
                    editable && !modal_busy,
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
                    VectorIcon::Pencil,
                    &i18n::tr("Rename theme"),
                    editable && !modal_busy,
                )
                .on_hover_text(i18n::wrap_tip(
                    &i18n::tr("Change the displayed name of the user theme."),
                    50,
                ))
                .clicked()
                {
                    self.theme_editor.request_theme_rename(&self.shared);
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
                    editable && !modal_busy,
                )
                .on_hover_text(i18n::wrap_tip(
                    &i18n::tr("Delete the selected user theme file."),
                    50,
                ))
                .clicked()
                {
                    // Modal confirmation first (user decision 01.01.2027:
                    // «подтверждение модальным диалогом»); the file is only
                    // removed when the dialog answers «Delete».
                    self.request_theme_delete();
                }
            }
        });
        if save_clicked {
            // Unsaved theme edits are written to their .colors file before
            // the settings are accepted (user decision 01.01.2027: the global
            // «Save» must not drop them). A failed write keeps the settings
            // open so the error stays readable in the editor card.
            if self.theme_editor.editable()
                && self.theme_editor.modified_count() > 0
                && !self.theme_editor.save_theme(&self.shared)
            {
                return false;
            }
            self.accept_settings();
            self.should_close = true;
            return true;
        }
        if wizard_clicked {
            // Original `_on_wizard_btn`: accept the settings first, close the
            // dialog, then open the setup wizard. Route through the opener so
            // legacy dialog hosts also open the wizard; an in-window main page
            // additionally observes `open_wizard_after` and navigates at once.
            // Theme edits ride along best-effort (the wizard leaves the page).
            if self.theme_editor.editable() && self.theme_editor.modified_count() > 0 {
                let _ = self.theme_editor.save_theme(&self.shared);
            }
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
                spec: crate::ui::prompt::PromptSpec::Password {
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

/// Editable KDE roles, grouped by the KDE section that owns them (user
/// decision 01.01.2027: the editor edits a real KDE scheme's roles — «в теме
/// KDE нет таких параметров» — not invented application tokens). Each entry is
/// `(section tab translation key, [(KDE section, KDE key, role label translation
/// key)])`; the labels fall back to English in unknown languages. Only the
/// roles [`crate::theme::kde::resolve`] actually reads are listed, so every
/// edit has a visible effect.
fn theme_kde_roles() -> &'static [(&'static str, &'static [(&'static str, &'static str, &'static str)])]
{
    &[
        (
            "Window",
            &[
                ("Colors:Window", "BackgroundNormal", "Window background"),
                ("Colors:Window", "ForegroundNormal", "Window text"),
            ],
        ),
        (
            "View",
            &[
                ("Colors:View", "BackgroundNormal", "View background"),
                (
                    "Colors:View",
                    "BackgroundAlternate",
                    "View alternate background",
                ),
            ],
        ),
        (
            "Button",
            &[
                ("Colors:Button", "BackgroundNormal", "Button background"),
                ("Colors:Button", "ForegroundInactive", "Inactive text"),
                ("Colors:Button", "ForegroundActive", "Active text"),
                ("Colors:Button", "ForegroundLink", "Link"),
                ("Colors:Button", "ForegroundPositive", "Positive text"),
                ("Colors:Button", "ForegroundNegative", "Negative text"),
                ("Colors:Button", "ForegroundNeutral", "Neutral text"),
            ],
        ),
        (
            "Selection",
            &[
                (
                    "Colors:Selection",
                    "BackgroundNormal",
                    "Selection background",
                ),
                ("Colors:Selection", "ForegroundNormal", "Selection text"),
            ],
        ),
        (
            "Header",
            &[("Colors:Header", "BackgroundNormal", "Header background")],
        ),
        (
            "Tooltip",
            &[(
                "Colors:Tooltip",
                "BackgroundNormal",
                "Tooltip background",
            )],
        ),
        // The WM section owns the application window frame (user decision
        // 01.01.2027: «WM + Decoration по назначению»).
        (
            "WM",
            &[("WM", "activeBlend", "Window frame")],
        ),
    ]
}

/// Preset accent colors in the accent swatch popup (user request
/// 01.01.2027: the accent must be selectable by hand).
const THEME_ACCENT_PRESETS: [(u8, u8, u8); 8] = [
    (61, 174, 233),
    (35, 107, 209),
    (0, 150, 136),
    (76, 175, 80),
    (245, 158, 11),
    (251, 146, 60),
    (218, 68, 83),
    (139, 92, 246),
];

/// Quick-palette roles shown inside the swatch picker popup (user request
/// 01.01.2027): the theme's own main KDE roles as one-click swatches.
const THEME_QUICK_ROLES: [(&str, &str); 9] = [
    ("Colors:Window", "BackgroundNormal"),
    ("Colors:View", "BackgroundNormal"),
    ("Colors:View", "BackgroundAlternate"),
    ("Colors:Window", "ForegroundNormal"),
    ("Colors:Selection", "BackgroundNormal"),
    ("Colors:Button", "BackgroundNormal"),
    ("Colors:Button", "ForegroundPositive"),
    ("Colors:Button", "ForegroundNeutral"),
    ("Colors:Button", "ForegroundNegative"),
];

/// The Settings → Theme tab body (user request 01.01.2027: «нормально
/// оформи редактор темы»): theme picker, new-theme name, and the editor card
/// for user themes. Built-in/KDE themes are simply not editable (no status
/// line, no hint plate — user decision 01.01.2027: «только просмотр … она
/// вообще не нужна»). The action buttons (create / save / reload / import /
/// delete) live in the page toolbar — `render_toolbar_cells`.
fn render_theme_tab(
    ui: &mut Ui,
    editor: &mut ThemeEditorState,
    draft: &mut Config,
    shared: &super::Shared,
    _label_w: f32,
    _field_w: f32,
) {
    editor.ensure_for(shared, draft);
    render_theme_context_bar(ui, editor, draft, shared);
    // No status line / read-only plate (user decision 01.01.2027: «только
    // просмотр … она вообще не нужна»). Built-in/KDE themes are simply not
    // editable; the editor workspace only shows for user themes.
    if editor.editable() {
        render_theme_workspace(ui, editor, shared);
    }
    render_theme_message(ui, editor);
    // Same-frame preview application (theme pick, accent pick, toolbar
    // actions, stale-theme fallback all funnel through this one call).
    editor.install_preview_now(ui);
}

/// Compact theme context bar (user request 02.01.2027: the theme editor stops
/// being a «мешанина»): the theme picker and the accent picker sit on ONE
/// wrapped row instead of two full-width form rows. The try-on preview, the
/// keyboard cursor and the accent presets behave exactly as before.
fn render_theme_context_bar(
    ui: &mut Ui,
    editor: &mut ThemeEditorState,
    draft: &mut Config,
    shared: &super::Shared,
) {
    let old_id = draft.theme.clone();
    let selected_name = editor
        .selected
        .as_ref()
        .map(|t| t.name.clone())
        .unwrap_or_else(|| crate::theme::theme_label(&old_id));
    let mut picked: Option<String> = None;
    let mut accent_changed = false;
    let tokens = crate::ui::theme::current(ui).tokens;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.colored_label(tokens.strong_text, i18n::tr("Color theme:"));
        // Try-on preview while hovering or navigating with the keyboard
        // (user request 02.01.2027): egui's ComboBox has no built-in arrow
        // navigation, so the entries implement it here; hovering previews
        // without selecting, click/Enter commits.
        let entries: Vec<(String, String)> = editor
            .catalog
            .iter()
            .map(|e| (e.id.clone(), e.name.clone()))
            .collect();
        let len = entries.len();
        let button_id = ui.make_persistent_id("color_theme");
        let combo_focused = ui.memory(|m| m.focused() == Some(button_id));
        let arrows_active = editor.theme_combo_open || combo_focused;
        if arrows_active && ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
            editor.theme_combo_kbd = Some(combo_kbd_move(editor.theme_combo_kbd, 1, len));
        }
        if arrows_active && ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
            editor.theme_combo_kbd = Some(combo_kbd_move(editor.theme_combo_kbd, -1, len));
        }
        let mut mouse_hover: Option<String> = None;
        let kbd_changed =
            !editor.theme_combo_open || editor.theme_combo_kbd != editor.theme_combo_kbd_shown;
        let combo_ir = egui::ComboBox::from_id_salt("color_theme")
            .selected_text(selected_name)
            .width(300.0)
            .show_ui(ui, |ui| {
                // Tab / Shift+Tab stay FOCUS navigation; arrows move the cursor.
                for (idx, (id, name)) in entries.iter().enumerate() {
                    let resp = ui.selectable_value(&mut picked, Some(id.clone()), name);
                    if resp.hovered() {
                        mouse_hover = Some(id.clone());
                    }
                    if editor.theme_combo_kbd == Some(idx) && kbd_changed {
                        ui.scroll_to_rect(resp.rect, Some(egui::Align::Center));
                    }
                }
                editor.theme_combo_kbd_shown = editor.theme_combo_kbd;
                if ui.input(|i| {
                    i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space)
                }) {
                    if let Some(k) = editor.theme_combo_kbd {
                        if let Some((id, _)) = entries.get(k) {
                            picked = Some(id.clone());
                            egui::Popup::close_all(ui.ctx());
                        }
                    }
                }
            });
        let kbd_hover = editor
            .theme_combo_kbd
            .and_then(|k| entries.get(k).map(|e| e.0.clone()));
        let hovered = mouse_hover.or(kbd_hover);
        editor.theme_combo_open = combo_ir.inner.is_some();
        if !editor.theme_combo_open && !combo_focused {
            editor.theme_combo_kbd = None;
        }
        if editor.hover_preview.as_ref().map(|t| t.id.as_str()) != hovered.as_deref() {
            editor.hover_preview = hovered
                .as_deref()
                .map(|id| super::theme::resolve_configured(id));
            match &editor.hover_preview {
                Some(theme) => super::theme::set_preview(shared, Some(theme.clone())),
                None => editor.preview(shared),
            }
        }
        if let Some(id) = picked {
            draft.theme = id;
            editor.hover_preview = None;
            editor.load_selected(shared, &draft.theme);
        }
        ui.add_space(12.0);
        ui.colored_label(tokens.strong_text, i18n::tr("Accent color:"));
        let mut source = draft.theme_accent_source.clone();
        egui::ComboBox::from_id_salt("theme_accent_source")
            .selected_text(match source.as_str() {
                "theme" => i18n::tr("From theme"),
                "custom" => i18n::tr("Custom color"),
                _ => i18n::tr("System accent"),
            })
            .width(170.0)
            .show_ui(ui, |ui| {
                for (value, label) in [
                    ("auto", i18n::tr("System accent")),
                    ("theme", i18n::tr("From theme")),
                    ("custom", i18n::tr("Custom color")),
                ] {
                    if ui
                        .selectable_value(&mut source, value.to_string(), label)
                        .changed()
                    {
                        draft.theme_accent_source = source.clone();
                        accent_changed = true;
                    }
                }
            });
        // Swatch shows the EFFECTIVE accent.
        let current = accent_swatch_color(
            &draft.theme_accent_source,
            draft.theme_accent.as_deref(),
            editor.tokens.as_ref(),
        );
        let (srect, _) = ui.allocate_exact_size(egui::vec2(24.0, 20.0), egui::Sense::hover());
        let sresp = ui.interact(
            srect,
            ui.scope_id().with("theme_accent_swatch"),
            egui::Sense::click(),
        );
        ui.painter()
            .rect_filled(srect, egui::CornerRadius::same(4), c32(current));
        let popup_id = ui.scope_id().with("theme_accent_popup");
        egui::Popup::menu(&sresp)
            .id(popup_id)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(240.0);
                ui.spacing_mut().slider_width = 224.0;
                let mut picked_color = egui::Color32::from(current);
                if egui::color_picker::color_picker_color32(
                    ui,
                    &mut picked_color,
                    egui::color_picker::Alpha::Opaque,
                ) {
                    draft.theme_accent = Some(
                        crate::theme::Rgb(picked_color.r(), picked_color.g(), picked_color.b())
                            .to_hex(),
                    );
                    draft.theme_accent_source = "custom".to_string();
                    accent_changed = true;
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for preset in THEME_ACCENT_PRESETS {
                        let (prect, presp) = ui.allocate_exact_size(
                            egui::vec2(18.0, 18.0),
                            egui::Sense::click(),
                        );
                        ui.painter().rect_filled(
                            prect,
                            egui::CornerRadius::same(4),
                            egui::Color32::from_rgb(preset.0, preset.1, preset.2),
                        );
                        if presp.clicked() {
                            draft.theme_accent =
                                Some(crate::theme::Rgb(preset.0, preset.1, preset.2).to_hex());
                            draft.theme_accent_source = "custom".to_string();
                            accent_changed = true;
                        }
                    }
                });
            });
    });
    if let Some(warning) = editor.selected.as_ref().and_then(|t| t.warning.as_ref()) {
        ui.colored_label(
            tokens.warning,
            format!("{}: {warning}", i18n::tr("Theme fallback")),
        );
    }
    if accent_changed {
        let custom = draft
            .theme_accent
            .as_deref()
            .and_then(crate::theme::Rgb::from_hex);
        editor.refresh_accent(shared, &draft.theme_accent_source, custom);
    }
}

/// Concrete [`egui::Color32`] from a theme token (the `From` impl makes the
/// bare `.into()` ambiguous at generic `impl Into<Color32>` call sites).
fn c32(c: crate::theme::Rgb) -> egui::Color32 {
    c.into()
}

/// Readable text color on top of an arbitrary fill (for preview chips).
fn contrast(c: crate::theme::Rgb) -> crate::theme::Rgb {
    if c.is_light() {
        crate::theme::Rgb(20, 20, 20)
    } else {
        crate::theme::Rgb(255, 255, 255)
    }
}

/// Layout a galley for the demo panel. A module-level helper (not a closure
/// over `ui`) so the UI stays free for the allocations between galley calls.
fn demo_galley(ui: &Ui, font: &egui::FontId, text: String) -> std::sync::Arc<egui::Galley> {
    ui.ctx()
        .fonts_mut(|f| f.layout_no_wrap(text, font.clone(), egui::Color32::WHITE))
}

/// Keyboard cursor movement over the theme combo entries (egui's ComboBox
/// has no built-in arrow navigation): `None` starts at the first entry on
/// ArrowDown and at the last on ArrowUp; otherwise clamped stepping.
fn combo_kbd_move(kbd: Option<usize>, dir: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    match kbd {
        None => {
            if dir >= 0 {
                0
            } else {
                len - 1
            }
        }
        Some(i) => (i as i32 + dir).clamp(0, len as i32 - 1) as usize,
    }
}

/// The color the accent swatch shows: the saved custom color in `custom`
/// mode, otherwise the effective accent of the live preview tokens (the
/// applied accent of the selected theme with the accent mode applied —
/// system accent for `System`, kdeglobals for a ready-made KDE scheme in
/// `auto`, the scheme's own otherwise). The violet fallback only applies
/// when nothing is known yet.
fn accent_swatch_color(
    mode: &str,
    draft_hex: Option<&str>,
    tokens: Option<&crate::theme::ThemeTokens>,
) -> crate::theme::Rgb {
    if mode == "custom" {
        if let Some(hex) = draft_hex.and_then(crate::theme::Rgb::from_hex) {
            return hex;
        }
    }
    tokens
        .map(|t| t.accent)
        .unwrap_or(crate::theme::Rgb(139, 92, 246))
}

/// The editor workspace (user request 02.01.2027: «продумай ux/ui для редактора
/// тем … это не редактор, а сплошная мешанина»): a three-column layout —
/// vertical section menu → search + role list → collapsible live preview —
/// with natural heights (the page scrolls as a whole, no giant empty boxes).
fn render_theme_workspace(ui: &mut Ui, editor: &mut ThemeEditorState, shared: &super::Shared) {
    let frame = egui::Frame::new()
        .fill(crate::ui::widgets::page_fill(ui))
        .corner_radius(egui::CornerRadius::same(
            crate::ui::widgets::CORNER_R as u8,
        ))
        .inner_margin(egui::Margin::same(12));
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        render_theme_editor_header(ui, editor, shared);
        // The inverse-highlight source resets every frame; the role list
        // re-arms it while the pointer is over a row.
        editor.role_hover_id = None;
        let avail_w = ui.available_width();
        let wide = avail_w >= 980.0;
        // The live preview is on by default (the demo window must be visible);
        // the header toggle collapses it. On narrow windows it stacks below
        // the menu + list instead of forming a third column.
        let preview_open = editor.preview_open.unwrap_or(true);
        let gap = 12.0;
        let sidebar_w = 208.0;
        let preview_w = 380.0;
        let entries = theme_menu_entries(editor);
        if wide {
            let center_w = (avail_w - sidebar_w - gap - preview_w - gap).max(240.0);
            let row_h = theme_workspace_row_height(editor, entries.len(), preview_open);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    egui::vec2(sidebar_w, row_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| render_theme_menu(ui, editor, &entries),
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(center_w, row_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| render_theme_center(ui, editor, shared, center_w),
                );
                if preview_open {
                    ui.allocate_ui_with_layout(
                        egui::vec2(preview_w, row_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| render_theme_preview_column(ui, editor, shared, preview_w),
                    );
                }
            });
        } else {
            let center_w = (avail_w - sidebar_w - gap).max(200.0);
            let row_h = theme_workspace_row_height(editor, entries.len(), false);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    egui::vec2(sidebar_w, row_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| render_theme_menu(ui, editor, &entries),
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(center_w, row_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| render_theme_center(ui, editor, shared, center_w),
                );
            });
            if preview_open {
                ui.add_space(8.0);
                render_theme_preview_column(ui, editor, shared, avail_w);
            }
        }
    });
}

/// Analytic height of the workspace row: the tallest of menu / center /
/// preview, so side-by-side columns never overflow into each other.
fn theme_workspace_row_height(
    editor: &ThemeEditorState,
    menu_items: usize,
    preview_open: bool,
) -> f32 {
    let menu_h = menu_items as f32 * 30.0 + 8.0;
    let groups = theme_visible_groups(editor);
    let mut center_h = 26.0 + 6.0 + 20.0 + 6.0; // search + title
    for (idx, (_, roles)) in groups.iter().enumerate() {
        if !editor.search.trim().is_empty() {
            let _ = idx;
            center_h += 22.0;
        }
        center_h += roles.len() as f32 * 32.0;
    }
    center_h += 8.0;
    let preview_h = if preview_open {
        260.0 + if editor.preview_full { 120.0 } else { 24.0 }
    } else {
        0.0
    };
    menu_h.max(center_h).max(preview_h)
}

/// The vertical menu entries: `(label, view, role count, has-modified)`.
fn theme_menu_entries(
    editor: &ThemeEditorState,
) -> Vec<(String, ThemeMenuView, usize, bool)> {
    let mut out: Vec<(String, ThemeMenuView, usize, bool)> = Vec::new();
    let common = theme_common_roles();
    out.push((
        i18n::tr("Common colors"),
        ThemeMenuView::Common,
        common.len(),
        theme_roles_modified(editor, &common),
    ));
    for (i, (label, roles)) in theme_kde_roles().iter().enumerate() {
        out.push((
            i18n::tr(label),
            ThemeMenuView::Section(i),
            roles.len(),
            theme_roles_modified(editor, roles),
        ));
    }
    let total = editor.modified_count();
    if total > 0 {
        out.push((
            i18n::tr("Modified colors"),
            ThemeMenuView::Modified,
            total,
            true,
        ));
    }
    out
}

fn theme_roles_modified(
    editor: &ThemeEditorState,
    roles: &[(&'static str, &'static str, &'static str)],
) -> bool {
    let (Some(cur), Some(saved)) = (editor.scheme.as_ref(), editor.saved_scheme.as_ref()) else {
        return false;
    };
    roles
        .iter()
        .any(|(s, k, _)| cur.get_rgb(s, k) != saved.get_rgb(s, k))
}

fn theme_move_view(editor: &mut ThemeEditorState, dir: i32) {
    let entries = theme_menu_entries(editor);
    if entries.is_empty() {
        return;
    }
    let cur = entries
        .iter()
        .position(|e| e.1 == editor.view)
        .unwrap_or(0);
    let next = (cur as i32 + dir).clamp(0, entries.len() as i32 - 1) as usize;
    editor.view = entries[next].1;
    editor.role_kbd = None;
}

/// The vertical menu column: one Tab stop (the global focus outline makes it
/// visible), arrows switch the section, clicks select.
fn render_theme_menu(ui: &mut Ui, editor: &mut ThemeEditorState, entries: &[(String, ThemeMenuView, usize, bool)]) {
    let region_id = egui::Id::NULL.with("theme_menu_region");
    let rect = ui.available_rect_before_wrap();
    let resp = ui.interact(rect, region_id, egui::Sense::click());
    let focused = ui.memory(|m| m.focused() == Some(region_id));
    let hovered = resp.hovered();
    if focused || hovered {
        if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
            theme_move_view(editor, 1);
        }
        if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
            theme_move_view(editor, -1);
        }
    }
    let tokens = crate::ui::theme::current(ui).tokens;
    let clicked_pos = ui.input(|i| {
        if i.pointer.primary_clicked() {
            i.pointer.interact_pos()
        } else {
            None
        }
    });
    for (idx, (label, view, count, modified)) in entries.iter().enumerate() {
        let (rrect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 30.0),
            egui::Sense::hover(),
        );
        let hresp = ui.interact(
            rrect,
            ui.scope_id().with("theme_menu_item").with(idx),
            egui::Sense::hover(),
        );
        let selected = editor.view == *view;
        if selected {
            ui.painter()
                .rect_filled(rrect, egui::CornerRadius::same(6), c32(tokens.tab_pane));
            ui.painter().rect_filled(
                egui::Rect::from_min_max(
                    rrect.min,
                    egui::pos2(rrect.min.x + 2.0, rrect.max.y),
                ),
                0,
                c32(tokens.accent),
            );
        } else if hresp.hovered() {
            ui.painter()
                .rect_filled(rrect, egui::CornerRadius::same(6), c32(tokens.table_hover));
        }
        if let Some(pos) = clicked_pos {
            if rrect.contains(pos) && editor.view != *view {
                editor.view = *view;
                editor.role_kbd = None;
            }
        }
        ui.allocate_ui_with_layout(
            rrect.shrink2(egui::vec2(8.0, 0.0)).size(),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(
                    egui::RichText::new(label.clone())
                        .color(if selected { tokens.strong_text } else { tokens.text }),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if *modified {
                        let (drect, _) = ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
                        ui.painter().circle_filled(drect.center(), 3.0, c32(tokens.accent));
                    }
                    ui.label(
                        egui::RichText::new(count.to_string())
                            .weak()
                            .color(tokens.weak_text),
                    );
                });
            });
    }
}

/// The center column: search + title + role list (one Tab stop, arrows move
/// the cursor, the list scrolls to follow).
fn render_theme_center(
    ui: &mut Ui,
    editor: &mut ThemeEditorState,
    shared: &super::Shared,
    width: f32,
) {
    render_theme_editor_search(ui, editor, width);
    let groups = theme_visible_groups(editor);
    let title = if editor.search.trim().is_empty() {
        match editor.view {
            ThemeMenuView::Common => i18n::tr("Common colors"),
            ThemeMenuView::Section(i) => i18n::tr(theme_kde_roles()[i.min(theme_kde_roles().len() - 1)].0),
            ThemeMenuView::Modified => i18n::tr("Modified colors"),
        }
    } else {
        i18n::tr("Search results")
    };
    let tokens = crate::ui::theme::current(ui).tokens;
    let total: usize = groups.iter().map(|(_, r)| r.len()).sum();
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!("{title} · {total}"))
                .strong()
                .color(tokens.strong_text),
        );
    });
    ui.add_space(4.0);
    let region_id = egui::Id::NULL.with("theme_role_list_region");
    let rect = ui.available_rect_before_wrap();
    let resp = ui.interact(rect, region_id, egui::Sense::click());
    let focused = ui.memory(|m| m.focused() == Some(region_id));
    let hovered = resp.hovered();
    // Arrow gate: region focused/hovered, OR no egui focus at all (keyboard
    // users; a focused text field keeps its own arrows).
    let no_focus = ui.memory(|m| m.focused().is_none());
    let arrows = focused || hovered || (no_focus && !editor.theme_combo_open);
    render_theme_role_list(ui, editor, shared, arrows);
}

/// Card header: title left, modified counter + revert + preview toggle right.
fn render_theme_editor_header(
    ui: &mut Ui,
    editor: &mut ThemeEditorState,
    shared: &super::Shared,
) {
    let _ = shared;
    let tokens = crate::ui::theme::current(ui).tokens;
    let modified = editor.modified_count();
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(i18n::tr("Theme colors")).strong().color(tokens.strong_text),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let open = editor.preview_open.unwrap_or(true);
            if crate::ui::widgets::tool_button(
                ui,
                crate::ui::vector_icons::VectorIcon::Eye,
                &i18n::tr(if open { "Hide preview" } else { "Show preview" }),
                true,
            )
            .on_hover_text(i18n::wrap_tip(
                &i18n::tr(if open {
                    "Collapse the live preview column."
                } else {
                    "Show the live preview column."
                }),
                50,
            ))
            .clicked()
            {
                editor.preview_open = Some(!open);
            }
            if modified > 0 {
                if crate::ui::widgets::tool_button(
                    ui,
                    crate::ui::vector_icons::VectorIcon::Restart,
                    &i18n::tr("Revert changes"),
                    true,
                )
                .on_hover_text(i18n::wrap_tip(
                    &i18n::tr("Restore every color to the saved file."),
                    50,
                ))
                .clicked()
                {
                    editor.revert_all(shared);
                }
                ui.colored_label(
                    tokens.accent,
                    i18n::tr_f("Modified: {count}", &[("count", &modified.to_string())]),
                );
            }
        });
    });
}

/// Search row (cross-section) with a clear «×».
fn render_theme_editor_search(ui: &mut Ui, editor: &mut ThemeEditorState, width: f32) {
    let search_resp = ui.add(
        egui::TextEdit::singleline(&mut editor.search)
            .desired_width(width.min(320.0))
            .hint_text(i18n::tr("Search colors…")),
    );
    if crate::ui::widgets::field_clear_button(
        ui,
        search_resp.rect,
        !editor.search.is_empty(),
        &i18n::tr("Clear search"),
    ) {
        editor.search.clear();
    }
    // Auto-expand the search groups whenever the query changes; remember the
    // query so a manual fold inside the same query is not fought over.
    if editor.search != editor.fold_query {
        editor.fold_query = editor.search.clone();
        editor.search_folded = vec![false; theme_kde_roles().len()];
    }
}

/// The role list for the current view / search, with keyboard cursor and
/// scroll-follow. `arrows` is the arrow gate (region focused or hovered).
fn render_theme_role_list(
    ui: &mut Ui,
    editor: &mut ThemeEditorState,
    shared: &super::Shared,
    arrows: bool,
) {
    let search = editor.search.trim().to_lowercase();
    let groups = theme_visible_groups(editor);
    let (up, down) = ui.input(|i| {
        (
            i.key_pressed(egui::Key::ArrowUp),
            i.key_pressed(egui::Key::ArrowDown),
        )
    });
    if arrows && (up || down) {
        let len: usize = groups.iter().map(|(_, roles)| roles.len()).sum();
        if len > 0 {
            let cur = editor.role_kbd.unwrap_or(usize::MAX);
            editor.role_kbd = Some(if down {
                if cur == usize::MAX { 0 } else { (cur + 1).min(len - 1) }
            } else if cur == usize::MAX {
                len - 1
            } else {
                cur.saturating_sub(1)
            });
        }
    }
    if arrows {
        let (enter, space) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Space),
            )
        });
        if (enter || space) && editor.role_kbd.is_some() {
            let mut idx = 0usize;
            for (_, roles) in &groups {
                for (section, key, _) in roles.iter() {
                    if editor.role_kbd == Some(idx) {
                        editor.role_activate = Some(format!("{section}/{key}"));
                    }
                    idx += 1;
                }
            }
        }
    }
    let kbd_target = editor.role_kbd;
    let mut row_rects: Vec<egui::Rect> = Vec::new();
    let mut kbd_idx = 0usize;
    egui::ScrollArea::vertical()
        .id_salt("theme_colors_scroll")
        .show(ui, |ui| {
            let mut any = false;
            for (group_idx, (group, roles)) in groups.iter().enumerate() {
                let folded = !search.is_empty()
                    && editor
                        .search_folded
                        .get(group_idx)
                        .copied()
                        .unwrap_or(false);
                if !search.is_empty() {
                    // Collapsible group header.
                    let (href, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 22.0),
                        egui::Sense::hover(),
                    );
                    let hresp = ui.interact(
                        href,
                        ui.scope_id().with("theme_group").with(group_idx),
                        egui::Sense::click(),
                    );
                    if hresp.clicked() {
                        if let Some(f) = editor.search_folded.get_mut(group_idx) {
                            *f = !*f;
                        }
                    }
                    let tokens = crate::ui::theme::current(ui).tokens;
                    ui.put(
                        href,
                        egui::Label::new(
                            egui::RichText::new(format!(
                                "{} {} · {}",
                                if folded { "▸" } else { "▾" },
                                i18n::tr(group),
                                roles.len()
                            ))
                            .strong()
                            .color(tokens.strong_text),
                        ),
                    );
                    if folded {
                        continue;
                    }
                }
                for (section, key, label) in roles.iter() {
                    any = true;
                    let left = ui.cursor().min.x;
                    let top = ui.cursor().min.y;
                    let width = ui.available_width();
                    let is_kbd = kbd_target == Some(kbd_idx);
                    kbd_idx += 1;
                    theme_role_row(ui, editor, shared, section, key, &i18n::tr(label), is_kbd);
                    row_rects.push(egui::Rect::from_min_size(
                        egui::pos2(left, top),
                        egui::vec2(width, 32.0),
                    ));
                }
            }
            if !any {
                let tokens = crate::ui::theme::current(ui).tokens;
                ui.colored_label(
                    tokens.weak_text,
                    i18n::tr_f(
                        "No colors match «{query}»",
                        &[(("query", &editor.search))],
                    ),
                );
            }
            if let Some(rect) = kbd_target.and_then(|k| row_rects.get(k)) {
                ui.scroll_to_rect(*rect, Some(egui::Align::Center));
            }
        });
}

/// Live preview column (collapsible): the compact demo plus an optional
/// «full sample» block; records role→rect hits for the inspector.
fn render_theme_preview_column(
    ui: &mut Ui,
    editor: &mut ThemeEditorState,
    shared: &super::Shared,
    width: f32,
) {
    let _ = shared;
    let tokens = crate::ui::theme::current(ui).tokens;
    let mut hits: Vec<(Vec<String>, egui::Rect)> = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt("theme_preview_scroll")
        .show(ui, |ui| {
            theme_demo_panel(ui, editor.tokens.as_ref(), editor.preview_full, &mut hits);
            // «Full sample» collapse toggle.
            let (srect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), 24.0),
                egui::Sense::click(),
            );
            let sresp = ui.interact(
                srect,
                ui.scope_id().with("theme_full_toggle"),
                egui::Sense::click(),
            );
            if sresp.clicked() {
                editor.preview_full = !editor.preview_full;
            }
            ui.label(
                egui::RichText::new(format!(
                    "{} {}",
                    if editor.preview_full { "▾" } else { "▸" },
                    i18n::tr("Whole sample")
                ))
                .weak()
                .color(tokens.weak_text),
            );
        });
    // Inspector: hover highlight + click-to-jump, resolved against the hits.
    let tokens = crate::ui::theme::current(ui).tokens;
    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let click_pos = ui.input(|i| {
        if i.pointer.primary_clicked() {
            i.pointer.interact_pos()
        } else {
            None
        }
    });
    if let Some(pos) = hover_pos {
        if let Some((roles, rect)) = hits.iter().find(|(_, r)| r.contains(pos)) {
            ui.painter().rect_stroke(
                rect.expand(1.5),
                egui::CornerRadius::same(4),
                egui::Stroke::new(2.0, c32(tokens.accent)),
                egui::epaint::StrokeKind::Outside,
            );
            let _ = roles;
        }
    }
    if let Some(pos) = click_pos {
        if let Some((roles, _rect)) = hits.iter().find(|(_, r)| r.contains(pos)) {
            if let Some(first) = roles.first() {
                jump_to_role(editor, first);
            }
        }
    }
    // Inverse highlight: the hovered role row outlines its preview elements.
    if let Some(hover_role) = editor.role_hover_id.as_deref() {
        for (roles, rect) in &hits {
            if roles.iter().any(|r| r == hover_role) {
                ui.painter().rect_stroke(
                    rect.expand(1.5),
                    egui::CornerRadius::same(4),
                    egui::Stroke::new(1.5, c32(tokens.accent)),
                    egui::epaint::StrokeKind::Outside,
                );
            }
        }
    }
    let _ = width;
}

/// Switch the menu to the section owning a role and move the list cursor onto
/// it (preview inspector click).
fn jump_to_role(editor: &mut ThemeEditorState, role_id: &str) {
    let (section, key) = role_id.split_once('/').unwrap_or((role_id, ""));
    // Choose a view that contains the role.
    if theme_common_roles().iter().any(|(s, k, _)| *s == section && *k == key) {
        editor.view = ThemeMenuView::Common;
    } else if let Some(i) = theme_kde_roles()
        .iter()
        .position(|(_, roles)| roles.iter().any(|(s, k, _)| *s == section && *k == key))
    {
        editor.view = ThemeMenuView::Section(i);
    }
    let groups = theme_visible_groups(editor);
    let mut idx = 0usize;
    for (_, roles) in &groups {
        for (s, k, _) in roles.iter() {
            if *s == section && *k == key {
                editor.role_kbd = Some(idx);
                return;
            }
            idx += 1;
        }
    }
}

/// The visible role groups for the current view / search.
fn theme_visible_groups(
    editor: &ThemeEditorState,
) -> Vec<(&'static str, Vec<(&'static str, &'static str, &'static str)>)> {
    let search = editor.search.trim().to_lowercase();
    if !search.is_empty() {
        return theme_visible_sections(usize::MAX, &search);
    }
    match editor.view {
        ThemeMenuView::Common => vec![("Common colors", theme_common_roles())],
        ThemeMenuView::Section(i) => {
            let (label, roles) = theme_kde_roles()[i.min(theme_kde_roles().len() - 1)];
            vec![(label, roles.to_vec())]
        }
        ThemeMenuView::Modified => {
            let mut out = Vec::new();
            if let (Some(cur), Some(saved)) = (editor.scheme.as_ref(), editor.saved_scheme.as_ref())
            {
                for (label, roles) in theme_kde_roles().iter().copied() {
                    let kept: Vec<_> = roles
                        .iter()
                        .copied()
                        .filter(|(s, k, _)| cur.get_rgb(s, k) != saved.get_rgb(s, k))
                        .collect();
                    if !kept.is_empty() {
                        out.push((label, kept));
                    }
                }
            }
            out
        }
    }
}

/// One KDE role row: modified dot, swatch (picker + quick palette), name with
/// KDE-key tooltip, right-aligned monospace hex field, per-role reset.
fn theme_role_row(
    ui: &mut Ui,
    editor: &mut ThemeEditorState,
    shared: &super::Shared,
    section: &'static str,
    key: &'static str,
    label: &str,
    kbd: bool,
) {
    let Some(value) = editor.scheme.as_ref().and_then(|s| s.get_rgb(section, key)) else {
        return;
    };
    let role_id = format!("{section}/{key}");
    let saved = editor
        .saved_scheme
        .as_ref()
        .and_then(|s| s.get_rgb(section, key));
    let changed = saved.is_some_and(|s| s != value);
    let tokens = crate::ui::theme::current(ui).tokens;
    let height = 32.0;
    let rect = egui::Rect::from_min_size(
        ui.next_widget_position(),
        egui::vec2(ui.available_width(), height),
    );
    let row_id = ui.advance_cursor_after_rect(rect);
    let hover = ui.interact(rect, row_id, egui::Sense::hover());
    if hover.hovered() {
        editor.role_hover = true;
        editor.role_hover_id = Some(role_id.clone());
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(4), c32(tokens.table_hover));
    }
    if changed {
        ui.painter().circle_filled(
            egui::pos2(rect.min.x + 6.0, rect.center().y),
            3.0,
            c32(tokens.accent),
        );
    }
    if kbd {
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(rect.left() + 3.0, rect.bottom() - 2.0),
                egui::pos2(rect.right() - 3.0, rect.bottom()),
            ),
            0,
            c32(tokens.accent),
        );
    }
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.add_space(14.0);
            // Swatch + picker popup.
            let (srect, _) = ui.allocate_exact_size(egui::vec2(38.0, 22.0), egui::Sense::hover());
            let sresp = ui.interact(
                srect,
                ui.scope_id().with("theme_swatch").with(role_id.as_str()),
                egui::Sense::click(),
            );
            ui.painter()
                .rect_filled(srect, egui::CornerRadius::same(5), egui::Color32::from(value));
            let popup_id = ui
                .scope_id()
                .with("theme_swatch_popup")
                .with(role_id.as_str());
            let open = editor.picker_open.as_deref() == Some(role_id.as_str());
            let mut open = open;
            egui::Popup::menu(&sresp)
                .id(popup_id)
                .open_bool(&mut open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_width(240.0);
                    ui.spacing_mut().slider_width = 224.0;
                    let mut picked = egui::Color32::from(value);
                    if egui::color_picker::color_picker_color32(
                        ui,
                        &mut picked,
                        egui::color_picker::Alpha::Opaque,
                    ) {
                        apply_theme_role(editor, shared, section, key, picked);
                    }
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (qsection, qkey) in THEME_QUICK_ROLES {
                            let Some(qc) = editor
                                .scheme
                                .as_ref()
                                .and_then(|s| s.get_rgb(qsection, qkey))
                            else {
                                continue;
                            };
                            let (qrect, qresp) = ui.allocate_exact_size(
                                egui::vec2(18.0, 18.0),
                                egui::Sense::click(),
                            );
                            ui.painter()
                                .rect_filled(qrect, egui::CornerRadius::same(4), egui::Color32::from(qc));
                            if qresp.clicked() {
                                apply_theme_role(
                                    editor,
                                    shared,
                                    section,
                                    key,
                                    egui::Color32::from(qc),
                                );
                                egui::Popup::close_id(ui.ctx(), popup_id);
                            }
                        }
                    });
                });
            editor.picker_open = if open { Some(role_id.clone()) } else { None };
            // Name.
            ui.add_space(8.0);
            let fixed = 38.0 + 8.0 + 92.0 + 6.0 + 22.0 + 8.0 + 4.0;
            let label_w = (rect.width() - fixed).max(60.0);
            let label_resp = ui
                .allocate_ui_with_layout(
                    egui::vec2(label_w, height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| ui.add(egui::Label::new(label).truncate()),
                )
                .inner;
            label_resp.on_hover_text(format!("{label} · {section} · {key}"));
            // Hex field (right-aligned, monospace) with a typed buffer.
            ui.add_space(8.0);
            let focused = editor
                .hex_edit
                .as_ref()
                .is_some_and(|(k, _)| k == &role_id);
            let mut buf = if focused {
                editor
                    .hex_edit
                    .as_ref()
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| value.to_hex())
            } else {
                value.to_hex()
            };
            let invalid = focused && crate::theme::Rgb::from_hex(&buf).is_none();
            let mut hex_edit = egui::TextEdit::singleline(&mut buf)
                .desired_width(92.0)
                .font(egui::FontId::monospace(12.0))
                .id_salt(("theme_hex", role_id.as_str()));
            if invalid {
                hex_edit = hex_edit.frame(egui::Frame::new().fill(c32(crate::theme::mix(
                    tokens.field,
                    tokens.error,
                    0.25,
                ))));
            }
            let hex_resp = ui.add(hex_edit);
            if editor
                .role_activate
                .as_deref()
                .is_some_and(|id| id == role_id.as_str())
            {
                hex_resp.request_focus();
                editor.role_activate = None;
            }
            if hex_resp.lost_focus() {
                if let Some(parsed) = crate::theme::Rgb::from_hex(&buf) {
                    apply_theme_role(
                        editor,
                        shared,
                        section,
                        key,
                        egui::Color32::from(parsed),
                    );
                }
                editor.hex_edit = None;
            } else if hex_resp.has_focus() {
                editor.hex_edit = Some((role_id.clone(), buf.clone()));
                if let Some(parsed) = crate::theme::Rgb::from_hex(&buf) {
                    if parsed != value {
                        apply_theme_role(
                            editor,
                            shared,
                            section,
                            key,
                            egui::Color32::from(parsed),
                        );
                    }
                }
            }
            // Per-role reset (modified rows only).
            ui.add_space(6.0);
            let (rrect, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
            if changed {
                let rresp = ui.interact(
                    rrect,
                    ui.scope_id().with("theme_reset").with(role_id.as_str()),
                    egui::Sense::click(),
                );
                crate::ui::vector_icons::paint_icon(
                    ui,
                    rrect,
                    crate::ui::vector_icons::VectorIcon::Restart,
                    c32(tokens.weak_text),
                );
                let rresp = rresp.on_hover_text(i18n::tr("Reset to the saved color"));
                let key_act = rresp.has_focus()
                    && ui.input(|i| {
                        i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space)
                    });
                if rresp.clicked() || key_act {
                    editor.reset_role(shared, section, key);
                }
            }
        },
    );
}

/// Live demo window painted straight from the edited tokens. `full` expands
/// the secondary sample; `hits` records role→rect for the inspector.
fn theme_demo_panel(
    ui: &mut Ui,
    t: Option<&crate::theme::ThemeTokens>,
    full: bool,
    hits: &mut Vec<(Vec<String>, egui::Rect)>,
) {
    let Some(t) = t else {
        return;
    };
    let font = egui::TextStyle::Small.resolve(ui.style());
    let frame_role = "WM/activeBlend".to_string();
    // 0. Window frame band (WM role) around the whole sample.
    let outer = ui.available_rect_before_wrap();
    ui.painter().rect_filled(
        outer,
        egui::CornerRadius::same(6),
        c32(t.window_frame),
    );
    hits.push((vec![frame_role.clone()], outer));
    let body = outer.shrink(3.0);
    // 1. Header band.
    let (rect, _) = ui.allocate_exact_size(egui::vec2(body.width(), 22.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, egui::CornerRadius::same(4), c32(t.header));
    hits.push((
        vec!["Colors:Header/BackgroundNormal".to_string()],
        rect,
    ));
    let title = demo_galley(ui, &font, i18n::tr("Basalt Manager"));
    ui.painter().galley(rect.center() - title.size() / 2.0, title, c32(t.strong_text));
    // 2. Tab row.
    let (rect, _) = ui.allocate_exact_size(egui::vec2(body.width(), 20.0), egui::Sense::hover());
    let chip = egui::CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 };
    let idle = egui::Rect::from_min_size(rect.min, egui::vec2(70.0, 20.0));
    ui.painter().rect_filled(idle, chip, c32(t.tab_inactive));
    let sel = egui::Rect::from_min_size(egui::pos2(rect.min.x + 76.0, rect.min.y), egui::vec2(86.0, 20.0));
    ui.painter().rect_filled(sel, chip, c32(t.tab_pane));
    ui.painter().rect_filled(
        egui::Rect::from_min_max(egui::pos2(sel.left() + 3.0, sel.bottom() - 2.0), egui::pos2(sel.right() - 3.0, sel.bottom())),
        0,
        c32(t.accent),
    );
    hits.push((
        vec!["Colors:View/BackgroundAlternate".to_string(), "Colors:Selection/BackgroundNormal".to_string()],
        rect,
    ));
    // 3. Buttons.
    let (rect, _) = ui.allocate_exact_size(egui::vec2(body.width(), 24.0), egui::Sense::hover());
    let mut bx = rect.min.x;
    for (fill, _txt) in [
        (t.accent, t.on_accent),
        (t.field, t.text),
        (t.error, contrast(t.error)),
        (t.tab_disabled, t.disabled_text),
    ] {
        let b = egui::Rect::from_min_size(egui::pos2(bx, rect.center().y - 9.0), egui::vec2(56.0, 18.0));
        ui.painter().rect_filled(b, egui::CornerRadius::same(4), c32(fill));
        bx += 62.0;
    }
    hits.push((vec!["Colors:Button/BackgroundNormal".to_string()], rect));
    // 4. Controls row.
    let (rect, _) = ui.allocate_exact_size(egui::vec2(body.width(), 22.0), egui::Sense::hover());
    let field = egui::Rect::from_min_size(rect.min, egui::vec2((rect.width() * 0.35).max(60.0), 20.0));
    ui.painter().rect_filled(field, egui::CornerRadius::same(4), c32(t.field));
    hits.push((vec!["Colors:View/BackgroundNormal".to_string()], field));
    // 5. Mini table with separators.
    let (rect, _) = ui.allocate_exact_size(egui::vec2(body.width(), 3.0 * 18.0 + 18.0), egui::Sense::hover());
    let head = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 18.0));
    ui.painter().rect_filled(head, egui::CornerRadius::same(3), c32(t.header));
    for i in 0..3 {
        let row = egui::Rect::from_min_size(egui::pos2(rect.min.x, head.max.y + i as f32 * 18.0), egui::vec2(rect.width(), 18.0));
        ui.painter().rect_filled(row, 0, c32(if i % 2 == 0 { t.page } else { t.field }));
        ui.painter().rect_filled(
            egui::Rect::from_min_max(egui::pos2(row.left(), row.max.y - 1.0), egui::pos2(row.right(), row.max.y)),
            0,
            c32(t.border),
        );
    }
    hits.push((
        vec!["Colors:Window/BackgroundNormal".to_string(), "Colors:Button/BackgroundNormal".to_string()],
        rect,
    ));
    // 6. Status chips.
    let (rect, _) = ui.allocate_exact_size(egui::vec2(body.width(), 22.0), egui::Sense::hover());
    let mut cx = rect.min.x;
    for fill in [t.success, t.warning, t.info] {
        let c = egui::Rect::from_min_size(egui::pos2(cx, rect.center().y - 8.0), egui::vec2(56.0, 16.0));
        ui.painter().rect_filled(c, egui::CornerRadius::same(4), c32(fill));
        cx += 62.0;
    }
    hits.push((
        vec!["Colors:Button/ForegroundPositive".to_string(), "Colors:Button/ForegroundNeutral".to_string(), "Colors:Button/ForegroundActive".to_string()],
        rect,
    ));
    // 7. Text roles + selection + tooltip.
    let (rect, _) = ui.allocate_exact_size(egui::vec2(body.width(), 20.0), egui::Sense::hover());
    let tip = egui::Rect::from_min_size(egui::pos2(rect.max.x - 52.0, rect.center().y - 8.0), egui::vec2(50.0, 16.0));
    ui.painter().rect_filled(tip, egui::CornerRadius::same(4), c32(t.tooltip));
    hits.push((vec!["Colors:Tooltip/BackgroundNormal".to_string()], tip));
    if full {
        // Text roles + selection + tiers/SSD/heat + JSON: the secondary
        // «whole sample» the header toggle expands.
        let (rect, _) = ui.allocate_exact_size(egui::vec2(body.width(), 20.0), egui::Sense::hover());
        let mut tx = rect.min.x;
        for (color, text) in [
            (t.text, i18n::tr("Text")),
            (t.weak_text, i18n::tr("Weak text")),
            (t.disabled_text, i18n::tr("Disabled text")),
            (t.link, i18n::tr("Link")),
        ] {
            let g = demo_galley(ui, &font, text.to_string());
            let gw = g.size().x;
            ui.painter().galley(egui::pos2(tx, rect.center().y - g.size().y / 2.0), g, c32(color));
            tx += gw + 8.0;
        }
        let sel = egui::Rect::from_min_size(egui::pos2(rect.max.x - 26.0, rect.center().y - 8.0), egui::vec2(26.0, 16.0));
        ui.painter().rect_filled(sel, egui::CornerRadius::same(4), c32(t.accent));
        let aa = demo_galley(ui, &font, "Aa".to_string());
        ui.painter().galley(sel.center() - aa.size() / 2.0, aa, c32(t.on_accent));
        hits.push((
            vec!["Colors:Button/ForegroundLink".to_string(), "Colors:Selection/BackgroundNormal".to_string()],
            rect,
        ));
        let (rect, _) = ui.allocate_exact_size(egui::vec2(body.width(), 20.0), egui::Sense::hover());
        let mut hx = rect.min.x;
        for fill in [t.tier_vram, t.tier_peer, t.tier_cpu] {
            let c = egui::Rect::from_min_size(egui::pos2(hx, rect.center().y - 7.0), egui::vec2(30.0, 14.0));
            ui.painter().rect_filled(c, egui::CornerRadius::same(3), c32(fill));
            hx += 34.0;
        }
        for heat in [t.heat_0, t.heat_1, t.heat_2, t.heat_3, t.heat_4, t.heat_5] {
            let c = egui::Rect::from_min_size(egui::pos2(hx, rect.center().y - 7.0), egui::vec2(14.0, 14.0));
            ui.painter().rect_filled(c, egui::CornerRadius::same(3), c32(heat));
            hx += 16.0;
        }
        let (rect, _) = ui.allocate_exact_size(egui::vec2(body.width(), 40.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, egui::CornerRadius::same(4), c32(t.page));
        let mut jx = rect.min.x + 6.0;
        for (color, text) in [
            (t.json_punctuation, "{ "),
            (t.json_key, "\"model\""),
            (t.json_string, "\"qwen3\""),
            (t.json_number, "32"),
            (t.json_literal, "true"),
        ] {
            let g = demo_galley(ui, &font, text.to_string());
            let gw = g.size().x;
            ui.painter().galley(egui::pos2(jx, rect.center().y - g.size().y / 2.0), g, c32(color));
            jx += gw + 4.0;
        }
    }
}

/// Visible sections for a category + query (kept for tests): category `usize`
/// is ignored when a query is present (search spans every section).
fn theme_visible_sections(
    category: usize,
    query: &str,
) -> Vec<(&'static str, Vec<(&'static str, &'static str, &'static str)>)> {
    let groups = theme_kde_roles();
    if query.is_empty() {
        let (label, roles) = groups[category.min(groups.len() - 1)];
        return vec![(label, roles.to_vec())];
    }
    groups
        .iter()
        .copied()
        .filter_map(|(label, roles)| {
            let kept: Vec<_> = roles
                .iter()
                .copied()
                .filter(|(section, key, name)| theme_matches(section, key, name, query))
                .collect();
            if kept.is_empty() {
                None
            } else {
                Some((label, kept))
            }
        })
        .collect()
}

/// Search hits the KDE section, the KDE key, the English label and the
/// translated label.
fn theme_matches(section: &str, key: &str, label: &str, query: &str) -> bool {
    let q = query.to_lowercase();
    section.to_lowercase().contains(&q)
        || key.to_lowercase().contains(&q)
        || label.to_lowercase().contains(&q)
        || i18n::tr(label).to_lowercase().contains(&q)
}
/// Write a picked color into the edited scheme's KDE role and refresh the live
/// preview.
fn apply_theme_role(
    editor: &mut ThemeEditorState,
    shared: &super::Shared,
    section: &str,
    key: &str,
    color: egui::Color32,
) {
    if let Some(scheme) = editor.scheme.as_mut() {
        scheme.set(
            section,
            key,
            crate::theme::Rgb(color.r(), color.g(), color.b()).to_string(),
        );
    }
    editor.hex_edit = None;
    editor.refresh_tokens();
    editor.preview(shared);
}

/// Status line (created / saved / reloaded / error): Info and Success auto-
/// hide after a few seconds, Error stays until the next theme action.
fn render_theme_message(ui: &mut Ui, editor: &ThemeEditorState) {
    if !editor.message_visible() {
        return;
    }
    let Some(m) = &editor.message else {
        return;
    };
    let tokens = crate::ui::theme::current(ui).tokens;
    let color = match m.kind {
        ThemeMessageKind::Info => tokens.text,
        ThemeMessageKind::Success => tokens.success,
        ThemeMessageKind::Error => tokens.error,
    };
    ui.colored_label(color, &m.text);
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

    /// The theme stem helper and the KDE role table: every editable role is a
    /// real `Colors:*` KDE role, unique, and the tabs are the KDE sections
    /// (user decision 01.01.2027: the editor edits a real KDE scheme, no
    /// invented parameters).
    #[test]
    fn theme_stem_and_kde_roles_are_sane() {
        assert_eq!(theme_stem("My Night Theme"), "my-night-theme");
        assert_eq!(theme_stem("///"), "theme");
        let groups = theme_kde_roles();
        let mut seen = std::collections::HashSet::new();
        for (section_tab, roles) in groups {
            assert!(!section_tab.is_empty(), "every tab needs a label key");
            for (section, key, label) in roles.iter() {
                assert!(
                    seen.insert((*section, *key)),
                    "duplicate KDE role {section}/{key}"
                );
                assert!(
                    section.starts_with("Colors:") || *section == "WM",
                    "unexpected KDE section `{section}`"
                );
                assert!(!key.is_empty() && !label.is_empty());
            }
        }
        assert!(seen.len() >= 12, "the role table covers the KDE sections");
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
            !t.iter().any(|x| x == &i18n::tr("Theme colors")),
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
        // Tab 2 is the theme tab: picker, new-theme name and the editor card
        // for a user theme (built-in/KDE themes are simply not editable), plus
        // the toolbar action buttons (user request 01.01.2027: «кнопки
        // разместим в тулбаре» and «нормально оформи редактор темы»).
        let root = std::env::temp_dir().join(format!(
            "basalt-manager-theme-tabs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("themes");
        std::fs::create_dir_all(&dir).unwrap();
        let _themes = crate::theme::set_test_themes_dir(Some(dir.clone()));
        let user_tokens =
            crate::theme::ThemeTokens::basalt_dark(crate::theme::Rgb(139, 92, 246));
        let user_theme =
            crate::theme::catalog::create_user_theme("tabs-demo", "Tabs demo", &user_tokens)
                .unwrap();
        app.draft.theme = user_theme.id.clone();
        app.settings_tab = TAB_THEME;
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let t = texts(&out);
        assert!(
            t.iter().any(|x| x == &i18n::tr("Color theme:")),
            "theme picker missing on the theme tab"
        );
        // Toolbar action buttons (user request 01.01.2027: «кнопки разместим в
        // тулбаре»). Captions wrap onto several lines — check the joined text.
        let joined = t.join(" ");
        for key in [
            "Create from current",
            "Save theme",
            "Rename theme",
            "Reload",
            "Import KDE…",
            "Delete",
        ] {
            assert!(
                joined.contains(&i18n::tr(key)),
                "theme toolbar button {key} missing on the theme tab"
            );
        }
        // User theme: the editor card with header, search, the KDE-section
        // tabs, the demo window and the role rows. The theme name is NOT a
        // form field anymore (user request 01.01.2027: a modal asks it).
        assert!(
            t.iter().any(|x| x == &i18n::tr("Theme colors")),
            "editor card header missing for a user theme"
        );
        assert!(
            t.iter().any(|x| x == &i18n::tr("Search colors…")),
            "theme search missing for a user theme"
        );
        assert!(
            !t.iter().any(|x| x == &i18n::tr("New theme name:")),
            "the new-theme name field must be gone (modal prompt instead)"
        );
        assert!(
            t.iter().any(|x| x == &i18n::tr("Accent color:")),
            "accent source row missing on the theme tab"
        );
        for key in ["Window", "Button", "Selection"] {
            assert!(
                t.iter().any(|x| x == &i18n::tr(key)),
                "theme editor is missing the {key} tab for a user theme"
            );
        }
        // The demo window shows a miniature of the app (user request
        // 01.01.2027: «тестовое окно с максимальным количеством элементов»).
        assert!(
            t.iter().any(|x| x == &i18n::tr("Basalt Manager")),
            "demo window missing for a user theme"
        );
        // Seam geometry (user report 02.01.2027: «табы все еще оторваны от
        // содержимого»): the content card top must coincide with the tab row
        // bottom — the selected tab and the card are one surface.
        let pane = {
            let tokens = app.theme_editor.tokens.as_ref().unwrap();
            egui::Color32::from_rgb(tokens.tab_pane.0, tokens.tab_pane.1, tokens.tab_pane.2)
        };
        let card = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) if r.fill == pane && r.rect.height() > 400.0 => {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("content card rect");
        let chip = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if r.fill == pane
                        && (r.rect.height() - crate::ui::widgets::TAB_H).abs() < 1.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("selected tab chip rect");
        assert!(
            (card.top() - chip.bottom()).abs() < 0.5,
            "tab row bottom {} must meet the card top {}",
            chip.bottom(),
            card.top()
        );
        // Built-in theme: no editor card AND no read-only status/hint plate
        // (user decision 01.01.2027: «только просмотр … она вообще не нужна»).
        app.draft.theme = crate::theme::THEME_SYSTEM.to_string();
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let t = texts(&out);
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Read-only theme")),
            "the read-only status line must be gone"
        );
        assert!(
            !t.iter().any(|x| x == &i18n::tr("Theme colors")),
            "editor card must not show for a built-in theme"
        );
        // The accent swatch shows the EFFECTIVE accent, not a hard-coded
        // fallback (user report 01.01.2027: «авто показывает неправильный
        // акцентный цвет»).
        let effective = crate::ui::theme::resolve_configured(crate::theme::THEME_SYSTEM)
            .tokens
            .accent;
        let effective = egui::Color32::from_rgb(effective.0, effective.1, effective.2);
        assert!(
            out.shapes.iter().any(|sh| matches!(
                &sh.shape,
                egui::epaint::Shape::Rect(r)
                    if r.fill == effective
                        && (r.rect.width() - 24.0).abs() < 1.0
                        && (r.rect.height() - 20.0).abs() < 1.0
            )),
            "accent swatch must paint the effective accent ({effective:?})"
        );
        drop(_themes);
        let _ = std::fs::remove_dir_all(&root);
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

    /// Theme deletion asks through the modal confirm dialog (user decision
    /// 01.01.2027: «подтверждение модальным диалогом»): the toolbar button
    /// only opens the question, the file is removed only by the confirmed
    /// «Delete», and Cancel/close keeps it. A fake in-process opener captures
    /// the prompt spec + answer channel so no child process is spawned.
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
        // Fake opener: hands the prompt spec + its answer channel to the test.
        let (spec_tx, spec_rx) = std::sync::mpsc::channel();
        shared.install_dialog_opener(std::sync::Arc::new(move |kind| {
            if let DialogKind::Prompt { spec, tx, .. } = kind {
                let _ = spec_tx.send((spec, tx));
            }
        }));
        let mut app = SettingsApp::new(shared.clone());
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
        app.theme_editor.load_selected(&shared, &app.draft.theme);

        // The toolbar request opens the modal dialog and waits; the file
        // stays until the dialog answers.
        app.request_theme_delete();
        let (spec, answer_tx) = spec_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("confirm dialog should open");
        match spec {
            crate::ui::prompt::PromptSpec::Confirm {
                title,
                text,
                checkbox,
                affirmative,
                negative,
            } => {
                assert_eq!(title, i18n::tr("Delete theme"));
                assert_eq!(
                    text,
                    i18n::tr_f(
                        "Delete the theme {name}? Its .colors file will be removed.",
                        &[("name", "Confirm demo")]
                    )
                );
                assert_eq!(checkbox, None);
                assert_eq!(affirmative, i18n::tr("Delete"));
                assert_eq!(negative, i18n::tr("Cancel"));
            }
            other => panic!("unexpected prompt {other:?}"),
        }
        assert!(app.theme_delete_rx.is_some());
        assert!(file.is_file(), "opening the dialog must not delete");

        // A confirm removes the file and falls back to the system theme. The
        // worker thread relays the answer asynchronously, so poll the drain.
        let _ = answer_tx.send(crate::ui::prompt::PromptAnswer::Confirm(Some(true)));
        for _ in 0..200 {
            app.drain_theme_delete();
            if app.theme_delete_rx.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!file.exists(), "confirmed delete must remove the file");
        assert_eq!(app.draft.theme, crate::theme::THEME_SYSTEM);
        assert!(app.theme_delete_rx.is_none());

        // Cancel keeps the file and the selection.
        let theme2 =
            crate::theme::catalog::create_user_theme("confirm-demo-2", "Confirm demo 2", &tokens)
                .unwrap();
        let file2 = dir.join("confirm-demo-2.colors");
        app.draft.theme = theme2.id.clone();
        app.theme_editor.load_selected(&shared, &app.draft.theme);
        app.request_theme_delete();
        let (_spec2, answer2) = spec_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("second confirm dialog should open");
        let _ = answer2.send(crate::ui::prompt::PromptAnswer::Confirm(None));
        app.drain_theme_delete();
        assert!(file2.is_file(), "cancel must keep the file");
        assert_eq!(app.draft.theme, theme2.id);

        drop(_guard);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The accent swatch shows the effective accent (user report
    /// 01.01.2027: «авто показывает неправильный акцентный цвет»): the saved
    /// custom color in `custom` mode, the live preview accent otherwise —
    /// never a hard-coded violet when a theme accent is known.
    #[test]
    fn accent_swatch_shows_effective_accent() {
        let tokens = crate::theme::ThemeTokens::basalt_dark(crate::theme::Rgb(30, 90, 175));
        assert_eq!(
            accent_swatch_color("auto", None, Some(&tokens)),
            crate::theme::Rgb(30, 90, 175)
        );
        assert_eq!(
            accent_swatch_color("theme", None, Some(&tokens)),
            crate::theme::Rgb(30, 90, 175)
        );
        assert_eq!(
            accent_swatch_color("custom", Some("#10C83C"), Some(&tokens)),
            crate::theme::Rgb(16, 200, 60)
        );
        assert_eq!(
            accent_swatch_color("custom", None, Some(&tokens)),
            crate::theme::Rgb(30, 90, 175)
        );
        assert_eq!(
            accent_swatch_color("auto", None, None),
            crate::theme::Rgb(139, 92, 246)
        );
    }

    /// The theme/accent choice repaints the window in the SAME frame (user
    /// request 02.01.2027: «при выборе темы и акцента я должен сразу видеть,
    /// как изменится облик приложения»): after `load_selected` /
    /// `refresh_accent` the installed visuals must already reflect the new
    /// theme/accent without waiting for the host tick or «Save».
    #[test]
    fn preview_applies_in_the_same_frame() {
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = SettingsApp::new(shared.clone());
        app.page_mode = true;
        app.settings_tab = TAB_THEME;
        let dark = crate::theme::catalog::load(crate::theme::THEME_BASALT_DARK);
        let light = crate::theme::catalog::load(crate::theme::THEME_BASALT_LIGHT);
        // A PRIVATE context: installing a preview theme must not leak into
        // the process-wide `measure_context()` (later widget tests read the
        // shared context's theme data and would see this test's theme).
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(560.0, 400.0),
        ));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(560.0, 400.0),
                )),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| {
            // `ui.visuals()` is a per-frame snapshot taken at UI start; the
            // same-frame effect is visible in the context style itself.
            let visuals = |ui: &Ui| ui.ctx().global_style().visuals.clone();
            app.theme_editor.load_selected(&shared, &dark.id);
            app.theme_editor.install_preview_now(ui);
            assert_eq!(
                visuals(ui).window_fill,
                egui::Color32::from_rgb(
                    dark.tokens.page.0,
                    dark.tokens.page.1,
                    dark.tokens.page.2
                ),
                "theme pick must repaint in the same frame"
            );
            app.theme_editor.load_selected(&shared, &light.id);
            app.theme_editor.install_preview_now(ui);
            assert_eq!(
                visuals(ui).window_fill,
                egui::Color32::from_rgb(
                    light.tokens.page.0,
                    light.tokens.page.1,
                    light.tokens.page.2
                ),
                "theme pick must repaint in the same frame"
            );
            // Accent override in the same frame too.
            app.theme_editor
                .refresh_accent(&shared, "custom", Some(crate::theme::Rgb(10, 200, 60)));
            app.theme_editor.install_preview_now(ui);
            assert_eq!(
                visuals(ui).selection.bg_fill,
                egui::Color32::from_rgb(10, 200, 60),
                "accent pick must repaint in the same frame"
            );
        });
        out.textures_delta.clear();
    }

    /// The keyboard cursor stepping over the theme combo entries (egui's
    /// ComboBox has no built-in arrow navigation): starts at the ends,
    /// clamps, never overflows.
    #[test]
    fn combo_kbd_move_clamps_and_starts_at_ends() {
        assert_eq!(combo_kbd_move(None, 1, 5), 0);
        assert_eq!(combo_kbd_move(None, -1, 5), 4);
        assert_eq!(combo_kbd_move(Some(0), -1, 5), 0);
        assert_eq!(combo_kbd_move(Some(4), 1, 5), 4);
        assert_eq!(combo_kbd_move(Some(2), 1, 5), 3);
        assert_eq!(combo_kbd_move(Some(2), -1, 5), 1);
        assert_eq!(combo_kbd_move(Some(0), 0, 5), 0);
        assert_eq!(combo_kbd_move(None, 1, 0), 0);
    }

    /// Hovering / arrow keys in the theme combo preview the theme immediately
    /// (user request 02.01.2027: «не работает просмотр темы когда я выбираю
    /// стрелками или провожу мышкой»): opening the combo and pressing
    /// ArrowDown previews the first catalog entry WITHOUT selecting it;
    /// Enter commits the previewed entry.
    #[test]
    fn theme_combo_hover_and_keyboard_preview() {
        let _lang = crate::ui::lang_test_guard();
        let root = std::env::temp_dir().join(format!(
            "basalt-manager-theme-combo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("themes");
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::theme::set_test_themes_dir(Some(dir.clone()));
        let tokens = crate::theme::ThemeTokens::basalt_dark(crate::theme::Rgb(139, 92, 246));
        let user_theme =
            crate::theme::catalog::create_user_theme("tabs-demo", "Tabs demo", &tokens).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = SettingsApp::new(shared.clone());
        app.page_mode = true;
        app.settings_tab = TAB_THEME;
        app.draft.theme = user_theme.id.clone();
        let ctx = crate::ui::measure_context();
        let _mg = crate::ui::measure_guard();
        let base_input = |events: Vec<egui::Event>| {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(560.0, 400.0),
            ));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560.0, 400.0),
                    )),
                    ..Default::default()
                },
            ))
            .collect();
            i.events = events;
            i
        };
        // Frame 1: locate the combo button by its selected text.
        let mut out = ctx.run_ui(base_input(vec![]), |ui| app.render(ui));
        out.textures_delta.clear();
        let center = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == "Tabs demo" => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
                }
                _ => None,
            })
            .expect("combo selected text");
        // Click the button: the popup opens.
        for ev in [
            vec![egui::Event::PointerMoved(center)],
            vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
            vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
        ] {
            let mut out = ctx.run_ui(base_input(ev), |ui| app.render(ui));
            out.textures_delta.clear();
        }
        // ArrowDown previews the first catalog entry without selecting it.
        let mut out = ctx.run_ui(
            base_input(vec![egui::Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: Some(egui::Key::ArrowDown),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }]),
            |ui| app.render(ui),
        );
        out.textures_delta.clear();
        assert_eq!(
            crate::ui::theme::active(&shared).id,
            app.theme_editor.catalog[0].id,
            "ArrowDown must preview the first entry"
        );
        assert_eq!(
            app.draft.theme,
            user_theme.id,
            "preview must not select the theme"
        );
        // Enter commits the previewed entry.
        let mut out = ctx.run_ui(
            base_input(vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: Some(egui::Key::Enter),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }]),
            |ui| app.render(ui),
        );
        out.textures_delta.clear();
        assert_eq!(app.draft.theme, app.theme_editor.catalog[0].id);
        // Leave the shared context on the fallback theme so later tests see
        // the same palette they would with no preview installed.
        crate::ui::theme::install(
            &ctx,
            &crate::ui::theme::resolve_configured(crate::theme::THEME_SYSTEM),
        );
        drop(_guard);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Focus outline (user request 02.01.2027: «делай фокус обводкой
    /// объекта» + «совершенно не понятно где находится фокус»): once Tab
    /// has given focus to a widget, the root ui's outline pass wraps it in
    /// an accent stroke; without focus there is no outline. egui moves the
    /// focus at the END of the Tab frame (`Memory::end_pass`), so the
    /// outline is checked in the following frame.
    #[test]
    fn focus_outline_drawn_on_focused_widget() {
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = SettingsApp::new(shared.clone());
        app.page_mode = true;
        app.settings_tab = TAB_INTERFACE;
        let ctx = crate::ui::measure_context();
        let _mg = crate::ui::measure_guard();
        let mk_input = |events: Vec<egui::Event>| {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(560.0, 400.0),
            ));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560.0, 400.0),
                    )),
                    ..Default::default()
                },
            ))
            .collect();
            i.events = events;
            i
        };
        let tab = vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: Some(egui::Key::Tab),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        }];
        // The shared measure context can leak focus from earlier tests —
        // clear it so the "no focus" frame truly has none.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        let accent_stroke = |out: &egui::FullOutput, accent: egui::Color32| {
            out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => {
                    r.fill == egui::Color32::TRANSPARENT
                        && r.stroke.width >= 1.9
                        && r.stroke.color == accent
                }
                _ => false,
            })
        };
        // Unfocused frame: no outline; capture the live accent.
        let accent = {
            let mut accent = egui::Color32::TRANSPARENT;
            let mut out = ctx.run_ui(mk_input(vec![]), |ui| {
                app.render(ui);
                accent = crate::ui::theme::current(ui).tokens.accent.into();
                crate::ui::widgets::paint_focus_outline(ui);
            });
            out.textures_delta.clear();
            assert!(!accent_stroke(&out, accent), "no outline without focus");
            accent
        };
        // Tab frame: focus is taken (end of frame)...
        let mut out = ctx.run_ui(mk_input(tab), |ui| {
            app.render(ui);
            crate::ui::widgets::paint_focus_outline(ui);
        });
        out.textures_delta.clear();
        // ...so the next frame paints the accent outline around it.
        let mut out = ctx.run_ui(mk_input(vec![]), |ui| {
            app.render(ui);
            crate::ui::widgets::paint_focus_outline(ui);
        });
        out.textures_delta.clear();
        assert!(
            ctx.memory(|m| m.focused()).is_some(),
            "Tab must take focus"
        );
        assert!(
            accent_stroke(&out, accent),
            "the focused widget must be wrapped in an accent outline"
        );
        // Leave the shared context clean for later tests.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        crate::ui::theme::install(
            &ctx,
            &crate::ui::theme::resolve_configured(crate::theme::THEME_SYSTEM),
        );
    }

    /// Tab moves the egui focus between fields (user report 02.01.2027:
    /// «таб всегда было переключение по полям»): first Tab takes focus,
    /// the second moves it further.
    #[test]
    fn tab_moves_focus_between_fields() {
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = SettingsApp::new(shared.clone());
        app.page_mode = true;
        app.settings_tab = TAB_INTERFACE;
        let ctx = crate::ui::measure_context();
        let _mg = crate::ui::measure_guard();
        // Deterministic focus state: the shared measure context can leak
        // focus from earlier tests.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        let mk_input = |events: Vec<egui::Event>| {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(560.0, 400.0),
            ));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560.0, 400.0),
                    )),
                    ..Default::default()
                },
            ))
            .collect();
            i.events = events;
            i
        };
        let key = |k: egui::Key, shift: bool| {
            vec![egui::Event::Key {
                key: k,
                physical_key: Some(k),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers {
                    shift,
                    ..Default::default()
                },
            }]
        };
        let mut out = ctx.run_ui(mk_input(vec![]), |ui| app.render(ui));
        out.textures_delta.clear();
        let focus = |ctx: &egui::Context| ctx.memory(|m| m.focused());
        let f0 = focus(&ctx);
        let mut out = ctx.run_ui(mk_input(key(egui::Key::Tab, false)), |ui| app.render(ui));
        out.textures_delta.clear();
        let f1 = focus(&ctx);
        let mut out = ctx.run_ui(mk_input(key(egui::Key::Tab, false)), |ui| app.render(ui));
        out.textures_delta.clear();
        let f2 = focus(&ctx);
        println!("focus seq: {f0:?} -> {f1:?} -> {f2:?}");
        assert!(f1.is_some(), "first Tab must take focus");
        assert_ne!(f1, f2, "second Tab must move focus further");
        crate::ui::theme::install(
            &ctx,
            &crate::ui::theme::resolve_configured(crate::theme::THEME_SYSTEM),
        );
    }

    /// Tab must stay FOCUS navigation and never move the list cursor
    /// (user report 02.01.2027: «таб всегда было переключение по полям»):
    /// ArrowDown moves the role cursor, Tab leaves it untouched and moves
    /// the egui focus instead.
    #[test]
    fn role_cursor_moves_with_arrows_not_tab() {
        let _lang = crate::ui::lang_test_guard();
        let root = std::env::temp_dir().join(format!(
            "basalt-manager-theme-tab-role-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("themes");
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::theme::set_test_themes_dir(Some(dir.clone()));
        let tokens = crate::theme::ThemeTokens::basalt_dark(crate::theme::Rgb(139, 92, 246));
        let user_theme =
            crate::theme::catalog::create_user_theme("tabs-demo", "Tabs demo", &tokens).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = SettingsApp::new(shared.clone());
        app.page_mode = true;
        app.settings_tab = TAB_THEME;
        app.draft.theme = user_theme.id.clone();
        let ctx = crate::ui::measure_context();
        let _mg = crate::ui::measure_guard();
        // Deterministic focus state: the shared measure context can leak
        // focus from earlier tests, and the arrow gate requires "no focus".
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        let mk_input = |events: Vec<egui::Event>| {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(560.0, 400.0),
            ));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560.0, 400.0),
                    )),
                    ..Default::default()
                },
            ))
            .collect();
            i.events = events;
            i
        };
        let key = |k: egui::Key| {
            vec![egui::Event::Key {
                key: k,
                physical_key: Some(k),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }]
        };
        let mut out = ctx.run_ui(mk_input(vec![]), |ui| app.render(ui));
        out.textures_delta.clear();
        // ArrowDown pages the role cursor.
        let mut out = ctx.run_ui(mk_input(key(egui::Key::ArrowDown)), |ui| app.render(ui));
        out.textures_delta.clear();
        assert_eq!(app.theme_editor.role_kbd, Some(0));
        let mut out = ctx.run_ui(mk_input(key(egui::Key::ArrowDown)), |ui| app.render(ui));
        out.textures_delta.clear();
        assert_eq!(app.theme_editor.role_kbd, Some(1));
        // Tab moves the egui FOCUS, not the list cursor.
        let mut out = ctx.run_ui(mk_input(key(egui::Key::Tab)), |ui| {
            ui.memory_mut(|m| {
                let _ = m;
            });
            app.render(ui);
        });
        out.textures_delta.clear();
        assert_eq!(
            app.theme_editor.role_kbd,
            Some(1),
            "Tab must not move the list cursor"
        );
        crate::ui::theme::install(
            &ctx,
            &crate::ui::theme::resolve_configured(crate::theme::THEME_SYSTEM),
        );
        drop(_guard);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The popup list follows the keyboard cursor (user request
    /// 02.01.2027: «список должен скроллиться вслед за курсором, а не
    /// уходить невидимым за край»): with an overflowing list, pressing
    /// ArrowDown past the visible area keeps paging (and scrolling) without
    /// panics and without selecting anything.
    #[test]
    fn theme_combo_list_follows_the_cursor() {
        let _lang = crate::ui::lang_test_guard();
        let root = std::env::temp_dir().join(format!(
            "basalt-manager-theme-scroll-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("themes");
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::theme::set_test_themes_dir(Some(dir.clone()));
        let tokens = crate::theme::ThemeTokens::basalt_dark(crate::theme::Rgb(139, 92, 246));
        // 15 user themes: the popup list overflows any reasonable viewport.
        let mut first = None;
        for i in 0..15 {
            let theme = crate::theme::catalog::create_user_theme(
                &format!("scroll-{i}"),
                &format!("Scroll {i}"),
                &tokens,
            )
            .unwrap();
            if first.is_none() {
                first = Some(theme);
            }
        }
        let first = first.unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = SettingsApp::new(shared.clone());
        app.page_mode = true;
        app.settings_tab = TAB_THEME;
        app.draft.theme = first.id.clone();
        let ctx = crate::ui::measure_context();
        let _mg = crate::ui::measure_guard();
        let base_input = |events: Vec<egui::Event>| {
            let mut i = egui::RawInput::default();
            // Short screen: the popup cannot show the whole list.
            i.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(560.0, 300.0),
            ));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560.0, 300.0),
                    )),
                    ..Default::default()
                },
            ))
            .collect();
            i.events = events;
            i
        };
        // Frame 1: locate the combo button.
        let mut out = ctx.run_ui(base_input(vec![]), |ui| app.render(ui));
        out.textures_delta.clear();
        let center = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == "Scroll 0" => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
                }
                _ => None,
            })
            .expect("combo selected text");
        for ev in [
            vec![egui::Event::PointerMoved(center)],
            vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
            vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
        ] {
            let mut out = ctx.run_ui(base_input(ev), |ui| app.render(ui));
            out.textures_delta.clear();
        }
        // Page past the visible area: the list follows, nothing is selected.
        for _ in 0..12 {
            let mut out = ctx.run_ui(
                base_input(vec![egui::Event::Key {
                    key: egui::Key::ArrowDown,
                    physical_key: Some(egui::Key::ArrowDown),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::default(),
                }]),
                |ui| app.render(ui),
            );
            out.textures_delta.clear();
        }
        // 12 presses from «no cursor» land on index 11 (first press = 0).
        assert_eq!(app.theme_editor.theme_combo_kbd, Some(11));
        assert_eq!(app.draft.theme, first.id, "paging must not select");
        crate::ui::theme::install(
            &ctx,
            &crate::ui::theme::resolve_configured(crate::theme::THEME_SYSTEM),
        );
        drop(_guard);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The theme name is asked in a modal window, not a form field (user
    /// request 01.01.2027): «Create from current» and «Rename theme» open a
    /// text prompt; the answer creates/renames the theme, an empty name or a
    /// cancel changes nothing.
    #[test]
    fn theme_name_modals_create_and_rename() {
        let _lang = crate::ui::lang_test_guard();
        let root = std::env::temp_dir().join(format!(
            "basalt-manager-theme-names-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("themes");
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::theme::set_test_themes_dir(Some(dir.clone()));
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let (spec_tx, spec_rx) = std::sync::mpsc::channel();
        shared.install_dialog_opener(std::sync::Arc::new(move |kind| {
            if let DialogKind::Prompt { spec, tx, .. } = kind {
                let _ = spec_tx.send((spec, tx));
            }
        }));
        let mut app = SettingsApp::new(shared.clone());
        app.page_mode = true;
        app.settings_tab = TAB_THEME;

        // --- create: the prompt opens pre-filled, the answer writes the file
        app.draft.theme = crate::theme::THEME_BASALT_DARK.to_string();
        app.theme_editor.ensure_for(&shared, &mut app.draft);
        app.theme_editor.request_theme_create(&shared);
        let (spec, answer_tx) = spec_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("create prompt should open");
        match spec {
            crate::ui::prompt::PromptSpec::Text {
                title,
                text,
                default,
            } => {
                assert_eq!(title, i18n::tr("New theme"));
                assert_eq!(text, i18n::tr("Theme name:"));
                assert_eq!(default, i18n::tr("My theme"));
            }
            other => panic!("unexpected prompt {other:?}"),
        }
        let _ = answer_tx
            .send(crate::ui::prompt::PromptAnswer::Text(Some("Brand new".to_string())));
        for _ in 0..200 {
            app.theme_editor.drain_theme_name(&shared, &mut app.draft);
            if app.theme_editor.theme_name_rx.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            dir.join("brand-new.colors").is_file(),
            "created file missing"
        );
        assert_eq!(app.draft.theme, crate::theme::user_theme_id("brand-new"));

        // --- an empty name cancels instead of creating «»-themed files
        app.theme_editor.request_theme_create(&shared);
        let (_spec2, answer2) = spec_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("second create prompt should open");
        let _ = answer2.send(crate::ui::prompt::PromptAnswer::Text(Some("  ".to_string())));
        for _ in 0..200 {
            app.theme_editor.drain_theme_name(&shared, &mut app.draft);
            if app.theme_editor.theme_name_rx.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|x| x.ok())
            .collect();
        assert_eq!(files.len(), 1, "an empty name must not create a theme");

        // --- rename: pre-filled with the current name, rewrites General/Name
        app.theme_editor.request_theme_rename(&shared);
        let (spec3, answer3) = spec_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("rename prompt should open");
        match spec3 {
            crate::ui::prompt::PromptSpec::Text { default, .. } => {
                assert_eq!(default, "Brand new");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
        let _ = answer3
            .send(crate::ui::prompt::PromptAnswer::Text(Some("Renamed theme".to_string())));
        for _ in 0..200 {
            app.theme_editor.drain_theme_name(&shared, &mut app.draft);
            if app.theme_editor.theme_name_rx.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            app.theme_editor.selected.as_ref().unwrap().name,
            "Renamed theme"
        );
        let content = std::fs::read_to_string(dir.join("brand-new.colors")).unwrap();
        assert!(
            content.contains("Name=Renamed theme"),
            "file name not updated: {content}"
        );

        drop(_guard);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The editor card's pure helpers: KDE-section/search filtering and the
    /// modified counter + resets against the saved scheme (user request
    /// 01.01.2027: «нормально оформи редактор темы»).
    #[test]
    fn theme_editor_sections_and_resets() {
        let _lang = crate::ui::lang_test_guard();
        // Empty search shows exactly the selected KDE section.
        let sections = theme_visible_sections(0, "");
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].0, "Window");
        assert!(sections[0].1.iter().any(|(section, key, _)| {
            *section == "Colors:Window" && *key == "BackgroundNormal"
        }));
        // A search hits every section (KDE section, key, English or translated
        // label).
        let sections = theme_visible_sections(0, "selection");
        assert!(sections
            .iter()
            .flat_map(|(_, r)| r)
            .any(|(section, key, _)| {
                *section == "Colors:Selection" && *key == "BackgroundNormal"
            }));
        // A search that matches nothing yields no sections.
        assert!(theme_visible_sections(0, "zzz-no-such-role").is_empty());

        // Modified counter + single/all reset against the saved scheme.
        let scheme = crate::theme::kde::KdeScheme::parse(
            "[Colors:Window]\nBackgroundNormal=10,20,30\nForegroundNormal=200,200,200\n\n[Colors:Selection]\nBackgroundNormal=80,120,200\nForegroundNormal=255,255,255\n",
        )
        .unwrap();
        let mut editor = ThemeEditorState {
            saved_scheme: Some(scheme.clone()),
            scheme: Some(scheme.clone()),
            ..Default::default()
        };
        assert_eq!(editor.modified_count(), 0);
        editor
            .scheme
            .as_mut()
            .unwrap()
            .set("Colors:Window", "BackgroundNormal", "1,2,3");
        editor
            .scheme
            .as_mut()
            .unwrap()
            .set("Colors:Selection", "BackgroundNormal", "4,5,6");
        assert_eq!(editor.modified_count(), 2);
        editor.reset_role(&shared_for_test(), "Colors:Window", "BackgroundNormal");
        assert_eq!(editor.modified_count(), 1);
        editor.revert_all(&shared_for_test());
        assert_eq!(editor.modified_count(), 0);
        assert_eq!(editor.scheme, Some(scheme));
    }

    fn shared_for_test() -> crate::ui::Shared {
        let rt = tokio::runtime::Runtime::new().unwrap();
        crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        )
    }

    #[test]
    fn row_labels_match_form_rows() {
        assert_eq!(row_labels().len(), 24);
    }

    /// The vertical menu defaults to the common-colors set and the preview
    /// inspector jump selects the owning KDE section + list cursor (user
    /// request 02.01.2027: three-column editor with a preview inspector).
    #[test]
    fn theme_menu_common_and_inspector_jump() {
        let _lang = crate::ui::lang_test_guard();
        let scheme = crate::theme::kde::KdeScheme::parse(
            "[Colors:Window]\nBackgroundNormal=10,20,30\n\n[Colors:Button]\nBackgroundNormal=40,40,40\n",
        )
        .unwrap();
        let mut editor = ThemeEditorState {
            saved_scheme: Some(scheme.clone()),
            scheme: Some(scheme),
            ..Default::default()
        };
        assert_eq!(editor.view, ThemeMenuView::Common);
        let groups = theme_visible_groups(&editor);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, "Common colors");
        assert_eq!(groups[0].1.len(), 9);
        // A role that is NOT in the common set jumps to its KDE section.
        jump_to_role(&mut editor, "Colors:Button/ForegroundLink");
        assert_eq!(editor.view, ThemeMenuView::Section(2));
        assert!(editor.role_kbd.is_some());
        // A common role keeps the Common view.
        jump_to_role(&mut editor, "Colors:Window/BackgroundNormal");
        assert_eq!(editor.view, ThemeMenuView::Common);
    }

    /// A search spans every section and groups the hits.
    #[test]
    fn theme_search_groups_span_sections() {
        let _lang = crate::ui::lang_test_guard();
        let mut editor = ThemeEditorState::default();
        editor.search = "background".to_string();
        editor.fold_query = editor.search.clone();
        let groups = theme_visible_groups(&editor);
        assert!(groups.len() >= 3, "search must hit several sections");
        assert!(groups.iter().all(|(_, r)| !r.is_empty()));
    }

    /// A wide window renders the three columns: menu, list and the live
    /// preview demo (user request 02.01.2027).
    #[test]
    fn theme_workspace_renders_three_columns_wide() {
        let _lang = crate::ui::lang_test_guard();
        let root = std::env::temp_dir().join(format!(
            "basalt-manager-theme-three-col-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("themes");
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::theme::set_test_themes_dir(Some(dir.clone()));
        let tokens = crate::theme::ThemeTokens::basalt_dark(crate::theme::Rgb(139, 92, 246));
        let user_theme =
            crate::theme::catalog::create_user_theme("three-col", "Three col", &tokens).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = SettingsApp::new(shared.clone());
        app.page_mode = true;
        app.settings_tab = TAB_THEME;
        app.draft.theme = user_theme.id.clone();
        let ctx = crate::ui::measure_context();
        let _mg = crate::ui::measure_guard();
        let mut i = egui::RawInput::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
        i.screen_rect = Some(screen);
        i.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(screen),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(i, |ui| app.render(ui));
        out.textures_delta.clear();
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
        let mut texts = Vec::new();
        for sh in &out.shapes {
            walk(&sh.shape, &mut texts);
        }
        let joined = texts.join(" ");
        assert!(
            joined.contains(&i18n::tr("Common colors")),
            "menu must be visible on a wide window"
        );
        assert!(
            joined.contains(&i18n::tr("Basalt Manager")),
            "the live preview demo must be visible on a wide window"
        );
        assert!(
            joined.contains(&i18n::tr("Whole sample")),
            "the full-sample toggle must be visible"
        );
        crate::ui::theme::install(
            &ctx,
            &crate::ui::theme::resolve_configured(crate::theme::THEME_SYSTEM),
        );
        drop(_guard);
        let _ = std::fs::remove_dir_all(&root);
    }
}
