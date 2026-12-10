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


class _Sig:
    def connect(self, _f):
        pass


class _Thread:
    started = _Sig()
    finished = _Sig()

    def __init__(self, _parent=None):
        pass

    def moveToThread(self, _t):
        pass

    def start(self):
        pass

    def quit(self):
        pass

    def deleteLater(self):
        pass


class _Action:
    def __init__(self):
        self.enabled = True
        self._text = ""

    def setEnabled(self, v):
        self.enabled = v

    def setText(self, s):
        self._text = s

    def text(self):
        return self._text


class _CursorApp:
    def __init__(self):
        self.overrides = 0
        self.restores = 0

    def setOverrideCursor(self, _c):
        self.overrides += 1

    def restoreOverrideCursor(self):
        self.restores += 1


class _FakeWorker:
    done = _Sig()
    progress = _Sig()

    captured = {}

    def __init__(self, url, tag, service, mode, target_dir, sudo_fn, **kw):
        _FakeWorker.captured = (url, tag, service, mode, str(target_dir), kw)

    def moveToThread(self, _t):
        pass

    def run(self):
        pass

    def deleteLater(self):
        pass


def make_ctrl(cfg):
    ctrl = m.ServiceTrayController.__new__(m.ServiceTrayController)
    ctrl.app = None
    ctrl.cfg = cfg
    ctrl.update_action = _Action()
    ctrl._engine_ver = ""
    ctrl._engine_install_thread = None
    ctrl._engine_install_worker = None
    ctrl._engine_install_ctx = None
    ctrl._engine_install_pct = 0
    ctrl.notices = []
    ctrl.notify = lambda svc, msg, icon=None: ctrl.notices.append(msg)
    ctrl.refresh_status = lambda: None
    ctrl._sync_tray_visuals = lambda: None
    ctrl.open_models_manager = lambda: ctrl.notices.append("MODELS")
    ctrl.is_active = lambda: False
    ctrl.ensure_sudo_password = lambda interactive=True, force=False: True
    ctrl.transfer_busy = lambda: False
    ctrl._set_engine_update_checks = lambda enabled: None
    ctrl._run_sudo = lambda args, body=None: subprocess.CompletedProcess([str(a) for a in args], 1, "", "no sudo")
    ctrl._sudo_noninteractive = ctrl._run_sudo
    ctrl._monitor_cache = (0.0, "", "")
    ctrl._ensure_engine_config_seed = lambda *a, **k: ""
    ctrl.spin_timer = m.QTimer()
    ctrl.resolved_monitor_url = lambda: "http://127.0.0.1:8080"
    return ctrl


tmp = _p.Path(tempfile.mkdtemp())
orig_default_cfg = m.ENGINE_DEFAULT_CONFIG
orig_ask = m.ask_question
orig_resolve_target = m._resolve_engine_target
orig_resolve_cfgpath = m.resolve_basalt_config_path
orig_get_hw = m.get_hardware
orig_query_systemd = m._query_systemd
orig_qthread = m.QThread
orig_worker = m.EngineInstallWorker

home_cfg = tmp / "home" / "basalt_config.json"
m.ENGINE_DEFAULT_CONFIG = home_cfg

eng = tmp / "eng"
old_cfg = eng / "config" / "basalt_config.json"
(eng / "config").mkdir(parents=True)
old_cfg.write_text(json.dumps({"version": 2, "server": {"port": 8080}, "models": []}), encoding="utf-8")
models_dir = tmp / "models"
models_dir.mkdir()
detected = {
    "install_dir": str(eng),
    "config_path": str(home_cfg),
    "config_found": str(old_cfg),
    "models_dir": "",
    "port": 8080,
    "engine_found": False,
}

