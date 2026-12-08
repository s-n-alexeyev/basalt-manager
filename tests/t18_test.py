#!/usr/bin/env python3
"""t18: сетевые сбои закачки — классификация, авто-реконнект, докачка, вопрос «Продолжить?», локализация.
Всё на фейковом HTTP-сервере и фейковом self контроллера; реальные настройки не трогаем."""
import hashlib
import http.server
import os
import re
import sys
import threading
import types
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
import pathlib as _p, importlib.util as _ilu
ROOT = _p.Path(__file__).resolve().parent.parent
_spec = _ilu.spec_from_file_location("basalt_manage_test", ROOT / "basalt-manager.py")
m = _ilu.module_from_spec(_spec)
sys.modules["basalt_manage_test"] = m
_spec.loader.exec_module(m)


# --- гарды against записи в реальные файлы ---
m.save_config = lambda cfg: None
m._save_window_size = lambda *a: None
import tempfile
m.PARTIAL_SOURCES_PATH = Path(tempfile.mkdtemp()) / "partial_sources.json"

app = m.QApplication.instance() or m.QApplication(sys.argv)

checks = []
def check(name, ok):
    checks.append((name, ok))
    print(("OK " if ok else "FAIL ") + name)
    sys.stdout.flush()

# ============================ Level B: классификация и переводы ============================
m.set_language('ru', {'locales_dir': str(ROOT / 'locales')})
import json as _j; _EN = _j.load(open(str(ROOT / 'tests' / 'legacy_en.json')))
ru = {k: m.tr(v) for k, v in _EN.items()}
m.set_language('en', {'locales_dir': str(ROOT / 'locales')})
en = {k: m.tr(v) for k, v in _EN.items()}
m.set_language('ru', {'locales_dir': str(ROOT / 'locales')})

import socket
import urllib.error as ue

cases = [
    (TimeoutError("timed out"), "timeout", True),
    (socket.timeout("read timeout"), "timeout", True),
    (ConnectionResetError(104, "reset by peer"), "reset", True),
    (BrokenPipeError(32, "broken pipe"), "reset", True),
    (ConnectionRefusedError(111, "refused"), "refused", True),
    (socket.gaierror(-2, "Name or service not known"), "dns", True),
    (ue.HTTPError("u", 503, "Service Unavailable", None, None), "server", True),
    (ue.HTTPError("u", 404, "Not Found", None, None), "http4xx", False),
    (ue.URLError(socket.timeout("t")), "timeout", True),
    (ue.URLError(socket.gaierror(-3, "Temporary failure")), "dns", True),
    (ue.URLError(ConnectionRefusedError(111, "x")), "refused", True),
    (ue.URLError(OSError(101, "Network is unreachable")), "network", True),
    (PermissionError(13, "Permission denied"), "io", False),
    (OSError(28, "No space left on device"), "io", False),
    (m.http.client.IncompleteRead(b"abc"), "reset", True),
]
for exc, want_kind, want_retry in cases:
    kind, retry, _detail = m.classify_net_error(exc)
    check(
        f"classify {type(exc).__name__}:{getattr(exc, 'code', '')} → {kind}",
        kind == want_kind and retry == want_retry,
    )

# локализация: разные коды дают разные переведённые строки, ru и en отличаются
texts_ru = {k: m.net_error_text(k, ru) for k in ("timeout", "reset", "dns", "refused", "server", "stream", "verify", "io", "network")}
check("net_error_text ru: все девять кодов разные", len(set(texts_ru.values())) == 9)
check("net_error_text ru: не английский", "timed out" not in texts_ru["timeout"] and len(texts_ru["timeout"]) > 3)
_LD = {'locales_dir': str(ROOT / 'locales')}
m.set_language('en', _LD)
_net_en = m.net_error_text("timeout")
m.set_language('ru', _LD)
check("net_error_text en: проKnown timeout", "timed out" in _net_en.lower() or "server" in _net_en.lower())
check("net_error_text ru: таймаут — про ожидание", "ожидан" in texts_ru["timeout"].lower())
check("net_error_text ru: verify — про контрольную сумму", "сумм" in texts_ru["verify"].lower())
check("net_error_text unknown → generic network", m.net_error_text("weird-xyz", ru) == texts_ru["network"])

# ============================ фейковый HTTP-сервер ============================
DATA = os.urandom(5000)
SHA = hashlib.sha256(DATA).hexdigest()

