import os
import sys
import re

import pathlib as _p, importlib.util as _ilu
ROOT = _p.Path(__file__).resolve().parent.parent
_spec = _ilu.spec_from_file_location("basalt_manage_test", ROOT / "basalt-manager.py")
m = _ilu.module_from_spec(_spec)
sys.modules["basalt_manage_test"] = m
_spec.loader.exec_module(m)
os.environ.pop("BASALT_LOCALES", None)
from PyQt6.QtCore import Qt
from PyQt6.QtGui import QIcon
from PyQt6.QtWidgets import QApplication

# Не трогать реальные настройки.
m.save_config = lambda cfg: None
m._save_window_size = lambda *a, **k: None

PROJ = str(ROOT / 'locales')
app = QApplication.instance() or QApplication(sys.argv)
ok = 0
fail = 0
CYR = re.compile(r"[\u0400-\u04FF]")


def check(cond, label):
    global ok, fail
    if cond:
        ok += 1
        print("ok:", label)
    else:
        fail += 1
        print("FAIL:", label)


class StubCtrl:
    def __init__(self):
        self.calls = []
        self.password = ""

    def sudo_password_stored(self):
        return False

    def set_app_language(self, code, persist=True):
        m.set_language(code, {"locales_dir": PROJ})  # реальная смена глобального языка
        self.calls.append(code)


cfg = {"service": "basalt", "lang": "en"}

# 1) Конструируем диалог при английском: подписи — английские литералы.
m.set_language("en", {"locales_dir": PROJ})
stub = StubCtrl()
dlg = m.SettingsDialog(cfg, {}, QIcon(), stub)


def label_for(en):
    return next((l.text() for (l, e) in dlg._tr_labels if e == en), None)


check(label_for("Systemd service name:") == "Systemd service name:", "при en подписи = английский литерал")
check(all(e.endswith(":") for (_l, e) in dlg._tr_labels if e),
      "единообразие: все непустые подписи строк заканчиваются двоеточием")
title_en = dlg.windowTitle()
check("Settings" in title_en, "заголовок при en на английском")
check(dlg.poll_spin.maximumWidth() <= 100 and dlg.lines_spin.maximumWidth() <= 100,
      "числовые поля Настроек компактные, не растянуты")

# 2) retranslate() после смены глобального языка на ru меняет подписи и заголовок.
m.set_language("ru", {"locales_dir": PROJ})
dlg.retranslate()
ru_label = label_for("Systemd service name:")
check(ru_label != "Systemd service name:" and bool(CYR.search(ru_label)), "retranslate() → подпись по-русски")
check(bool(CYR.search(dlg.windowTitle())), "retranslate() → заголовок по-русски")
ai = dlg.lang_combo.findData("auto")
check(dlg.lang_combo.itemText(ai) == m.tr("Auto-detect"), "пункт «Auto-detect» перерисован")

# 3) Живая смена через комбо языка: currentIndexChanged → контроллер.set_app_language + retranslate.
#    Вернём диалогу английский глобальный язык, чтобы смена была заметна.
m.set_language("en", {"locales_dir": PROJ})
dlg.retranslate()
idx_ru = dlg.lang_combo.findData("ru")
check(idx_ru >= 0, "в комбо есть язык ru")
# Выберем несвязанное комбо на нестандартное значение — пересборка обязана сохранить выбор.
dlg.update_interval_combo.setCurrentIndex(dlg.update_interval_combo.findData(6))
dlg.lang_combo.setCurrentIndex(idx_ru)  # триггерит _on_lang_changed
check("ru" in stub.calls, "комбо вызвал controller.set_app_language('ru')")
check(bool(CYR.search(label_for("Systemd service name:") or "")), "после смены комбо подписи стали русскими")

# 3b) В ТОМ ЖЕ окне после живого переключения ВСЕ тексты русские (не только подписи/заголовок).
ru_texts = [
    label_for("Load the engine on app start:"), label_for("Show menu item icons:"),
    dlg.save_btn.text(), dlg.cancel_btn.text(), dlg.sudo_set_btn.text(), dlg.sudo_reset_btn.text(),
    dlg.sudo_status_lbl.text(), dlg.keep_prev_combo.toolTip(),
    *[dlg.launch_mode_combo.itemText(i) for i in range(dlg.launch_mode_combo.count())],
    *[dlg.icon_combo.itemText(i) for i in range(dlg.icon_combo.count())],
    *[dlg.click_left_combo.itemText(i) for i in range(dlg.click_left_combo.count())],
    *[dlg.update_interval_combo.itemText(i) for i in range(dlg.update_interval_combo.count())],
    *[dlg.keep_prev_combo.itemText(i) for i in range(dlg.keep_prev_combo.count())],
]
bad_ru = [t for t in ru_texts if not CYR.search(t)]
check(not bad_ru, f"после живого переключения всё по-русски (остались: {bad_ru[:3]})")

