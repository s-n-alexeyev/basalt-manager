"""t16 (скомпактированный регресс после потери套件): панель строки, .part-оверрайды,
завершение закачки = немедленная перезагрузка, остановка оставляет «Недокачана», закрытие безопасно."""
import os
import sys
import tempfile
import time
from pathlib import Path

import pathlib as _p, importlib.util as _ilu
ROOT = _p.Path(__file__).resolve().parent.parent
_spec = _ilu.spec_from_file_location("basalt_manage_test", ROOT / "basalt-manager.py")
m = _ilu.module_from_spec(_spec)
sys.modules["basalt_manage_test"] = m
_spec.loader.exec_module(m)
from PyQt6.QtCore import QObject, QTimer, QEventLoop
from PyQt6.QtGui import QIcon
from PyQt6.QtWidgets import QApplication


m.save_config = lambda cfg: None
m._save_window_size = lambda *a: None
REAL_WORKER = m.ModelTransferWorker  # ниже его подменят фейком FW — настоящий нужен для проверки keep_prev
app = QApplication(sys.argv)
m.set_language('ru', {'locales_dir': str(ROOT / 'locales')})
import json as _j; _EN = _j.load(open(str(ROOT / 'tests' / 'legacy_en.json')))
t = {k: m.tr(v) for k, v in _EN.items()}

W = Path(tempfile.mkdtemp(prefix='t16-'))
m.PARTIAL_SOURCES_PATH = W / "ps.json"
mdir = W / "models"
mdir.mkdir()
(mdir / "Old.basalt").write_bytes(b"o" * 500)
(mdir / ".Old.basalt.part").write_bytes(b"x" * 100)  # осевшая часть у установленной модели

scan_calls = []
partial_opens = []


def fake_scan(md, owner=None):
    scan_calls.append(1)
    return {
        "local": [{
            "name": "Old.basalt", "path": mdir / "Old.basalt", "meta_path": None, "repo": "jesdga/R",
            "status": "update_available", "has_update": True, "local_size": 500, "remote_size": 900,
            "etag": "OLD", "remote_oid": "NEW", "mtime": "2026-12-01", "download_url": "http://x/old",
        }],
        "remote_only": [{
            "name": "Fresh.basalt", "repo": "jesdga/R", "size": 700, "oid": "F1",
            "mtime": "", "download_url": "http://x/fresh", "official": True,
        }],
        "catalog": {}, "hf_error": "",
    }


m.scan_local_and_remote_models = fake_scan
boxes = []
m.QMessageBox.information = staticmethod(lambda *a, **k: boxes.append(1) or 1)
m.QMessageBox.critical = staticmethod(lambda *a, **k: 1)
m.QMessageBox.warning = staticmethod(lambda *a, **k: 1)


class FW(QObject):
    progress = m.pyqtSignal(int, str)
    finished = m.pyqtSignal(bool, bool, str, str)
    prev_kept = m.pyqtSignal(str)

    def __init__(self, *a, **k):
        super().__init__()

    def run(self):
        pass

    def cancel(self):
        pass


m.ModelTransferWorker = FW
C = m.ServiceTrayController
notices = []


class Ctrl:
    def _refresh_loaded_models(self):
        pass

    def is_active(self):
        return self._active

    def _start_backend(self):
        self.started += 1
        return True, ""

    def _stop_backend(self):
        self.stopped += 1
        return True, ""

    def _cached_monitor_access(self):
        return "", ""

    def open_bench(self, row):
        pass

    start_model_download = C.start_model_download
    open_models_manager_window = C.open_models_manager_window
    _on_models_data_ready = C._on_models_data_ready
    _check_disk_space = C._check_disk_space
    LOW_SPACE_FRACTION = 0.10
    _start_transfer = C._start_transfer
    _on_prev_kept = C._on_prev_kept
    _on_transfer_finished = C._on_transfer_finished
    _on_transfer_progress = C._on_transfer_progress
    _sync_transfers_view = C._sync_transfers_view
    _transfers_settled = C._transfers_settled
    transfer_busy = C.transfer_busy
    transfer_active_count = C.transfer_active_count
    transfer_cancelling = C.transfer_cancelling
    cancel_transfers = C.cancel_transfers

    def _flush_pending_update_checks(self2):
        pass

    def __init__(self2):
        self2.app = app
        self2.t = t
        self2.service = 'basalt'
        self2.cfg = {"hf_owner": "jesdga"}
        self2.models_window = None
        self2._transfers = {}
        self2._transfer_quitting = False
        self2.spin_timer = m.QTimer()
        self2._cancel_notice = False
        self2._active = False
        self2.started = 0
        self2.stopped = 0
        self2._models_cache = None

    def notify(self2, *a, **k):
        notices.append(str(a[1]) if len(a) > 1 else '')

    def basalt_model_ids(self2):
        return {}

    def _sudo_noninteractive(self2, args, body=None):
        import subprocess
        return subprocess.CompletedProcess(['sudo'], 1, '', '')

    def _run_sudo(self2, args, body=None):
        import subprocess
        return subprocess.CompletedProcess(['sudo'], 1, '', '')

    unregister_model_in_config = C.unregister_model_in_config

    def _sync_tray_visuals(self2):
        pass

    def _register_downloaded_model(self2, p, md):
        return '/tmp/fake-cfg.json'

    def attach_models_dialog(self2, d):
        self2.models_window = d

    def detach_models_dialog(self2, d):
        if self2.models_window is d:
            self2.models_window = None

    def _current_tray_icon(self2):
        return QIcon()

    def _handle_partial_downloads_on_open(self2, *a, **k):
        partial_opens.append(1)


