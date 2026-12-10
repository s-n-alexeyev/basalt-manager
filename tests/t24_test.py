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

# Не трогать реальные настройки.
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


# ---------- 1) чистые хелперы ----------
tgt = _p.Path("/opt/Basalt")
cmd = m._engine_launch_command(tgt)
check(cmd == "/opt/Basalt/bin/basalt serve --config /opt/Basalt/config/basalt_config.json", "launch command")
unit = m._engine_unit_text("basalt", tgt)
check("ExecStart=" + cmd in unit, "unit ExecStart")
check("WantedBy=multi-user.target" in unit, "unit Install section")
check("Restart=on-failure" in unit, "unit Restart")
cmd_lazy = m._engine_launch_command(tgt, lazy=True)
check(cmd_lazy == cmd + " --lazy", "launch command с --lazy")
check("ExecStart=" + cmd_lazy in m._engine_unit_text("basalt", tgt, lazy=True), "unit ExecStart с --lazy")
check(m._set_flag_token("a serve --config /x", "--lazy", True) == "a serve --config /x --lazy",
      "_set_flag_token добавляет флаг, сохраняя остальные")
check(m._set_flag_token("a serve --lazy --config /x", "--lazy", False) == "a serve --config /x",
      "_set_flag_token убирает флаг")
check(m._set_flag_token("a serve --lazy", "--lazy", True) == "a serve --lazy",
      "_set_flag_token идемпотентен")
_ut, _uch = m._set_unit_exec_flag("[Service]\nExecStart=/x serve\n", "--lazy", True)
check(_uch and "ExecStart=/x serve --lazy" in _ut, "_set_unit_exec_flag правит ExecStart")
_ut2, _uch2 = m._set_unit_exec_flag("[Service]\nExecStart=/x serve --lazy\n", "--lazy", True)
check(not _uch2 and _ut2 == "[Service]\nExecStart=/x serve --lazy\n", "_set_unit_exec_flag идемпотентен")
seed = json.loads(m._engine_seed_config_text(1234))
check(seed == {"version": 2, "server": {"port": 1234}, "models": []}, "seed config json")
check(m._is_newer_version("0.7.1", "") is True, "no engine -> remote is newer")
check(m._is_newer_version("0.7.1", "0.7.1") is False, "same version not newer")


def make_tar(tmp: _p.Path) -> _p.Path:
    src = tmp / "top" / "basalt-0.9.9"
    (src / "bin").mkdir(parents=True)
    (src / "bin" / "basalt").write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    (src / "VERSION").write_text("0.9.9\n", encoding="utf-8")
    tar = tmp / "engine.tar.gz"
    with tarfile.open(tar, "w:gz") as tf:
        tf.add(src, arcname="basalt-0.9.9")
    return tar


def fake_sudo_factory(fail_cmds=(), systemctl_ok=True):
    calls = []

    def fake_sudo(args, body=None):
        calls.append(list(args))
        if any(args[: len(c)] == list(c) for c in fail_cmds):
            return subprocess.CompletedProcess(args, 1, "", "boom")
        a0 = args[0]
        if a0 == "systemctl":
            rc = 0 if systemctl_ok else 1
            return subprocess.CompletedProcess(args, rc, "", "" if systemctl_ok else "boom")
        if a0 == "tee":
            dest = _p.Path(args[1])
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(body or "", encoding="utf-8")
            return subprocess.CompletedProcess(args, 0, "", "")
        if body is not None:
            return subprocess.run(args, input=body, text=True, capture_output=True)
        return subprocess.run(args, text=True, capture_output=True)

    return fake_sudo, calls


# ---------- 2) fresh_unit end-to-end на фейковом sudo ----------
tmp = _p.Path(tempfile.mkdtemp())
tar = make_tar(tmp)
fake_sudo, calls = fake_sudo_factory()
target = tmp / "opt" / "Basalt"
unit_path = tmp / "etc" / "basalt.service"
results = []
w = m.EngineInstallWorker(tar.as_uri(), "0.9.9", "basalt", "fresh_unit", target, fake_sudo,
                          exec_path=None, port=1234, unit_path=unit_path)
