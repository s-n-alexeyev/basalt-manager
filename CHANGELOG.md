# Changelog

All notable changes to `basalt-manager` are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); the project
uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.3.3] — 2026-12-17

### Added
- **The model overview shows more for models that are not on disk yet.** A row that is not
  installed lists the SHA-256 hash from the Hugging Face catalog, and every row falls back to the
  catalog hash when no local verification has been computed; third-party repositories get a
  «Third-party» badge in the overview header; rows with an unfinished `.part` download show a
  «Downloaded {done} / {total} ({pct}%)» fact (for packs, summed over the parts).
- **Every table column auto-sizes on a double-click.** Double-clicking the separator between two
  column headers snaps that column to its contents — in the models table, the engine-versions
  table, the sections table, the metadata tree and the benchmark-history table. Widths chosen by
  the user (double-click or drag) survive list rebuilds, sorting and status ticks.
- **Ctrl+S saves the engine config editor.**

### Changed
- The config editor no longer rewrites the file when nothing changed: saving an unchanged config
  just closes the window — no file write, no backup, no «config changed» side effects.

## [1.3.2] — 2026-12-16

### Added
- **Message windows now stay above every other window.** All question/warning/info/error dialogs
  are shown application-modal, raised and kept on top before they run — on Wayland a message box
  could previously end up behind the application's own windows and look like a freeze.
- **Multi-part model packs are one list row.** A pack (`NAME-01.basalt`, `NAME-02.basalt`, …) shows
  as a single row with the summed size and a «(N parts)» badge. One confirmation starts every
  missing or outdated part as a parallel batch with a single disk-space check for the total;
  deleting the row removes all parts, their metadata and unfinished `.part` files together; SHA-256
  verification walks the parts one after another. The pack is registered in the engine config
  (through part 1) only once every part is on disk — earlier parts finish silently. The app now
  reads the BASALTMF v3 header (part index, part count, pack id, per-section part).
- **Heavy MoE packs get a tuned parameter set.** When a MoE pack is bigger than twice the machine's
  RAM+VRAM (the experts cannot stay in memory and spill to disk), the suggested launch parameters
  switch to the working regime for such models: `max-context` 65536, minimal VRAM reserve (100 MiB),
  `spec` 0, and — for the architectures the engine accepts them — `route-prior`/`route-tail-skip`
  true. The launch-parameters form gained four editable fields for these (`spec`, `suffix-draft`,
  `route-prior`, `route-tail-skip`), each with an «Engine default» first item.
- **The app offers to restart the engine after a config change.** The engine reads its config only
  at start, so after saving the config editor or registering a freshly downloaded model, a running
  engine is asked once whether to restart it (yes → stop + start). Parallel transfers never stack
  these questions.

### Changed
- The launch-parameters form's VRAM-reserve spin accepts values down to 64 MiB (the heavy-MoE set
  uses 100 MiB).

### Fixed
- **Fully downloaded multi-part packs no longer show «Not found on HF».** The pack status was
  computed only from catalog rows of files that are NOT installed locally — installed parts are
  never in that list, so a complete pack always showed «Not found on HF» even when all of its
  parts exist on HF with matching names and sizes. The pack status now also counts a part as
  known on HF when its local row matched the catalog (up to date / update available), and the
  summed remote size and the remote OID fall back to those fields.

## [1.3.1] — 2026-12-12

### Added
- **The Settings dialog is now non-modal** — with Settings open, other windows can be opened
  from the tray icon AND closed normally: the old modal `exec()` blocked input in every other
  window (so a window opened under Settings looked stuck). Save/Cancel/Esc keep the same
  behaviour; reopening Settings raises the existing window.
- **The hover translation waits a full second before firing, and the mouse cursor shows a
  small «busy» badge while the request is in flight** — the dwell timer on key descriptions
  and on config-editor values grew from 400 ms to 1 s, and as soon as a translation request
  starts the cursor switches to the busy pointer (the normal arrow with a small waiting
  badge, BusyCursor — not the full wait cursor) until the answer arrives (or fails);
  cached answers and «Don't translate» never touch the cursor.
- **The models window opens from a cache** — the controller keeps the last successful scan
  (models dir + owner + a fingerprint of the models files). Reopening the window with nothing
  changed shows the data instantly, without the loading overlay or a Hugging Face fetch; any
  change (new/removed/updated model files, a different models dir or owner) triggers a full
  reload, and every explicit refresh/download/delete/settings action rewrites the cache.
- **The translation-source combo has a new option: MyMemory** — a second free, key-less
  translation provider (after Google Translate), with the same per-source caching and silent
  failures; the combo is now Google Translate / MyMemory / Model translation / Don't translate.
- **The translation-source combo has a third option: «Don't translate»** — the hover bubble then
  shows the original English description with no request at all (no Google/model call, no cache).
- **The tray icon now animates while a model is loaded into or unloaded from the engine** — the
  same spinning badge as during downloads, engine installs and engine starts. The tray tooltip
  shows «Loading model: …» / «Unloading model: …» above the loaded-model line; the animation
  stops as soon as the server reports the states settled (or the service goes down).
