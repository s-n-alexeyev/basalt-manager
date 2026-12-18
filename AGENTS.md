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
- `service` — systemctl (plain→sudo fallback), argv/WorkingDirectory юнита, command-mode спавн в новом process-group, лог-путь/ротация.
- `engine` — поиск конфига движка, monitor URL, API key, model ids.
- `models` — каталог HF owner + локальный скан `.basalt` + определение обновлений + HF-wide search.
- `util` — `shlex_split`, `expanduser`, `argv_option`, `log_component`.
- `icon` — растровые RGBA-иконки (гексагон-логотип, статус-цвет).
- `ui` — `Context` (Arc: config/sudo/tokio handle/cmd_group) sharится между tray-loops и диалогами. Tray-loop — главный поток (`MenuEvent::receiver()` + poll статусa). Каждый диалог — отдельный поток с `eframe::run_native` (`ui::spawn_window`). Диалоги: `about`, `settings`, `logs`, `models`, `password`.

## Статус порта

- **Готово**: foundation (paths/config/sudo/lock/i18n/transfer/util), ядро (service/engine/models), tray + меню + poll статусa + toggle/monitor, диалоги About/Settings/Logs/Models Manager (локальные+каталог+поиск+download с прогрессом)/Password prompt.
- **TODO (остальное из оригинала)**: torrent-стек (bencode/UDP-tracker/DHT/seeder/webseed/torrent-search), engine install/update check, benchmark, setup wizard, GGUF/hardware/advice, ModelParamsForm, EngineConfigDialog, autostart на старте, иконка-анимация, паритет моделей-менеджера (pack meta, sections, torrent-кнопки), window geometry persistence.

## Правила

- **Никогда не пушить/публиковать без явного согласия пользователя** (решение 17.12.2026, все проекты); никаких amend/force-push. Git-репозиторий инициализирован локально; remote не создавать без команды.
- Лицензия оригинала — **GPLv3** (производная наследует GPL); `LICENSE` скопирован из оригинала.
- Порт **делит** конфиг/локи/реестры с установленной PyQt6-копией (`~/.config/basalt-manager/`, `/opt/scripts/basalt-manager`) — не ломай совместимость и не обновляй `/opt/scripts` без явного согласия. При отладке проверяй, какой экземпляр реально запущен: `ps -eo pid,lstart,cmd | grep "[b]asalt-manager"`.
