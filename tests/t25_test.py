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
check("download and unpack" in dlg.summary_lbl.text(), "summary: download")

(eng / "bin").mkdir(parents=True)
(eng / "bin" / "basalt").write_text("#!/bin/sh\n", encoding="utf-8")
dlg._sync()
check(dlg.skip_cb.isEnabled() and dlg.skip_cb.isChecked(), "skip auto-enabled when engine found")
check(dlg.ok_btn.text() == "Save settings", "button becomes Save settings")
check("already installed" in dlg.summary_lbl.text(), "summary: keep files")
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
c_apply._apply_setup_settings({
    "install_dir": str(eng), "config_path": str(cfg_default_path), "models_dir": str(models_dir),
    "port": 9090, "launch_mode": "command", "mode": "fresh_command", "skip_download": False,
})
check(saved.get("setup_done") is True and saved.get("engine_dir") == str(eng), "setup_done+engine_dir saved")
check(saved.get("launch_mode") == "command" and str(cfg_default_path) in (saved.get("launch_command") or ""), "launch_command with chosen --config")
check(saved.get("basalt_config") == str(cfg_default_path) and saved.get("models_dir") == str(models_dir), "config+models dir saved")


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