- **The engine config editor has a collapsible «Launch keys» panel on the right** — it lists every
  launch key the installed engine accepts (from `basalt --help`), shown without the `--` prefix
  together with its description. The panel is hidden by default; the «Launch keys» button in the
  bottom row toggles it. Keys are fetched in the background the first time the panel is shown and
  cached per engine binary (by mtime), so the list always matches the installed engine version.
  A filter field narrows the list by key or description, and clicking a key copies it to the
  clipboard (the panel header briefly confirms «Copied: …»). Grouped flags (e.g. `--top-k`,
  `--top-p`, `--temperature`) appear as separate keys sharing their block's description; repeated
  keys (the `--kv` variants) are merged into one entry.
- **Hovering a launch-key description now translates it into the interface language** — hold the
  pointer over a description for a moment and a small bubble appears next to it with the text
  translated via Google Translate (the free public endpoint, no API key needed) or via the model
  loaded in the engine: a combo under the filter picks the source, and the «Loaded engine model»
  option is only available while a model is actually loaded in the engine (it greys out otherwise,
  and an unloaded model switches the choice back to Google). Model translation asks the engine's
  `/v1/chat/completions` and falls back to Google silently if the request fails. Model translation
  also carries context: a system message explains the domain (command-line options of the Basalt
  inference engine), names the option being described and pins the terminology (KV means the
  key-value attention cache, never kilovolt; state means the KV-cache/model state; established
  technical terms of the target language), so strings like «KV/state capacity» no longer come out
  as «КВ/государственная мощность»; the public Google endpoint accepts no context and stays as-is.
  The translation
  targets the currently selected UI language (nothing happens in English, since the help text is
  already English), is cached per session, and disappears when the pointer leaves, the list is
  scrolled, or the key is clicked. Network failures are silent. The chosen source is remembered in
  the config.
- **Hovering a value in the config editor text shows the same bubble with its key's description** —
  hold the pointer over a value (`max-context`, `kv`, `vision`, `gpu`, …) and a bubble appears with
  the description of the key it belongs to, translated via Google Translate or the loaded engine
  model, plus model-specific facts: the model's own context for `max-context` (the engine default is
  8192, but every model has its own maximum), the list of `kv` values allowed for the model's
  architecture, and vision / peer-GPU support. The pack facts are pre-fetched in the background on
  open and the bubble is completed when they arrive. Hovering the key name itself shows the same
  description bubble, and boolean values (`resident-experts: true`) and the `server.port` key work
  too. The translation-source combo moved from the keys panel to the dialog's bottom row.
- **The setup wizard has an «Engine parameters» block (global for all models)** — five editable
  fields with explanations: keep-experts-in-RAM (on by default) with its budget, prompt-cache
  size, VRAM reserve and RAM reserve. The values are suggested from the detected hardware (the VRAM
  reserve is 5% of the total video memory, the rest are sensible fixed values), remembered in the
  config (`engine_tuning`) and prefilled on a re-run of the wizard; they are written into the engine
  config on finish — a new config file is seeded with them, an existing one gets them merged into
  its `engine` section (with a backup, and a checkbox to skip the merge). The same parameters feed
  the seed config of a later engine install. The hardware is probed in the background before the
  wizard opens, so it never freezes on startup.
- **Settings has an «Engine setup wizard…» button** — it saves the current settings and reopens the
  first-launch wizard, prefilled from the saved config, so the engine paths, launch mode, port and
  parameters can be changed again at any time.
- **The setup dialog is no longer called «first/initial setup» — it is now «Basic setup»**
  («Базовая настройка» in Russian; the other languages switched from the «first/initial» wording
  to «basic» as well). The window title key is unchanged, only the translations were rewritten.
- **The wizard window now auto-sizes to its content and cannot be resized** — like the Settings
  dialog, it is fixed at the size the layout needs (clamped to the screen), the size is recomputed
  whenever the content changes (checkboxes appearing, summary lines), and a size guard snaps any
  window-manager stretch (KDE Wayland) or maximize back. While the wizard is open, no other window
  can be opened: tray left/middle clicks are ignored and the menu entries that open windows are
  disabled (Quit stays available).
- **The engine can now load a model at app start** — Settings gained a «Model at startup:» combo
  under «Load the engine on app start:»: «First in config» (default), «Don't load», or any model
  from the engine config; after the autostarted engine answers, the chosen model is loaded
  automatically (a failure only raises a tray notification, the engine stays running).
- **The wizard's config note is worded more precisely** — «Конфиг движка уже существует, он не будет
  изменён» instead of «…не будет перезаписан» (Russian).
- **Unchecking «Append engine parameters to the config» in the setup wizard now greys out the whole
  global engine-parameters block** — with the checkbox hidden (no config file yet) the parameters
  stay active because they seed the new config.
