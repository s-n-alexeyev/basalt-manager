import os
import sys

import pathlib as _p, importlib.util as _ilu
ROOT = _p.Path(__file__).resolve().parent.parent
_spec = _ilu.spec_from_file_location("basalt_manage_test", ROOT / "basalt-manager.py")
m = _ilu.module_from_spec(_spec)
sys.modules["basalt_manage_test"] = m
_spec.loader.exec_module(m)
os.environ.pop("BASALT_LOCALES", None)
import json  # noqa: E402
import subprocess  # noqa: E402
import tarfile  # noqa: E402
import tempfile  # noqa: E402
from PyQt6.QtWidgets import QApplication  # noqa: E402

m.save_config = lambda cfg: None
m._save_window_size = lambda *a, **k: None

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


# ---------- 1) мастер: предзаполнение, кнопка, валидация ----------
tmp = _p.Path(tempfile.mkdtemp())
eng = tmp / "eng"
cfg_default_path = eng / "config" / "basalt_config.json"
detected = {
    "install_dir": str(eng),
    "config_path": str(cfg_default_path),
    "config_found": "",
    "models_dir": "",
    "port": 9090,
    "engine_found": False,
}
dlg = m.SetupWizardDialog({"service": "basalt", "launch_mode": "daemon"}, detected)
check(dlg.dir_edit.text() == str(eng), "wizard prefills engine dir")
check(dlg.config_edit.text() == str(cfg_default_path), "wizard prefills config path")
check(dlg.port_spin.value() == 9090, "wizard prefills port")
check(dlg.models_edit.text() == str(m.DEFAULT_MODELS_DIR), "models field prefilled with the default dir")
check(not dlg.skip_cb.isEnabled() and not dlg.skip_cb.isChecked(), "skip disabled when engine absent")
check("will be created" in dlg.summary_lbl.text(), "summary: config note (created)")

(eng / "bin").mkdir(parents=True)
(eng / "bin" / "basalt").write_text("#!/bin/sh\n", encoding="utf-8")
dlg._sync()
check(dlg.skip_cb.isEnabled() and dlg.skip_cb.isChecked(), "skip auto-enabled when engine found")
check(dlg.ok_btn.text() == "Save settings", "button becomes Save settings")
check("will be created" in dlg.summary_lbl.text() and str(eng) not in dlg.summary_lbl.text(),
      "summary: only config note, no duplicated paths/captions")
dlg.skip_cb.setChecked(False)
dlg._sync()
check(dlg.ok_btn.text() == "Install the engine", "button back to install")

warned = []
dlg._warn = lambda text: warned.append(text)
dlg.dir_edit.setText("relative/dir")
dlg._on_accept()
check(dlg.choice is None and warned, "relative engine dir rejected")
dlg.dir_edit.setText(str(eng))
dlg.models_edit.setText("")
dlg._on_accept()
check(dlg.choice is None and any("models directory" in w for w in warned), "empty models field rejected — no auto fallback")
dlg.models_edit.setText(str(tmp / "models"))
dlg.config_edit.setText("")
dlg._on_accept()
check(dlg.choice is None and any("engine config file" in w for w in warned), "empty config field rejected — no auto fallback")
dlg.config_edit.setText(str(cfg_default_path))
check(dlg.skip_cb.isChecked(), "skip re-checked when a dir with an engine is chosen")
dlg.skip_cb.setChecked(False)
dlg._on_accept()
choice = dlg.choice or {}
check(choice.get("mode") == "fresh_unit" and choice.get("install_dir") == str(eng), "daemon choice fresh_unit")
check(choice.get("config_path") == str(cfg_default_path) and choice.get("port") == 9090, "choice config+port")
check(choice.get("models_dir") == str(tmp / "models"), "choice carries the explicit models dir")
check(choice.get("skip_download") is False, "choice skip flag")

dlg2 = m.SetupWizardDialog({"service": "basalt", "launch_mode": "command"}, detected)
dlg2._on_accept()
check((dlg2.choice or {}).get("mode") == "fresh_command", "command choice fresh_command")

# ---------- 1b) мастер: глобальные параметры движка ----------
hw_t25 = {"gpus": [{"name": "RTX 5070 Ti", "vram": 16303 * 1024 * 1024, "cc": "12.0"}],
          "ram_total": 64 * 1024 ** 3, "ram_avail": 40 * 1024 ** 3, "cpus": 16}
tune_pick25 = {"resident-experts": True, "resident-budget-gib": 8, "prompt-cache": 5,
               "vram-reserve-mib": 800, "ram-reserve-mib": 1024}