class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.0"
    def log_message(self, *a):
        pass
    def do_GET(self):
        c = self.server.ctrl
        rng = self.headers.get("Range")
        start = int(re.search(r"bytes=(\d+)-", rng).group(1)) if rng else 0
        idx = len(c["reqs"])
        c["reqs"].append(start)
        if c.get("status503") and idx < c.get("status503_times", 99):
            self.send_response(503)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        body = DATA[start:]
        if start > 0:
            self.send_response(206)
            if c.get("bad_range"):
                self.send_header("Content-Range", f"bytes {start + 7}-{len(DATA) - 1}/{len(DATA)}")
            else:
                self.send_header("Content-Range", f"bytes {start}-{len(DATA) - 1}/{len(DATA)}")
        else:
            self.send_response(200)
            self.send_header("Content-Length", str(len(DATA)))
        cut = len(body)
        if c.get("trunc") is not None:
            cut = c["trunc"](idx, len(body))
        self.send_header("Content-Length", str(min(cut, len(body))))
        self.end_headers()
        try:
            self.wfile.write(body[:cut])
        except Exception:
            pass

srv = http.server.HTTPServer(("127.0.0.1", 0), Handler)
srv.ctrl = {"reqs": []}
srv_url = f"http://127.0.0.1:{srv.server_address[1]}/model.basalt"
threading.Thread(target=srv.serve_forever, daemon=True).start()

m.ModelTransferWorker.RECONNECT_DELAY = 0.05  # тест не должен ждать 2.5 с

mdir = Path(tempfile.mkdtemp())

def run_worker(url, dest, oid=SHA, size=0, resume=True):
    w = m.ModelTransferWorker(url, dest, expected_oid=oid, resume=resume, t=ru, expected_size=size)
    out = {"finished": None, "progress": []}
    w.finished.connect(lambda ok, cancelled, info, kind: out.update(finished=(ok, cancelled, info, kind)))
    w.progress.connect(lambda pct, detail: out["progress"].append((pct, detail)))
    w.run()
    return out, w

def reset_srv():
    srv.ctrl = {"reqs": []}