- **The About dialog's license line now carries a colon** («Лицензия: …» in Russian and the same
  for Ukrainian/Belarusian/Polish) — punctuation aligned with the «Source code:»/«Author:» lines.
- **New glyphs for the engine and the setup wizard** — the «Engine» tray-menu item now carries a
  lightning bolt (inference) instead of the terminal prompt, and the wizard button in Settings
  shows a magic wand with a spark instead of the theme icon / 🧙; both are monochrome menu-style
  glyphs drawn by `make_mono_menu_icon`.
- **Checkbox rows in the wizard and Settings now look like every other row** — the caption moved
  into the right-aligned label column and the bare checkbox indicator sits in the field column
  (applies to the autostart/menu-icons settings rows and the append-parameters/keep-experts/move
  wizard rows); the caption keys carry the language colon.
- **The «apply parameters to the existing config» checkbox is shorter now** — «Дописать параметры
  движка в конфиг» («Append engine parameters to the config») replaces the wordy
  «Применить параметры движка к существующему файлу config».
- **The wizard summary now carries only the engine-config note** — the duplicated bullets about the
  engine files, launch mode and models directory are gone (the form fields and the skip checkbox
  already say it), the config line no longer prints paths and uses a comma instead of a semicolon.
- **The «skip download» checkbox moved to the dialog footer and reads «Basalt already installed —
  don't download»** («Basalt уже установлен — не скачивать») — it now sits on the bottom row to the
  left of the action buttons instead of a line in the middle of the form, with an explicit name
  instead of the vague «already installed — skip download».
- **The wizard's engine-parameters block now shares the main settings grid** — the group box was
  removed (its own layout capped the field column at the spinbox width and pushed all spare space
  into the label column, so the rows lined up against the window edge); the title is now a bold
  spanning label and every parameter row lines up pixel-perfectly with the main rows.
- **Numeric spinboxes are twice as narrow** — the compact width dropped from 150 to 75 px in the
  wizard, the Settings dialog and the model parameters form (the widest value still fits).
- **The wizard's engine parameters are now suggested from the machine's hardware** — the RAM
  reserve follows the total memory (~1%, clamped 1-4 GiB), the prompt cache grows with the free RAM
  (one more per 32 GiB), the expert budget follows the total memory (up to 1/8 of it, capped by half
  of the free RAM); the VRAM reserve stays at 5% of the video memory. The field tooltips say how the
  values are suggested; every field remains editable and remembered in the config.
- **Numeric spinboxes no longer stretch across the whole column** — the port and the engine-
  parameter fields in the wizard, the poll/lines fields in Settings and the VRAM-reserve field in
  the model parameters form are compact controls now.
- **The wizard header no longer claims the engine is not configured yet** — it now neutrally asks
  where the engine, its config file and the models should live («ничего скачиваться не будет» stays),
  so the dialog reads correctly both on the first run and when re-opened from Settings later.
- **Engine parameters now apply immediately after saving the wizard** — the engine reads its config
  only at startup, so when the engine is running and the wizard changed its config (parameters
  merged or seeded, or the config was moved), the app silently restarts the engine right after the
  save instead of leaving the old parameters in effect until a manual restart.

### Fixed
- **The monitoring window no longer leaks QtWebEngine renderer processes.** Every reopen of the
  monitor created a new `QWebEngineView` while the previous window was never destroyed (closing
  only hid it, and signal connections kept the object alive), so each open left a renderer process
  behind — 40–70 MB each, surviving for hours; a day of typical use accumulated ~1.3 GB across
  dozens of renderers. The monitor window is now reused for the lifetime of the app: reopening
  shows the existing window (the page reloads when it was hidden, and the URL follows the
  config), so exactly one renderer exists while the app runs.
- **«Don't translate» now only affects the launch-keys panel** — hovering a key description
  shows nothing there; the config editor keeps its bubble with the original description and
  the model facts (no translation request at all).
- **The config editor is non-modal** — other windows stay operable while it is open, reopening
  raises the existing window, and the post-close cleanup (controller reference, model-list
  reload on changes) runs on every close path.
- **The config editor window now remembers its size and position** — the size was only written
  when the window was closed via the title-bar X (the «Save»/«Close» buttons and Esc bypassed it),
  and the position was never saved at all; both are now saved on every close path and restored on
  reopen (a position outside all screens is ignored, old size-only records keep working).
- **«Don't translate» no longer shows a bubble in the launch-keys panel** — with the source set
  to «Don't translate», hovering a key description shows nothing at all (no bubble, no request);
  the config editor keeps its bubble with the original description and the model facts, which
  stay useful without a translation.