orig_cache25 = dict(m._HARDWARE_CACHE)
m._HARDWARE_CACHE = hw_t25
try:
    check(m.suggest_engine_tuning(hw_t25) == tune_pick25,
          "suggest_engine_tuning по железу: VRAM 5% → 800, бюджет round(64/8)=8, кэш 4+40//32=5, резервы 1024")
    check(m.suggest_engine_tuning({})["vram-reserve-mib"] == 1024, "нет VRAM — резерв 1024 по умолчанию")
    check(m.suggest_engine_tuning({"gpus": [], "ram_total": 16 * 1024 ** 3, "ram_avail": 8 * 1024 ** 3, "cpus": 4})
          == {"resident-experts": True, "resident-budget-gib": 4, "prompt-cache": 4,
              "vram-reserve-mib": 1024, "ram-reserve-mib": 1024},
          "слабое железо — клампы: бюджет 4, кэш 4, резервы 1024")
    dlg_t = m.SetupWizardDialog({"service": "basalt"}, detected)
    check(dlg_t.tuning_experts_cb.isChecked() and dlg_t.tuning_budget_spin.value() == 8
          and dlg_t.tuning_cache_spin.value() == 5 and dlg_t.tuning_vram_spin.value() == 800
          and dlg_t.tuning_ram_spin.value() == 1024,
          "мастер предзаполняет параметры из железа")
    check(dlg_t.tuning_budget_spin.isEnabled(), "спин бюджета активен при включённых резидентах")
    dlg_t.tuning_experts_cb.setChecked(False)
    check(not dlg_t.tuning_budget_spin.isEnabled(), "снятие резидентов блокирует спин бюджета")
    dlg_t.tuning_experts_cb.setChecked(True)
    dlg_t._on_accept()
    check((dlg_t.choice or {}).get("engine_tuning") == tune_pick25, "choice несёт engine_tuning")
    dlg_tune = m.SetupWizardDialog({"service": "basalt", "engine_tuning": {
        "resident-experts": False, "resident-budget-gib": 3, "prompt-cache": 7,
        "vram-reserve-mib": 512, "ram-reserve-mib": 2048}}, detected)
    check(not dlg_tune.tuning_experts_cb.isChecked() and dlg_tune.tuning_budget_spin.value() == 3
          and dlg_tune.tuning_cache_spin.value() == 7 and dlg_tune.tuning_vram_spin.value() == 512
          and dlg_tune.tuning_ram_spin.value() == 2048,
          "cfg engine_tuning важнее расчёта по железу (повторный прогон мастера)")
    check(dlg_t.apply_tuning_cb.isHidden() and dlg_t.tuning_cache_spin.isEnabled(),
          "чекбокс «дописать в конфиг» скрыт (файла нет) — параметры активны")
    real_cfg25 = tmp / "eng" / "config" / "basalt_config.json"
    real_cfg25.parent.mkdir(parents=True, exist_ok=True)
    real_cfg25.write_text("{}", encoding="utf-8")
    dlg_t2 = m.SetupWizardDialog({"service": "basalt"}, detected)
    check(not dlg_t2.apply_tuning_cb.isHidden() and dlg_t2.apply_tuning_cb.isChecked()
          and dlg_t2.tuning_cache_spin.isEnabled(),
          "конфиг существует — чекбокс видим и включён, параметры активны")
    dlg_t2.apply_tuning_cb.setChecked(False)
    check(not dlg_t2.tuning_experts_cb.isEnabled() and not dlg_t2.tuning_budget_spin.isEnabled()
          and not dlg_t2.tuning_cache_spin.isEnabled() and not dlg_t2.tuning_vram_spin.isEnabled()
          and not dlg_t2.tuning_ram_spin.isEnabled(),
          "чекбокс снят — глобальные параметры недоступны")
    dlg_t2.apply_tuning_cb.setChecked(True)
    check(dlg_t2.tuning_cache_spin.isEnabled() and dlg_t2.tuning_budget_spin.isEnabled(),
          "чекбокс снова включён — параметры активны")
    dlg_t2.tuning_experts_cb.setChecked(False)
    check(not dlg_t2.tuning_budget_spin.isEnabled() and dlg_t2.tuning_cache_spin.isEnabled(),
          "снятие резидентов гасит только спин бюджета")
finally:
    m._HARDWARE_CACHE = orig_cache25

# ---------- 2) контроллер: триггер мастера и план из cfg ----------
class _Act:
    def __init__(self):
        self.enabled = True

    def setEnabled(self, v):
        self.enabled = v

    def setText(self, _s):
        pass