# ---------- 1) мастер: миграция по умолчанию и вручную набитый канонический путь ----------
dlg = m.SetupWizardDialog({"service": "basalt", "launch_mode": "command"}, detected)
check(dlg.config_edit.text() == str(home_cfg), "wizard prefills home config when another config exists")
check(not dlg.move_cb.isHidden() and dlg.move_cb.isChecked(), "move checkbox shown+checked (migration default)")
check("copy will be moved" in dlg.summary_lbl.text(), "summary announces the copy")
dlg._on_accept()
choice = dlg.choice or {}
check(choice.get("config_path") == str(home_cfg), "choice config = home path")
check(choice.get("config_source") == str(old_cfg), "choice carries the detected migration source")

dlg2 = m.SetupWizardDialog({"service": "basalt", "launch_mode": "command"}, detected)
dlg2.move_cb.setChecked(False)
check(dlg2.config_edit.text() == str(old_cfg), "unchecking move reverts the field to the original config")
dlg2._on_accept()
choice2 = dlg2.choice or {}
check(choice2.get("config_path") == str(old_cfg) and not choice2.get("config_source"), "unchecked move keeps the original path")

dlg3 = m.SetupWizardDialog({"service": "basalt", "launch_mode": "command"}, detected)
check(dlg3.config_edit.text() == str(home_cfg), "fresh dialog again offers the migration")
dlg3.config_edit.setText("~/custom/basalt_config.json")
dlg3._on_accept()
choice3 = dlg3.choice or {}
check(choice3.get("config_path") == str(_p.Path.home() / "custom" / "basalt_config.json"), "~/ config path accepted and expanded")
check(choice3.get("config_source") == str(old_cfg), "typed new path still migrates the detected config")

det_nofile = dict(detected, config_path=str(tmp / "nowhere" / "basalt_config.json"), config_found="")
dlg4 = m.SetupWizardDialog({"service": "basalt", "launch_mode": "command"}, det_nofile)
check(dlg4.move_cb.isHidden(), "no existing config: no migration offered")
dlg4._on_accept()
check((dlg4.choice or {}).get("config_path") == str(tmp / "nowhere" / "basalt_config.json"), "typed path kept when nothing exists")

(eng / "bin").mkdir()
(eng / "bin" / "basalt").write_text("#!/bin/sh\n", encoding="utf-8")
dlg5 = m.SetupWizardDialog({"service": "basalt", "launch_mode": "command"}, dict(detected, engine_found=True))
check(dlg5.skip_cb.isEnabled() and dlg5.skip_cb.isChecked(), "skip pre-enabled for installed engine")
dlg5.models_edit.setText("~/models")
dlg5._on_accept()
check((dlg5.choice or {}).get("models_dir") == str(_p.Path.home() / "models"), "~/ models dir accepted and expanded")

# ---------- 2) установка: каталог из настроек мастера важнее автодетекта ----------
m.QThread = _Thread
m.EngineInstallWorker = _FakeWorker
m._resolve_engine_target = lambda service, sudo_fn: (_p.Path("/tmp/t27-detected/bin/basalt"), None)

c_replace = make_ctrl({
    "service": "basalt", "launch_mode": "daemon", "setup_done": True,
    "engine_dir": str(eng), "basalt_config": str(old_cfg), "models_dir": str(models_dir),
})
check(c_replace._start_engine_install("1.2.3", "file:///engine.tar.gz") is True, "install from settings started")
w = _FakeWorker.captured
check(w[3] == "replace" and w[4] == str(eng), "existing engine in cfg dir -> replace in the SAME dir")
check(str(w[5].get("config_path")) == str(old_cfg), "worker got the cfg config path, not the detected one")
check(str(w[5].get("models_dir")) == str(models_dir), "worker got the cfg models dir")

c_fresh = make_ctrl({
    "service": "basalt", "launch_mode": "command", "setup_done": True,
    "engine_dir": str(tmp / "fresheng"), "basalt_config": str(home_cfg), "models_dir": str(models_dir),
})
check(c_fresh._start_engine_install("1.2.3", "file:///engine.tar.gz") is True, "fresh install from settings started")
w2 = _FakeWorker.captured
check(w2[3] == "fresh_command" and w2[4] == str(tmp / "fresheng"), "no engine in cfg dir -> fresh_command in the cfg dir")
check(str(w2[5].get("config_path")) == str(home_cfg), "seed config follows the cfg config path")