- **Switching the translation source now actually changes the translation** — the hover bubble's
  cache was shared between Google Translate and the engine model, so after switching the combo the
  same (old source's) text kept showing up. The cache is keyed per source now, switching hides the
  open bubble and stale in-flight replies of the previous source no longer pop it up.
- **Open transient windows now switch language live too** — the engine config editor, the engine
  version picker and the model launch-parameters form kept the old language until they were
  reopened; they now retranslate on the fly (titles, buttons, table headers, combo items,
  placeholders, tooltips, hardware hints and the JSON status line), and the controller redraws
  them through their references when the language changes.
- **The «Loaded engine model» translation option can now actually be picked** — the combo item was
  left without the `ItemIsSelectable` flag while being enabled, so it looked available but clicks
  on it did nothing; the enabled/disabled state now only toggles the `ItemIsEnabled` flag.
- **The Settings window keeps its compact fixed width even on Wayland** — right after the dialog is
  shown a repeated re-assert (0/60/150/400 ms) restores the fixed 520 px width and centers the
  window on screen, and a persistent size guard snaps any window-manager stretch or maximize back
  to the fixed size while the dialog is open, so the window can no longer be stretched to the full
  screen width.

### Changed
- **The release archive now ships the executable only** — the translation catalogs are bundled
  inside the bundle itself, so the standalone `locales/` folder is no longer part of the download;
  external overrides keep working via the «Translations folder» setting or `$BASALT_LOCALES`.
- **The update-check row is now «Basalt update» («Обновление basalt»)** — the label names the engine
  being updated; the interval combo under it remains the single parameter of the update checks.
- **Settings rows are shorter and clearer.** The update-check row is now «Update check:» and the
  interval combo is its **single** parameter: the redundant «Check for engine updates on startup»
  checkbox was removed — any interval keeps both the ~4 s startup check and the periodic one, and
  «Never» disables all of them. The tray-click rows are now «Left mouse button click:» /
  «Middle mouse button click:» (the label names the mouse button, not the tray icon), and
  «Keep old versions:» got a grammatical Russian rendering («Предыдущие версии:» — the old
  «Хранить предыдущих версий:» was ungrammatical; the English key is unchanged).
- **The sudo-password status is a short state now** — «Saved» / «Entered» / «Not saved» instead of
  full sentences, and a stored hash takes priority over a session-typed one: «Задать…» stores the
  password immediately, so the status right after it says «Saved» (was «Entered for this session»).
- **The translation-source option is «Model translation»** (was «Loaded engine model») — the name
  says what the option does (translate through the loaded engine model), not when it is available.

### Changed
- **The engine config editor remembers its window size** — like the models, log, monitor and
  engine-version windows, the size you resize it to is stored in the config (`window_sizes`) and
  restored on the next open; the default is 860×620.
- **All Settings row labels now end with a colon** — «Keep old versions» and «Translations folder»
  were the two holdouts; the colon is part of the label key and of every translation (following
  each language's punctuation convention, e.g. « :» in French, «：» in Japanese/Chinese). The
  folder-picker window title keeps its colon-less caption.
- **The Settings dialog is no longer resizable** — like the About dialog, its window size is fixed
  and content-driven: 520 px wide with the height taken from `sizeHint()`, and the fixed size is
  recomputed on a live language switch. The window size is still not remembered between sessions.
- **Computing a model's SHA-256 no longer freezes the UI** — the hash now runs in a background
  `ShasumWorker` with a per-chunk cancel check. The progress shows in the model row: the status cell
  prints the percentage (amber, like a download) with a «done / total (pct%)» tooltip, and the row
  gets the same translucent fill as a downloading row. While the selected model is being checked the
  «Compute SHA-256» button (and its context-menu entry) becomes «Cancel verification»; cancelling is
  silent — no digest is cached and the row returns to its base status.

- **The models window's bottom-right corner is now empty** — the status text label next to the engine buttons
  (`server_status_lbl`) was removed along with every write to it; loaded/loading/problematic server states are conveyed
  by the row color, the row animation and the transformer button alone.
- **The engine now reports a model failure in a separate dialog** — when a pushed `/v1/models` state map transitions a
  model into `error`/`failed`/`unsupported`, one critical message box lists the affected models («Model load failed»,
  «The server does not support loading this model»); it fires once per model+state and pops again when the model
  leaves the error state and falls back into it.
- **The engine config editor got line numbers** — a gutter with right-aligned line numbers, the active line brighter,
  width grows with the line count (`JsonCodeEditor` + `_LineNumberArea`).
- **Internal refactoring, no behavior change**: shared `start_worker()` (the QThread+worker wiring pipeline), module-level
  `park_zombie()`, `_http_open`/`_http_json` (single User-Agent + `with`-closed reads), and `warn_box`/`info_box`/`crit_box`
  replaced repeated boilerplate in ~20 places.

### Fixed
- **The «Launch keys» panel no longer shows «Engine help is not available» on a working install** —
  `basalt --help` writes its entire output to stderr (stdout is empty), and the fetch only read
  stdout, so the parsed key list was always empty. The fetch now falls back to stderr when stdout
  is empty (a non-zero exit code still yields an empty string).
- **«Load into Engine» for a model that is not in the engine config now offers to add it** — instead of the dead-end
  «Model … is not in the Basalt configuration» warning (or a 404), the click first re-reads the config and then asks
  «Model {name} is not in the engine configuration. Add it there and load?». Consent runs the same registration
  pipeline as after a download (Blackwell guard, alias prompt, hardware-prefilled parameter form), then the engine
  restarts silently and the load repeats; refusal does nothing. A 404 from a config that changed mid-flight offers
  the same.

### Changed
- **The engine-config editor's «Missing Models…» button is now «Check Models» and reconciles both ways**: it adds
  `*.basalt` files missing from the config AND removes config entries whose files no longer exist (absolute paths
  only), with one question showing both counts and the result written into the editor — disk still only via «Save».
- **The engine-config editor got live JSON tooling**: syntax highlighting (keys/strings/numbers/literals/punctuation,
  dark- and light-theme palettes) and a debounced validation line under the editor showing
  «Invalid JSON at line {line}, column {col}: {reason}» (hidden while valid); «Save» keeps its explicit
  invalid-JSON override.
- **Deleting a model now removes its entry from the engine config too** — previously only the `.basalt` file was
  deleted and the config kept a dangling entry (the engine listed a model that no longer existed). Removal matches
  by exact path / realpath / same-directory basename, runs through the privileged read/write path (backup kept), and
  a failure to clean the config is reported separately (the file itself is already gone).
- **Engine install now actually animates the tray icon** — the spinner timer was not started, so the badge painted a
  frozen progress ring for the whole install; starting an engine (autostart, menu, models window) now spins the
  tray icon too, until the service reports active or 60 s pass.

### Changed
- **Menu icons are enabled by default** on a fresh configuration (existing configs keep their saved choice).
- **The launch command field is always filled** — also in daemon mode (from the saved value or derived from the
  engine directory + config path) — and changing the engine config path in Settings rebuilds BOTH launch paths
  regardless of the mode: the `--config` token in the launch command and the systemd unit (when it exists), so
  switching launch modes always uses up-to-date paths. The setup wizard writes `launch_command` in daemon mode too.
- **The engine config file now always exists** — the engine refuses to start without `basalt_config.json`, but the
  first-run wizard (and deleting/moving the file) left it missing. A minimal seed — `{"version": 2, "server":
  {"port": P}, "models": []}` plus the same hardware-tuned `engine` block the installer writes — is now created
  automatically at the end of the wizard, after saving Settings, and before every engine start (an empty-models seed
  fails startup with a clear «add a model first» message instead of crash-looping the engine).
- **Changing the engine config path in Settings now rebuilds both launch paths** — the launch command's `--config`
  token (all other user flags preserved; appended if absent) and the systemd unit's ExecStart — and silently restarts
  a running engine to pick the new file up (Save is the consent; a stopped engine stays stopped).
- **The app no longer crashes on startup** — the tray menu item «Engine (version)…» read the engine-install
  state before it was initialized in the controller, so the first launch of the 1.3.0 code died with
  `AttributeError: … '_engine_install_thread'`. All controller state is now initialized before the tray
  menu and timers are built, and a static test guards the initialization order.

### Changed
- **The app never restarts itself anymore** — the «Restart the app?» offer after an engine install/update and the
  whole self-restart machinery were removed. Updating or switching the engine version restarts only the **engine**
  (daemon mode: the installer restarts the service; command mode: the controller restarts the live process).
- **Model loading is now visible where it happens**: while the engine is loading/unloading a model (or our request is
  in flight), its table row gets a walking blue band animation (no percent — the engine reports none); the duplicate
  «Loading…» text label next to the buttons was removed (the transformer button already says it).
- **No more success popups**: loading/unloading a model into the engine and saving the engine config never open a
  modal on success (feedback: the row turns green / the editor simply closes on Save). Errors still show dialogs.
- **A model you just added to the config loads with one click** — the running engine doesn't know new config entries
  (it reads the config only at startup), so a `404` on load silently restarts the engine and repeats the request when
  it's back (one restart per click, no restart loops, no questions; a model genuinely absent from the config still
  shows the old warning).
- **Settings apply immediately after Save** — no app restart: the monitor URL/API-key cache is reset and the open
  models window silently reloads (new models dir, aliases from the config, server address).
- **The first-run wizard and Settings no longer hide behind «empty = auto»** — every path field is pre-filled with a
  concrete value: engine dir `/opt/basalt` (the wizard used to pre-fill the unit's legacy `/opt/Basalt` — the user's
  default is lowercase `/opt/basalt`), engine config `~/.basalt/basalt_config.json`, models dir `~/.basalt/models`
  (a saved setting wins over the default everywhere). A cleared field is now a validation error, never a silent
  auto-detect fallback.
- **Right-click a model row — the full set of commands, not just Benchmark**: load into / unload from the
  engine, download / update / stop download (multi-selection → «Download selected (N)»), delete, compute
  SHA-256, edit config, benchmark. Items enable exactly like the buttons below the panels and run the very
  same handlers.
- **«Load into Engine» with the engine not running no longer shows an error — it starts the engine** and
  repeats the request once the server answers (the button reads «Starting engine…» while waiting; a
  warning appears only if the engine does not come up within ~90 s or the retried request itself fails —
  the app never loops trying to start it).
- **First setup now configures models for THIS machine, not just lists them**:
  the «add the models folder to the engine config» step used to register bare `{alias, model}` entries
  whenever the hardware cache was still cold (the real complaint — a config like that gets you nothing
  useful); it now always warms the hardware info, tunes every new entry with the same per-architecture
  parameters as the manual add flow, and additionally offers to **fix existing bare entries** in the
  config (entries without `kv`/`max-context`/`gpu`) — hand-tuned entries are never touched.
- **The seeded engine config carries a hardware-tuned `engine` block** (per the engine docs):
  `prompt-cache 4` on machines with <32 GiB RAM, `vram-reserve-mib 1024` on small-VRAM cards,
  `ram-reserve-mib 1024` on ≥32 GiB hosts, and `resident-experts` + `resident-budget-gib 8` when the
  models folder actually holds a MoE pack and there is >12 GiB of free RAM.
- **New default paths** — a fresh installation now goes to **`/opt/basalt`**, the engine config defaults to
  **`~/.basalt/basalt_config.json`**, models to **`~/.basalt/models`**, and a brand-new configuration starts
  in **launch-command** mode (existing settings and detected installations keep whatever they already use;
  `/opt/Basalt` is still found everywhere it used to be found).
- **The setup wizard moves the engine config to `~/.basalt/basalt_config.json` by default** — when it finds an
  existing config elsewhere, that new home path is what the config field is prefilled with and the «Move the
  engine config…» checkbox comes pre-checked (unchecking it puts the original path back). A move is a copy
  only: relative model paths are made absolute, the original file is never touched, and the new file stays
  user-owned — for a readable config and a writable home folder no sudo is asked at all. The settings and the
  launch command/systemd unit (`--config`, then `daemon-reload` and an optional engine restart) follow the
  move; if the move fails (no password, invalid JSON, unwritable target) **nothing is saved** — the message
  says so and the wizard reopens instead of quietly keeping the old path. The models directory the wizard
  shows is now saved explicitly, and `~/…` is accepted in every path field.
- **The wizard's folder wins over auto-detection** — installs and updates (version chooser, automatic update
  check) now use the engine directory, engine config and models directory from the settings; the systemd-unit
  detection is only consulted when no wizard setup exists. Previously an update could land in `/opt/Basalt`
  while the user had chosen `/opt/basalt` in the wizard.
