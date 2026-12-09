import os
import sys

import pathlib as _p, importlib.util as _ilu
ROOT = _p.Path(__file__).resolve().parent.parent
_spec = _ilu.spec_from_file_location("basalt_manage_test", ROOT / "basalt-manager.py")
m = _ilu.module_from_spec(_spec)
sys.modules["basalt_manage_test"] = m
_spec.loader.exec_module(m)
os.environ.pop("BASALT_LOCALES", None)
from PyQt6.QtWidgets import QApplication  # noqa: E402

# Не трогать реальные настройки.
m.save_config = lambda cfg: None
m._save_window_size = lambda *a, **k: None

PROJ = str(ROOT / 'locales')
app = QApplication.instance() or QApplication(sys.argv)
ok = 0
fail = 0


def check(cond, label):
    global ok, fail
    if cond:
        ok += 1
        print("ok:", label)
    else:
        fail += 1
        print("FAIL:", label)


# ---------- 1) parse_engine_releases ----------
fake = [
    {"tag_name": "v0.9.0", "draft": False, "prerelease": False, "published_at": "2026-11-02T10:00:00Z",
     "assets": [{"name": "basalt-v0.9.0-linux-x86_64.tar.gz", "browser_download_url": "https://x/9.tgz"}]},
    {"tag_name": "v0.7.1", "published_at": "2026-09-01T00:00:00Z",
     "assets": [{"name": "basalt-v0.7.1-linux-amd64.tar.gz", "browser_download_url": "https://x/7.tgz"}]},
    {"tag_name": "0.6.0", "published_at": "2026-08-01T00:00:00Z",
     "assets": [{"name": "basalt-macos-arm64.zip", "browser_download_url": "https://x/m.zip"}]},
    {"tag_name": "v1.0.0-draft", "draft": True, "assets": []},
    {"tag_name": "v0.7.1", "assets": [{"name": "x86_64.tgz", "browser_download_url": "https://x/dup"}]},  # дубликата нет
]
rels = m.parse_engine_releases(fake)
tags = [r["tag"] for r in rels]
check(tags == ["v0.9.0", "v0.7.1", "0.6.0"], f"сортировка по версии убыванию, draft пропущен: {tags}")
check(rels[0]["url"] == "https://x/9.tgz", "архив под x86_64 найден")
check(rels[2]["url"] == "", "без архива под платформу url пуст")
check(sum(1 for r in rels if r["tag"] == "v0.7.1") == 1, "дубликат тега схлопнут")
check(rels[0]["date"] == "2026-11-02", "дата сокращена до YYYY-MM-DD")

# лимит — только 15 последних версий
many = [
    {"tag_name": f"v0.{i}.0", "published_at": f"2026-01-{i:02d}T00:00:00Z",
     "assets": [{"name": "basalt-linux-x86_64.tgz", "browser_download_url": f"https://x/{i}"}]}
    for i in range(1, 25)
]
limited = m.parse_engine_releases(many)
check(len(limited) == m.ENGINE_RELEASES_LIMIT == 15, f"лимит 15 релизов: {len(limited)}")
check([r["tag"] for r in limited[:3]] == ["v0.24.0", "v0.23.0", "v0.22.0"]
      and limited[-1]["tag"] == "v0.10.0", "лимит режет самые старые версии")

# ---------- 2) сравнение версий (понижение) ----------
check(m._is_newer_version("0.6.0", "0.7.1") is False and m._is_newer_version("0.7.1", "0.6.0"),
      "понижение определяется через _is_newer_version")
check(m._parse_version_tuple("v0.7.1") == m._parse_version_tuple("0.7.1"), "префикс v нормализуется")

# ---------- 3) переключение автопроверок ----------
class CtlStub:
    _engine_checks_disabled = m.ServiceTrayController._engine_checks_disabled
    _set_engine_update_checks = m.ServiceTrayController._set_engine_update_checks
    _update_check_interval_h = m.ServiceTrayController._update_check_interval_h
    _apply_update_timer = m.ServiceTrayController._apply_update_timer
    _install_engine_version = m.ServiceTrayController._install_engine_version
    _engine_menu_text = m.ServiceTrayController._engine_menu_text
    _on_engine_install_done = m.ServiceTrayController._on_engine_install_done

    def __init__(self, cfg):
        self.service = "basalt"
        self.cfg = cfg
        self._engine_ver = ""
        self._update_timer = m.QTimer()
        self.notices = []
        self.refresh_calls = 0
        self.installed = None
        self._engine_install_ctx = None
        self._engine_install_thread = None
        self._engine_install_worker = None
        self.restarted = False

    class _Act:
        def setText(self, t):
            self.last = t

        def setEnabled(self, v):
            self.enabled = v

    def __init_subclass__(cls):  # noqa
        pass

    def notify(self, title, msg, icon=None):
        self.notices.append(msg)

    def refresh_status(self):
        self.refresh_calls += 1

    def transfer_busy(self):
        return False

    def _restart_application(self):
        self.restarted = True


