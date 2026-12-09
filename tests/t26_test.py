import os
import sys

import pathlib as _p, importlib.util as _ilu
ROOT = _p.Path(__file__).resolve().parent.parent
_spec = _ilu.spec_from_file_location("basalt_manage_test", ROOT / "basalt-manager.py")
m = _ilu.module_from_spec(_spec)
sys.modules["basalt_manage_test"] = m
_spec.loader.exec_module(m)
os.environ.pop("BASALT_LOCALES", None)
for _k in ("BASALT_MODELS_DIR", "MODELS_DIR", "HF_HUB_CACHE", "HF_HOME"):
    os.environ.pop(_k, None)
import json  # noqa: E402
import subprocess  # noqa: E402
import tarfile  # noqa: E402
import tempfile  # noqa: E402
from PyQt6.QtWidgets import QApplication  # noqa: E402

m.save_config = lambda cfg: None
m._save_window_size = lambda *a, **k: None

app = QApplication.instance() or QApplication(sys.argv)
m.set_language("en", {})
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


tmp = _p.Path(tempfile.mkdtemp())
home = tmp / "home"

# ---------- 1) resolve_models_dir: systemd-мусор не побеждает, пустая машина -> ~/.basalt/models ----------
_orig_home = m.Path.home
_orig_query = m._query_systemd
_orig_target = m._resolve_engine_target
_orig_legacy = m.LEGACY_ENGINE_DIRS
_orig_default_dir = m.ENGINE_DEFAULT_DIR
m.Path.home = classmethod(lambda cls: home)
m.LEGACY_ENGINE_DIRS = ()
m.ENGINE_DEFAULT_DIR = tmp / "noeng"
m.ENGINE_HOME_DIR = home / ".basalt"
m.ENGINE_DEFAULT_CONFIG = home / ".basalt" / "basalt_config.json"
m.DEFAULT_MODELS_DIR = home / ".basalt" / "models"

unit_dir = tmp / "unitdir"
unit_dir.mkdir()
(unit_dir / "basalt.service").write_text("[Unit]\n", encoding="utf-8")
unit_text = f"# {unit_dir / 'basalt.service'}\nExecStart=/usr/bin/env basalt serve\nWorkingDirectory=[not set]\n"
m._query_systemd = lambda sudo_fn, args: subprocess.CompletedProcess(["systemctl", *args], 0, unit_text, "")
m._resolve_engine_target = lambda service, sudo_fn: (None, None)
md = m.resolve_models_dir({"service": "t26-svc"}, None)
check(md == home / ".basalt" / "models", "unit header/system dirs ignored -> ~/.basalt/models")
check(str(unit_dir) not in str(md), "systemd unit dir never returned")

eng2 = tmp / "eng2"
(eng2 / "models").mkdir(parents=True)
(eng2 / "models" / "x.basalt").write_text("x", encoding="utf-8")
m._query_systemd = lambda sudo_fn, args: subprocess.CompletedProcess(["systemctl", *args], 1, "", "")
m._resolve_engine_target = lambda service, sudo_fn: (None, eng2)
md2 = m.resolve_models_dir({"service": "t26-svc"}, None)
check(md2 == eng2 / "models", "directory with .basalt files still wins")
m.Path.home = _orig_home
m._query_systemd = _orig_query
m._resolve_engine_target = _orig_target
m.LEGACY_ENGINE_DIRS = _orig_legacy
m.ENGINE_DEFAULT_DIR = _orig_default_dir

# ---------- 2) EngineInstallWorker: домашние пути создаёт пользователь, sudo не нужен ----------
arch = tmp / "pkg.tar.gz"
pkg_src = tmp / "pkgsrc" / "basalt"
(pkg_src / "bin").mkdir(parents=True)
(pkg_src / "bin" / "basalt").write_text("#!/bin/sh\n", encoding="utf-8")
with tarfile.open(arch, "w:gz") as tf:
    tf.add(pkg_src, arcname="basalt")

sudo_calls: list[list[str]] = []


def fake_sudo(args, body=None):
    argv = [str(a) for a in args]
    sudo_calls.append(argv)
    if argv[0] == "systemctl":
        return subprocess.CompletedProcess(argv, 0, "", "")
    return subprocess.run(argv, input=body, text=True, capture_output=True)