m._resolve_engine_target = lambda service, sudo_fn: (None, None)
c_none = make_ctrl({"service": "basalt", "launch_mode": "daemon"})
asked = []
c_none._ask_engine_install_mode = lambda tag: asked.append("MODE") or None
c_none._start_engine_install("1.2.3", "file:///engine.tar.gz")
check(asked == ["MODE"], "without a cfg plan the mode prompt still runs")
check(_FakeWorker.captured is w2, "cancelled prompt starts no worker")

# ---------- 3) прогресс установки в меню ----------
c_pct = make_ctrl({"service": "basalt", "launch_mode": "daemon"})
c_pct._engine_install_thread = object()
c_pct._on_engine_install_progress(37)
check(c_pct.update_action.text() == "Installing engine… 37%", "menu item shows install percent")
check(c_pct._engine_menu_text() == "Installing engine… 37%", "menu text keeps the percent while installing")
c_pct._on_engine_install_progress(5)
check(c_pct.update_action.text() == "Installing engine… 5%", "menu text follows the percent down (new install)")
c_pct._engine_install_thread = None
c_pct._engine_ver = "0.7.1"
check(c_pct._engine_menu_text() == "Engine (0.7.1)…", "menu text restored when not installing")

# ---------- 4) авто-регистрация моделей из каталога ----------
class _Q:
    answer = True
    calls = 0

    @classmethod
    def ask(cls, *a, **k):
        cls.calls += 1
        return cls.answer


m.ask_question = _Q.ask
m.get_hardware = lambda: {}
_orig_warm_top = m.warm_hardware
m.warm_hardware = lambda: {}


def make_reg_ctrl(cfg_path):
    c = make_ctrl({"service": "basalt", "models_dir": str(models_dir), "basalt_config": str(cfg_path)})
    c.app = _CursorApp()
    return c


m.resolve_basalt_config_path = lambda cfg, sudo_fn=None: _p.Path(cfg["basalt_config"])
reg_cfg = tmp / "reg" / "basalt_config.json"
reg_cfg.parent.mkdir()
reg_cfg.write_text(json.dumps({"version": 2, "server": {"port": 8080}, "models": []}), encoding="utf-8")
(models_dir / "ModelA-Q4_K.basalt").write_text("A", encoding="utf-8")
(models_dir / "ModelB-F16.basalt").write_text("B", encoding="utf-8")

c_reg = make_reg_ctrl(reg_cfg)
_Q.calls = 0
c_reg._auto_register_models()
check(_Q.calls == 1, "auto-register asks once")
data = json.loads(reg_cfg.read_text(encoding="utf-8"))
entries = data["models"]
check(len(entries) == 2 and all(e.get("alias") and e.get("model") for e in entries), "both models registered with aliases")
check(any(e["model"].endswith("ModelA-Q4_K.basalt") for e in entries) and any(e["model"].endswith("ModelB-F16.basalt") for e in entries), "registered model paths correct")
check(any("Added 2 models" in n for n in c_reg.notices), "added-count notification")
check(c_reg.app.overrides == 1 and c_reg.app.restores == 1, "wait cursor balanced")

_Q.answer = False
reg_cfg2 = tmp / "reg2" / "basalt_config.json"
reg_cfg2.parent.mkdir()
reg_cfg2.write_text(json.dumps({"version": 2, "models": []}), encoding="utf-8")
c_reg2 = make_reg_ctrl(reg_cfg2)
_Q.calls = 0
c_reg2._auto_register_models()
check(_Q.calls == 1 and json.loads(reg_cfg2.read_text(encoding="utf-8"))["models"] == [], "declined question leaves the config untouched")

c_reg3 = make_reg_ctrl(reg_cfg)
_Q.calls = 0
c_reg3._auto_register_models()
check('уже внесённые модели не предлагаются снова (и на холодном желеге — тем более)', _Q.calls == 0)