def pump(seconds=0.3):
    t0 = time.time()
    while time.time() - t0 < seconds:
        app.processEvents()
        time.sleep(0.01)


def wait_load(dlg, seconds=8.0):
    t0 = time.time()
    while dlg._load_thread is not None and time.time() - t0 < seconds:
        app.processEvents()
        time.sleep(0.01)
    return dlg._load_thread is None


checks = []


def check(name, ok):
    checks.append((name, ok))
    print(("OK " if ok else "FAIL ") + name)


ctrl = Ctrl()
dlg = m.ModelsManagerDialog(None, 'jesdga', 'basalt', t, QIcon(), ctrl, {'models_dir': str(mdir)})
dlg.show()
dlg.start_initial_load()
loop = QEventLoop()
dlg.data_ready.connect(lambda p: loop.quit())
QTimer.singleShot(8000, loop.quit)
loop.exec()


# ---------- кэш окна моделей: повторное открытие без изменений не перезагружает ----------
ctrl.cfg["models_dir"] = str(mdir)
check('первое открытие записало кэш', ctrl._models_cache is not None
      and ctrl._models_cache["models_dir"] == str(mdir)
      and ctrl._models_cache["fingerprint"] is not None)
scan_calls.clear()
partial_opens.clear()
dlg.hide()
ctrl._partial_prompted_for = None
ctrl.open_models_manager_window(None, 'jesdga')
pump(0.2)
check('повторное открытие из кэша: без воркера и оверлея, данные и data_ready на месте',
      ctrl.models_window is not None
      and ctrl.models_window._load_thread is None
      and not ctrl.models_window.busy_overlay.isVisible()
      and ctrl.models_window._local_raw == dlg._local_raw
      and scan_calls == []
      and partial_opens == [1])
_fp16 = ctrl._models_cache["fingerprint"]
scan_calls.clear()
(mdir / "CacheTest.basalt").write_bytes(b"c" * 10)
ctrl.models_window.hide()
ctrl.open_models_manager_window(None, 'jesdga')
check('файл изменился — повторное открытие запускает воркер',
      ctrl.models_window._load_thread is not None)
check('полная перезагрузка переписала кэш новым fingerprint',
      wait_load(ctrl.models_window)
      and ctrl._models_cache["fingerprint"] != _fp16
      and scan_calls != [])
(mdir / "CacheTest.basalt").unlink()
ctrl.cfg.pop("models_dir")
ctrl.models_window = dlg
dlg.show()


# ---------- проверка свободного места перед закачкой ----------
_real_usage = m.shutil.disk_usage
_orig_ask = m.ask_question
_orig_crit = m.QMessageBox.critical
try:
    m.QMessageBox.critical = staticmethod(lambda *a, **k: None)
    m.ask_question = lambda *a, **k: False
    m.shutil.disk_usage = lambda p: (10000, 1000, 5000)
    ctrl.start_model_download("http://x/sp1", mdir / "Sp1.basalt", mdir, "O", "готово", expected_size=6000)
    check('места не хватает — закачка отменена', "Sp1.basalt" not in ctrl._transfers)
    m.shutil.disk_usage = lambda p: (10000, 1000, 1500)  # нужно 500 → останется 1000 = 10% тома
    ctrl.start_model_download("http://x/sp2", mdir / "Sp2.basalt", mdir, "O", "готово", expected_size=500)
    check('останется ≤10% и отказались — закачки нет', "Sp2.basalt" not in ctrl._transfers)
    m.ask_question = lambda *a, **k: True
    ctrl.start_model_download("http://x/sp3", mdir / "Sp3.basalt", mdir, "O", "готово", expected_size=500)
    check('останется ≤10% но согласились — закачка идёт', "Sp3.basalt" in ctrl._transfers)
    m.shutil.disk_usage = lambda p: (10000, 1000, 9000)
    ctrl.start_model_download("http://x/sp4", mdir / "Sp4.basalt", mdir, "O", "готово", expected_size=500)
    check('места достаточно — без вопросов', "Sp4.basalt" in ctrl._transfers)
    for _n in ("Sp3.basalt", "Sp4.basalt"):
        if _n in ctrl._transfers:
            ctrl._transfers[_n]["worker"].finished.emit(False, True, "", "cancelled")
    pump(0.2)
finally:
    m.shutil.disk_usage = _real_usage
    m.ask_question = _orig_ask
    m.QMessageBox.critical = _orig_crit

# ---------- движок не запущен: «в движок» запускает его и повторяет запрос ----------
_src = open(str(ROOT / "basalt-manager.py"), encoding="utf-8").read()
_body = _src[_src.index("    def _model_action(self, action: str):"):][:2600]
check('нет предупреждения «недоступен» на пути load/unload до запуска движка',
      "QMessageBox.warning" not in _body[:_body.index("def _start_engine_and_retry")])