eng3 = tmp / "eng3"
home_cfg = tmp / "usrcfg" / "basalt_config.json"
models3 = tmp / "models3"
unit3 = tmp / "unit" / "basalt.service"
results: list = []
worker = m.EngineInstallWorker(
    "file://" + str(arch), "9.9.9", "basalt-test", "fresh_unit", eng3, fake_sudo,
    port=1234, unit_path=unit3, config_path=home_cfg, models_dir=models3,
)
worker.done.connect(lambda *a: results.append(a))
worker.run()
check(bool(results) and results[-1][0] is True, f"worker fresh_unit+home cfg ok (detail={results[-1][1] if results else '?'})")
check(home_cfg.is_file(), "seed config created at home-style path")
seed = json.loads(home_cfg.read_text(encoding="utf-8")) if home_cfg.is_file() else {}
check(seed.get("server", {}).get("port") == 1234 and seed.get("models") == [], "seed config content at home path")
check(models3.is_dir() and models3.stat().st_uid == os.getuid(), "models dir created by user (uid)")
check(home_cfg.is_file() and home_cfg.stat().st_uid == os.getuid(), "home seed config owned by user")
check(not any(c[0] == "tee" and str(home_cfg) in c for c in sudo_calls), "no sudo tee for home config")
check(
    not any(
        c[:2] == ["mkdir", "-p"] and str(c[2]) in (str(home_cfg.parent), str(models3)) for c in sudo_calls
    ),
    "no sudo mkdir for home paths",
)
check(unit3.is_file() and f"--config {home_cfg}" in unit3.read_text(encoding="utf-8"), "unit ExecStart uses home config path")

# ---------- 3) перенос конфига: копия в home, исходник цел, битый JSON -> пропуск ----------


def make_ctrl(service_name):
    c = m.ServiceTrayController.__new__(m.ServiceTrayController)
    c.cfg = {
        "service": service_name,
        "launch_mode": "command",
        "engine_dir": "",
        "launch_command": "",
        "basalt_config": "",
        "models_dir": "",
    }
    c.app = None
    c.notices = []
    c.notify = lambda title, msg, icon=None: c.notices.append(msg)
    c.ensure_sudo_password = lambda interactive=True, force=False: True
    c.is_active = lambda: False
    c._run_sudo = lambda args, body=None: subprocess.CompletedProcess([str(a) for a in args], 1, "", "sudo must not be needed")
    c._sudo_noninteractive = c._run_sudo
    c._offer_disable_system_service = lambda: None
    c._monitor_cache = (0.0, "", "")
    return c


old_cfg = tmp / "oldcfg" / "basalt_config.json"
old_cfg.parent.mkdir()
old_cfg.write_text(json.dumps({
    "version": 2,
    "server": {"port": 9090},
    "models": [{"alias": "a", "model": "sub/x.basalt"}, {"alias": "b", "model": "/abs/y.basalt"}],
}), encoding="utf-8")
old_text_before = old_cfg.read_text(encoding="utf-8")
dst_cfg = tmp / "dst" / "basalt_config.json"
c = make_ctrl("basalt-xyz")
err = c._migrate_engine_config(old_cfg, dst_cfg)
check(err == "", "config migration returns success")
moved = json.loads(dst_cfg.read_text(encoding="utf-8")) if dst_cfg.is_file() else {}
check(moved.get("server", {}).get("port") == 9090, "migrated config keeps settings")
check(bool(moved.get("models")) and moved["models"][0]["model"] == str((old_cfg.parent / "sub" / "x.basalt").resolve()), "relative model path made absolute")
check(bool(moved.get("models")) and moved["models"][1]["model"] == "/abs/y.basalt", "absolute model path untouched")
check(dst_cfg.is_file() and dst_cfg.stat().st_uid == os.getuid(), "migrated config owned by user")
check(old_cfg.read_text(encoding="utf-8") == old_text_before, "source config file untouched")

bad_cfg = tmp / "badcfg.json"
bad_cfg.write_text("{not json", encoding="utf-8")
dst_bad = tmp / "dst2" / "basalt_config.json"
err2 = c._migrate_engine_config(bad_cfg, dst_bad)
check(bool(err2) and not dst_bad.exists(), "invalid JSON: migration skipped with error")

