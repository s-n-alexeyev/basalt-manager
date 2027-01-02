<table>
  <tr>
    <td valign="middle"><img src="pics/app-icon.png" alt="basalt-manager app icon" width="48"></td>
    <td valign="middle"><h1>basalt-manager</h1></td>
  </tr>
</table>

[![Release](https://img.shields.io/github/v/release/s-n-alexeyev/basalt-manager?label=release&color=blue)](https://github.com/s-n-alexeyev/basalt-manager/releases/latest)
![Rust](https://img.shields.io/badge/rust-2024_edition-orange)
![GUI](https://img.shields.io/badge/GUI-egui%20%2B%20winit-yellow)
![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20Windows-lightgrey)
[![License: GPL v3](https://img.shields.io/badge/license-GPLv3-blue)](LICENSE)

A desktop and tray application, written in **Rust** (egui + winit + tokio), that manages the
**basalt** inference engine: start/stop the service, download and manage models from Hugging
Face, keep the engine up to date, read its logs, watch live throughput and expert residency,
run benchmarks, manage torrents — all from one unified window plus a system tray.

This repository is the **Rust port** of the original Python/PyQt6 `basalt-manager`. The port
keeps the original feature set and adds the novelties listed below: a native egui UI with a
sidebar navigation, a live Overview dashboard, a full torrent manager, per-platform engine
dependency bootstrap (Windows and Linux), a pre-start readiness gate, a theme editor with an
interactive preview, and Windows service (SCM) support.

## Contents

- [Features](#features)
- [Usage](#usage)
- [Requirements](#requirements)
- [Run](#run) · [Build](#build)
- [Configuration](#configuration)
- [Translations](#translations)
- [Development](#development)
- [Repository layout](#repository-layout)
- [License](#license)
- [Donate](#donate)

## Features

### Unified window and tray

- **Sidebar navigation**: Overview · Models · Engine · Torrents · Settings · About, plus the
  system tray with the engine state (green dot / grey dot, tooltip with the loaded model and
  active downloads). Left/middle click behaviour and menu icons are configurable.
- **Single instance**: a second launch is blocked by a lock; dialogs and windows talk to the
  tray daemon over IPC, so the engine process group stays owned by one process.
- **Live engine endpoint**: the monitor URL (`http://host:port`) is shown in the Overview
  header and the Engine page; clicking it copies the URL to the clipboard with a «Copied to
  clipboard» flash.

### Overview dashboard (new)

<img src="pics/overview.png" alt="Overview dashboard" width="760">

- **Decode / Prefill throughput** graphs in tok/s over the last seconds, with the current
  decode rate and slot state («1 slot · busy», «Generating: N tok/s»).
- **Experts hex map**: resident experts of the loaded MoE model coloured by residency
  (VRAM / CPU·RAM / SSD), like the engine's own monitor.
- **Requests / Slots / Hardware tabs** with the queue, recent requests, per-request token
  breakdown (prompt read vs generated) and machine facts.
- **Totals**: requests served, tokens written, prompt tokens, cache reuse, time reading /
  generating, average decode, counting since.
- **Model selector** in the header (load/unload verbs per row) and the engine start/stop
  toggle with the «Basalt is running / stopped» state.

### Models manager

<img src="pics/models.png" alt="Models manager" width="760">

- Installed files and the Hugging Face catalog in one sortable table (model, size, downloads,
  likes); multi-part packs (`NAME-01.basalt`, …) appear as a single row with the summed size.
- **Resumable downloads** (HTTP `Range`), **SHA-256** verification, parallel transfers,
  honest partial-file handling (`.part`, `.part.sha-bad-*`), automatic reconnection.
- Details pane with tabs: **Overview** (repository, MoE/vision/MTP badges, engine limits,
  hardware and recommendations), **Model settings** (launch parameters suggested from the
  pack architecture and your GPUs/VRAM, all editable), **Benchmark** (engine bench utilities
  with presets and history), **Sections**, **Pack metadata**, **HF**.
- **Load into Engine** / unload from the same window; registering a new model offers the
  hardware-tuned parameter set first.
- **Find in torrents…** prefills the model name into the torrent search (see below).

### Torrents (new)

<img src="pics/torrents.png" alt="Torrents page" width="760">

- A full torrent manager in its own page: open / create / search torrents, magnet and info
  hash support, state filters (seeding / downloading / stopped / error) and per-tracker
  filters, per-row size / progress / status / seeds / peers / download / upload columns.
- Details tabs **General / Trackers / Peers / Web seeds / Files**, DHT node count and
  aggregate speeds in the status bar.
- The model search dialog queries four public sources (YourBittorrent, apibay, therarbg,
  BTDigg) in the background and merges the results into one table; a result opens in your
  torrent client through its magnet link (or copies the magnet when none is registered).

### Engine page

<img src="pics/engine.png" alt="Engine page" width="760">

- **Hardware**: one card per GPU (VRAM usage meter, GPU load, power, temperature, «GB held by
  the engine») plus the system block (graphics driver / CUDA, CPU, memory, uptime, engine
  endpoint).
- **Versions**: the releases list from the engine repository — install, reinstall or
  downgrade; downgrading disables the automatic update checks until a recent version is
  installed again.
- **Engine config**: JSON editor with live validation and a launch-keys panel.
- **Log**: the engine's in-memory ring log first (`/api/logs`), falling back to `journalctl`
  or the command stdout log.
- **Checks dialog** (new): `config check`, `doctor --json` and the GPU memory plan of the
  first configured model in one dialog; failed dependency checks (cuBLAS, FFmpeg, venv, `uv`)
  are repairable with one button, and the same dialog gates a **manual engine start**: the
  engine starts only once every check is green, and a missing component is offered for
  automatic install (see below).

### Engine dependency bootstrap (new, per platform)

- **Windows**: `uv` is installed via winget in a visible terminal (the window stays open with
  the error on failure), falling back to the release zip into `~/.basalt/bin`; cuBLAS 13 DLLs
  and FFmpeg shared libs are downloaded from the NVIDIA redist / BtbN builds beside
  `basalt.exe`; the engine venv is recreated with `uv sync`. All progress lines stream into
  one modal «Engine dependencies» window.
- **Linux**: `uv` from the release archive into `~/.basalt/bin` (no sudo), the venv via
  `uv sync`, and cuBLAS / FFmpeg from the system package manager (pacman / apt-get / dnf /
  zypper) with sudo.
- The `uv` probe checks every known install location per platform (bundled dist, tools dir,
  WinGet links / MSIX alias / Program Files / registry PATH on Windows; `~/.basalt/bin`,
  `~/.local/bin`, `~/.cargo/bin`, PATH on Unix), so a fresh install is seen immediately.

### Settings

<img src="pics/settings.png" alt="Settings" width="760">

- Tabs **Engine / Interface / Theme / Torrents**. Engine: systemd service name, sudo password
  (salted hash only, asked lazily), launch mode (service or command) and command, autostart
  with the startup model, models directory, engine config file, poll interval, log lines,
  update checks, kept old versions.
- **Theme editor** (new): KDE colour schemes editable role by role, user themes created from
  the current colours, an accent picker (system accent / from theme / custom colour with
  presets) and an **interactive preview** — a miniature app window with live view tabs
  rendering the draft palette.
- Interface: icon theme, tray click buttons, menu icons. Torrents: seeding port. Language
  applies **live**.
- **Engine setup wizard**: re-runs the first-launch flow (directories, launch mode, port,
  config, hardware-tuned engine parameters).

### Windows support (new)

- The engine runs as a **Windows service (SCM)** or as a command; `uv` and the dependency
  bootstrap above; the tray and the unified window behave as on Linux.

### Benchmarks

- The engine's own `basalt-bench` / `basalt-probe` utilities with ready-made presets, history
  and a live log, from the Models details pane. A real run touches the live engine — it always
  asks.

### Internationalization

- **15 languages** ship with the app (Arabic, Belarusian, Chinese, French, German, Italian,
  Japanese, Kazakh, Korean, Polish, Portuguese, Russian, Spanish, Turkish, Ukrainian) and the
  language switches live; external JSON folders can override the built-in catalogs.

### Quality

- **656 unit tests** (`cargo test --lib`), a `--self-test` mode that renders and validates the
  UI headless, and headless measurement contexts so geometry tests never need a display.

## Usage

### Tray icon and menu

The tray icon carries the state: a **green dot** means the engine is active, a grey one —
stopped. The tooltip lists the service status, the loaded model and every active download with
its percentage. The menu: stop/start the engine, view logs, open the web monitoring, models
manager, engine version list, settings, about, quit (asks once, then stops the managed engine
and cancels active downloads; partial files stay on disk).

### First run

The setup wizard asks for the engine directory, launch mode, port, config file and models
directory, applies engine parameters tuned to your hardware and registers missing model packs.
It can be re-run any time from Settings («Engine setup wizard…» on the Engine tab).

## Requirements

- **Rust** (edition 2024 toolchain) to build; a prebuilt release binary for Linux and Windows.
- **Linux**: `systemd` (optional — the command launch mode works without it), `sudo` for
  privileged actions, a package manager for the Linux dependency bootstrap.
- **Windows**: 10 or newer (`curl.exe` ships with the system; winget is optional — the zip
  fallback covers it).

## Run

```bash
cargo build --release
./target/release/basalt-manager
```

## Build

```bash
cargo build --release          # Linux binary
cargo test --lib               # the test suite
./target/release/basalt-manager --self-test
python3 scripts/package_windows.py   # Windows dist: exe only (uv is not shipped;
                                     #  the app offers the automatic install)
```

## Configuration

- App config: `~/.config/basalt-manager/config.json` (Windows: `%APPDATA%\basalt-manager`).
- Engine home: `~/.basalt` (config, user themes, manager tools dir `bin`).
- The uv install log lives in `<config dir>/uv_install.log` — every step of the uv probe and
  install is written there.

## Translations

Catalogs live in `locales/*.json` (inside the `strings` object) and are compiled into the
binary; an external folder (`BASALT_LOCALES` env or the Settings field) merges over them key by
key. A test checks that every key used by the UI exists in every locale.

## Development

- `src/ui` — egui pages and dialogs (sidebar window, tray host, theme editor, prompts,
  modals); `src/engine_*` — install/update, diagnostics, dependency bootstrap;
  `src/torrent*` — the torrent manager; `src/service.rs`, `src/ipc.rs` — service control and
  the tray/window IPC; `src/theme` — KDE scheme parsing, catalog, accent overrides.
- Geometry and layout are covered by headless render tests (`measure_context`), so UI changes
  are checked without a display.

## Repository layout

```
src/            Rust sources (ui, engine, torrent, theme, service, ipc, …)
locales/        translation catalogs (15 languages)
assets/themes/  embedded Basalt KDE schemes
scripts/        packaging helpers (package_windows.py)
pics/           README screenshots and icons
tests/          integration helpers
```

## License

GPL-3.0-or-later — see [LICENSE](LICENSE).

## Donate

Support the development of basalt-manager:

- **PayPal**: [paypal.me/acenotass](https://paypal.me/acenotass)
- **Bitcoin (BTC)** — the copy button on the block puts the address in the
  clipboard; or open it in a wallet: [bitcoin:…](bitcoin:bc1qgv99594a4yrnsm6lhmej228rf0avygz73zjjy)

```
bc1qgv99594a4yrnsm6lhmej228rf0avygz73zjjy
```

- **Ethereum (ETH)** — the copy button on the block puts the address in the
  clipboard; or open it in a wallet: [ethereum:…](ethereum:0x73A79e93900Ca6526783dD70cd435e2644c9C8C5)

```
0x73A79e93900Ca6526783dD70cd435e2644c9C8C5
```

(The same links live in the app: About → Donate — each tile has its own copy
button with a «Copied» flash.)