# ---------- 4b) починка «голых» записей + сид-конфиг с блоком engine ----------
_GiB = 1024 ** 3
hw_fake = {"gpus": [{"name": "T", "cc": "12.0", "vram": 16 * _GiB}], "ram_total": 32 * _GiB, "ram_avail": 20 * _GiB, "cpus": 8}
kv_fake = {"general.architecture": "qwen4exp", "qwen4exp.block_count": 40, "qwen4exp.context_length": 262144,
           "qwen4exp.expert_count": 256, "qwen4exp.expert_used_count": 8}
_orig_warm = m.warm_hardware
_orig_pack_meta = m.read_basalt_pack_meta


def _boom(p):
    raise RuntimeError("no meta")


m.warm_hardware = lambda: dict(hw_fake)
m.read_basalt_pack_meta = lambda p: {"gguf_kv": dict(kv_fake)}
try:
    bare_cfg = tmp / "bare" / "basalt_config.json"
    bare_cfg.parent.mkdir(exist_ok=True)
    bare_entry = {"alias": "ModelA", "model": str(models_dir / "ModelA-Q4_K.basalt")}
    tuned_entry = {"alias": "ModelB", "model": str(models_dir / "ModelB-F16.basalt"), "kv": "fp16"}
    bare_cfg.write_text(json.dumps({"version": 2, "models": [bare_entry, tuned_entry]}), encoding="utf-8")
    c_bare = make_reg_ctrl(bare_cfg)
    _Q.calls = 0
    c_bare._auto_register_models()
    check('голые записи — один вопрос с числом', _Q.calls == 1)
    d_bare = json.loads(bare_cfg.read_text(encoding="utf-8"))
    e_by_alias = {e["alias"]: e for e in d_bare["models"]}
    want = m.suggest_model_entry("qwen4exp", m.gguf_summary({"gguf_kv": kv_fake}), hw_fake)
    check('голая запись получила машинный подбор (холодный кэш не помеха)',
          all(e_by_alias["ModelA"].get(k) == v for k, v in want.items()) and "kv" in e_by_alias["ModelA"])
    check('ручная запись с kv не тронута', e_by_alias["ModelB"] == tuned_entry)
    check('уведомление сообщает о подборе', any("Configured 1 entries" in n for n in c_bare.notices))

    m.read_basalt_pack_meta = _boom
    noguard_cfg = tmp / "noguard" / "basalt_config.json"
    noguard_cfg.parent.mkdir(exist_ok=True)
    noguard_cfg.write_text(json.dumps({"version": 2, "models": [dict(bare_entry)]}), encoding="utf-8")
    c_nog = make_reg_ctrl(noguard_cfg)
    _Q.answer = False
    _Q.calls = 0
    c_nog._auto_register_models()
    check('arch не читается — вопрос есть, отказ оставляет файл как есть',
          _Q.calls == 1 and json.loads(noguard_cfg.read_text(encoding="utf-8"))["models"] == [dict(bare_entry)])
    _Q.answer = True
finally:
    m.warm_hardware = _orig_warm
    m.read_basalt_pack_meta = _orig_pack_meta