- **Engine installation shows visible progress** — the tray menu item turns into «Installing engine… 37%»,
  the tray tooltip gets «…: installing engine (37%)» and the icon's progress ring follows the download, with
  the spinner running until the install finishes.
- **Models already in the models directory are offered to the engine config after the first setup** — when
  the wizard finishes («skip download») or a fresh install completes, the app scans the models directory for
  `*.basalt` files missing from the engine config and, after one question, registers them in a single write
  (aliases and per-hardware parameters picked automatically); declining leaves the config untouched.
- **After a fresh install the app no longer offers to restart itself** — that question made no sense there
  (nothing needed reloading); it just opens the models window. The restart offer stays for updates.

### Fixed
- **The models directory is no longer detected as `/etc/systemd/system`** — paths coming from the
  `systemctl cat` header comment (`# /etc/systemd/system/<service>.service`) and other systemd directories
  are excluded from the candidates, and the last-resort fallback refuses system folders entirely, ending at
  `~/.basalt/models` instead of a random existing directory.
- **Home config/models files are created as the user, not root** — the installer's seed config, the models
  directory and the engine-config backup during an update are now written/copied directly first and only fall
  back to sudo when that fails, so files under `~/.basalt` stay user-owned and editable without root.
- **Engine installation no longer freezes the app and no longer dies silently on a fresh machine** — the
  release archive used to be downloaded with a single blocking read on the UI thread (the tray stopped
  answering for the whole download), and on a computer without the engine the download ended in an
  error only visible as a tray bubble («Could not determine target directory») after the wasted traffic.
  Installation now runs in a background worker (`EngineInstallWorker`) with progress, the target
  directory is resolved **before** downloading, and a fatal failure shows a visible error dialog.
