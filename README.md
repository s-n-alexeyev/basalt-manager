# <img src="pics/app-icon.svg" width="24" alt="basalt-manager"> basalt-manager

[![Release](https://img.shields.io/github/v/release/s-n-alexeyev/basalt-manager?label=release&color=blue)](https://github.com/s-n-alexeyev/basalt-manager/releases/latest)
![Python](https://img.shields.io/badge/python-3.10%2B-blue)
![Qt](https://img.shields.io/badge/Qt-6%20PyQt6-green)
![Platform](https://img.shields.io/badge/platform-Linux-lightgrey)
[![License: GPL v3](https://img.shields.io/badge/license-GPLv3-blue)](LICENSE)

A small single-file tray application for Linux that manages the **basalt** inference engine:
start/stop the service, download and manage models from Hugging Face, keep the engine up to date,
read its logs, open the web monitor, tune per-model launch parameters for your hardware, and run
benchmarks — all from the system tray.

It is written in Python with PyQt6 and ships as a single script (or a single self-contained
executable). No daemon, no web server of its own.

## Contents

- [Features](#features)
- [Usage](#usage) — [tray menu](#tray-icon-and-menu) · [models manager](#models-manager) · [settings](#settings) · [monitoring](#monitoring) · [logs, engine, wizard](#logs-engine-versions-and-first-run-wizard)
- [Requirements](#requirements)
- [Run](#run) · [build a self-contained executable](#single-self-contained-executable-optional)
- [Configuration](#configuration)
- [Translations](#translations)
- [Development](#development)
- [Repository layout](#repository-layout)
- [License](#license)

## Features

- **Service control.** Manages basalt either as a **systemd** service or as a locally launched
  **command**. Status is shown in the tray (dot colour + tooltip) and refreshed automatically.
  Privileged actions use `sudo` and the root password is requested lazily, only when really needed.
- **Autostart.** Optionally starts the engine when the app launches and loads a chosen model (or
  none); the engine is kept lazy until that moment, so the first model you pick loads immediately.
- **Model management (Hugging Face).** Browse the official owner and search HF-wide, download
  models with **resumable partial downloads** (HTTP `Range`), **SHA-256** verification, and
  registration into the engine's own model config. Parallel downloads, honest network-error
  handling, and automatic reconnection are built in. Nothing downloaded is silently discarded: a
  corrupt part is kept aside (`.part.sha-bad-*`), a stopped download keeps its `.part`, and previous
  versions are pruned so they never pile up invisibly. **Multi-part packs** (`NAME-01.basalt`,
  `NAME-02.basalt`, …) appear as a single row with the summed size; every missing or outdated part
  downloads as one batch, and the pack is registered in the engine config only once all of its
  parts are on disk.
- **Model parameters by hardware & architecture.** When you add a model, launch parameters
  (`kv`, `max-context`, `gpu`, `gpu-mode`, `vision`, `vram-reserve-mib`, `spec`, `suffix-draft`,
  `route-prior`, `route-tail-skip`) are suggested from the GGUF pack's architecture and the
  detected GPUs/VRAM; a very large MoE pack (bigger than twice the machine's RAM+VRAM — the experts
  cannot stay in memory) gets the tuned set for that regime: small context, minimal VRAM reserve,
  drafter windows off and lossy routing flags where the engine accepts them. Every field stays
  editable. A model already loaded into the engine is shown by row colour; you can load/unload it
  from the same window.
- **Engine version.** Pick any release from the repository («Engine (0.7.2)…» shows the installed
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

## Usage

### Tray icon and menu

![Tray menu](pics/tray-menu.png)

The tray icon carries the state: a **green dot** means the engine is active, a grey one — stopped.
The tooltip lists the service status, the model currently loaded into the engine, and every active
download with its percentage. The menu:

| Item | What it does |
| --- | --- |
| **Stop / Start basalt** | Service control (the sudo password is asked only on the first privileged action). |
| **View Logs** | The engine log window (see [Logs](#logs-engine-versions-and-first-run-wizard)). |
| **Monitoring** | The engine web dashboard in an embedded view (see [Monitoring](#monitoring)). |
| **Models Manager** | The model window (see [Models manager](#models-manager)). |
| **Engine (x.y.z)…** | Installed engine version; opens the releases list to install / reinstall / downgrade. |
| **Settings** | The settings dialog (see [Settings](#settings)). |
| **About** | Version and contact information. |
| **Quit** | Asks once, then stops the managed engine and cancels active downloads (partial files stay on disk). |

Which action a **left** or **middle** click performs, and whether menu items show icons, is
configurable in Settings.

### Models manager

![Models manager](pics/models.png)

**Left panel — the model table.** Installed files and the Hugging Face catalog in one sortable
table: columns *Model*, *Size*, *Repository*, *Status*. Statuses: *Up to date*, *Update available*,
*Not installed* (catalog models you don't have yet), *Partial* (a stopped download — the exact
`.part` path is in the tooltip), and a live download (the cell shows the percent, the tooltip the
bytes). Rows are grouped into pinned blocks (installed → downloading → partial → official catalog →
third-party hits) and can be multi-selected with Ctrl/Shift. The bottom row holds **Refresh /
Check** (rescan local files + HF), the context button **Update Selected** (becomes *Download* for
catalog models and *Stop Download* while transfers run), **Delete Selected** (for installed models
the engine-config entry is removed too), and a **search field** for all of Hugging Face (Enter or
the magnifier icon; the last query is remembered).

**Right panel — Model Parameters.** Three tabs for the selected model: *Overview* (repository link,
MoE/dense/vision/MTP badges, architecture line, engine limits, facts — disk size, HF size, modified
date, clickable path, detected hardware, and recommendations derived from the pack architecture),
*Sections* (the pack's section table), and *Pack Metadata* (a filterable key tree).

**Bottom buttons.** *Load / Unload from Engine* is one transformer button — the engine swaps models;
a model missing from the config is offered to be added with hardware-suggested parameters first.
*Edit Config* opens the engine JSON config (live validation, a launch-keys panel with hover
translations). *Compute SHA-256* verifies a file in the background (with a cancel button); for a
multi-part pack the parts are verified one after another. *Benchmark* runs the engine's bench
utilities with presets, history and a live log. The engine reads its config only at start, so after
saving the config or registering a new model the app offers to restart it (only while it runs).

Typical flow: **download** (resumable, parallel, SHA-verified, then registered in the engine config
with parameters suggested for your GPUs) → **update** when a newer quantization appears (the previous
version is kept according to Settings) → **load into engine** → **benchmark** if you want numbers.

### Settings

![Settings](pics/settings.png)

Every row is pre-filled with a concrete value (saved setting, else auto-detection, else the default
path):

- **Systemd service name** — the unit basalt runs under.
- **sudo password** — *Set…* / *Forget*; only a salted SHA-256 hash is stored, and the password is
  requested lazily by the first action that really needs it.
- **Launch mode** — systemd daemon service or a locally launched command.
- **Launch command** — the exact engine command line (always shown, also in daemon mode).
- **Load the engine on app start** — autostart; the engine's `--lazy` flag follows this checkbox so
  nothing is preloaded before you choose a model.
- **Model at startup** — *First in config*, *Don't load*, or a concrete model from the engine config.
- **Models directory** / **Engine config file** — where packs live and which JSON the engine reads
  (both have a «…» picker).
- **Status poll interval (ms)** / **Initial log lines** — how often the tray refreshes and how many
  log lines the window loads first.
- **Tray icon style** / **Show menu item icons** — icon theme and menu icons.
- **Left / Middle mouse button click** — which action a tray click performs.
- **Basalt update** — how often a newer engine version is checked (*Never* disables all checks).
- **Keep old versions** — how many previous model versions to keep when updating (0 = none).
- **Interface language** — applied **live**, no restart needed.
- **Translations folder** — an external folder merged over the built-in catalogs.

At the bottom: **Engine setup wizard…** re-runs the first-launch setup (directories, launch mode,
port, config file, engine parameters tuned to your hardware). The window is non-modal and fixed
width; **Save** applies everything live (a changed engine config path silently restarts a running
engine).

### Monitoring

![Monitoring](pics/monitor.png)

The engine's own dashboard in an embedded QtWebEngine view: decode/prefill throughput in tok/s,
experts residency (VRAM / over PCIe / CPU·RAM) with a hex map of resident experts, tabs for
*Requests*, *Slots*, *Hardware* and *Logs*, plus totals and the conversation cache. The URL and API
key are resolved from the launch command / systemd unit. If PyQt6-WebEngine is not installed, an
install hint is shown instead of the view.

### Logs, engine versions, first-run wizard

![Logs](pics/logs.png)

- **Logs** — the engine's in-memory ring log first (`/api/logs`, with the API key taken from the
  launch command/unit), falling back to `journalctl` or the command's stdout log file.
- **Engine menu** — the releases list from GitHub: install, reinstall, or downgrade to an older
  release; downgrading disables the automatic update checks until you install a recent version again.
- **First-run wizard** — asks for the engine directory, launch mode, port, config file and models
  directory, applies engine parameters tuned to your hardware and registers missing model packs;
  re-run any time from Settings.

## Requirements

- **Linux** (uses `systemd`, `sudo`, `faillock`, `/proc`).
- **Python 3.10+** with **PyQt6**. `PyQt6-WebEngine` is optional and only needed for the monitor.
- `sudo`, a `systemd` unit for basalt (or a command), and `faillock` for the service actions.

## Run

```bash
python3 basalt-manager.py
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
artifact. Building requires a venv with `pyinstaller PyQt6 PyQt6-WebEngine` (the script prints the
exact command when it is missing). The built bundle needs **glibc ≥ 2.34** on the target machine
(manylinux Qt wheels). Prebuilt archives are attached to the [releases](https://github.com/s-n-alexeyev/basalt-manager/releases).

### Self-check without starting the tray

```bash
python3 basalt-manager.py --self-test
```

Prints the resolved paths, Python/Qt/WebEngine status and the number of languages found in the
catalog, then exits — useful as a smoke gate after packaging or deployment.

## Configuration

Settings live in `~/.config/basalt-manager/config.json` (created on first run) and are editable in
**Settings**. Highlights: the systemd service name, launch mode/command, models directory and engine
config file, autostart and the model loaded at startup, the sudo-password row, tray-click actions,
tray icon theme, the update-check interval, how many previous model versions to keep, the
**interface language**, and an external **translations folder**. An optional partial-download
registry lives beside the config.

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
lose automatic selection.

### Add a language

1. Copy an existing file (e.g. `locales/German.json`) to an English name of your own (`locales/Marathi.json`),
   set `code` to your language's ISO 639-1 tag, set `name` to the language as its speakers write it,
   and translate the values in `strings`. You do **not** have to translate every string — untranslated
   ones fall back to English, one string at a time.
2. Check the file before publishing it: the JSON must be valid, the `code` must be unique among the
   catalogs, and every `{placeholder}` (e.g. `{name}`) used in your strings must also exist in its
   English key — an extra placeholder would crash string formatting at runtime.

You can also keep translations **outside** the install: point the `locales_dir` setting (or the
`$BASALT_LOCALES` environment variable, which wins) at a folder of these files. Such a folder is
**merged over** the bundled catalog by key, so a distribution or community can override just a few
strings, or ship a whole extra language, without touching the program. A broken/invalid file is
skipped rather than aborting startup.

## Development

- Verify edits with `python3 -m py_compile basalt-manager.py` and the smoke gate
  `python3 basalt-manager.py --self-test`.
- The project intentionally stays a single self-contained script plus a `locales/` catalog; there is
  no CI, lint, formatter, or dependency manifest.

## Repository layout

```
basalt-manager.py       # the application (single file)
locales/*.json          # one translation file per language (English file name; identity = "code" field)
pics/                   # screenshots and the app icon used by this README
basalt-manager.spec     # PyInstaller spec (bundles locales/ into the onefile binary)
build.sh                # builds dist/basalt-manager
```

## License

GNU GPL v3 — see `LICENSE`.