_orig_warn16 = m.QMessageBox.warning
_warn16: list = []
m.QMessageBox.warning = staticmethod(lambda *a, **k: _warn16.append(str(a[2] if len(a) > 2 else "")))
try:
    idx_old = [i for i in range(dlg.table.rowCount()) if dlg.table.item(i, 0).text() == "Old.basalt"][0]
    dlg.table.selectRow(idx_old)
    posts16: list = []
    orig_post = dlg._api_nam.post
    dlg._api_nam.post = lambda req, body=None: posts16.append(req.url().toString()) or orig_post(req, m.QByteArray(b"{}"))
    ctrl._active = False
    ctrl.started = 0
    dlg._server_url = ""
    dlg._action_pending = ""
    dlg._retry_after_start = ""
    dlg._model_ids = {"Old.basalt": "old-id"}
    dlg._model_action("load")
    check('движок не запущен — запускаем, а не ругаемся', ctrl.started == 1 and not _warn16 and dlg._retry_after_start == "load")
    check('пока ждём сервер — кнопка «Запускаю движок…» и глухая',
          dlg.engine_btn.text() == m.tr("Starting engine…") and not dlg.engine_btn.isEnabled())
    check('запрос к мёртвому серверу не отправляем', not posts16)
    dlg.apply_server_states({"x": "loaded"})
    check('сервер ожил — исходный запрос повторен',
          dlg._retry_after_start == "" and any("/v1/load" in u for u in posts16))
    dlg._action_pending = ""
    dlg._action_reply = None
    posts16.clear()
    _warn16.clear()
    ctrl.started = 0
    dlg._server_url = ""
    dlg._retry_after_start = ""
    dlg._model_action("unload")
    check('unload при мёртвом сервере — тоже запуск без ошибки',
          ctrl.started == 1 and not _warn16 and dlg._retry_after_start == "unload")
    dlg._on_start_wait_timeout()
    check('таймаут ожидания — единственное предупреждение, состояние снято',
          len(_warn16) == 1 and dlg._retry_after_start == "" and dlg._action_pending == "")
    dlg._api_nam.post = orig_post
finally:
    m.QMessageBox.warning = _orig_warn16


# ---------- движок отвечает, но модели у него в памяти нет: 404 ⇒ молча перезапустить и повторить ----------
class _R16:
    def __init__(self, status, body=b"{}"):
        self._status = status
        self._body = body

    class _F:
        def connect(self, _cb):
            pass

    finished = _F()

    def attribute(self, _a):
        return self._status

    def readAll(self):
        return self._body

    def deleteLater(self):
        pass


ctrl.stopped = 0
ctrl.started = 0
ctrl._active = True
ctrl.basalt_model_ids = lambda: {"Old.basalt": "old-id"}
_warn16.clear()
m.QMessageBox.warning = staticmethod(lambda *a, **k: _warn16.append(str(a[2] if len(a) > 2 else "")))
_infos16: list = []
_orig_info16 = m.QMessageBox.information
m.QMessageBox.information = staticmethod(lambda *a, **k: _infos16.append(str(a[2] if len(a) > 2 else "")))
try:
    idx_old = [i for i in range(dlg.table.rowCount()) if dlg.table.item(i, 0).text() == "Old.basalt"][0]
    dlg.table.selectRow(idx_old)
    dlg._model_ids = {"Old.basalt": "old-id"}
    posts16b: list = []
    next_status = [404]
    orig_post = dlg._api_nam.post

    def _post16(req, body=None):
        posts16b.append(req.url().toString())
        return _R16(next_status[-1], b'{"status": "loaded"}')

    dlg._api_nam.post = _post16
    dlg._server_url = "http://127.0.0.1:1"
    dlg._action_pending = ""
    dlg._retry_after_start = ""
    dlg._restart_pending = False
    dlg._model_action("load")
    dlg._on_model_action("load")
    check('404 на известную из конфига модель — движок перезапущен, не ошибка',
          ctrl.stopped == 1 and ctrl.started == 1 and dlg._retry_after_start == "load"
          and dlg._restart_pending and not _warn16)
    posts16b.clear()
    dlg.apply_server_states({})
    check('пустой пуш при уходящем движке — повтор НЕ раньше времени', not posts16b and dlg._retry_after_start == "load")
    check('пока движок грузит модель — строка анимируется',
          dlg._anim_names == {"Old.basalt"} and dlg._anim_timer is not None and dlg._anim_timer.isActive())
    dlg._anim_phase = 0.5
    dlg._on_anim_tick()
    check('тик анимации двигает фазу', abs(dlg._anim_phase - 0.525) < 1e-9)
    next_status[0] = 404
    dlg.apply_server_states({"old-id": "loading"})
    check('сервер вернулся со списком — запрос повторен',
          any("/v1/load" in u for u in posts16b) and dlg._retry_after_start == "" and not dlg._restart_pending)
    dlg._on_model_action("load")
    check('повторный 404 — warning без второй перезагрузки (антицикл)',
          len(_warn16) == 1 and ctrl.stopped == 1 and dlg._retry_after_start == "")
    _warn16.clear()
    next_status[0] = 200
    dlg._model_action("load")
    dlg._on_model_action("load")
    check('успешная загрузка — НИКАКОГО модального окна', not _infos16 and not _warn16)
    dlg.apply_server_states({"old-id": "loaded"})
    check('после loaded анимация гаснет и таймер стоит',
          dlg._anim_names == set() and not dlg._anim_timer.isActive())
    ctrl.stopped = 0
    ctrl.started = 0
    dlg._model_ids = {}
    ctrl.basalt_model_ids = lambda: {}
    _warn16.clear()
    next_status[0] = 404
    _ask16p: list = []
    _orig_ask16p = m.ask_question
    m.ask_question = lambda *a, **k: _ask16p.append(a) or False
    try:
        dlg._model_action("load")
        dlg._on_model_action("load")
        check('модели нет в конфиге — вопрос «добавить?», без warning, движок не трогаем',
              len(_ask16p) == 1 and not _warn16 and ctrl.stopped == 0 and ctrl.started == 0)
    finally:
        m.ask_question = _orig_ask16p
    dlg._api_nam.post = orig_post