- **Engine update in «launch command» mode restarts correctly** — the old code always ran
  `systemctl restart`, which does nothing for an app-owned command process; a live command installation is
  now restarted through the app's own stop/start, and only daemon installations use systemctl.
- **A failed service restart after replacing engine files is no longer reported as a full failure** —
  the files are installed, so the user gets a warning («…the service failed to restart: …»), not an error.
- **The engine is no longer started when the engine config has no models** — the engine refuses such a
  config («"models" must be a list of at least one…»), so on-launch autostart and start actions now check
  first and report «add a model in the models manager first» instead of spawning a process that dies; an
  unreadable or unknown config still never blocks a start.
- **A leftover systemd service no longer fights the launch-command mode** — after choosing command mode in
  the wizard, an still-active/enabled `<service>` unit (e.g. an old daemon installation holding the port) is
  detected and, on confirmation, stopped and disabled through sudo.

### Added
- **First-launch setup wizard runs before anything is downloaded** (`SetupWizardDialog`): the app asks where
  the engine should be installed (default `/opt/basalt`), how it should run — **system service (systemd)** or
  **launch command (run by the app)** — on which **port** (default 8080), where the engine config file lives,
  and where models should be kept (empty = auto-detected). Every field is prefilled from what the system
  already has, a live summary lists exactly what will be created, and a checkbox skips the download when an
  engine is already installed in the chosen directory (only the settings get saved). The wizard appears on a
  fresh configuration and again whenever something required goes missing (engine binary, engine config,
  models directory); update checks are paused while it is open.