def make_ctrl(cfg):
    ctrl = m.ServiceTrayController.__new__(m.ServiceTrayController)
    ctrl.app = None
    ctrl.cfg = cfg
    ctrl.update_action = _Act()
    ctrl._engine_ver = ""
    ctrl._engine_install_thread = None
    ctrl._engine_install_worker = None
    ctrl._engine_install_ctx = None
    ctrl._setup_wizard = None
    ctrl._setup_fetch_thread = None
    ctrl._setup_fetch_worker = None
    ctrl._setup_pending_values = None
    ctrl._update_check_pending = False
    ctrl.notices = []
    ctrl.notify = lambda svc, msg, icon=None: ctrl.notices.append(msg)
    ctrl.refresh_status = lambda: None
    ctrl.open_models_manager = lambda: ctrl.notices.append("MODELS_OPENED")
    ctrl._start_update_checks = lambda: ctrl.notices.append("UPDATE_CHECKS")
    ctrl._run_update_check = lambda: ctrl.notices.append("RUN_CHECK")
    ctrl._current_tray_icon = lambda: m.QIcon()
    ctrl.resolved_monitor_url = lambda: "http://127.0.0.1:8080"
    ctrl._run_sudo = lambda args, body=None: subprocess.CompletedProcess(args, 1, "", "")
    ctrl._sudo_noninteractive = lambda args, body=None: subprocess.CompletedProcess(args, 1, "", "")
    ctrl._offer_disable_system_service = lambda: None
    ctrl._auto_register_models = lambda: None
    ctrl._monitor_cache = (0.0, "", "")
    ctrl.seed_calls = []
    ctrl._ensure_engine_config_seed = lambda cfg_path, port, tuning=None: ctrl.seed_calls.append((str(cfg_path), int(port), tuning)) or ""
    return ctrl


orig_cfgpath = m.resolve_basalt_config_path
orig_models = m.resolve_models_dir

inst = eng / "bin" / "basalt"
inst.write_text("#!/bin/sh\n", encoding="utf-8")
cfg_default_path.parent.mkdir(parents=True, exist_ok=True)
cfg_default_path.write_text('{"version": 2}\n', encoding="utf-8")
models_dir = tmp / "models"
models_dir.mkdir(parents=True, exist_ok=True)

c_fresh = make_ctrl({"service": "basalt"})
check(c_fresh._setup_needed() is True, "no setup_done -> wizard")

c_ok = make_ctrl({
    "service": "basalt", "setup_done": True, "engine_dir": str(eng),
    "basalt_config": str(cfg_default_path), "models_dir": str(models_dir),
})
m.resolve_basalt_config_path = lambda cfg, sudo_fn=None: _p.Path(cfg["basalt_config"])
m.resolve_models_dir = lambda cfg, sudo_fn: _p.Path(cfg["models_dir"])
check(c_ok._setup_needed() is False, "everything present -> no wizard")

inst.unlink()
check(c_ok._setup_needed() is True, "engine binary gone -> wizard again")
inst.write_text("#!/bin/sh\n", encoding="utf-8")

m.resolve_basalt_config_path = lambda cfg, sudo_fn=None: _p.Path(cfg["basalt_config"]) if cfg.get("basalt_config") else None
check(c_ok._setup_needed() is False, "explicit config still found")

plan = c_ok._engine_setup_plan()
check(plan is not None and plan["mode"] == "fresh_unit" and plan["install_dir"] == str(eng), "plan from cfg")
check(plan["config_path"] == str(cfg_default_path), "plan config path")
c_ok.cfg["launch_mode"] = "command"
check(c_ok._engine_setup_plan()["mode"] == "fresh_command", "plan honors command mode")

saved = {}
m.save_config = lambda cfg: saved.update({"engine_dir": cfg.get("engine_dir"), "launch_mode": cfg.get("launch_mode"), "launch_command": cfg.get("launch_command"), "basalt_config": cfg.get("basalt_config"), "models_dir": cfg.get("models_dir"), "setup_done": cfg.get("setup_done")})
c_apply = make_ctrl({"service": "basalt"})
c_apply.is_active = lambda: False
c_apply._apply_setup_settings({
    "install_dir": str(eng), "config_path": str(cfg_default_path), "models_dir": str(models_dir),
    "port": 9090, "launch_mode": "command", "mode": "fresh_command", "skip_download": False,
})
check(saved.get("setup_done") is True and saved.get("engine_dir") == str(eng), "setup_done+engine_dir saved")
check(saved.get("launch_mode") == "command" and str(cfg_default_path) in (saved.get("launch_command") or ""), "launch_command with chosen --config")
check(saved.get("basalt_config") == str(cfg_default_path) and saved.get("models_dir") == str(models_dir), "config+models dir saved")
check(c_apply.seed_calls == [], "существующий файл конфига — заготовка не вызывается")
c_apply2 = make_ctrl({"service": "basalt"})
c_apply2.is_active = lambda: False
tune_seed25 = {"resident-experts": True, "resident-budget-gib": 6, "prompt-cache": 3,
               "vram-reserve-mib": 700, "ram-reserve-mib": 1024}