finally:
    m.QMessageBox.information = _orig_info16
    m.QMessageBox.warning = _orig_warn16
    try:
        del ctrl.basalt_model_ids
    except AttributeError:
        pass
    dlg._model_ids = {}
    dlg._server_url = ""
    dlg._action_pending = ""
    dlg._retry_after_start = ""
    dlg._restart_pending = False
    dlg._anim_names = set()
    if dlg._anim_timer is not None:
        dlg._anim_timer.stop()

# ---------- «в движок» для модели вне конфига движка — предлагаем добавить её в конфиг ----------
_ask16o: list = []
_orig_ask16o = m.ask_question
_reg16: list = []
_restart16: list = []
_posts16c: list = []
_orig_post16c = dlg._api_nam.post
ctrl.basalt_model_ids = lambda: {}
ctrl._register_downloaded_model = lambda path, mdir: _reg16.append((str(path), str(mdir))) or str(W / "eng16.json")
dlg._restart_engine_and_retry = lambda action, row: _restart16.append((action, str(row.get("name"))))
dlg._api_nam.post = lambda req, body=None: _posts16c.append(req.url().toString()) or _R16(200, b'{"status": "loaded"}')
_orig_info16b = m.QMessageBox.information
m.QMessageBox.information = staticmethod(lambda *a, **k: _infos16.append(str(a[2]) if len(a) > 2 else ""))
m.QMessageBox.warning = staticmethod(lambda *a, **k: _warn16.append(str(a[2] if len(a) > 2 else "")))
m.ask_question = lambda *a, **k: _ask16o.append(a) or True
try:
    idx_old = [i for i in range(dlg.table.rowCount()) if dlg.table.item(i, 0).text() == "Old.basalt"][0]
    dlg.table.selectRow(idx_old)
    dlg._server_url = "http://127.0.0.1:1"
    dlg._action_pending = ""
    dlg._retry_after_start = ""
    dlg._restart_pending = False

    # (a) вне конфига + согласие → регистрация и молчаливый перезапуск движка, POST не уходит
    dlg._model_ids = {}
    dlg._model_action("load")
    check('вне конфига — вопрос «добавить в конфигурацию и загрузить?»',
          len(_ask16o) == 1 and "Old.basalt" in str(_ask16o[0][2]) and _ask16o[0][1] == m.tr("Load into Engine"))
    check('согласие: модель зарегистрирована (путь файла и каталог models переданы)',
          len(_reg16) == 1 and _reg16[0][0].endswith("Old.basalt") and Path(_reg16[0][1]).is_dir())
    check('после регистрации — молчаливый перезапуск движка, живого POST не было',
          _restart16 == [("load", "Old.basalt")] and not _posts16c and not _warn16)

    # (b) отказ — тихо: ни регистрации, ни перезапуска, ни POST
    _ask16o.clear(); _reg16.clear(); _restart16.clear(); _posts16c.clear()
    m.ask_question = lambda *a, **k: False
    dlg._model_action("load")
    check('отказ — ни регистрации, ни перезапуска, ни POST', not _reg16 and not _restart16 and not _posts16c)

    # (c) модель есть в конфиге — без вопроса, обычный запрос
    m.ask_question = lambda *a, **k: _ask16o.append(a) or True
    dlg._model_ids = {"Old.basalt": "old-id"}
    dlg._model_action("load")
    check('есть в конфиге — без вопроса, обычный запрос к серверу',
          not _ask16o and any("/v1/load" in u for u in _posts16c))

    # (d) карта устарела — свежий перечит конфига находит модель, вопроса нет
    _posts16c.clear(); dlg._model_ids = {}
    dlg._action_pending = ""; dlg._action_reply = None
    ctrl.basalt_model_ids = lambda: {"Old.basalt": "old-id"}
    dlg._model_action("load")
    check('карта устарела — свежий перечит конфига, вопроса нет',
          not _ask16o and any("/v1/load" in u for u in _posts16c))

    # (e) сбой регистрации — warning с текстом ошибки, перезапуска нет
    _posts16c.clear(); _warn16.clear(); _restart16.clear()
    dlg._model_ids = {}
    dlg._action_pending = ""; dlg._action_reply = None
    ctrl.basalt_model_ids = lambda: {}
    def _boom16(path, mdir):
        raise OSError("disk on fire")
    ctrl._register_downloaded_model = _boom16
    dlg._model_action("load")
    check('сбой регистрации — warning с текстом ошибки, без перезапуска движка',
          len(_warn16) == 1 and "disk on fire" in _warn16[0] and not _restart16)

    # (f) гонка: 404 на модель вне конфига (мимо пред-проверки) — тот же вопрос
    _warn16.clear(); _ask16o.clear(); _reg16.clear(); _restart16.clear()
    ctrl._register_downloaded_model = lambda path, mdir: _reg16.append(str(path)) or str(W / "eng16.json")
    m.ask_question = lambda *a, **k: _ask16o.append(a) or False
    dlg._restart_used = False
    dlg._action_model_name = "Old.basalt"
    dlg._action_reply = _R16(404, b"{}")
    dlg._on_model_action("load")
    check('404 гонки для модели вне конфига — вопрос «добавить», не warning', len(_ask16o) == 1 and not _warn16)