def make_installer_stub(ctl):
    def _stub(ver, url, **kw):
        ctl.installed = (ver, url)
        ctl._engine_install_ctx = {
            "tag": ver,
            "mode": "replace",
            "downgrade": kw.get("downgrade", False),
            "latest": kw.get("latest", ""),
            "checks_were_off": kw.get("checks_were_off", False),
            "restart_command": False,
        }
        return True

    return _stub


m.set_language("ru", {"locales_dir": PROJ})
ctl = CtlStub({"check_updates_on_start": True, "update_check_interval_h": 24})
check(not ctl._engine_checks_disabled(), "проверки включены по умолчанию")
ctl._set_engine_update_checks(False)
check(ctl.cfg["check_updates_on_start"] is False and ctl.cfg["update_check_interval_h"] == 0,
      "выключение: cfg-поля сброшены")
check(ctl._engine_checks_disabled(), "_engine_checks_disabled видит выключение")
check(not ctl._update_timer.isActive(), "таймер проверок стоит после выключения")
ctl._set_engine_update_checks(True)
check(ctl.cfg["check_updates_on_start"] is True and ctl.cfg["update_check_interval_h"] == 24,
      "включение: интервал восстановлен")
check(ctl._update_timer.isActive(), "таймер проверок идёт после включения")
ctl._update_timer.stop()

# ---------- 4) _install_engine_version ----------
answers = []
m.ask_question = lambda parent, title, text, **kw: (answers.append(text) or True)

ctl = CtlStub({"check_updates_on_start": True, "update_check_interval_h": 24})
ctl._start_engine_install = make_installer_stub(ctl)
ctl._engine_ver = "0.7.1"
ctl.update_action = CtlStub._Act()
ctl._install_engine_version("0.6.0", "https://x/6.tgz", "0.7.1", "0.9.0")
ctl._on_engine_install_done(True, "", "replace")
check(any("ниже установленной" in a for a in answers), "понижение спросило подтверждение предупреждением")
check(ctl.installed == ("0.6.0", "https://x/6.tgz"), "понижение установилось")
check(ctl._engine_checks_disabled() and ctl.cfg["update_check_interval_h"] == 0, "после понижения проверки выключены")
check(any("проверки обновлений" in n and "отключены" in n for n in ctl.notices), "уведомление о выключении проверок")
check(ctl._engine_ver == "0.6.0" and "0.6.0" in ctl.update_action.last, "кэш версии и текст меню обновлены")

answers.clear()
ctl2 = CtlStub({"check_updates_on_start": False, "update_check_interval_h": 0})
ctl2._start_engine_install = make_installer_stub(ctl2)
ctl2._engine_ver = "0.6.0"
ctl2.update_action = CtlStub._Act()
ctl2._install_engine_version("0.7.1", "https://x/7.tgz", "0.6.0", "0.7.1")
ctl2._on_engine_install_done(True, "", "replace")
check(ctl2.installed == ("0.7.1", "https://x/7.tgz"), "апгрейд установился")
check(ctl2.cfg["check_updates_on_start"] is True and ctl2.cfg["update_check_interval_h"] == 24,
      "апгрейд до latest включил проверки обратно")
check(any("снова включены" in n for n in ctl2.notices), "уведомление о включении проверок")

answers.clear()
ctl3 = CtlStub({"check_updates_on_start": True, "update_check_interval_h": 12})
ctl3._start_engine_install = make_installer_stub(ctl3)
ctl3._engine_ver = "0.6.0"
ctl3.update_action = CtlStub._Act()
ctl3._install_engine_version("0.7.1", "https://x/7.tgz", "0.6.0", "0.7.1")
ctl3._on_engine_install_done(True, "", "replace")
check(ctl3.cfg["update_check_interval_h"] == 12 and not any("снова включены" in n for n in ctl3.notices),
      "при уже включённых проверках ничего не меняется и не Болтает")

# отмена вопроса = ничего не установлено
answers.clear()
m.ask_question = lambda parent, title, text, **kw: (answers.append(text) or False)
ctl4 = CtlStub({"check_updates_on_start": True, "update_check_interval_h": 24})
ctl4._start_engine_install = make_installer_stub(ctl4)
ctl4._engine_ver = "0.7.1"
ctl4.update_action = CtlStub._Act()
ctl4._install_engine_version("0.6.0", "https://x/6.tgz", "0.7.1", "0.9.0")
check(ctl4.installed is None, "отмена понижает ничего не ставит")
m.ask_question = lambda parent, title, text, **kw: True