new_cfg25 = tmp / "apply2" / "basalt_config.json"
c_apply2._apply_setup_settings({
    "install_dir": str(eng), "config_path": str(new_cfg25), "models_dir": str(models_dir),
    "port": 9091, "launch_mode": "command", "mode": "fresh_command", "skip_download": False,
    "engine_tuning": tune_seed25, "apply_tuning_existing": True,
})
check(c_apply2.seed_calls == [(str(new_cfg25), 9091, tune_seed25)], "новый конфиг — заготовка с параметрами мастера по пути и порту")
check(c_apply2.cfg.get("engine_tuning") == tune_seed25, "engine_tuning записан в cfg")

# ---------- 2b) заготовка конфига движка: создание / идемпотентность / ошибка ----------
orig_get_hw25 = m.get_hardware
m.get_hardware = lambda: {}
try:
    c_seed = make_ctrl({"service": "basalt", "models_dir": str(models_dir)})
    del c_seed._ensure_engine_config_seed
    c_seed.ensure_sudo_password = lambda interactive=True, force=False: False
    seed_path = tmp / "seeds" / "basalt_config.json"
    check(c_seed._ensure_engine_config_seed(seed_path, 8090) == "", "заготовка создана без root")
    seed_data = json.loads(seed_path.read_text(encoding="utf-8"))
    check(seed_data.get("version") == 2 and seed_data.get("server", {}).get("port") == 8090 and seed_data.get("models") == [],
          "заготовка — минимальный валидный конфиг с портом")
    seed_before = seed_path.read_text(encoding="utf-8")
    check(c_seed._ensure_engine_config_seed(seed_path, 8090) == "" and seed_path.read_text(encoding="utf-8") == seed_before,
          "существующий конфиг не перезаписывается")
    err_seed = c_seed._ensure_engine_config_seed(_p.Path("/proc/nope/basalt_config.json"), 8080)
    check(bool(err_seed), "нет прав и нет sudo-пароля -> текст ошибки, без падения")
finally:
    m.get_hardware = orig_get_hw25

# ---------- 2b2) параметры движка: сид с tuning, фолбэк из cfg, мердж в существующий конфиг ----------
c_tune = make_ctrl({"service": "basalt", "models_dir": str(models_dir)})
del c_tune._ensure_engine_config_seed
c_tune.ensure_sudo_password = lambda interactive=True, force=False: False
tune_pick = {"resident-experts": True, "resident-budget-gib": 6, "prompt-cache": 3,
             "vram-reserve-mib": 700, "ram-reserve-mib": 1024}
tune_path = tmp / "tune" / "basalt_config.json"
check(c_tune._ensure_engine_config_seed(tune_path, 8091, tuning=tune_pick) == "", "заготовка с параметрами мастера создана")
seed_tune = json.loads(tune_path.read_text(encoding="utf-8"))
check(seed_tune.get("engine") == tune_pick and seed_tune["server"]["port"] == 8091,
      "engine-блок сида = выбранные в мастере параметры")
check(c_tune._ensure_engine_config_seed(tune_path, 8091) == "" and
      json.loads(tune_path.read_text(encoding="utf-8"))["engine"] == tune_pick,
      "существующий конфиг не перезаписывается")
c_tune2 = make_ctrl({"service": "basalt", "models_dir": str(models_dir), "engine_tuning": tune_pick})
del c_tune2._ensure_engine_config_seed
c_tune2.ensure_sudo_password = lambda interactive=True, force=False: False
tune_path2 = tmp / "tune2" / "basalt_config.json"
check(c_tune2._ensure_engine_config_seed(tune_path2, 8092) == "" and
      json.loads(tune_path2.read_text(encoding="utf-8")).get("engine") == tune_pick,
      "заготовка без явного tuning берёт engine_tuning из cfg")
merge_cfg = tmp / "merge.json"
merge_cfg.write_text(json.dumps({"version": 2, "server": {"port": 1234},
                                 "models": [{"alias": "A", "model": "A.basalt"}],
                                 "engine": {"prompt-cache": 9, "other-key": 1}}), encoding="utf-8")