finally:
    m.ask_question = _orig_ask16o
    m.QMessageBox.information = _orig_info16b
    m.QMessageBox.warning = _orig_warn16
    dlg._api_nam.post = _orig_post16c
    for _o, _a in ((ctrl, "basalt_model_ids"), (ctrl, "_register_downloaded_model"), (dlg, "_restart_engine_and_retry")):
        try:
            delattr(_o, _a)
        except AttributeError:
            pass
    dlg._model_ids = {}
    dlg._server_url = ""
    dlg._action_pending = ""
    dlg._action_reply = None
    dlg._retry_after_start = ""
    dlg._restart_pending = False

# ---------- ошибка движка при загрузке модели — отдельное всплывающее окно ----------
_crit16: list = []
_orig_crit16 = m.QMessageBox.critical
m.QMessageBox.critical = staticmethod(lambda *a, **k: _crit16.append(str(a[2]) if len(a) > 2 else ""))
try:
    dlg._model_ids = {"Old.basalt": "old-id"}
    dlg._server_model_states = {"old-id": "loaded"}
    dlg._crit_notified = set()
    dlg.apply_server_states({"old-id": "error"})
    check('движок сообщил об ошибке модели — отдельное всплывающее окно',
          len(_crit16) == 1 and "Old.basalt" in _crit16[0] and m.tr("Model load failed") in _crit16[0])
    dlg.apply_server_states({"old-id": "error", "other": "unsupported"})
    check('тот же error — без повтора; новая модель в ошибке — новое окно',
          len(_crit16) == 2 and "Old.basalt" not in _crit16[1] and "other" in _crit16[1])
    dlg.apply_server_states({})
    dlg.apply_server_states({"old-id": "error"})
    check('движок уходил и снова сообщил ту же ошибку — окно снова', len(_crit16) == 3)
    dlg.apply_server_states({"old-id": "loading"})
    dlg.apply_server_states({"old-id": "loading"})
    check('переходные состояния — ноль окон', len(_crit16) == 3)
finally:
    m.QMessageBox.critical = _orig_crit16
    dlg._crit_notified = set()
    dlg._server_model_states = {}
    dlg._model_ids = {}

# ---------- живое применение Настроек: сброс кэша URL и тихая перезагрузка окна ----------
_ov_start: list = []
_orig_ov_start = dlg.busy_overlay.start
dlg.busy_overlay.start = lambda *a, **k: _ov_start.append(a)
_orig_inputs16 = dlg._set_inputs_enabled
_inputs16: list = []
dlg._set_inputs_enabled = lambda v: _inputs16.append(bool(v))
try:
    dlg._load_thread = object()
    dlg._reload_pending = False
    dlg.reload_models(silent=True)
    check('silent-перезагрузка без оверлея и без блокировки ввода',
          not _ov_start and not _inputs16 and dlg._reload_pending)
    dlg._load_thread = None
    dlg._reload_pending = False
finally:
    dlg.busy_overlay.start = _orig_ov_start
    dlg._set_inputs_enabled = _orig_inputs16


def names():
    return [dlg.table.item(i, 0).text() for i in range(dlg.table.rowCount())]


def st(name):
    for i in range(dlg.table.rowCount()):
        if dlg.table.item(i, 0).text() == name:
            it = dlg.table.item(i, 3)
            return it.text() if it else "?"
    return "<нет строки>"


def st_tooltip(name):
    for i in range(dlg.table.rowCount()):
        if dlg.table.item(i, 0).text() == name:
            it = dlg.table.item(i, 3)
            return it.toolTip() if it else ""
    return ""


check('строки: установленная + каталожная', set(names()) == {"Old.basalt", "Fresh.basalt"})
sz100 = m.format_bytes(100, t)
_base = m.tr("Update available")
_val = st("Old.basalt")
_partial_lbl = _val[len(_base) + 3:]
_installed_partial = m.tr("{status} · partial").format(status=_base)[len(_base) + 3:]
_expected_installed_partial = _base + " · " + _installed_partial
check('установленная с частью: «…· недокачано» без байт в ячейке',
      _val == _expected_installed_partial and "ГБ" not in _val and sz100 in (st_tooltip("Old.basalt") or ""))