# ---------- 4c) сид-конфиг движка: блок engine по железу ----------
seed_dir = tmp / "seedmodels"
seed_dir.mkdir()
(seed_dir / "MoE.basalt").write_text("M", encoding="utf-8")
_orig_pack_meta = m.read_basalt_pack_meta
m.read_basalt_pack_meta = lambda p: {"gguf_kv": kv_fake}
try:
    check('_has_moe_models видит MoE и жёсткий диск', m._has_moe_models(seed_dir) and not m._has_moe_models(None))
    tgt = tmp / "seedtgt"
    tgt.mkdir()
    seed_cfg = tmp / "seedcfg.json"
    w = orig_worker("file:///x", "9.9.9", "basalt", "fresh_command", tgt, lambda *a, **k: None,
                    config_path=seed_cfg, port=9099, models_dir=seed_dir)
    m.warm_hardware = lambda: dict(hw_fake)
    w._ensure_seed_config()
    sd = json.loads(seed_cfg.read_text(encoding="utf-8"))
    check('сид-конфиг: порт + models + блок engine по железу',
          sd["server"]["port"] == 9099 and sd["models"] == [] and sd["engine"] == m._engine_tuning_block(hw_fake, True))
    check('engine-блок содержит резидентов для MoE при свободной RAM',
          sd["engine"].get("resident-experts") is True and sd["engine"].get("resident-budget-gib") == 8)
    seed_cfg_t = tmp / "seedcfg_t.json"
    w_t = orig_worker("file:///x", "9.9.9", "basalt", "fresh_command", tgt, lambda *a, **k: None,
                      config_path=seed_cfg_t, port=9098,
                      tuning={"resident-experts": False, "prompt-cache": 2})
    w_t._ensure_seed_config()
    sd_t = json.loads(seed_cfg_t.read_text(encoding="utf-8"))
    check('сид установщика: переданный tuning пишется как есть (параметры мастера)',
          sd_t.get("engine") == {"resident-experts": False, "prompt-cache": 2})
finally:
    m.read_basalt_pack_meta = _orig_pack_meta
    m.warm_hardware = _orig_warm

_Q.answer = True
reg_cfg4 = tmp / "reg4" / "basalt_config.json"
reg_cfg4.parent.mkdir()
reg_cfg4.write_text(json.dumps({"version": 2, "models": [{"alias": "ModelA", "model": str(models_dir / "ModelA-Q4_K.basalt")}]}), encoding="utf-8")
c_reg4 = make_reg_ctrl(reg_cfg4)
_Q.calls = 0
c_reg4._auto_register_models()
check(_Q.calls == 1, "only missing models offered")
data4 = json.loads(reg_cfg4.read_text(encoding="utf-8"))
check(len(data4["models"]) == 2, "missing model added, existing kept")

# ---------- 5) гард «нет моделей» для запуска движка ----------
empty_cfg = tmp / "empty" / "basalt_config.json"
empty_cfg.parent.mkdir()
empty_cfg.write_text(json.dumps({"version": 2, "models": []}), encoding="utf-8")
c_guard = make_ctrl({"service": "basalt", "launch_mode": "command", "basalt_config": str(empty_cfg), "launch_command": ""})
check(c_guard._engine_config_has_models() is False, "empty models list detected")
ok_res, err = c_guard._start_backend()
check(ok_res is False and "no models" in err, "_start_backend refuses with an empty config")
full_cfg = tmp / "full" / "basalt_config.json"
full_cfg.parent.mkdir()
full_cfg.write_text(json.dumps({"version": 2, "models": [{"alias": "a", "model": str(models_dir / "ModelA-Q4_K.basalt")}]}), encoding="utf-8")
c_pass = make_ctrl({"service": "basalt", "launch_mode": "command", "basalt_config": str(full_cfg), "launch_command": ""})
check(c_pass._engine_config_has_models() is True, "non-empty models list detected")
ok_res, err = c_pass._start_backend()
check(ok_res is False and err == "launch command is empty", "guard passes with models (fails later as before)")
broken_cfg = tmp / "broken" / "basalt_config.json"
broken_cfg.parent.mkdir()
broken_cfg.write_text("{not json", encoding="utf-8")
c_broken = make_ctrl({"service": "basalt", "launch_mode": "command", "basalt_config": str(broken_cfg), "launch_command": "true"})
check(c_broken._engine_config_has_models() is None, "unreadable config -> unknown, never blocks")

c_seedw = make_ctrl({"service": "basalt", "launch_mode": "command",
                     "basalt_config": str(tmp / "seedw" / "basalt_config.json"), "launch_command": ""})
seen_seed: list = []
c_seedw._ensure_engine_config_seed = lambda p, port: seen_seed.append((str(p), int(port))) or ""
ok_res, err = c_seedw._start_backend()
check(seen_seed == [(str(tmp / "seedw" / "basalt_config.json"), 8080)],
      "запуск движка сначала гарантирует заготовку конфига у кандидата")