# 3c) Обратная смена на en — так же полная; выбор комбо сохранён; пересборка не гоняет смену по кругу.
before_calls = len(stub.calls)
i_en = dlg.lang_combo.findData("en")
dlg.lang_combo.setCurrentIndex(i_en)
texts_en = (
    label_for("Load the engine on app start:") == "Load the engine on app start:"
    and dlg.save_btn.text() == "Save"
    and dlg.launch_mode_combo.itemText(dlg.launch_mode_combo.findData("daemon")) == "Systemd daemon service"
    and dlg.update_interval_combo.itemText(dlg.update_interval_combo.findData(6)) == "Every 6 hours"
    and not CYR.search(dlg.keep_prev_combo.toolTip())
)
check(texts_en, "обратная смена на en — все тексты английские")
check(dlg.update_interval_combo.currentData() == 6, "пересборка комбо сохранила выбранный пункт")
check(len(stub.calls) - before_calls == 1, "нет ложных срабатываний смены языка (рекурсии нет)")

# 3c3) Комбо «Модель при старте»: структура, пре-селект из cfg, сохранение, живая пересборка.
am = dlg.autostart_model_combo
check(am.itemData(0) == "" and am.itemText(0) == m.tr("First in config"),
      "комбо: первый пункт «First in config» (значение — пустая строка)")
check(am.itemData(1) == "none" and am.itemText(1) == m.tr("Don't load"),
      "комбо: второй пункт «Don't load» (значение none)")
check(label_for("Model at startup:") == "Model at startup:", "подпись «Model at startup:» на месте")
check(dlg.get_values()["autostart_model"] == "", "get_values отдаёт autostart_model (дефолт — пустая строка)")
am.setCurrentIndex(1)
check(dlg.get_values()["autostart_model"] == "none", "выбранный пункт сохраняется в cfg")
dlg_cfg21 = m.SettingsDialog({"service": "basalt", "lang": "en", "autostart_model": "none"}, {}, QIcon(), None)
check(dlg_cfg21.autostart_model_combo.currentData() == "none", "cfg autostart_model пре-выбирает пункт")
before_calls21 = len(stub.calls)
dlg.lang_combo.setCurrentIndex(dlg.lang_combo.findData("ru"))
check(bool(CYR.search(am.itemText(0) or "")) and am.currentData() == "none",
      "смена языка пересобрала комбо: пункты русские, выбор сохранён")
dlg.lang_combo.setCurrentIndex(dlg.lang_combo.findData("en"))
check(len(stub.calls) - before_calls21 == 2, "пересборка комбо модели не гоняет смену языка по кругу (ровно два ручных переключения)")

# 3c2) Статус sudo-пароля — три коротких состояния, приоритет у сохранённого.
class _SudoStub21:
    def __init__(self, stored, password):
        self._stored = stored
        self.password = password

    def sudo_password_stored(self):
        return self._stored

    def set_app_language(self, code, persist=True):
        pass


_prev_ctrl21 = dlg.controller
for _stored21, _pw21, _key21 in [(True, "", "Saved"), (False, "x", "Entered"), (False, "", "Not saved")]:
    dlg.controller = _SudoStub21(_stored21, _pw21)
    dlg._refresh_sudo_status()
    check(dlg.sudo_status_lbl.text() == m.tr(_key21), f"статус sudo: {_key21}")
dlg.controller = _prev_ctrl21
dlg._refresh_sudo_status()

# 3d) Диалог, собранный под русским языком, сразу полностью русский (без retranslate()).
m.set_language("ru", {"locales_dir": PROJ})
dlg_ru = m.SettingsDialog({"service": "basalt", "lang": "ru"}, {}, QIcon(), StubCtrl())
ru_construct = [dlg_ru.windowTitle(),
                next((l.text() for (l, e) in dlg_ru._tr_labels if e == "Load the engine on app start:"), ""),
                dlg_ru.save_btn.text(), dlg_ru.launch_mode_combo.itemText(0), dlg_ru._tr_labels[0][0].text()]