err_merge = c_tune._apply_engine_tuning_to_config(merge_cfg, tune_pick)
merged = json.loads(merge_cfg.read_text(encoding="utf-8"))
check(err_merge == "" and merged["server"]["port"] == 1234 and len(merged["models"]) == 1
      and merged["engine"]["prompt-cache"] == 3 and merged["engine"]["other-key"] == 1
      and merged["engine"]["resident-experts"] is True and merged["engine"]["vram-reserve-mib"] == 700,
      "мердж: параметры перезаписаны, остальные ключи конфига и секции сохранены")
check(list(merge_cfg.parent.glob("merge.json.bak-*")), "перед мерджем сделана резервная копия")
bad_cfg = tmp / "bad.json"
bad_cfg.write_text("{not json", encoding="utf-8")
err_bad = c_tune._apply_engine_tuning_to_config(bad_cfg, tune_pick)
check(bool(err_bad) and bad_cfg.read_text(encoding="utf-8") == "{not json", "битый JSON — ошибка, файл не тронут")
c_setup_m = make_ctrl({"service": "basalt", "launch_mode": "daemon"})
c_setup_m.is_active = lambda: False
c_setup_m._unit_exists = lambda: False
exist_cfg = tmp / "exist.json"
exist_cfg.write_text(json.dumps({"version": 2, "models": []}), encoding="utf-8")
c_setup_m._apply_setup_settings({"install_dir": str(eng), "config_path": str(exist_cfg), "models_dir": str(models_dir),
                                 "port": 8080, "launch_mode": "daemon", "mode": "fresh_unit",
                                 "engine_tuning": tune_pick, "apply_tuning_existing": True})
check(json.loads(exist_cfg.read_text(encoding="utf-8")).get("engine") == tune_pick
      and c_setup_m.cfg.get("engine_tuning") == tune_pick,
      "мастер в существующий конфиг: параметры смерджены и записаны в cfg")
exist_cfg2 = tmp / "exist2.json"
exist_cfg2.write_text(json.dumps({"version": 2, "models": []}), encoding="utf-8")
c_setup_m2 = make_ctrl({"service": "basalt", "launch_mode": "daemon"})
c_setup_m2.is_active = lambda: False
c_setup_m2._unit_exists = lambda: False
c_setup_m2._apply_setup_settings({"install_dir": str(eng), "config_path": str(exist_cfg2), "models_dir": str(models_dir),
                                  "port": 8080, "launch_mode": "daemon", "mode": "fresh_unit",
                                  "engine_tuning": tune_pick, "apply_tuning_existing": False})
check(json.loads(exist_cfg2.read_text(encoding="utf-8")).get("engine") is None,
      "чекбокс «применить» снят — существующий конфиг не тронут")

# ---------- 2b3) окно мастера: фикс-автомасштаб; трей заблокирован; параметры сразу ----------
dlg_sz = m.SetupWizardDialog({"service": "basalt", "launch_mode": "daemon"}, detected)
check(dlg_sz.minimumSize() == dlg_sz.maximumSize() and dlg_sz.minimumSize().width() > 0,
      "окно мастера фиксировано (неизменяемо)")
dlg_sz.dir_edit.setText(str(eng / "deeper"))
dlg_sz._sync()
check(dlg_sz._fixed_wh == m._clamp_size_to_screen(dlg_sz.sizeHint().width(), dlg_sz.sizeHint().height())
      and (dlg_sz.width(), dlg_sz.height()) == dlg_sz._fixed_wh,
      "мастер автомасштабируется под контент и остаётся фиксированным")
check(all(s.maximumWidth() <= 100 for s in (dlg_sz.port_spin, dlg_sz.tuning_budget_spin,
      dlg_sz.tuning_cache_spin, dlg_sz.tuning_vram_spin, dlg_sz.tuning_ram_spin)),
      "числовые поля мастера компактные, не растянуты")
dlg_sz.show()
app.processEvents()
check(abs(dlg_sz.tuning_budget_spin.geometry().x() - dlg_sz.dir_edit.geometry().x()) <= 2
      and abs(dlg_sz.tuning_ram_spin.geometry().x() - dlg_sz.port_spin.geometry().x()) <= 2,
      "строки параметров выравниваются с основными (одинаковая колонка полей)")
check(abs(dlg_sz.skip_cb.geometry().y() - dlg_sz.ok_btn.geometry().y()) <= 5
      and dlg_sz.skip_cb.geometry().x() < dlg_sz.ok_btn.geometry().x(),
      "чекбокс «пропустить скачивание» в нижнем ряду слева от кнопок")

c_tray = make_ctrl({"service": "basalt"})
for _nm in ("log_action", "monitor_action", "models_action", "update_action", "settings_action", "about_action"):
    setattr(c_tray, _nm, _Act())
