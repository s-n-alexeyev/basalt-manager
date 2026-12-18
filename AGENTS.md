# AGENTS.md — basalt-manager.rust

**Rust-порт** single-file PyQt6 приложения basalt-manager (tray-приложение для управления движком **basalt**). Оригинал: `~/Develope/basalt-manager/basalt-manager.py` (~17.9k строк) — его поведение есть референс-спека; перед вопросами о поведении читай его `AGENTS.md` и `README.md`. Движок: `~/basalt` (C++/CUDA), его конфиг — `~/.basalt/basalt_config.json`; перед правками, затрагивающими формат конфига движка, читай `~/basalt/AGENTS.md`.

## Сборка и запуск

- Toolchain: rustup default — **nightly** (не stable).
- `cargo build` / `cargo run` — бинарь `target/debug/basalt-manager`.
- Диагностика/флаги: `--self-test` (локали/пути/hashing без GUI), `--window` (окно управления вместо tray), `--no-lock`, `--no-autostart`, `--test-window`, `--diagnose-engine`, `--wizard` (принудительно открыть setup wizard), `--no-wizard` (подавить авто-открытие wizard'а), `--geo-selftest` (end-to-end проверка сохранения геометрии окна; запускать с временным `HOME`).
- **Tray-бэкенд** — Cargo feature: `tray-ksni` (default; StatusNotifier/SNI через D-Bus, нативно KDE, без GTK) или `tray-ayatana` (libayatana-appindicator; шире legacy-хосты, но нужны системные GTK3 + libayatana-appindicator3). Выбор — на этапе сборки: `cargo build --no-default-features --features tray-ayatana`.
- **Graceful-fallback**: если tray-хоста нет (или `--window`) — запускается окно управления (`ControlApp`), а не тихий фейл. Это Safety-net для «любого DE».
- UI: **egui 0.38 / eframe 0.38**. Ловушки версии: `Panel::show` принимает `&mut Ui` (не `&Context`); `App::ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame)`; в edition 2024 `gen` — зарезервированное слово (используй `gen_range`).

## Архитектура

Крейт = lib `basalt_manager` + bin `basalt-manager`. Модули lib зеркалят секции Python-оригинала:

- `paths` — константы путей/имён (общие с Python-копией: `~/.config/basalt-manager/`, локи `/tmp/basalt-manage*-{uid}.lock`).
- `config` — типизированный `Config` + `#[serde(flatten)] extra: Map` сохраняет неизвестные ключи (Python-копия пишет те же файлы — round-trip не должен их терять). `load()` делает legacy-миграцию `basalt-manage` → `basalt-manager`.
- `sudo` — `sudo -S` с кэшированным паролем, privileged read/write c обязательным backup-before-overwrite, sha256(salt+password) хэш.
- `lock` — single-instance через `flock` на обоих путях; детект уже запущенной копии через `/proc`.
- `i18n` — каталоги локалей **вшиты** через `include_str!("../locales/*.json")` + оверрайды `locales_dir`/`$BASALT_LOCALES`; `tr`/`tr_n` с `{placeholder}` и правилами множественного числа (simple/Slavic/Arabic).
- `transfer` — возобновляемые загрузки (HTTP Range в `.<name>.part`), SHA-256/размер, атомарный replace, retry+reconnect, `.prev-*`/`.sha-bad-*`.
- `service` — systemctl (plain→sudo fallback), argv/WorkingDirectory юнита (`resolve_engine_target`), command-mode спавн в новом process-group, лог-путь/ротация.
- `engine` — поиск конфига движка, monitor URL/port, API key, model ids.
- `engine_update` — версии (compare/extract), GitHub releases, arch asset selection, ELF verify, install worker (download→backup→purge→tar→restore→chmod→unit/seed).
- `gguf` — BASALTMF header/pack meta, gguf summary, hardware detection (nvidia-smi + meminfo), model advice, arch tables, engine registry.
- `models` — каталог HF owner + локальный скан `.basalt` (+ GGUF info) + определение обновлений + HF-wide search.
- `util` — `shlex_split`, `expanduser`, `argv_option`, `log_component`.
- `icon` — растровые RGBA-иконки (гексагон-логотип, статус-цвет).
- `torrent` — BitTorrent-стек: `bencode` (кодек), `create` (.torrent + magnet + repair), `search` (парсинг 5 источников + relevance), `fetch` (async-поиск), `tracker` (UDP-tracker wire + HTTP announce), `webseed` (HTTP/1.1 сервер с Range), `seeder` (оркестрация: torrent+webseed+announce+registry+**P2P**), `dht` (Kademlia-клиент: routing table, bootstrap, get_peers/announce_peer, compact peers/nodes), `peer` (peer wire protocol: handshake, framing, выдача pieces по request, ut_metadata, inbound-listener + outbound-connector).
- `platform` — OS-примитивы (cfg-gated): `temp_dir`, `user_token`, `lock_path`, `process::alive`/`kill_group`; Unix-ветки рабочие, Windows-заглушки.
- `bench` — бенчмарк-бэкенд: `resolve_bench_tools` (basalt-bench/probe + fixtures), 5 пресетов (quick/full/community/probe/hardware), `build_bench_command` с пре-проверками, парсинг результата/headline, история прогонов (`bench_history.json`, лимит 50), процесс-воркер `run_bench` (process-group, live-лог из stderr, cancel→SIGTERM/SIGKILL).
- `ui` — `Context` (Arc: config/sudo/tokio handle/cmd_group/**seeders**) sharится между tray-loops и диалогами. Tray-loop — главный поток (`MenuEvent::receiver()` + poll статусa); fallback — `ControlApp` (окно). Каждый диалог — отдельный поток с `eframe::run_native` (`ui::spawn_window`). **Важно:** winit 0.30 запрещает event loop вне главного потока — `spawn_window` выставляет `any_thread` через `event_loop_builder` hook (прямая зависимость `winit`; x11/wayland-трейды ставят общий флаг). Диалоги: `about`, `settings`, `logs`, `models`, `password`, `engine_version`, `model_params`, `engine_config`, `torrent_search`, `torrent_share`, `bench`, `setup_wizard`.
- `ui::setup_wizard` — first-run wizard: `detect_engine_setup`/`setup_needed`, форма (каталог движка, launch mode, порт, конфиг, каталог моделей), tuning из hardware-подсказки (`gguf::suggest_engine_tuning`), применение = сохранить конфиг + (опц. миграция существующего конфига `migrate_engine_config`) + seed/merge конфиг движка + `setup_done`, post-setup auto-register непрописанных моделей (`scan_unregistered_models`/`execute_auto_register`), опциональная установка движка.

## Статус порта

- **Готово и проверено**: foundation (paths/config/sudo/lock/i18n/transfer/util/platform), ядро (service/engine/models/engine_update/gguf/model_config), **torrent-стек** (bencode/create/search/UDP-tracker/webseed/seeder — раздача через webseed+tracker+**полный P2P**: peer wire protocol + DHT), **benchmark** (`bench.rs`: пресеты/парсинг/история/воркер + BenchDialog + кнопка per-model в Models Manager), **setup wizard** (полный паритет: авто-открытие при `setup_needed`, tuning из hardware, seed/merge конфига, миграция существующего конфига, post-setup auto-register моделей, опц. установка движка), tray + меню + poll + toggle/monitor + graceful-fallback, **autostart-модель после старта** (`autostart_model` + combo в Settings + POST `/v1/load`), **иконка-анимация** (busy-индикатор при загрузках/установках), диалоги About/Settings/Logs/Models Manager/Password/Engine Version/ModelParamsForm/EngineConfig/TorrentSearch/TorrentShare/Benchmark/SetupWizard. Регистрация модели в конфиг движка. **100 unit-тестов.** Tray-бэкенд через Cargo features. Проверено на KDE/Wayland: build, self-test, lock, tray SNI, egui-окна (в т.ч. диалоги на рабочих потоках — починен winit `any_thread`), control-window fallback, engine-update, torrent webseed HTTP, benchmark-воркер (реальный процесс + cancel).
- **Сделано в итерации UX-parity**: autostart-модель после старта (`autostart_model` + combo в Settings + POST `/v1/load` после readiness), иконка-анимация (busy-индикатор: орбитальная точка на кольце при активных загрузках/установках движка; `Context.activity` + `ActivityGuard` + таймер в tray-loop, honour'ит `icon_animation`).
- **Сделано в итерации deep P2P**: peer wire protocol (`torrent/peer.rs`) + DHT/Kademlia (`torrent/dht.rs`) + интеграция в seeder (inbound-listener + outbound-connector + DHT discovery/announce + tracker-peers → коннектор); end-to-end тест выдачи piece. Остаточные улучшения P2P отложены: Local Peer Discovery (multicast BT-SEARCH), валидация pieces на стороне сида, fetch HTTP-tracker announce.
- **Сделано в итерации geometry persistence**: размер/позиция каждого диалога запоминаются в `window_sizes[name]` (`spawn_window` восстанавливает при открытии, обёртка `GeoApp` пишет при закрытии). Размер — отовсюду (`ui.max_rect()`), позиция — только X11 (`viewport_info.inner_rect`; Wayland не отдаёт позицию клиенту — у оригинала Qt на Wayland likewise). Мин. 200×150, как в оригинале. Проверено end-to-end флагом `--geo-selftest` (окно 400×300 → сохранено `[400,300]`; запускать с временным `HOME`, чтобы не трогать реальный конфиг).
- **TODO (остальное из оригинала)**: DE-тест-матрица на реальных DE (здесь только KDE), Windows-порт (чеклист выше; по команде пользователя), остаточные P2P-улучшения (LDP / валидация pieces / HTTP-tracker announce). Wizard: отложены side-effects `_apply_setup_settings` — restart backend / rewrite systemd-unit при смене конфига (покрыты tray-polling'ом статусa).

## Правила

- **Все вопросы/уточнения/выборы заказчику — только через интерактивный `question`-тул** (варианты с выбором, рекомендация первой), никогда обычным текстом (постоянное правило, подтверждено 18.12.2026; дублирует `~/AGENTS.md`).
- **Никогда не пушить/публиковать без явного согласия пользователя** (решение 17.12.2026, все проекты); никаких amend/force-push. Git-репозиторий инициализирован локально; remote не создавать без команды.
- Лицензия оригинала — **GPLv3** (производная наследует GPL); `LICENSE` скопирован из оригинала.
- Порт **делит** конфиг/локи/реестры с установленной PyQt6-копией (`~/.config/basalt-manager/`, `/opt/scripts/basalt-manager`) — не ломай совместимость и не обновляй `/opt/scripts` без явного согласия. При отладке проверяй, какой экземпляр реально запущен: `ps -eo pid,lstart,cmd | grep "[b]asalt-manager"`.

## Платформенные требования (зафиксированы пользователем 18.12.2026)

- **Работать в любом DE, не только в KDE.** Сделано: (1) tray-бэкенд вынесен в Cargo features (`tray-ksni` default / `tray-ayatana`); (2) **graceful-fallback** — если tray-хоста нет или `--window`, запускается окно управления (`ControlApp` в `main.rs`), а не тихий фейл. Осталось: тест-матрица на реальных DE (KDE/GNOME/XFCE/Cinnamon). Caveat: GNOME Wayland требует extension для любой трей-иконки (ограничение DE, не приложения).
- **Работать на Windows** (реализация отложена). Движок basalt — **нативно на Windows** (менеджер управляет локальным `basalt.exe`/сервисом; WSL/remote не нужны). Scaffolding сделан: модуль `platform` (cfg-gated `temp_dir`/`user_token`/`lock_path`/`process::alive`/`kill_group`; Unix-ветки рабочие, Windows-ветки — заглушки/TODO). `tray-icon` кросс-платформен (Win32 tray).
  - **Windows-чеклист (не сделано):** lock → named mutex/`LockFileEx` (не flock); пути конфига → `%APPDATA%` (частично через `dirs`); процессы → Win32 APIs/job objects (не `/proc`, не process-group `kill(-pgid)`); сервис → Windows Services (`sc`/`windows-service`) или command-mode; привилегии → UAC (не `sudo`); hardware → `nvidia-smi` есть, память через Win API (не `/proc/meminfo`); `service.rs`/`sudo.rs`/`gguf.rs`/`engine_update.rs`/`main.rs` содержат Unix-специфику (`libc::`, `/proc`, `systemctl`, `/opt`, `/tmp`, `faillock`) — требуется cfg-абстракция.
- Детали, матрицы и открытые вопросы — в плане `/home/user/.opencode/plan/basalt-manager.rust/README.md`.