bad_c = [t for t in ru_construct if not CYR.search(t)]
check(not bad_c, f"диалог под ru сразу русский (остались: {bad_c[:3]})")

# 4) controller=None не роняет смену (safe guard).
dlg2 = m.SettingsDialog({"service": "basalt", "lang": "en"}, {}, QIcon(), None)
i = dlg2.lang_combo.findData("de")
dlg2.lang_combo.setCurrentIndex(i)  # не должно бросить
check(True, "смена языка без контроллера не роняет диалог")

# 5) размер Настроек диктует контент и фиксирован (как у About); он не сохраняется.
cfg_sz = {"service": "basalt", "lang": "en", "window_sizes": {}}
dlg_sz = m.SettingsDialog(cfg_sz, {}, QIcon(), None)
check(dlg_sz.width() == 520 and abs(dlg_sz.height() - dlg_sz.sizeHint().height()) <= 1,
      f"размер Настроек по контенту: {dlg_sz.width()}x{dlg_sz.height()}")
check(dlg_sz.minimumSize() == dlg_sz.maximumSize(),
      "окно Настроек неизменяемое (setFixedSize)")
i_sz = dlg_sz.lang_combo.findData("de")
dlg_sz.lang_combo.setCurrentIndex(i_sz)
check(dlg_sz.width() == 520 and dlg_sz.minimumSize() == dlg_sz.maximumSize()
      and abs(dlg_sz.height() - dlg_sz.sizeHint().height()) <= 1,
      f"живая смена языка пересчитала фикс-размер: {dlg_sz.width()}x{dlg_sz.height()}")
dlg_sz.done(1)
check("settings" not in cfg_sz["window_sizes"], "размер Настроек не пишется в window_sizes")

# 6) сохранение Настроек применяется сразу: сброс кэша URL + тихая перезагрузка окна моделей.
class _Win21:
    def __init__(self):
        self.models_dir = "old"
        self.visible = True
        self.calls = []

    def isVisible(self):
        return self.visible

    def reload_models(self, silent=False):
        self.calls.append(silent)


ctrl21 = m.ServiceTrayController.__new__(m.ServiceTrayController)
ctrl21.cfg = {"basalt_config": ""}
ctrl21._monitor_cache = (123.4, "http://old", "k")
win21 = _Win21()
ctrl21.models_window = win21
ctrl21._apply_settings_changes()
check(ctrl21._monitor_cache == (0.0, "", ""), "кэш URL/API-ключа сброшен после сохранения настроек")
check(win21.calls == [True] and win21.models_dir is None, "окно моделей перезагружается молча и с новым резолвом каталога")
win21b = _Win21()
win21b.visible = False
ctrl21.models_window = win21b
ctrl21._monitor_cache = (5.0, "u", "k")
ctrl21._apply_settings_changes()
check(ctrl21._monitor_cache == (0.0, "", "") and not win21b.calls, "неоткрытое окно не перезагружаем, кэш всё равно сброшен")

# 7) смена пути конфига движка: перестройка команды/юнита и заготовка файла.
import json as _json  # noqa: E402
import tempfile as _tf  # noqa: E402

m.set_language("en", {})
CMD_OLD = "/opt/basalt/bin/basalt serve --config /old/cfg.json --api-key K"
_cmd_new = m._replace_config_token(CMD_OLD, _p.Path("/new/cfg.json"))
check("/new/cfg.json" in _cmd_new and "--api-key" in _cmd_new and "/old/cfg.json" not in _cmd_new,
      "перестройка --config сохраняет чужие флаги")
_cmd_add = m._replace_config_token("/opt/basalt/bin/basalt serve", _p.Path("/new/cfg.json"))
check(_cmd_add.endswith("serve --config /new/cfg.json"), "--config дописывается, если его не было")


def make_rig(cfg):
    c = m.ServiceTrayController.__new__(m.ServiceTrayController)
    c.cfg = cfg
    c.notices = []
    c.notify = lambda svc, msg, icon=None: c.notices.append(msg)
    c._engine_dir_path = lambda: _p.Path("/opt/basalt")
    c.rewrites = []
    c._rewrite_unit_config = lambda t, p, lazy=False: c.rewrites.append((str(t), str(p))) or ""
    c._unit_exists = lambda: True
    return c


rig = make_rig({"service": "basalt", "launch_mode": "command", "basalt_config": "/new/cfg.json", "launch_command": CMD_OLD})
moved, ok_rb = rig._rebuild_engine_paths("/old/cfg.json")
check(moved and ok_rb and "/new/cfg.json" in rig.cfg["launch_command"] and "--api-key" in rig.cfg["launch_command"],
      "Настройки: команда запуска перестроена под новый конфиг")