c_tray.quit_action = _Act()
m.ServiceTrayController._set_wizard_menu_lock(c_tray, True)
check(all(not getattr(c_tray, _nm).enabled for _nm in
          ("log_action", "monitor_action", "models_action", "update_action", "settings_action", "about_action"))
      and c_tray.quit_action.enabled,
      "при открытом мастере пункты меню, открывающие окна, выключены; выход работает")
m.ServiceTrayController._set_wizard_menu_lock(c_tray, False)
check(c_tray.settings_action.enabled, "после закрытия пункты меню снова включены")

calls25: list = []
c_tray._run_tray_action = lambda a: calls25.append(a)
c_tray._setup_wizard = object()
c_tray.on_tray_activated(m.QSystemTrayIcon.ActivationReason.Trigger)
c_tray.on_tray_activated(m.QSystemTrayIcon.ActivationReason.MiddleClick)
check(not calls25, "при открытом мастере клики ЛКМ/СКМ по трей-иконке игнорируются")
c_tray._setup_wizard = None
c_tray.on_tray_activated(m.QSystemTrayIcon.ActivationReason.Trigger)
check(calls25 == ["monitor"], "после закрытия клик по трей-иконке выполняет настроенное действие")

def restart_ctrl(active):
    c = make_ctrl({"service": "basalt", "launch_mode": "daemon"})
    c.is_active = lambda: active
    c.stops = []
    c.starts = []
    c._stop_backend = lambda: c.stops.append(1) or (True, "")
    c._start_backend = lambda: c.starts.append(1) or (True, "")
    c._unit_exists = lambda: False
    return c

rs_cfg = tmp / "rs.json"
rs_cfg.write_text(json.dumps({"version": 2, "models": []}), encoding="utf-8")
c_rs = restart_ctrl(True)
c_rs._apply_setup_settings({"install_dir": str(eng), "config_path": str(rs_cfg), "models_dir": str(models_dir),
                            "port": 8080, "launch_mode": "daemon", "mode": "fresh_unit",
                            "engine_tuning": tune_pick, "apply_tuning_existing": True})
check(c_rs.stops == [1] and c_rs.starts == [1], "активный движок: параметры применены сразу (тихий перезапуск)")
rs_new = tmp / "rs_new" / "basalt_config.json"
c_rs2 = restart_ctrl(True)
c_rs2._apply_setup_settings({"install_dir": str(eng), "config_path": str(rs_new), "models_dir": str(models_dir),
                             "port": 8080, "launch_mode": "daemon", "mode": "fresh_unit",
                             "engine_tuning": tune_pick, "apply_tuning_existing": True})
check(c_rs2.stops == [1] and c_rs2.starts == [1] and c_rs2.seed_calls, "новый конфиг: сид с параметрами + перезапуск")
c_rs3 = restart_ctrl(False)
c_rs3._apply_setup_settings({"install_dir": str(eng), "config_path": str(rs_cfg), "models_dir": str(models_dir),
                             "port": 8080, "launch_mode": "daemon", "mode": "fresh_unit",
                             "engine_tuning": tune_pick, "apply_tuning_existing": True})
check(not c_rs3.stops and not c_rs3.starts, "движок стоит — перезапуск после сохранения не нужен")
rs_bad = tmp / "rs_bad.json"
rs_bad.write_text("{not json", encoding="utf-8")
c_rs4 = restart_ctrl(True)
c_rs4._apply_setup_settings({"install_dir": str(eng), "config_path": str(rs_bad), "models_dir": str(models_dir),
                             "port": 8080, "launch_mode": "daemon", "mode": "fresh_unit",
                             "engine_tuning": tune_pick, "apply_tuning_existing": True})
check(not c_rs4.stops and not c_rs4.starts and any("could not be written" in n for n in c_rs4.notices),
      "сбой мерджа — без перезапуска, warning есть")