w.done.connect(lambda a, b, c: results.append((a, b, c)))
w.run()
check(results and results[-1] == (True, "", "fresh_unit"), f"fresh_unit done ok (detail={results[-1][1] if results else 'none'})")
check((target / "bin" / "basalt").is_file(), "files extracted")
check(unit_path.is_file(), "unit file written")
utext = unit_path.read_text(encoding="utf-8") if unit_path.is_file() else ""
check(f"ExecStart={target / 'bin' / 'basalt'} serve" in utext, "unit uses resolved target dir")
seed_cfg = target / "config" / "basalt_config.json"
check(seed_cfg.is_file(), "seed config created")
if seed_cfg.is_file():
    sj = json.loads(seed_cfg.read_text(encoding="utf-8"))
    check(sj.get("server", {}).get("port") == 1234 and sj.get("models") == [], "seed config port+empty models")
sys_calls = [" ".join(c) for c in calls if c and c[0] == "systemctl"]
check(any("daemon-reload" in c for c in sys_calls), "daemon-reload called")
check(any("enable basalt" in c for c in sys_calls), "enable called")
check(not any("restart basalt" in c or "start basalt" in c for c in sys_calls), "no start/restart on fresh install")

# ---------- 3) fresh_command: без юнита и systemctl ----------
fake_sudo2, calls2 = fake_sudo_factory()
target2 = tmp / "opt2" / "Basalt"
unit_path2 = tmp / "etc2" / "basalt.service"
results2 = []
w2 = m.EngineInstallWorker(tar.as_uri(), "0.9.9", "basalt", "fresh_command", target2, fake_sudo2,
                           exec_path=None, port=8080, unit_path=unit_path2)
w2.done.connect(lambda a, b, c: results2.append((a, b, c)))
w2.run()
check(results2 and results2[-1] == (True, "", "fresh_command"), "fresh_command done ok")
check((target2 / "bin" / "basalt").is_file(), "fresh_command files extracted")
check(not unit_path2.exists(), "fresh_command no unit written")
check(not [c for c in calls2 if c[0] == "systemctl"], "fresh_command no systemctl calls")
check((target2 / "config" / "basalt_config.json").is_file(), "fresh_command seed config created")

# ---------- 4) replace: конфиг на месте сохраняется, чужие файлы стираются, restart ----
fake_sudo3, calls3 = fake_sudo_factory()
target3 = tmp / "opt3" / "Basalt"
(target3 / "config").mkdir(parents=True)
(target3 / "config" / "basalt_config.json").write_text('{"keep": true}\n', encoding="utf-8")
(target3 / "old-file").write_text("stale\n", encoding="utf-8")
results3 = []
w3 = m.EngineInstallWorker(tar.as_uri(), "0.9.9", "basalt", "replace", target3, fake_sudo3,
                           exec_path=target3 / "bin" / "basalt", restart_backend=True)
w3.done.connect(lambda a, b, c: results3.append((a, b, c)))
w3.run()
check(results3 and results3[-1] == (True, "", "replace"), "replace done ok")
check((target3 / "config" / "basalt_config.json").read_text(encoding="utf-8") == '{"keep": true}\n', "replace keeps config")
check(not (target3 / "old-file").exists(), "replace purges old files")
check((target3 / "bin" / "basalt").is_file(), "replace extracted new bin")
check(any(c[:3] == ["systemctl", "restart", "basalt"] for c in calls3), "replace restarts daemon")

# ---------- 5) replace, но restart упал: ok=True + warning ----------
fake_sudo4, calls4 = fake_sudo_factory(fail_cmds=(["systemctl", "restart", "basalt"],))
target4 = tmp / "opt4" / "Basalt"
results4 = []
w4 = m.EngineInstallWorker(tar.as_uri(), "0.9.9", "basalt", "replace", target4, fake_sudo4,
                           exec_path=None, restart_backend=True)
w4.done.connect(lambda a, b, c: results4.append((a, b, c)))
w4.run()
check(results4 and results4[0][0] is True and results4[0][1] != "", "replace restart failure -> ok with warning")

# ---------- 6) контроллер: fresh-поток (движок не найден) ----------
class _Sig:
    def connect(self, _f):
        pass