check(any("launch command" in n for n in rig.notices), "перестройка команды отмечена уведомлением")
check(rig.rewrites == [("/opt/basalt", "/new/cfg.json")], "command-режим тоже перестраивает юнит, если он есть")
rig2 = make_rig({"service": "basalt", "launch_mode": "command", "basalt_config": "/new/cfg.json", "launch_command": CMD_OLD})
moved2, ok2 = rig2._rebuild_engine_paths("/new/cfg.json")
check(not moved2 and rig2.cfg["launch_command"] == CMD_OLD, "путь не менялся — команду не трогаем")
rig_d = make_rig({"service": "basalt", "launch_mode": "daemon", "basalt_config": "/new/cfg.json"})
moved_d, ok_d = rig_d._rebuild_engine_paths("/old/cfg.json")
check(moved_d and ok_d and rig_d.rewrites == [("/opt/basalt", "/new/cfg.json")],
      "Настройки: systemd-юнит перестроен под новый конфиг")
rig_f = make_rig({"service": "basalt", "launch_mode": "daemon", "basalt_config": "/new/cfg.json"})
rig_f._rewrite_unit_config = lambda t, p, lazy=False: "boom"
moved_f, ok_f = rig_f._rebuild_engine_paths("/old/cfg.json")
check(moved_f and not ok_f and any("boom" in n for n in rig_f.notices), "сбой перестройки юнита — warning и ok=False")

tmp21 = _p.Path(_tf.mkdtemp())
_orig_hw21 = m.get_hardware
m.get_hardware = lambda: {}
try:
    rig_s = make_rig({"service": "basalt", "launch_mode": "command", "models_dir": str(tmp21),
                      "basalt_config": str(tmp21 / "cfg.json")})
    rig_s._monitor_cache = (0.0, "", "")
    rig_s.models_window = None
    rig_s.resolved_monitor_url = lambda: "http://127.0.0.1:8123"
    rig_s._apply_settings_changes()
    seeded = _json.loads((tmp21 / "cfg.json").read_text(encoding="utf-8")) if (tmp21 / "cfg.json").is_file() else {}
    check(seeded.get("server", {}).get("port") == 8123 and seeded.get("models") == [],
          "Настройки: удалённый конфиг восстановлен как заготовка с портом из настроек")
finally:
    m.get_hardware = _orig_hw21

dlg_cmd = m.SettingsDialog({"service": "basalt", "launch_mode": "daemon", "engine_dir": "/opt/mybase",
                            "basalt_config": "/opt/mybase/cfg.json"}, {}, QIcon(), None)
_txt_cmd = dlg_cmd.launch_cmd_edit.text()
check("/opt/mybase/bin/basalt" in _txt_cmd and "--config /opt/mybase/cfg.json" in _txt_cmd,
      "поле команды запуска заполнено и в daemon-режиме")
dlg_cmd.done(0)

# ---------- настройки немодальны: при открытых окна не блокируются ----------
from PyQt6.QtCore import QTimer as _QT21


class CtrlOpen(StubCtrl):
    open_settings = m.ServiceTrayController.open_settings
    launch_mode = m.ServiceTrayController.launch_mode

    def __init__(self):
        super().__init__()
        self.service = "basalt"
        self.cfg = {"service": "basalt", "lang": "en"}
        self.t = {}
        self.settings_window = None
        self._transfers = {}
        self.timer = _QT21()

    def is_active(self):
        return False

    def _current_tray_icon(self):
        return QIcon()

    def _apply_update_timer(self):
        pass

    def _rebuild_engine_paths(self, prev):
        return (False, True)

    def _rebuild_tray_icons(self):
        pass

    def _rebuild_menu_icons(self):
        pass

    def _apply_menu_icons_visibility(self):
        pass

    def _effective_poll_ms(self):
        return 5000

    def refresh_status(self):
        pass

    def _stop_backend(self):
        pass

    def _start_backend(self):
        pass

    def _apply_settings_changes(self):
        self.calls.append("APPLY")

    def _sync_autostart_lazy(self):
        return (False, False, True)


co = CtrlOpen()
co.open_settings()
_w21 = co.settings_window
check(_w21 is not None and _w21.isVisible() and QApplication.activeModalWidget() is None,
      'настройки немодальны: окно видно, модальных виджетов нет')
