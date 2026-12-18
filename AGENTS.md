# AGENTS.md — basalt-manager.rust

Заготовка под **Rust-порт** приложения basalt-manager. На 18.12.2026 каталог пуст и не является git-репозиторием — кода здесь ещё нет.

## Что портируется

- Оригинал: `~/Develope/basalt-manager` — single-file PyQt6 tray-приложение `basalt-manager.py` (GPL v3, remote `github.com/s-n-alexeyev/basalt-manager`). Его поведение — референс-спека порта. Перед вопросами о поведении читай его `AGENTS.md` (объёмный, с выстраданными деталями) и `README.md`.
- Приложение управляет движком **basalt** (`~/basalt`, C++/CUDA): systemd-сервис или локальная команда, скачивание моделей с Hugging Face, логи, веб-монитор. Конфиг движка — `~/.basalt/basalt_config.json` (+ timestamped-бэкапы). Перед правками, затрагивающими формат конфига движка, читай `~/basalt/AGENTS.md`.
- Invariants оригинала, которые порт обязан сохранить (сверяй по коду оригинала, не по этому файлу): конфиг-дир `~/.config/basalt-manager/`, лок `/tmp/basalt-manager-<uid>.lock`, миграция с legacy `~/.config/basalt-manage/`, single-instance лок на обоих путях. Порт не должен ломать существующие настройки пользователя и конфликтовать с ещё работающей PyQt6-копией.

## Правила

- **Никогда не пушить/публиковать без явного согласия пользователя** (решение 17.12.2026, действует на все проекты); никаких amend/force-push. Git здесь ещё не инициализирован — remote не создавать без команды.
- Лицензия оригинала — GPLv3: производная работа наследует GPL.
- Установленная копия оригинала живёт в `/opt/scripts/basalt-manager` — не обновлять её без явного согласия. При отладке всегда проверяй, какой экземпляр реально запущен: `ps -eo pid,lstart,cmd | grep "[b]asalt-manager"`.

## Toolchain

- rustup default — **nightly** (на 18.12.2026: rustc/cargo 1.101.0-nightly), не stable.