check('каталожная: «Не установлена»', st("Fresh.basalt") == t['st_not_installed'])

# выбор установленной строки → панель с репо-ссылкой (файл не BASALTMF → meta «не прочитаны» после фона)
idx = names().index("Old.basalt")
dlg.table.selectRow(idx)
dlg.on_row_selected()
pt = dlg.params_view.document().toPlainText()
check('панель: путь и статус выбранной строки', 'Old.basalt' in pt and t['meta_path'] in pt)
check('панель: ссылка на репозиторий',
      'https://huggingface.co/jesdga/R' in dlg.params_view.toHtml())
t0 = time.time()
while time.time() - t0 < 10 and dlg.meta_tree.topLevelItemCount() == 0:
    pump(0.1)
check('не-BASALTMF: на вкладке метаданных честная заглушка',
      dlg.meta_tree.topLevelItemCount() == 0
      or dlg.meta_tree.topLevelItem(0).text(0) == t['info_meta_none'])
check('обзор не превращается в простыню: нет секций и gguf_kv в тексте',
      t['info_sections'] not in pt and 'gguf' not in pt)

# ---------- успешная закачка: немедленная перезагрузка, часть убрана, сообщение ----------
n0 = len(scan_calls)
ctrl.start_model_download("http://x/fresh", mdir / "Fresh.basalt", mdir, "F1", "готово {cfg}")
app.processEvents()
check('строка скачивается', st("Fresh.basalt").endswith('%'))
wf = ctrl._transfers["Fresh.basalt"]["worker"]
(mdir / "Fresh.basalt").write_bytes(b"z" * 500)
(mdir / ".Fresh.basalt.part").write_bytes(b"z" * 10)  # фиксация: часть съедается os.replace в жизни
wf.finished.emit(True, False, "/x", "ok")
pump(0.2)
check('успех: сообщение показано, перезагрузка запущена сразу', boxes and (len(scan_calls) > n0 or dlg._load_thread is not None))
wait_load(dlg)
check('успех: таблица перечитана ровно один раз', len(scan_calls) == n0 + 1)

# ---------- остановка: .part остаётся, статус «Недокачана» ----------
ctrl.start_model_download("http://x/old", mdir / "Old.basalt", mdir, "NEW", "готово {cfg}")
app.processEvents()
wf2 = ctrl._transfers["Old.basalt"]["worker"]
wf2.finished.emit(False, True, "", "cancelled")
pump(0.2)
wait_load(dlg)
check('остановка: установленная строка снова «…· недокачано», байт в ячейке нет',
      st("Old.basalt") == _expected_installed_partial and sz100 in st_tooltip("Old.basalt"))

# ---------- закрытие с живым потоком перезагрузки ----------
dlg._meta_cache.clear()
dlg.reload_models()
dlg.close()
pump(0.6)
check('закрытие посреди фоновых потоков без падения', True)

# ---------- хранение предыдущих версий: .prev-* не должны бесконечно копиться на диске ----------
pd = W / "prevtest"
pd.mkdir()
for ts in ["20260101-000000", "20260102-000000", "20260103-000000"]:
    (pd / f".M.basalt.prev-{ts}").write_text("z" * 10)
(pd / "M.basalt").write_text("MODEL")
(pd / ".M.basalt.part").write_text("P")
(pd / ".noise").write_text("N")
n0, _ = m.prune_prev_backups(pd, 0)
check('keep_prev=0: все .prev-* стёрты', n0 == 3 and not list(pd.glob('.M.basalt.prev-*')))
check('keep_prev=0: модель/.part/шум не тронуты',
      (pd / "M.basalt").is_file() and (pd / ".M.basalt.part").is_file() and (pd / ".noise").is_file())
for ts in ["20260201-000000", "20260202-000000", "20260203-000000"]:
    (pd / f".M.basalt.prev-{ts}").write_text("z" * 10)
m.prune_prev_backups(pd, 1)
kept = [p.name for p in pd.glob('.M.basalt.prev-*')]
check('keep_prev=1: остаётся только самая новая копия', kept == [".M.basalt.prev-20260203-000000"])
check('ModelTransferWorker.keep_prev по умолчанию 0 (резерв не ведём)',
      REAL_WORKER("u", pd / "M.basalt").keep_prev == 0)

# ---------- порядок инициализации контроллера (реальный краш: _engine_menu_text
# читал self._engine_install_thread до его присваивания в __init__) ----------
import ast as _ast
_cls = next(n for n in _ast.walk(_ast.parse(open(str(ROOT / "basalt-manager.py"), encoding="utf-8").read()))
            if isinstance(n, _ast.ClassDef) and n.name == "ServiceTrayController")
_init = next(n for n in _cls.body if isinstance(n, _ast.FunctionDef) and n.name == "__init__")
_methods = {f.name: f for f in _cls.body if isinstance(f, _ast.FunctionDef)}
_class_attrs = {tg.id for st in _cls.body if isinstance(st, _ast.Assign)
                for tg in st.targets if isinstance(tg, _ast.Name)}