check(_w21.width() == 520 and _w21.minimumSize() == _w21.maximumSize(),
      'настройки: ширина фиксирована 520, окно неизменяемое')
_w21.setMaximumSize(10000, 10000)
_w21.setMinimumSize(0, 0)
_w21.resize(2000, 700)
for _ in range(5):
    app.processEvents()
check(_w21.width() == 520, 'страж ширины: растяжение откатывается к 520')
_w21.setWindowState(Qt.WindowState.WindowMaximized)
for _ in range(5):
    app.processEvents()
check(not (_w21.windowState() & Qt.WindowState.WindowMaximized),
      'страж: maximize снимается')
co.open_settings()
check(co.settings_window is _w21, 'повторное открытие поднимает то же окно, а не новое')
_w21.accept()
check(co.settings_window is None and "APPLY" in co.calls and not _w21.isVisible(),
      'Сохранить исполняет пайплайн и снимает окно')
co.open_settings()
_w21b = co.settings_window
_n_before = len(co.calls)
_w21b.reject()
check(co.settings_window is None and len(co.calls) == _n_before,
      'Отмена снимает окно без пайплайна')

# ---------- кнопка мастера настройки движка в Настройках ----------
_wiz21 = []
co2 = CtrlOpen()
co2._open_setup_wizard = lambda: _wiz21.append(1)
co2.open_settings()
_w21c = co2.settings_window
check(_w21c.wizard_btn.text() == "Engine setup wizard…", "кнопка мастера есть и подписана")
_w21c.wizard_btn.click()
for _ in range(10):
    app.processEvents()
check(co2.settings_window is None and _wiz21 == [1] and co2.calls.count("APPLY") == 1,
      "кнопка мастера: сохраняет настройки, закрывает окно и открывает мастер")
m.set_language("ru", {"locales_dir": PROJ})
co3 = CtrlOpen()
co3.open_settings()
check(co3.settings_window.wizard_btn.text() == "Мастер настройки движка…", "подпись кнопки мастера переводится")
co3.settings_window.reject()
m.set_language("en", {"locales_dir": PROJ})

# ---------- _sync_autostart_lazy: токен --lazy следует за чекбоксом автозапуска ----------
_orig_save_lazy = m.save_config
m.save_config = lambda cfg: None
try:
    rig_l = m.ServiceTrayController.__new__(m.ServiceTrayController)
    rig_l.cfg = {"service": "basalt", "launch_mode": "command",
                 "launch_command": "/opt/basalt/bin/basalt serve --config /x.json",
                 "autostart_on_launch": True}
    rig_l.notices = []
    rig_l.notify = lambda svc, msg, icon=None: rig_l.notices.append(msg)
    rig_l._unit_exists = lambda: False
    c1, u1, ok1 = rig_l._sync_autostart_lazy()
    check(c1 and not u1 and ok1
          and rig_l.cfg["launch_command"] == "/opt/basalt/bin/basalt serve --config /x.json --lazy"
          and any("launch command" in n for n in rig_l.notices),
          "lazy sync: автозапуск вкл — --lazy добавлен в команду, есть уведомление")
    c2, u2, ok2 = rig_l._sync_autostart_lazy()
    check(not c2 and not u2 and ok2, "lazy sync: повторный вызов идемпотентен (ничего не изменилось)")
    rig_l.cfg["autostart_on_launch"] = False
    rig_l.notices = []
    c3, u3, ok3 = rig_l._sync_autostart_lazy()
    check(c3 and rig_l.cfg["launch_command"] == "/opt/basalt/bin/basalt serve --config /x.json",
          "lazy sync: автозапуск выкл — --lazy убран из команды")
    rig_d2 = m.ServiceTrayController.__new__(m.ServiceTrayController)
    rig_d2.cfg = {"service": "basalt", "launch_mode": "daemon",
                  "launch_command": "/opt/basalt/bin/basalt serve --config /x.json",
                  "autostart_on_launch": True}
    rig_d2.notices = []
    rig_d2.notify = lambda svc, msg, icon=None: rig_d2.notices.append(msg)
    rig_d2._unit_exists = lambda: False
    cd, ud, okd = rig_d2._sync_autostart_lazy()
    check(cd and rig_d2.cfg["launch_command"].endswith("--lazy") and not rig_d2.notices,
          "lazy sync: daemon-режим — команда правится молча (фидбек несёт юнит)")
finally:
    m.save_config = _orig_save_lazy

print(f"\nT21: ok={ok} fail={fail}")
os._exit(0 if fail == 0 else 1)