# ---------- 2c) мастер + перенос конфига: юнит и запуск/перезапуск движка без вопросов ----------
asked25: list = []
orig_ask25 = m.ask_question
m.ask_question = lambda *a, **k: asked25.append(a) or False
try:
    src_cfg = tmp / "moved_src.json"
    src_cfg.write_text(json.dumps({"version": 2, "models": [{"alias": "a", "model": "A.basalt"}]}), encoding="utf-8")

    def moved_ctrl(active):
        c = make_ctrl({"service": "basalt", "launch_mode": "daemon"})
        c.is_active = lambda: active
        c.stops = []
        c.starts = []
        c._stop_backend = lambda: c.stops.append(1) or (True, "")
        c._start_backend = lambda: c.starts.append(1) or (True, "")
        c._unit_exists = lambda: True
        c.rewrites = []
        c._rewrite_unit_config = lambda t, p, lazy=False: c.rewrites.append(str(p)) or ""
        c.ensure_sudo_password = lambda interactive=True, force=False: True
        return c

    dst1 = tmp / "dst1.json"
    c_dm = moved_ctrl(False)
    c_dm._apply_setup_settings({"install_dir": str(eng), "config_path": str(dst1), "models_dir": str(models_dir),
                                "port": 8080, "launch_mode": "daemon", "mode": "fresh_unit", "config_source": str(src_cfg)})
    check(c_dm.rewrites == [str(dst1)], "юнит перестроен под новый путь конфига")
    check(c_dm.starts == [1] and not c_dm.stops, "движок стоит, перенесённый конфиг с моделями -> запуск")
    check("serve --config" in (c_dm.cfg.get("launch_command") or "") and str(dst1) in (c_dm.cfg.get("launch_command") or ""),
          "daemon-мастер тоже пишет готовую строку запуска")
    dst2 = tmp / "dst2.json"
    c_da = moved_ctrl(True)
    c_da._apply_setup_settings({"install_dir": str(eng), "config_path": str(dst2), "models_dir": str(models_dir),
                                "port": 8080, "launch_mode": "daemon", "mode": "fresh_unit", "config_source": str(src_cfg)})
    check(c_da.stops == [1] and c_da.starts == [1], "активный движок после переноса перезапускаем молча")
    src_empty = tmp / "moved_src_empty.json"
    src_empty.write_text(json.dumps({"version": 2, "models": []}), encoding="utf-8")
    dst3 = tmp / "dst3.json"
    c_de = moved_ctrl(False)
    c_de._apply_setup_settings({"install_dir": str(eng), "config_path": str(dst3), "models_dir": str(models_dir),
                                "port": 8080, "launch_mode": "daemon", "mode": "fresh_unit", "config_source": str(src_empty)})
    check(not c_de.starts and not c_de.stops, "пустой конфиг после переноса — движок не поднимаем")
    check(not asked25, "при переносе и запуске — ноль вопросов")
finally:
    m.ask_question = orig_ask25


# ---------- 3) закрытие мастера: пропуск против скачивания ----------
class _DlgRes:
    def __init__(self, choice):
        self.choice = choice


skip_choice = {"install_dir": str(eng), "config_path": str(cfg_default_path), "models_dir": "",
               "port": 8080, "launch_mode": "daemon", "mode": "fresh_unit", "skip_download": True}
c_skip = make_ctrl({"service": "basalt", "setup_done": True})
c_skip._fetch_latest_for_setup = lambda ch: c_skip.notices.append("FETCH")
c_skip._auto_register_models = lambda: c_skip.notices.append("AUTOREG")
c_skip._on_setup_wizard_closed(_DlgRes(skip_choice))
check(any("Setup settings saved" in n for n in c_skip.notices), "skip: notify saved")
check("AUTOREG" in c_skip.notices, "skip: auto-registration of catalog models runs")
check("FETCH" not in c_skip.notices, "skip: no download started")
check("UPDATE_CHECKS" in c_skip.notices, "skip: update checks resume")

dl_choice = dict(skip_choice, skip_download=False)
c_dl = make_ctrl({"service": "basalt"})
c_dl._fetch_latest_for_setup = lambda ch: c_dl.notices.append(f"FETCH:{ch.get('port')}")
c_dl._on_setup_wizard_closed(_DlgRes(dl_choice))
check("FETCH:8080" in c_dl.notices, "install: fetch latest after wizard")

c_cancel = make_ctrl({"service": "basalt"})
c_cancel._fetch_latest_for_setup = lambda ch: c_cancel.notices.append("FETCH")
c_cancel._on_setup_wizard_closed(_DlgRes(None))
check("FETCH" not in c_cancel.notices and "UPDATE_CHECKS" in c_cancel.notices, "cancel: nothing installed, checks resume")

c_pending = make_ctrl({"service": "basalt"})
c_pending._update_check_pending = True
c_pending._fetch_latest_for_setup = lambda ch: None
c_pending._on_setup_wizard_closed(_DlgRes(None))
check("RUN_CHECK" not in c_pending.notices and c_pending._update_check_pending is False, "pending check flushed")

c_block = make_ctrl({"service": "basalt"})
c_block._setup_wizard = object()
c_block._run_update_check = m.ServiceTrayController._run_update_check.__get__(c_block)
c_block.transfer_busy = lambda: False
c_block._update_check_thread = None
c_block._run_update_check()
check(c_block._update_check_pending is True, "update check held while wizard open")