def _reads(fn, seen=None):
    """Атрибуты self (кроме методов), которые fn читает напрямую или через вызовы своих методов."""
    seen = seen or set()
    if fn.name in seen:
        return set()
    seen.add(fn.name)
    out = set()
    for n in _ast.walk(fn):
        if (isinstance(n, _ast.Attribute) and isinstance(n.value, _ast.Name) and n.value.id == "self"
                and isinstance(n.ctx, _ast.Load) and n.attr not in _methods):
            out.add(n.attr)
        if (isinstance(n, _ast.Call) and isinstance(n.func, _ast.Attribute)
                and isinstance(n.func.value, _ast.Name) and n.func.value.id == "self"
                and n.func.attr in _methods):
            out |= _reads(_methods[n.func.attr], seen)
    return out


def _stores(fn):
    return {n.attr for n in _ast.walk(fn)
            if isinstance(n, _ast.Attribute) and isinstance(n.value, _ast.Name)
            and n.value.id == "self" and isinstance(n.ctx, _ast.Store)}


_state: set[str] = set()
_pre_init_reads: set[tuple] = set()
for _st in _init.body:
    _called = [_methods[n.func.attr] for n in _ast.walk(_st)
               if isinstance(n, _ast.Call) and isinstance(n.func, _ast.Attribute)
               and isinstance(n.func.value, _ast.Name) and n.func.value.id == "self"
               and n.func.attr in _methods]
    _read = set()
    for n in _ast.walk(_st):
        if (isinstance(n, _ast.Attribute) and isinstance(n.value, _ast.Name) and n.value.id == "self"
                and isinstance(n.ctx, _ast.Load) and n.attr not in _methods):
            _read.add(n.attr)
    for _fn in _called:
        _read |= _reads(_fn)
    _pre_init_reads |= {(_st.lineno, a) for a in _read
                        if a not in _state and a not in _class_attrs}
    _state |= _stores(_st)
    for _fn in _called:
        _state |= _stores(_fn)
check("__init__ контроллера не читает атрибуты до их инициализации", not _pre_init_reads)
if _pre_init_reads:
    print("   reads:", sorted(_pre_init_reads)[:5])

# ---------- удаление модели: запись в конфиге движка убирается ----------
eng_cfg16 = W / "engine_cfg.json"
eng_cfg16.write_text(_j.dumps({"version": 2, "models": [
    {"alias": "old", "model": str(mdir / "Old.basalt")},
    {"alias": "keep", "model": "/other/Keep.basalt"},
]}), encoding="utf-8")
ctrl.cfg["basalt_config"] = str(eng_cfg16)
idx_del = [i for i in range(dlg.table.rowCount()) if dlg.table.item(i, 0).text() == "Old.basalt"][0]
dlg.table.selectRow(idx_del)
_orig_ask16 = m.ask_question
m.ask_question = lambda *a, **k: True
_orig_reload16 = dlg.reload_models
dlg.reload_models = lambda *a, **k: None
boxes_before = len(boxes)
try:
    dlg.delete_selected_model()
    left = _j.loads(eng_cfg16.read_text(encoding="utf-8"))["models"]
    check("файл модели удалён", not (mdir / "Old.basalt").exists())
    check("запись модели убрана из конфига движка",
          all(str(e.get("model")) != str(mdir / "Old.basalt") for e in left))
    check("чужая запись в конфиге цела", any(str(e.get("model")) == "/other/Keep.basalt" for e in left))
    check("обычное окно успеха (без ошибки конфига)", len(boxes) == boxes_before + 1)
finally:
    m.ask_question = _orig_ask16
    dlg.reload_models = _orig_reload16
    ctrl.cfg.pop("basalt_config", None)

# ---------- немодальный редактор конфига ----------
cfg_json16 = mdir / "basalt_config.json"
cfg_json16.write_text("{}", encoding="utf-8")
_orig_rcp16 = m.resolve_basalt_config_path
_orig_rtf16 = m.read_text_file_privileged
m.resolve_basalt_config_path = lambda cfg, sudo_fn: cfg_json16
m.read_text_file_privileged = lambda path, sudo_fn: ("{}", None)
ctrl._config_dialog = None
ctrl._loaded_models = []
_reloads16 = []
dlg.reload_models = lambda *a, **k: _reloads16.append(1)
try:
    dlg.edit_engine_config()
    ed16 = ctrl._config_dialog
    check('редактор открывается немодально: вызов вернулся, окно видимое',
          ed16 is not None and ed16.isVisible())
    dlg.edit_engine_config()
    check('повторное открытие при живом окне поднимает тот же экземпляр',
          ctrl._config_dialog is ed16)
    ed16.changed = True
    ed16.close()
    check('закрытие освобождает ссылку контроллера и перезагружает список при изменениях',
          ctrl._config_dialog is None and _reloads16 == [1])
    dlg.edit_engine_config()
    ed16b = ctrl._config_dialog
    ed16b.close()
    check('закрытие без изменений список не перезагружает',
          ctrl._config_dialog is None and len(_reloads16) == 1)
finally:
    m.resolve_basalt_config_path = _orig_rcp16
    m.read_text_file_privileged = _orig_rtf16
    dlg.reload_models = _orig_reload16

