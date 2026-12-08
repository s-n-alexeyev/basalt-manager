# basalt-manager

A small single-file tray application for Linux that manages the **basalt** inference engine:
start/stop the service, download and manage models from Hugging Face, keep the engine up to date,
read its logs, open the web monitor, tune per-model launch parameters for your hardware, and run
benchmarks — all from the system tray.

It is written in Python with PyQt6 and ships as a single script (or a single self-contained
executable). No daemon, no web server of its own.

---

## Features

- **Service control.** Manages basalt either as a **systemd** service or as a locally launched
  **command**. Status is shown in the tray (dot colour + tooltip) and refreshed automatically.
  Privileged actions use `sudo` and the root password is requested lazily, only when really needed.
- **Model management (Hugging Face).** Browse the official owner and search HF-wide, download
  models with **resumable partial downloads** (HTTP `Range`), **SHA-256** verification, and
  registration into the engine's own model config. Parallel downloads, honest network-error
  handling, and automatic reconnection are built in. Nothing downloaded is silently discarded: a
  corrupt part is kept aside (`.part.sha-bad-*`), a stopped download keeps its `.part`, and previous
  versions are pruned so they never pile up invisibly.
- **Model parameters by hardware & architecture.** When you add a model, launch parameters
  (`kv`, `max-context`, `gpu`, `gpu-mode`, `vision`, `vram-reserve-mib`) are suggested from the GGUF
  pack's architecture and the detected GPUs/VRAM. A model already loaded into the engine is shown by
  row colour; you can load/unload it from the same window.
- **Engine version.** Pick any release from the repository («Движок (0.7.1)…» shows the installed
  version): install, reinstall, or downgrade to an older release (architecture-matched archive). The
  install directory is replaced (keeping `config`), the service is restarted. Downgrading turns off
  the automatic background update checks (the app would otherwise offer to go back to the newest
  version); they turn back on when you install a recent version again.
- **Logs & monitor.** The first engine log view is the engine's own in-memory log (`/api/logs`), with
  the API key taken from the launch command/unit; `journalctl` and the command stdout log are used as
  fallbacks. The web monitor opens in an embedded QtWebEngine view (with an install hint when
  QtWebEngine is absent).
- **Benchmarks.** Runs the engine's own `basalt-bench` / `basalt-probe` utilities with ready-made
  presets, keeps history, and shows a live log. (A real run touches the live engine — it always asks.)