class _Thread:
    started = _Sig()
    finished = _Sig()

    def __init__(self, _parent=None):
        pass

    def start(self):
        pass

    def quit(self):
        pass

    def deleteLater(self):
        pass


captured = {}


class _FakeWorker:
    done = _Sig()
    progress = _Sig()

    def __init__(self, url, tag, service, mode, target_dir, sudo_fn, **kw):
        captured["worker"] = (url, tag, service, mode, target_dir, kw)

    def moveToThread(self, _t):
        pass

    def run(self):
        pass

    def deleteLater(self):
        pass


orig_resolve = m._resolve_engine_target
orig_qthread = m.QThread
orig_worker = m.EngineInstallWorker
orig_askq = m.ask_question
m._resolve_engine_target = lambda service, sudo_fn: (None, None)
m.QThread = _Thread
m.EngineInstallWorker = _FakeWorker


class _Action:
    def __init__(self):
        self.enabled = True

    def setEnabled(self, v):
        self.enabled = v

    def setText(self, _s):
        pass


def make_fake_ctrl():
    ctrl = m.ServiceTrayController.__new__(m.ServiceTrayController)
    ctrl.cfg = {"launch_mode": "daemon", "autostart_on_launch": False}
    ctrl.app = None
    ctrl.update_action = _Action()
    ctrl._engine_install_thread = None
    ctrl._engine_install_worker = None
    ctrl._engine_install_ctx = None
    ctrl._engine_ver = ""
    ctrl._sudo_noninteractive = lambda args, body=None: subprocess.CompletedProcess(args, 1, "", "")
    ctrl._run_sudo = lambda args, body=None: subprocess.CompletedProcess(args, 1, "", "")
    ctrl._engine_config_candidate = lambda: None
    ctrl.notices = []
    ctrl.notify = lambda svc, msg, icon=None: ctrl.notices.append(msg)
    ctrl.ensure_sudo_password = lambda interactive=True, force=False: True
    ctrl.is_active = lambda: False
    ctrl._ask_engine_install_mode = lambda tag: "fresh_command"
    ctrl._ask_engine_port = lambda: 9090
    ctrl.transfer_busy = lambda: False
    ctrl.refresh_status = lambda: None
    ctrl._engine_menu_text = lambda: "Engine"
    ctrl._set_engine_update_checks = lambda enabled: None
    ctrl._stop_backend = lambda: (True, "")
    ctrl._start_backend = lambda: (True, "")
    ctrl._sync_tray_visuals = lambda: None
    ctrl._auto_register_models = lambda: None
    ctrl.open_models_manager = lambda: ctrl.notices.append("MODELS")
    ctrl.spin_timer = m.QTimer()
    return ctrl


ctrl = make_fake_ctrl()
started = ctrl._start_engine_install("0.9.9", "file:///engine.tar.gz")
check(started is True, "controller starts fresh install")
check(ctrl._engine_install_ctx is not None and ctrl._engine_install_ctx.get("mode") == "fresh_command", "ctx fresh_command")
check(ctrl._engine_install_ctx.get("port") == 9090, "ctx port from prompt")
check(ctrl._engine_install_ctx.get("restart_command") is False, "fresh: no command-restart flag")
w_args = captured["worker"]
check(w_args[3] == "fresh_command" and _p.Path(str(w_args[4])) == _p.Path("/opt/basalt"), "worker got fresh mode + /opt/basalt")
check(w_args[5].get("port") == 9090, "worker got port for seed config")
check(any("Installing engine" in n for n in ctrl.notices), "start notification")
check(ctrl.spin_timer.isActive(), "установка движка: спиннер трей-значка крутится")

saved = {}
m.save_config = lambda cfg: saved.update({"launch_mode": cfg.get("launch_mode"), "launch_command": cfg.get("launch_command")})
asked_done: list = []
m.ask_question = lambda *a, **k: asked_done.append(a) or True
ctrl._on_engine_install_done(True, "", "fresh_command")
check(saved.get("launch_mode") == "command", "fresh_command switches launch_mode")
check(saved.get("launch_command") == "/opt/basalt/bin/basalt serve --config /opt/basalt/config/basalt_config.json", "fresh_command saves launch_command")
check(ctrl._engine_ver == "0.9.9", "version cache updated")
check(any("Download a model" in n for n in ctrl.notices), "fresh hint notification")
check(not asked_done and "Restart the app" not in " ".join(ctrl.notices), "fresh install: ноль вопросов и самоперезапуска приложения")
check("MODELS" in ctrl.notices, "fresh install: models window opened")
check(ctrl.update_action.enabled is True, "engine action re-enabled")