# ---------- A1: обрыв один раз → прозрачный авто-реконнект доводит до конца, пользователь не видел ошибки ----------
reset_srv()
srv.ctrl["trunc"] = lambda idx, n: (n // 2 if idx == 0 else n)  # первая попытка — половина, вторая — всё
dest = mdir / "A1.basalt"
out, _ = run_worker(srv_url, dest)
part = mdir / ".A1.basalt.part"
check("A1: успех после авто-реконнекта", out["finished"] is not None and out["finished"][0] is True)
check("A1: файл цел и SHA совпал", dest.is_file() and hashlib.sha256(dest.read_bytes()).hexdigest() == SHA)
check("A1: часть удалена", not part.exists())
check("A1: было ровно 2 соединения", len(srv.ctrl["reqs"]) == 2)
check("A1: второе соединение продолжило с верного байта", srv.ctrl["reqs"][1] == 2500)
check("A1: в процессе показали переподключение", any("переподключ" in d for _p, d in out["progress"]))

# ---------- A2: обрыв каждый раз → финальная ошибка «обрыв», .part цел; докачка доводит ----------
reset_srv()
srv.ctrl["trunc"] = lambda idx, n: max(1, n // 3)  # режем в каждой попытке
dest2 = mdir / "A2.basalt"
out2, _ = run_worker(srv_url, dest2)
ok, cancelled, info, kind = out2["finished"]
check("A2: финал — не успех, не отмена", ok is False and cancelled is False)
check("A2: код — сетевой обрыв", kind in ("stream", "reset"))
check("A2:dest не создан", not dest2.exists())
check("A2: .part сохранён (не удалён)", part2_ok := (mdir / ".A2.basalt.part").is_file())
# докачка (то же, что «Продолжить»): сервер теперь отдаёт всё → успех, SHA сходится
reset_srv()
srv.ctrl["trunc"] = None
out3, _ = run_worker(srv_url, dest2, resume=True)
check("A2: докачка (resume) довела файл до целого", out3["finished"][0] is True and hashlib.sha256(dest2.read_bytes()).hexdigest() == SHA)

# ---------- A3: SHA не совпал → verify, побитую часть переименовать, БЕЗ реконнекта ----------
reset_srv()
dest3 = mdir / "A3.basalt"
out4, _ = run_worker(srv_url, dest3, oid="0" * 64)  # заведомо неверный хеш
ok, cancelled, info, kind = out4["finished"]
check("A3: код verify", kind == "verify" and ok is False)
check("A3: нет реконнекта (одно соединение)", len(srv.ctrl["reqs"]) == 1)
bad = list(mdir.glob(".A3.basalt.part.sha-bad-*"))
check("A3: побитая часть переименована, не удалена", len(bad) == 1)
check("A3: обычный .part после verify исчез", not (mdir / ".A3.basalt.part").exists())

# ---------- A4: HTTP 503 → server, один прозрачный реконнект ----------
reset_srv()
srv.ctrl["status503"] = True
srv.ctrl["status503_times"] = 2  # 503 на обеих попытках → исчерпан
dest4 = mdir / "A4.basalt"
out5, _ = run_worker(srv_url, dest4)
ok, cancelled, info, kind = out5["finished"]
check("A4: код server", kind == "server" and ok is False)
check("A4: попробовал дважды (реконнект)", len(srv.ctrl["reqs"]) == 2)

# ---------- A5: смещение Range не то → http4xx, без реконнекта, .part цел ----------
reset_srv()
pre = mdir / ".A5.basalt.part"
pre.write_bytes(b"y" * 1000)
srv.ctrl["bad_range"] = True
dest5 = mdir / "A5.basalt"
out6, _ = run_worker(srv_url, dest5, oid="0" * 64)
ok, cancelled, info, kind = out6["finished"]
check("A5: код http4xx (смещение Range)", kind == "http4xx" and ok is False)
check("A5: без реконнекта", len(srv.ctrl["reqs"]) == 1)
check("A5: .part цел (1000 байт)", pre.is_file() and pre.stat().st_size == 1000)

# ============================ Level C: контроллер — «Продолжить?/Отменить» ============================
class Timer:
    def stop(self): pass
    def isActive(self): return True

def make_ctrl(with_dlg=True, ask_result=None, box_texts=None):
    calls = {"start": [], "settled": 0, "sync": 0, "notified": []}
    fake = types.SimpleNamespace()
    fake._transfers = {}
    fake.spin_timer = Timer()
    fake._transfer_quitting = False
    fake.models_window = m.QWidget() if with_dlg else None
    fake.t = ru
    fake.service = "basalt"
    fake._cancel_notice = False
    fake._sync_tray_visuals = lambda: None
    fake._sync_transfers_view = lambda: calls.__setitem__("sync", calls["sync"] + 1)
    fake._transfers_settled = lambda: calls.__setitem__("settled", calls["settled"] + 1)
    fake._start_transfer = lambda name: calls["start"].append(name)
    fake.notify = lambda *a, **k: calls["notified"].append(a)

    def _start_transfer_job(name):
        return {
            "name": name, "dest_path": mdir / f"{name}.basalt", "models_dir": mdir,
            "expected_oid": SHA, "done_msg_template": "x {cfg}", "resume": True,
            "pct": 0, "detail": "", "expected_size": 0, "prev_path": "", "cancelling": False,
            "worker": None, "thread": None, "multi": False,
        }
    fake._job = _start_transfer_job
    return fake, calls

# C1: обрыв, одна закачка, «Продолжить»=да → job возвращается в _transfers и стартует заново, занятость НЕ снимаем
class _Ask:
    def __init__(self, result): self.result = result; self.called = 0
    def __call__(self, *a, **k):
        self.called += 1
        return self.result

BOXES = []
class FakeBox:
    Icon = types.SimpleNamespace(Critical=0, Warning=1, Information=2)
    StandardButton = types.SimpleNamespace(Ok=0, Yes=1, No=2)
    def __init__(self, parent=None): self._text = ""; self._info = ""
    def setIcon(self, *a): pass
    def setWindowTitle(self, *a): pass
    def setText(self, t): self._text = t
    def setInformativeText(self, t): self._info = t
    def setStandardButtons(self, *a): pass
    def exec(self): BOXES.append(self); return 0

orig_qmsgbox = m.QMessageBox
orig_ask = m.ask_question

BOXES.clear()
ask = _Ask(True)
m.ask_question = ask
m.QMessageBox = FakeBox
try:
    fake, calls = make_ctrl()
    job = fake._job("C1")
    fake._transfers["C1"] = job
    m.ServiceTrayController._on_transfer_finished(fake, "C1", False, False, "stream ended early", "stream")
    check("C1: вопрос «Продолжить?» задан (одна закачка)", ask.called == 1)
    check("C1: «да» → задача вернулась в _transfers", "C1" in fake._transfers)
    check("C1: «да» → докачка перезапущена", calls["start"] == ["C1"])
    check("C1: занятость НЕ снималась", calls["settled"] == 0)
finally:
    m.ask_question = orig_ask

# C1b: вопрос содержит локализованный текст обрыва, а не голый английский
BOXES.clear()
ask = _Ask(True)
ask_captured = {}
def ask_capture(parent, title, text, default_yes=True):
    ask_captured["text"] = text
    ask.called += 1
    return True
ask.called = 0
m.ask_question = ask_capture
m.QMessageBox = FakeBox
try:
    fake, calls = make_ctrl()
    fake._transfers["C1b"] = fake._job("C1b")
    m.ServiceTrayController._on_transfer_finished(fake, "C1b", False, False, "The read operation timed out", "timeout")
    check("C1b: вопрос задан для timeout", ask.called == 1)
    q = ask_captured.get("text", "")
    check("C1b: в вопросе есть перевод (ожидание/сервер), нет голого английского", "ожидан" in q.lower() and "The read operation" not in q)
finally:
    m.ask_question = orig_ask

# C2: «Продолжить»=нет → job снят, показан диалог, занятость снята
BOXES.clear()
m.ask_question = _Ask(False)
m.QMessageBox = FakeBox
try:
    fake, calls = make_ctrl()
    fake._transfers["C2"] = fake._job("C2")
    m.ServiceTrayController._on_transfer_finished(fake, "C2", False, False, "conn reset", "reset")
    check("C2: «нет» → задача НЕ вернулась", "C2" not in fake._transfers)
    check("C2: докачка НЕ запущена", calls["start"] == [])
    check("C2: показан критический диалог", len(BOXES) == 1)
    check("C2: диалог локализован (обрыв), техническая строка — 2-й строкой",
          "обрыв" in BOXES[0]._text.lower() or "сервер" in BOXES[0]._text.lower())
    check("C2: сырая английская строка — informative", BOXES[0]._info == "conn reset")
    check("C2: занятость снята", calls["settled"] == 1)
finally:
    m.ask_question = orig_ask
    m.QMessageBox = orig_qmsgbox

# C3: verify (не сеть) → НЕ спрашиваем «Продолжить», показываем локализованный текст
BOXES.clear()
ask = _Ask(True)
m.ask_question = ask
m.QMessageBox = FakeBox
try:
    fake, calls = make_ctrl()
    fake._transfers["C3"] = fake._job("C3")
    m.ServiceTrayController._on_transfer_finished(fake, "C3", False, False, "SHA-256 mismatch", "verify")
    check("C3: для verify НЕ спрашиваем докачку", ask.called == 0)
    check("C3: критический диалог показан", len(BOXES) == 1)
    check("C3: текст про контрольную сумму (ru)", "сумм" in BOXES[0]._text.lower())
finally:
    m.ask_question = orig_ask
    m.QMessageBox = orig_qmsgbox

# C4: параллельные (broadcast) с обрывом → уведомление, БЕЗ модалки
ask = _Ask(True)
m.ask_question = ask
try:
    fake, calls = make_ctrl()
    fake._transfers["C4"] = fake._job("C4")
    # вторая закачка уже в работе → broadcast
    fake._transfers["OTHER"] = fake._job("OTHER")
    m.ServiceTrayController._on_transfer_finished(fake, "C4", False, False, "timeout", "timeout")
    check("C4: при параллельных НЕ спрашиваем (нет модалки)", ask.called == 0)
    check("C4: обрыв ушёл в уведомление", len(fake._transfers) == 1 and len(calls["notified"]) >= 1)
    check("C4: задача C4 снята (не возобновлена автоматически)", "C4" not in fake._transfers)
finally:
    m.ask_question = orig_ask

srv.shutdown()
fails = [n for n, ok in checks if not ok]
print(f"\nИТОГ: {'ALL OK' if not fails else str(len(fails)) + ' FAIL: ' + '; '.join(fails)}")
sys.stdout.flush()
os._exit(1 if fails else 0)