# ---------- 4) мастер → установка: setup передаётся в установщик ----------
started = {}
c_run = make_ctrl({"service": "basalt"})
c_run._setup_pending_values = dict(dl_choice)
c_run._start_engine_install = lambda tag, url, **kw: started.update({"tag": tag, "url": url, "setup": kw.get("setup")}) or True
c_run._on_setup_latest(True, "0.7.0", "0.9.9", "https://x/9.tgz", "")
check(started.get("tag") == "0.9.9" and started.get("setup", {}).get("mode") == "fresh_unit", "wizard choice drives install")

c_fail = make_ctrl({"service": "basalt"})
c_fail._setup_pending_values = dict(dl_choice)
c_fail._start_engine_install = lambda tag, url, **kw: started.update({"second": True}) or True
c_fail._on_setup_latest(False, "", "", "", "network down")
check(any("network down" in n for n in c_fail.notices) and "second" not in started, "fetch failure notified, no install")


# ---------- 5) воркер: выбранный конфиг вне каталога и сохранение конфига ----------
def make_tar(where: _p.Path) -> _p.Path:
    src = where / "top" / "basalt-0.9.9"
    (src / "bin").mkdir(parents=True)
    (src / "bin" / "basalt").write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    tar = where / "engine.tar.gz"
    with tarfile.open(tar, "w:gz") as tf:
        tf.add(src, arcname="basalt-0.9.9")
    return tar


def fake_sudo_factory(fail_cmds=()):
    calls = []

    def fake_sudo(args, body=None):
        calls.append(list(args))
        if any(args[: len(c)] == list(c) for c in fail_cmds):
            return subprocess.CompletedProcess(args, 1, "", "boom")
        a0 = args[0]
        if a0 == "systemctl":
            return subprocess.CompletedProcess(args, 0, "", "")
        if a0 == "tee":
            dest = _p.Path(args[1])
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(body or "", encoding="utf-8")
            return subprocess.CompletedProcess(args, 0, "", "")
        if body is not None:
            return subprocess.run(args, input=body, text=True, capture_output=True)
        return subprocess.run(args, text=True, capture_output=True)

    return fake_sudo, calls


tar = make_tar(tmp)
fake_sudo, calls = fake_sudo_factory()
target5 = tmp / "opt5" / "Basalt"
outside_cfg = tmp / "etc5" / "basalt.json"
res5 = []
w5 = m.EngineInstallWorker(tar.as_uri(), "0.9.9", "basalt", "fresh_unit", target5, fake_sudo,
                           port=9099, config_path=outside_cfg, models_dir=tmp / "models5",
                           unit_path=tmp / "etc5" / "basalt.service")
w5.done.connect(lambda a, b, c: res5.append((a, b, c)))
w5.run()
check(res5 and res5[-1] == (True, "", "fresh_unit"), f"worker fresh_unit custom cfg ok (detail={res5[-1][1] if res5 else 'none'})")
check(outside_cfg.is_file() and json.loads(outside_cfg.read_text(encoding="utf-8"))["server"]["port"] == 9099, "seed config at chosen path")
unit_txt = (tmp / "etc5" / "basalt.service").read_text(encoding="utf-8")
check(f"--config {outside_cfg}" in unit_txt, "unit ExecStart uses chosen config")
check((tmp / "models5").is_dir(), "models dir created")
check(not [c for c in calls if c[:2] == ["systemctl", "start"] or c[:3] == ["systemctl", "restart", "basalt"]], "no start/restart")

fake_sudo6, _calls6 = fake_sudo_factory()
target6 = tmp / "opt6"
target6.mkdir(parents=True, exist_ok=True)
root_cfg = target6 / "basalt_config.json"
root_cfg.write_text('{"keep": 1}\n', encoding="utf-8")
(target6 / "junk").write_text("stale\n", encoding="utf-8")
res6 = []
w6 = m.EngineInstallWorker(tar.as_uri(), "0.9.9", "basalt", "replace", target6, fake_sudo6,
                           exec_path=target6 / "bin" / "basalt", config_path=root_cfg)
w6.done.connect(lambda a, b, c: res6.append((a, b, c)))
w6.run()
check(res6 and res6[-1] == (True, "", "replace"), "worker replace with root-level config ok")
check(root_cfg.read_text(encoding="utf-8") == '{"keep": 1}\n', "chosen config outside config/ survives purge")
check(not (target6 / "junk").exists() and (target6 / "bin" / "basalt").is_file(), "purge+extract still happens")

print(f"\nt25: ok={ok} fail={fail}")
os._exit(0 if fail == 0 else 1)