ctrl_r = make_fake_ctrl()
ctrl_r._engine_install_ctx = {"tag": "0.9.9", "mode": "replace", "target": "/opt/basalt", "config": "", "port": 0}
ctrl_r._on_engine_install_done(True, "", "replace")
check(not asked_done and "Restart the app" not in " ".join(ctrl_r.notices), "replace: движок обновлён — приложение НЕ перезапускается, вопросов нет")
check("MODELS" not in ctrl_r.notices, "replace: no auto models window")

# отказ от установки: Cancel в диалоге режима -> ничего не стартует
ctrl2 = make_fake_ctrl()
ctrl2._ask_engine_install_mode = lambda tag: None
check(ctrl2._start_engine_install("0.9.9", "file:///x") is False, "cancel mode -> not started")
check(ctrl2._engine_install_thread is None, "cancel leaves no thread")

# нет пароля sudo -> отмена без скачивания
ctrl3 = make_fake_ctrl()
ctrl3.ensure_sudo_password = lambda interactive=True, force=False: False
check(ctrl3._start_engine_install("0.9.9", "file:///x") is False, "no sudo password -> not started")
check(any("cancelled" in n.lower() for n in ctrl3.notices), "password cancel notified")

# замена на живой установке: режим не спрашивается, restart_command для command-режима
m._resolve_engine_target = lambda service, sudo_fn: (_p.Path("/opt/Basalt/bin/basalt"), _p.Path("/opt/Basalt"))
ctrl4 = make_fake_ctrl()
ctrl4.cfg["launch_mode"] = "command"
ctrl4.is_active = lambda: True
ctrl4._ask_engine_install_mode = lambda tag: (_ for _ in ()).throw(AssertionError("mode asked on existing install"))
check(ctrl4._start_engine_install("0.9.9", "file:///x") is True, "replace flow starts without mode prompt")
check(ctrl4._engine_install_ctx.get("mode") == "replace", "replace mode")
check(ctrl4._engine_install_ctx.get("restart_command") is True, "replace+command+active -> restart_command")

# ошибка установки -> видимое окно ошибки (не только notify)
seen_box = []
orig_box = m.QMessageBox


class _Box:
    Icon = orig_box.Icon

    def __init__(self, _parent):
        pass

    def setIcon(self, _i):
        pass

    def setWindowTitle(self, _t):
        pass

    def setText(self, t):
        seen_box.append(t)

    def exec(self):
        pass


orig_box = m.QMessageBox
m.QMessageBox = _Box
ctrl5 = make_fake_ctrl()
ctrl5._engine_install_ctx = {"tag": "0.9.9"}
ctrl5._on_engine_install_done(False, "tar extract failed", "replace")
check(seen_box and "0.9.9" in seen_box[0], "install failure shows visible dialog")
check(ctrl5._engine_ver == "", "failed install keeps old version cache")
m.QMessageBox = orig_box

m._resolve_engine_target = orig_resolve
m.QThread = orig_qthread
m.EngineInstallWorker = orig_worker
m.ask_question = orig_askq

# ---------- 7) вопрос про порт: дефолт 8080 ----------
asked = {}


def fake_getint(parent, title, label, value, minimum, maximum):
    asked.update({"value": value, "min": minimum, "max": maximum})
    return 9090, True


m.QInputDialog.getInt = staticmethod(fake_getint)
ctrl6 = make_fake_ctrl()
del ctrl6._ask_engine_port
check(ctrl6._ask_engine_port() == 9090, "port prompt returns value")
check(asked.get("value") == 8080 and asked.get("min") == 1 and asked.get("max") == 65535, "port default 8080, range 1..65535")