# ---------- автозапуск: загрузка выбранной/первой модели после старта движка ----------
class CtrlAuto16:
    _on_loaded_models = C._on_loaded_models
    _autostart_load_model = C._autostart_load_model
    _on_autostart_load_done = C._on_autostart_load_done

    def __init__(self, autostart_model="", load_status=200):
        self.cfg = {"autostart_model": autostart_model}
        self.service = "basalt"
        self._loaded_models = []
        self._model_spin = []
        self._autostart_model_load = False
        self._autostart_model_deadline = 0.0
        self._autostart_load_reply = None
        self.models_window = None
        self._config_dialog = None
        self.spin_timer = m.QTimer()
        self.posts: list = []
        self.notices: list = []
        self._load_status = load_status
        outer = self

        class _Nam16:
            def post(self, req, body=None):
                outer.posts.append((req.url().toString(), bytes(body or b"")))
                return _R16(outer._load_status, b'{"status": "loaded"}')

        self._engine_nam = _Nam16()

    def basalt_model_ids(self):
        return {"First.basalt": "first-id", "Second.basalt": "second-id"}

    def _cached_monitor_access(self):
        return "http://127.0.0.1:9", "k"

    def _sync_tray_visuals(self):
        pass

    def notify(self, *a, **k):
        self.notices.append(str(a[1]) if len(a) > 1 else "")


def _tick16(ca, body=b'{"data": []}'):
    ca._engine_models_reply = _R16(200, body)
    ca._on_loaded_models()


ca = CtrlAuto16()
ca._autostart_model_load = True
_tick16(ca)
check('автозапуск: «первая в конфиге» — POST /v1/load с первым id',
      len(ca.posts) == 1 and "/v1/load" in ca.posts[0][0] and b'"first-id"' in ca.posts[0][1]
      and not ca._autostart_model_load)
ca._on_autostart_load_done()
check('автозапуск: успешный POST — без уведомлений', not ca.notices)

ca = CtrlAuto16(autostart_model="second-id")
ca._autostart_model_load = True
_tick16(ca)
check('автозапуск: выбранный alias — POST с ним',
      len(ca.posts) == 1 and b'"second-id"' in ca.posts[0][1])

ca = CtrlAuto16(autostart_model="gone-id")
ca._autostart_model_load = True
_tick16(ca)
check('автозапуск: alias исчез из конфига — фолбэк на первую модель',
      len(ca.posts) == 1 and b'"first-id"' in ca.posts[0][1])

ca = CtrlAuto16()
ca._autostart_model_load = True
_tick16(ca, b'{"data": [{"id": "first-id", "status": {"value": "loaded"}}]}')
check('автозапуск: модель уже загружена — флаг снят, POST не уходил',
      not ca.posts and not ca._autostart_model_load)

ca = CtrlAuto16()
ca._autostart_model_load = True
_tick16(ca, b'{"data": [{"id": "other", "status": {"value": "loading"}}]}')
check('автозапуск: движок чем-то занят — ждём освобождения, флаг сохранён, POST не уходил',
      not ca.posts and ca._autostart_model_load)

ca = CtrlAuto16(autostart_model="second-id")
ca._autostart_model_load = True
_tick16(ca, b'{"data": [{"id": "first-id", "status": {"value": "loading"}}]}')
check('автозапуск: preload первой модели — ждём, флаг сохранён, POST не уходил',
      not ca.posts and ca._autostart_model_load)
_tick16(ca, b'{"data": [{"id": "first-id", "status": {"value": "loaded"}}, {"id": "second-id", "status": {"value": "unloaded"}}]}')
check('автозапуск: preload закончился, загружена другая — POST выбранной (своп)',
      len(ca.posts) == 1 and b'"second-id"' in ca.posts[0][1] and not ca._autostart_model_load)

ca = CtrlAuto16(autostart_model="second-id")
ca._autostart_model_load = True
_tick16(ca, b'{"data": [{"id": "first-id", "status": {"value": "loaded"}}, {"id": "second-id", "status": {"value": "unloaded"}}]}')
check('автозапуск: другая модель загружена (idle) — сразу POST выбранной (своп)',
      len(ca.posts) == 1 and b'"second-id"' in ca.posts[0][1] and not ca._autostart_model_load)

ca = CtrlAuto16(autostart_model="", load_status=500)
ca._autostart_model_load = True
_tick16(ca)
ca._on_autostart_load_done()
check('автозапуск: сбой POST — warn-уведомление с HTTP-кодом',
      len(ca.notices) == 1 and "500" in ca.notices[0]
      and ca.notices[0] == m.tr("The engine is running, but the model could not be loaded automatically: {err}").format(err="HTTP 500"))

ca = CtrlAuto16()
ca._autostart_model_load = False
_tick16(ca)
check('автозапуск: флаг снят — тик вообще не трогает загрузку', not ca.posts)

fails = [n for n, ok in checks if not ok]
print(f"\nИТОГ: {'ALL OK' if not fails else str(len(fails)) + ' FAIL: ' + '; '.join(fails)}")
sys.stdout.flush()
os._exit(1 if fails else 0)