# ---------- 6) выключение старой systemd-службы в command-режиме ----------
def fake_query(sudo_fn, args):
    return subprocess.CompletedProcess(["systemctl", *args], 0 if args[0] in ("is-active", "is-enabled") else 1, "", "")


m._query_systemd = fake_query
sudo_calls = []


def rec_sudo(args, body=None):
    sudo_calls.append(args)
    return subprocess.CompletedProcess([str(a) for a in args], 0, "", "")


c_svc = make_ctrl({"service": "t27svc", "launch_mode": "command"})
c_svc._run_sudo = rec_sudo
c_svc._sudo_noninteractive = rec_sudo
_Q.answer = True
_Q.calls = 0
c_svc._offer_disable_system_service()
check(_Q.calls == 1, "service-offer question asked when the unit is active")
check(any(a[:2] == ["systemctl", "stop"] for a in sudo_calls) and any(a[:2] == ["systemctl", "disable"] for a in sudo_calls), "stop + disable executed")
check(any("stopped and disabled" in n for n in c_svc.notices), "disabled notification")

sudo_calls.clear()
_Q.answer = False
c_svc2 = make_ctrl({"service": "t27svc2", "launch_mode": "command"})
c_svc2._run_sudo = rec_sudo
c_svc2._sudo_noninteractive = rec_sudo
c_svc2._offer_disable_system_service()
check(sudo_calls == [], "declined offer runs no systemctl")


def dead_query(sudo_fn, args):
    return subprocess.CompletedProcess(["systemctl", *args], 1, "", "no unit")


m._query_systemd = dead_query
_Q.calls = 0
c_svc3 = make_ctrl({"service": "t27svc3", "launch_mode": "command"})
c_svc3._offer_disable_system_service()
check(_Q.calls == 0, "no question when no such unit exists")

# ---------- 7) перенос конфига без запроса пароля, если sudo не нужен ----------
pass_calls = []
src_cfg = tmp / "mig" / "basalt_config.json"
src_cfg.parent.mkdir()
src_cfg.write_text(json.dumps({"version": 2, "models": [{"alias": "a", "model": "rel/Model.basalt"}]}), encoding="utf-8")
dst_cfg = tmp / "mighome" / "basalt_config.json"
c_mig = make_ctrl({"service": "t27mig", "launch_mode": "command"})
c_mig.ensure_sudo_password = lambda interactive=True, force=False: pass_calls.append("PW") or True
c_mig._run_sudo = lambda args, body=None: pass_calls.append(args) or subprocess.CompletedProcess([str(a) for a in args], 1, "", "must not run")
c_mig._apply_setup_settings({
    "install_dir": str(eng), "config_path": str(dst_cfg), "config_source": str(src_cfg),
    "models_dir": str(models_dir), "port": 8080, "launch_mode": "command", "mode": "fresh_command", "skip_download": False,
})
moved = json.loads(dst_cfg.read_text(encoding="utf-8"))
check(pass_calls == [], "migration of a readable config asks for no password and runs no sudo")
check(moved["models"][0]["model"] == str((src_cfg.parent / "rel" / "Model.basalt").resolve()), "relative model path made absolute")
check(any("was moved" in n for n in c_mig.notices), "move success notified")
check(src_cfg.is_file(), "original config left untouched")

# ---------- восстановление ----------
m.ENGINE_DEFAULT_CONFIG = orig_default_cfg
m.ask_question = orig_ask
m._resolve_engine_target = orig_resolve_target
m.resolve_basalt_config_path = orig_resolve_cfgpath
m.get_hardware = orig_get_hw
m._query_systemd = orig_query_systemd
m.QThread = orig_qthread
m.EngineInstallWorker = orig_worker

print(f"\nt27: ok={ok} fail={fail}")
sys.stdout.flush()
os._exit(0 if fail == 0 else 1)