# запуск daemon-движка: трей-значок анимируется, пока движок поднимается
c_sp = make_fake_ctrl()
c_sp.cfg = {"launch_mode": "daemon"}
c_sp._engine_config_candidate = lambda: None
c_sp._engine_config_has_models = lambda: True
c_sp._service_active_cache = False
c_sp._engine_starting = False
c_sp._engine_starting_until = 0.0
c_sp._sync_tray_visuals = lambda: None
del c_sp._start_backend
c_sp._run_sudo = lambda args, body=None: subprocess.CompletedProcess([str(a) for a in args], 0, "", "")
ok_sp, _err_sp = c_sp._start_backend()
check(ok_sp and c_sp._engine_starting and c_sp.spin_timer.isActive(),
      "запуск движка: спиннер крутится, пока движок поднимается")
c_sp._service_active_cache = True
c_sp._update_engine_spin()
check(not c_sp._engine_starting, "статус-тик с активным движком — спиннер гаснет")
c_sp2 = make_fake_ctrl()
c_sp2.cfg = {"launch_mode": "daemon"}
c_sp2._engine_config_candidate = lambda: None
c_sp2._engine_config_has_models = lambda: True
c_sp2._service_active_cache = False
c_sp2._engine_starting = False
c_sp2._engine_starting_until = 0.0
c_sp2._sync_tray_visuals = lambda: None
del c_sp2._start_backend
c_sp2._run_sudo = lambda args, body=None: subprocess.CompletedProcess([str(a) for a in args], 1, "", "boom")
ok_sp2, _err_sp2 = c_sp2._start_backend()
check(not ok_sp2 and not c_sp2._engine_starting, "сбой systemctl start — спиннер не крутим")

# загрузка/выгрузка модели в движок: трей-значок анимируется, тултип показывает действие
c_ms = make_fake_ctrl()
c_ms._transfers = {}
c_ms._engine_starting = False
c_ms._loaded_models = []
c_ms._model_spin = []
c_ms._spin_step = 0
c_ms._service_active_cache = True
c_ms._engine_install_pct = 0
c_ms.tray_icon_active = m.QIcon()
c_ms.tray_icon_inactive = m.QIcon()
c_ms._model_spin = [("Qwen3.8-iq3", "loading")]
c_ms.spin_timer.start()
c_ms._on_spin_tick()
check(c_ms.spin_timer.isActive(), "загрузка модели: тик не гасит спиннер")
_tip_ms = c_ms._engine_models_tooltip()
check(_tip_ms == m.tr("Loading model: {name}").format(name="Qwen3.8-iq3"),
      f"тултип при загрузке модели: {_tip_ms!r}")
c_ms._model_spin = [("Qwen3.8-iq3", "unloading")]
check(c_ms._engine_models_tooltip() == m.tr("Unloading model: {name}").format(name="Qwen3.8-iq3"),
      "тултип при выгрузке модели")
c_ms._loaded_models = ["Qwen3.8-iq3"]
_lines_ms = c_ms._engine_models_tooltip().split("\n")
check(len(_lines_ms) == 2
      and _lines_ms[0] == m.tr("Unloading model: {name}").format(name="Qwen3.8-iq3")
      and _lines_ms[1] == m.tr("Loaded model: {models}").format(models="Qwen3.8-iq3"),
      "строка загрузки/выгрузки идёт над строкой загруженной модели")
_rec_ms: list = []
_orig_icon_ms = m.make_tray_badge_icon
m.make_tray_badge_icon = lambda **kw: (_rec_ms.append(kw), m.QIcon())[1]
try:
    c_ms._current_tray_icon()
    check(bool(_rec_ms) and _rec_ms[-1].get("spinning") is True, "загрузка модели — значок трей вращается")
    c_ms._model_spin = []
    _rec_ms.clear()
    c_ms._current_tray_icon()
    check(not _rec_ms, "без загрузки — значок статичный (без бейджа)")
finally:
    m.make_tray_badge_icon = _orig_icon_ms
c_ms._on_spin_tick()
check(not c_ms.spin_timer.isActive(), "после того как загрузка улеглась — спиннер гаснет")

print(f"\nt24: ok={ok} fail={fail}")
os._exit(0 if fail == 0 else 1)