- **Everything the wizard picks is remembered** (`engine_dir`, `setup_done` in the settings): later installs —
  from the version chooser or the automatic update check — use the same directory, the same engine config path
  (`--config` in the systemd unit and in the launch command) and the same models directory. An engine config
  that lives outside the `config` folder of the installation (or in a completely different place) now survives
  an update, and the models directory is created if missing.
- **Fresh install does not start an engine without models** — a seed engine config (`{"version": 2, "server":
  {"port": P}, "models": []}`) is written with the chosen port, the systemd unit is written and enabled for
  boot but not started, and the app says to download a model as the next step (and opens the models window).
  If the latest release cannot be fetched, that is reported instead of silently doing nothing.
- **Sudo password is asked before the download starts** — refusing it cancels the installation without
  any network traffic; the in-progress install is cancelled when the app quits.

## [1.3.0] — 2026-12-08

### Changed
- **Free space is checked before every download** (fresh, resumed and retried alike): if the file cannot
  fit, an error is shown and the download does not start; if the volume would be left with ≤10% free, the
  app warns and asks whether to download anyway.
- **A third-party model keeps its repository visible after the download finishes** — the repo is read
  from the download URL stored in the file's `.cache/huggingface/download/<name>.metadata` (previously
  only official-owner URLs were recognized, so downloaded third-party files showed «—» / «Not found on
  HF»); such rows also get the third-party tooltip and updatable download URL.
- **The tab is «Sections» now** — no «file» in the name or caption; it had shown only sections since
  the previous cleanup.
- **The Overview path is a link again** — clicking it opens the model's folder in the system file manager.
- **Pack metadata opens collapsed** — the «Pack Metadata» tree shows all key groups collapsed; typing
  in the filter expands only matching groups.
- The tray item «Движок (version)…» icon is a **terminal with a `>_` prompt** — the first chip variant
  was rejected: at menu size it looked like the Settings gear.
- **The status column of a downloading row shows just the percent with two decimals** (e.g. «99.34%») —
  the long «Downloading: 262.42 GB / 265.86 GB» text was cut off by the column width anyway; the full
  byte line moved to the row tooltip. The amber color and the row-wide progress fill are unchanged.
- **A partial download row says just «Partial» / «Недокачана»** (installed rows: «Up to date ·
  недокачано») — the byte size was dropped from the cell and moved to the row tooltip together with
  the `.part` file path.
- **File paths are no longer abbreviated** — the model Overview shows the full path.
- **The «File & sections» tab no longer duplicates the Overview** — it now contains only the pack's
  section table. The computed **SHA-256** moved into the Overview facts (it appears right after
  «Compute SHA-256»), and the facts list was ordered as *Status → Disk size → HF size → Modified →
  Path → SHA-256* (the size labels are now «Размер на диске» / «HF размер»).
- **«Удалить выбранную» is no longer blocked by an unrelated download** — the delete button is disabled
  only when one of the *selected* rows is itself downloading (previously any active transfer disabled
  deleting any model).
- The tray item «Движок (version)…» got a matching icon: a **chip glyph** instead of the circular
  update arrow.

### Added
- **Engine version selection.** The tray item «Update Engine» became **«Движок (0.7.1)…»** — it shows
  the installed version and opens a dialog (instantly, releases load in the background) listing the
  **15 newest** releases from the repository (releases without an archive for this platform are shown
  but not selectable). Any version can be installed — including a **downgrade**.
  Installing an older version warns and then turns off the automatic update checks (otherwise the app
  would immediately offer to go back to the newest version); installing a version at least as new as
  the latest release turns them back on. Checks can always be re-enabled manually in Settings. The
  dialog's size is remembered like other windows (`engine_version` added to the window defaults).
  The table is just «Version | Date» — the installed version is **highlighted by row color** (the same
  green as a loaded model in the models window), no status column; newer/older is obvious from the
  sort order, and pre-release / no-archive notes live in the row tooltip.

### Changed
- **The script file is now `basalt-manager.py`** (was the extension-less `basalt-manager`) and all
  comments — including the `#!` shebang — were removed from it, so it is started with
  `python3 basalt-manager.py`. The bundled onefile binary is still named `basalt-manager`.
