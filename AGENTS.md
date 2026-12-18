# AGENTS.md — basalt-manager.rust

**Rust-порт** single-file PyQt6 приложения basalt-manager (tray-приложение для управления движком **basalt**). Оригинал: `~/Develope/basalt-manager/basalt-manager.py` (~17.9k строк) — его поведение есть референс-спека; перед вопросами о поведении читай его `AGENTS.md` и `README.md`. Движок: `~/basalt` (C++/CUDA), его конфиг — `~/.basalt/basalt_config.json`; перед правками, затрагивающими формат конфига движка, читай `~/basalt/AGENTS.md`.

## Сборка и запуск

- Toolchain: rustup default — **nightly** (не stable).
- `cargo build` / `cargo run` — бинарь `target/debug/basalt-manager`.
- `cargo run -- --self-test` — диагностика без tray/сети/записей конфиг (локали, пути, hashing).
- Tray работает через **ksni** (StatusNotifier D-Bus) — нативно для KDE; `tray-icon` с `default-features=false, features=["ksni"]`. Не включай `libappindicator` (на KDE не нужен).
- UI: **egui 0.38 / eframe 0.38**. Ловушки версии: `Panel::show` принимает `&mut Ui` (не `&Context`); `App::ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame)`.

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
- `ui` — `Context` (Arc: config/sudo/tokio handle/cmd_group) sharится между tray-loops и диалогами. Tray-loop — главный поток (`MenuEvent::receiver()` + poll статусa). Каждый диалог — отдельный поток с `eframe::run_native` (`ui::spawn_window`). Диалоги: `about`, `settings`, `logs`, `models`, `password`, `engine_version`.

## Статус порта

- **Готово и проверено**: foundation (paths/config/sudo/lock/i18n/transfer/util), ядро (service/engine/models/engine_update/gguf/model_config), tray + меню + poll статусa + toggle/monitor, диалоги About/Settings/Logs/Models Manager (локальные+каталог+поиск+download+GGUF-info+hardware/advice+Register)/Password/Engine Version (install/update)/ModelParamsForm (launch params). Регистрация модели в конфиг движка (suggest_model_alias + register_model_in_config + remove). 30 unit-тестов. Диагностика: `--self-test`, `--no-lock`, `--test-window`, `--diagnose-engine`.
- **TODO (остальное из оригинала)**: EngineConfigDialog, autostart на старте, иконка-анимация, window geometry persistence, torrent-стек (bencode/UDP-tracker/DHT/seeder/webseed/torrent-search), benchmark, setup wizard, платформенная совместимость (DE-тест-матрица + fallback; Windows — отдельный этап по команде).

## Правила

- **Все вопросы/уточнения/выборы заказчику — только через интерактивный `question`-тул** (варианты с выбором, рекомендация первой), никогда обычным текстом (постоянное правило, подтверждено 18.12.2026; дублирует `~/AGENTS.md`).
- **Никогда не пушить/публиковать без явного согласия пользователя** (решение 17.12.2026, все проекты); никаких amend/force-push. Git-репозиторий инициализирован локально; remote не создавать без команды.
- Лицензия оригинала — **GPLv3** (производная наследует GPL); `LICENSE` скопирован из оригинала.
- Порт **делит** конфиг/локи/реестры с установленной PyQt6-копией (`~/.config/basalt-manager/`, `/opt/scripts/basalt-manager`) — не ломай совместимость и не обновляй `/opt/scripts` без явного согласия. При отладке проверяй, какой экземпляр реально запущен: `ps -eo pid,lstart,cmd | grep "[b]asalt-manager"`.

## Платформенные требования (зафиксированы пользователем 18.12.2026)

- **Работать в любом DE, не только в KDE.** Текущий tray-бэкенд `ksni` (SNI/D-Bus) KDE-центричен. План: тест-матрица (ksni vs ayatana-appindicator на реальных DE) → выбрать бэкенд + graceful-fallback (окно управления, если трей-хоста нет). Caveat: GNOME Wayland требует extension для любой трей-иконки.
- **Работать на Windows** (реализация отложена, в планах). Движок basalt — **нативно на Windows** (менеджер управляет локальным `basalt.exe`/сервисом; WSL/remote не нужны). Нужен abstraction layer: lock (named mutex), пути (`%APPDATA%`), процессы (Win32/job objects), запуск локального движка, hardware, UAC-привилегии. Tray-часть `tray-icon` уже кросс-платформенная.
- Детали, матрицы и открытые вопросы — в плане `/home/user/.opencode/plan/basalt-manager.rust/README.md`.