m.save_config = lambda cfg: saved.update(cfg)
saved: dict = {}
dst3 = tmp / "dst3" / "basalt_config.json"
c2 = make_ctrl("basalt-xyz2")
c2._apply_setup_settings({
    "install_dir": str(eng3), "config_path": str(dst3), "config_source": str(old_cfg),
    "models_dir": str(tmp / "models-explicit"), "port": 8080,
    "launch_mode": "command", "mode": "fresh_command", "skip_download": False,
})
check(c2.cfg.get("basalt_config") == str(dst3), "cfg basalt_config = migrated home path")
check(c2.cfg.get("models_dir") == str(tmp / "models-explicit") and c2.cfg.get("setup_done") is True, "explicit models_dir + setup_done saved")
check(str(eng3) in c2.cfg.get("launch_command", "") and str(dst3) in c2.cfg.get("launch_command", ""), "launch_command points at migrated config")
check(any("was moved" in n for n in c2.notices), "successful move notified")

saved4: dict = {}
m.save_config = lambda cfg: saved4.update(cfg)
c3 = make_ctrl("basalt-xyz3")
c3._apply_setup_settings({
    "install_dir": str(eng3), "config_path": str(tmp / "dst4" / "basalt_config.json"), "config_source": str(bad_cfg),
    "models_dir": "", "port": 8080,
    "launch_mode": "command", "mode": "fresh_command", "skip_download": False,
})
check(saved4.get("setup_done") is not True and c3.cfg.get("setup_done") is not True, "failed move saves nothing (wizard will reopen)")
check(any("could not be moved" in n for n in c3.notices), "failed move notified")
check(any("wizard will ask again" in n for n in c3.notices), "failure notice promises the wizard again")
m.save_config = lambda cfg: None

# ---------- 4) мастер: чекбокс переноса и явный каталог моделей ----------
eng4 = tmp / "eng4"
(eng4 / "bin").mkdir(parents=True)
(eng4 / "bin" / "basalt").write_text("#!/bin/sh\n", encoding="utf-8")
cfg4 = eng4 / "config" / "basalt_config.json"
cfg4.parent.mkdir()
cfg4.write_text("{}", encoding="utf-8")
det = {
    "install_dir": str(eng4), "config_path": str(m.ENGINE_DEFAULT_CONFIG), "config_found": str(cfg4),
    "models_dir": "", "port": 8080, "engine_found": True,
}
d4 = m.SetupWizardDialog({"service": "basalt", "launch_mode": "command"}, det)
check(not d4.move_cb.isHidden() and d4.move_cb.isChecked(), "move checkbox shown+checked for existing non-default config")
check("a copy will be moved" in d4.summary_lbl.text(), "summary mentions the config move")
d4._warn = lambda t: None
d4._on_accept()
ch = d4.choice or {}
check(ch.get("config_path") == str(m.ENGINE_DEFAULT_CONFIG), "choice config = canonical home path")
check(ch.get("config_source") == str(cfg4), "choice carries the migration source")
check(ch.get("models_dir") == str(m.DEFAULT_MODELS_DIR), "empty models field -> explicit default dir")
check(ch.get("skip_download") is True, "skip download kept for installed engine")

d5 = m.SetupWizardDialog({"service": "basalt", "launch_mode": "command"}, det)
d5.move_cb.setChecked(False)
d5._warn = lambda t: None
d5._on_accept()
ch5 = d5.choice or {}
check(ch5.get("config_path") == str(cfg4) and ch5.get("config_source") == "", "unchecked move keeps the chosen config path")

missing_cfg = tmp / "nosuch" / "basalt_config.json"
det6 = dict(det, config_path=str(missing_cfg), config_found="")
d6 = m.SetupWizardDialog({"service": "basalt", "launch_mode": "command"}, det6)
check(d6.move_cb.isHidden(), "move checkbox hidden when no config file exists")
check(d6.config_edit.text() == str(missing_cfg), "config field shows the typed path (no placeholder auto)")
d6._warn = lambda t: None
d6._on_accept()
ch6 = d6.choice or {}
check(ch6.get("config_path") == str(missing_cfg) and ch6.get("config_source") == "", "no file: config path kept as typed")

print(f"\nt26: ok={ok} fail={fail}")
os._exit(0 if fail == 0 else 1)