# текст пункта меню
check(CtlStub({"x": 1})._engine_menu_text() == "Движок…", "без кэша версии — «Движок…»")
c5 = CtlStub({"x": 1})
c5._engine_ver = "0.7.1"
check(c5._engine_menu_text() == "Движок (0.7.1)…", "с кэшем — «Движок (0.7.1)…»")

# ---------- 5) диалог выбора версии: открывается сразу, релизы подъезжают фоном ----------
releases = [
    {"tag": "0.9.0", "url": "https://x/9", "date": "2026-11-02", "prerelease": False},
    {"tag": "0.7.1", "url": "https://x/7", "date": "2026-09-01", "prerelease": False},
    {"tag": "0.6.0", "url": "", "date": "2026-08-01", "prerelease": True},
]
sizes_saved = []
dlg = m.EngineVersionDialog("0.7.1", m.QIcon(), {})
check(dlg.busy_overlay.isHidden() == False and dlg.table.rowCount() == 0 and not dlg.install_btn.isEnabled(),
      "пустой диалог сразу под оверлеем, кнопка «Установить» глуха")
check((dlg.width(), dlg.height()) == m._clamp_size_to_screen(*m.DEFAULT_WINDOW_SIZES["engine_version"]),
      "размер по умолчанию из DEFAULT_WINDOW_SIZES['engine_version']")
# сохранение/восстановление размера окна
m._save_window_size = lambda cfg, key, w, h: sizes_saved.append((key, w, h))
dlg.resize(640, 500)
dlg.close()
check(sizes_saved == [("engine_version", 640, 500)], f"closeEvent сохраняет размер: {sizes_saved}")
dlg_saved = m.EngineVersionDialog("0.7.1", m.QIcon(), {"window_sizes": {"engine_version": [700, 500]}})
check((dlg_saved.width(), dlg_saved.height()) == m._clamp_size_to_screen(700, 500), "восстановлен сохранённый размер")
m._save_window_size = lambda *a, **k: None
dlg.set_current("0.7.1")
dlg.set_releases(releases)
check(dlg.busy_overlay.isHidden() and dlg.table.rowCount() == 3, "релизы подъехали — оверлей убран, таблица заполнена")
check(dlg.table.columnCount() == 2
      and [dlg.table.horizontalHeaderItem(c).text() for c in range(2)] == ["Версия", "Дата"],
      "колонка «Состояние» убрана: остались Версия | Дата")
loaded_name = m._theme_row_color(dlg.table, "loaded").name()
check(dlg.table.item(1, 0).background().color().name() == loaded_name
      and dlg.table.item(1, 1).background().color().name() == loaded_name,
      "установленная версия подсвечена цветом loaded на всю строку")
check(dlg.table.item(0, 0).background().color().name() != loaded_name, "остальные строки без подсветки")
check("установлена" in dlg.table.item(1, 0).toolTip(), "тултип установленной строки — «установлена»")
check("пререлиз" in dlg.table.item(2, 0).toolTip() and "Нет подходящего архива" in dlg.table.item(2, 0).toolTip(),
      f"тултип пререлиза без архива: {dlg.table.item(2, 0).toolTip()!r}")
check(not (dlg.table.item(2, 0).flags() & m.Qt.ItemFlag.ItemIsSelectable), "строка без архива не выбирается")
check(dlg.install_btn.text() == "Установить 0.9.0", f"предвыбрана latest: {dlg.install_btn.text()!r}")
dlg.table.selectRow(1)
check(dlg.install_btn.text() == "Переустановить 0.7.1", "установленная версия → «Переустановить»")
dlg._on_install()
check(dlg.picked and dlg.picked["tag"] == "0.7.1" and dlg.result() == m.QDialog.DialogCode.Accepted,
      "выбор возвращает выбранную версию")

# ошибка загрузки показывается в самом окне
dlg2 = m.EngineVersionDialog("", m.QIcon(), {})
dlg2.set_error("Сбой сети")
check(dlg2.busy_overlay.isHidden() and not dlg2.status_lbl.isHidden() and "Сбой сети" in dlg2.status_lbl.text()
      and not dlg2.install_btn.isEnabled(), "ошибка загрузки — текст в окне, установки нет")
dlg3 = m.EngineVersionDialog("", m.QIcon(), {})
dlg3.set_current("0.7.1")
check("0.7.1" in dlg3.head_lbl.text(), "локальная версия доехала в шапку после открытия")

print(f"\nT22: ok={ok} fail={fail}")
sys.stdout.flush()
os._exit(0 if fail == 0 else 1)
