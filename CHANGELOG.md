# Changelog

All notable changes to `basalt-manager` are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); the project
uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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