- **Internationalization.** 16 languages ship with the app and the language can be switched live.
  Translations live in editable JSON files — see [Translations](#translations).

## Requirements

- **Linux** (uses `systemd`, `sudo`, `faillock`, `/proc`).
- **Python 3.10+** with **PyQt6**. `PyQt6-WebEngine` is optional and only needed for the monitor.
- `sudo`, a `systemd` unit for basalt (or a command), and `faillock` for the service actions.

## Run

```bash
python3 basalt-manager        # or: ./basalt-manager
```

A second copy of the running instance is blocked by a single-instance lock. If a *different* file is
already running, the app tells you both paths instead of silently exiting.

Launching does **not** ask for the root password; it is requested the first time an action actually
needs it. Only a salted SHA-256 of the password is stored, never the password itself.

> Quitting the app stops the managed engine (after a confirmation) and cancels any active downloads.

### Single self-contained executable (optional)

```bash
./build.sh                    # → dist/basalt-manager
```

This builds a PyInstaller onefile bundle (Qt + QtWebEngine + the `locales/` catalog are packed
inside, so the binary needs nothing next to it). The original script always remains the primary
artifact. Building requires a venv with `pyinstaller PyQt6 PyQt6-WebEngine`; see the comment at the
top of `build.sh`.

### Self-check without starting the tray

```bash
python3 basalt-manager --self-test
```

Prints the resolved paths, Python/Qt/WebEngine status and the number of languages found in the
catalog, then exits — useful as a smoke gate after packaging or deployment.

## Configuration

Settings live in `~/.config/basalt-manager/config.json` (created on first run) and are editable in
**Settings**. Highlights: the systemd service name, launch mode/command, models directory and engine
config file (both auto-detected when left empty), tray-click actions, tray icon theme, periodic
update-check interval, how many previous model versions to keep, the **interface language**, and an
external **translations folder**. An optional partial-download registry lives beside the config.

## Translations

basalt-manager is localized into 16 languages, and the language applies **live** — pick one in
Settings and the tray menu, tooltip, status line and the whole Settings dialog re-translate
immediately (other open windows update when reopened).

The model is **gettext-style with English-as-key**: the English text you see at a call site *is* the
lookup key. `tr("Settings")` returns the current language's translation for "Settings", or the
English text itself if that string has not been translated. Because English is inline in the code,
the app is fully functional with no translation files at all — missing translations just fall back to
English, one string at a time.

### File format

Each language is one JSON file in `locales/`. The **file name is for humans** — give it an English
name (e.g. `Russian.json`, `German.json`, `Arabic.json`). The application identifies the language by
the **`code` field inside the file**, not by the file name.

```json
{
  "code": "de",
  "name": "Deutsch",
  "strings": {
    "Settings": "Einstellungen",
    "Quit": "Beenden"
  }
}
```

- `code` — the language's **ISO 639-1** tag (see [Language codes](#language-codes-for-translators)). It
  is the machine identity: how the language is stored in the config and how *Auto-detect* matches your
  system language. `en` is the built-in fallback and has no file.
- `name` — the label shown in the language picker (and the natural choice for the file name).
- `strings` — a map of the **exact English text** → your translation. Only the strings you list are
  translated; everything else falls back to English, one string at a time.

The picker lists languages alphabetically by their `name`, and *Auto-detect* is always listed first.

### Language codes (for translators)

The `code` is **not invented here** — it is the ISO 639-1 tag, the same two-letter code every OS,
browser and toolkit uses (`ru`, `de`, `es`, `pt`, `ja`, `ar`, `uk`, …; regional variants use BCP 47,
e.g. `pt-BR`). Find your language's code in the [ISO 639-1 list](https://en.wikipedia.org/wiki/List_of_ISO_639-1_codes),
or check what your system already reports (your locale is exactly this code plus a region). You usually
do not need to look it up at all: **copy an existing file** and keep its `code`. If the `code` is
missing or wrong, the language **still appears in the menu and works when selected by hand** — you only
lose automatic selection. `tools/check_locales.py` prints the current codes and warns about ones that do
not look like a language tag, so a typo is caught, not a crash.

### Add a language

1. Copy an existing file (e.g. `locales/German.json`) to an English name of your own (`locales/Marathi.json`),
   set `code` to your language's ISO 639-1 tag, set `name` to the language as its speakers write it,
   and translate the values in `strings`. You do **not** have to translate every string — untranslated
   ones fall back to English.
2. Validate: `python3 tools/check_locales.py`. It checks the schema and unique codes and, importantly,
   that every `{placeholder}` used in a translation also exists in its English key (an extra placeholder
   would crash string formatting at runtime); it also reports per-language coverage.

You can also keep translations **outside** the install: point the `locales_dir` setting (or the
`$BASALT_LOCALES` environment variable, which wins) at a folder of these files. Such a folder is
**merged over** the bundled catalog by key, so a distribution or community can override just a few
strings, or ship a whole extra language, without touching the program. A broken/invalid file is
skipped rather than aborting startup.

## Development

- Verify edits with `python3 -m py_compile basalt-manager`.
- `tools/check_locales.py` validates the translation catalog.
- There is no test suite, CI, or dependency manifest committed here; the project intentionally stays
  a single self-contained script plus a `locales/` catalog.

## Repository layout

```
basalt-manager          # the application (single file)
locales/*.json          # one translation file per language (English file name; identity = "code" field)
tools/check_locales.py  # catalog validator
basalt-manager.spec     # PyInstaller spec (bundles locales/ into the onefile binary)
build.sh                # builds dist/basalt-manager
```

## License

GNU GPL v3 — see `LICENSE`.