- **Settings dialog size follows its content** (width 520, height from the form) and is no longer
  remembered — stale saved sizes only made the window open stretched or clipped. `settings` was
  removed from the window-size defaults (an old entry left in a config file is simply ignored).
- **The About window got leaner:** the «Close» and «Copy Email» buttons are gone (Esc/Ctrl+Q or
  clicking away closes it) and the window no longer has a hard-coded width — its fixed size is
  computed from the text itself (longest line, real line count, current font), so it looks right
  in every language.
- **Window defaults target HD screens (1366×768):** monitor 980×640, models 940×580, log 760×460
  (the monitor window used to be taller than a whole HD screen). Restored window sizes are now
  clamped to ~90% of the screen's available area when a window opens, so a config carried over from
  a bigger monitor — or a maximized window — no longer opens off-screen or oversized.
- **Translations were rebuilt from the ground up.** The embedded base64 translation blobs are gone.
  The app now uses a gettext-style model where the **English text written at each call site is the
  lookup key**: `tr("Settings")` returns the current language's translation, or the English literal
  itself when no translation exists. The app therefore always works, even with no catalog at all.
- **One self-describing file per language** in `locales/` — a human-readable English file name (e.g.
  `Russian.json`) containing `{code, name, strings}`: `code` is the language's ISO 639-1 tag (the
  machine identity and how *Auto-detect* matches the system language), `name` the picker label, and
  `strings` a map of *English → translation*. The file name is purely for humans; the app keys
  languages by `code`. Adding
  or fixing a language is now just editing a JSON file — no code change, no rebuild. Languages are
  listed alphabetically by `name`, with *Auto-detect* always first.
- **The interface language applies live.** Picking a language in Settings re-translates the tray
  menu, tooltip and status line, and **every open window immediately** — Models, Benchmark, Log,
  Monitor and About included (titles, buttons, tabs, table headers, placeholders and tooltips; the
  models panel and table rows rebuild in place keeping the selection; the About window re-computes
  its size from the new text).
- The catalog search order is `$BASALT_LOCALES` → the `locales_dir` setting → a `locales/` folder
  next to the program. `locales_dir`/`$BASALT_LOCALES` **overlay** the bundled catalog per key, so a
  distribution can override a handful of strings or add a community language without copying all keys.
- The application is named `basalt-manager` everywhere (the extra `(basalt)` label in the title and
  About box was removed).
- Project home moved to `s-n-alexeyev/basalt-manager`.

### Added
- `tools/check_locales.py` — validates every `locales/*.json` (schema + `{placeholder}` parity, so
  a bad translation can never crash string formatting) and reports coverage of **every key the app
  asks the catalog for** — `tr("…")` literals, live-language widget registries (`_reg_text` etc.),
  `add_row("…")` settings labels, `*_en` assignments, tuple row-hints and the English values of the
  dynamic lookup dicts — with a missing translation reported as an error. The reverse direction (a
  catalog key no longer requested by the code) is reported as a warning so dead strings surface.
- The offscreen test suite now lives in the repo: `tests/t15..t23_test.py` + `tools/run_tests.sh`
  (loads `basalt-manager.py` directly via importlib; `./tools/run_tests.sh` runs all, or pass
  numbers). Test 23 covers live language switching of all windows (zero Cyrillic after ru→en).

### Changed
- **One status poller.** `/v1/models` is fetched once per tick and shared between the tray tooltip
  and the models window (the window's own second poller is gone). The status tick now defaults to
  5 s and automatically tightens to 2 s while any window is open; tray menu items are rewritten
  only when their text actually changes.
- Dead code removed: unused helpers (`suggest_context`, `bench_busy`), the `TRANSLATIONS`/
  `BASE_TEMPLATE` compatibility shims, and 23 obsolete translation keys per language (old updater
  messages, removed buttons, retired advice texts) — 345 catalog lines across all 15 languages.
  The eight background workers now share a `CancellableWorker` base (cancel flag + `cancel()`).
- The `--self-test` failure message is in English (it was the last Cyrillic UI-adjacent string).

### Fixed
- The model **Overview panel** could show «Failed to check models» instead of the architecture facts
  (layers / hidden size / heads / experts): a few label lookups still used the pre-gettext dictionary
  keys and failed at runtime; they now go through `tr()` like everything else.
- Live language switching re-translated **the entire Settings dialog** — previously only the title
  and row labels followed the new language while checkboxes, buttons, combo items and tooltips stayed
  in the old one, so switching produced a mixed-language window. All combos are now rebuilt in the
  new language keeping the selected value (signals blocked, so the rebuild cannot re-trigger a
  language change).

### Removed
- The base64 locale blobs and the `sync_locales.py` / `export_locales.py` / `add_key_locales.py`
  build helpers they required (obsolete under the file-based catalog).

## [1.2.0] and earlier

The single-file tray application for managing the **basalt** inference engine: systemd/command-mode
service control, Hugging Face model downloads with resumable partials and SHA-256 verification,
engine updates, logs, a web monitor, model-configuration by hardware/architecture, and benchmarks.
