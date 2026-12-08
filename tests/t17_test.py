"""t17: бенчмарк движком — пресеты/argv, гарды, промпт остановки движка, живой лог, отмена,
парсинг результата, история + оценка «в прошлый раз», строка «Последний бенчмарк…» в обзоре.

Всё на фейковых basalt-bench/basalt-probe; реальный движок и конфиг не трогаются."""
import json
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
from PyQt6.QtCore import QTimer, QEventLoop
from PyQt6.QtGui import QIcon
from PyQt6.QtWidgets import QApplication, QRadioButton


WORK = Path(tempfile.mkdtemp(prefix="t17-"))
m.save_config = lambda cfg: None
m._save_window_size = lambda *a: None
m.PARTIAL_SOURCES_PATH = WORK / "ps.json"
m.BENCH_HISTORY_PATH = WORK / "bench_history.json"
m.CONFIG_DIR = WORK / "cfg"  # run_bench пишет run_dir/community сюда, а не в ~/.config
m.CONFIG_DIR.mkdir(parents=True, exist_ok=True)

app = QApplication(sys.argv)
m.set_language('ru', {'locales_dir': str(ROOT / 'locales')})
import json as _j; _EN = _j.load(open(str(ROOT / 'tests' / 'legacy_en.json')))
t = {k: m.tr(v) for k, v in _EN.items()}

checks = []


def check(name, ok):
    checks.append((name, ok))
    print(("OK " if ok else "FAIL ") + name)


# ---------- фейковый каталог утилит ----------
BIN = WORK / "bin"
BIN.mkdir()
(BIN / "basalt").write_text("#!/bin/sh\nexit 0\n")
(BIN / "basalt").chmod(0o755)

BENCH_SH = '''#!/usr/bin/env python3
import sys, time, json, os
a = sys.argv[1:]
model = a[a.index("--model") + 1] if "--model" in a else ""
if "--print-command" in a:
    print("FAKEENGINE --serve --model " + model)
    sys.exit(0)
if "--hardware" in a:
    print("CPU: fake-cpu\\nRAM read: 40 GB/s")
    sys.exit(0)
for i in range(3):
    sys.stderr.write("progress %d\\n" % i); sys.stderr.flush(); time.sleep(0.05)
if "slow" in os.path.basename(model):
    for i in range(40):
        sys.stderr.write("tick %d\\n" % i); sys.stderr.flush(); time.sleep(0.25)
    print(json.dumps({"decode_tps": 42.5}))
    sys.exit(0)
if "--community" in a:
    assert "-r" not in a and "-o" not in a and "--seed" not in a, "community не принимает -r/-o/--seed"
    if os.environ.get("FAKE_COMMUNITY_FAIL"):
        sys.stderr.write("refused: experts on disk\\n"); sys.exit(2)
    print("| submitter | decode_tps |")
    print(json.dumps({"decode_tps": 33.0, "prefill_16k_tps": 1000.0, "kv": "int8"}))
    sys.exit(0)
if "-o" in a and a[a.index("-o") + 1] == "json":
    print(json.dumps({"decode_tps": 40.0, "accept_rate": 0.7, "draft_len": 3.1, "model": "Qwen"}))
else:
    print("| decode | 40 |")
sys.exit(0)
'''
(BIN / "basalt-bench").write_text(BENCH_SH)
(BIN / "basalt-bench").chmod(0o755)
(BIN / "basalt-probe").write_text('#!/bin/sh\necho "probe rate 123 GB/s"\necho "suggested --spec 7"\n')
(BIN / "basalt-probe").chmod(0o755)

m._bench_bin_dir = lambda cfg, sudo_fn=None: BIN  # утилиты ищем в фейковом каталоге

MODEL = WORK / "Qwen4-Test-NVFP4.basalt"
MODEL.write_bytes(b"BASALTMF" + b"\0" * 1000)
SLOW = WORK / "Qwen-slow-NVFP4.basalt"
SLOW.write_bytes(b"BASALTMF" + b"\0" * 100)


def pump(sec=0.1):
    t0 = time.time()
    while time.time() - t0 < sec:
        app.processEvents()
        time.sleep(0.01)


def until(cond, sec=12):
    t0 = time.time()
    while time.time() - t0 < sec and not cond():
        app.processEvents()
        time.sleep(0.02)


# ---------- 1. модуль: argv/пресеты/парсер ----------
tools = m.resolve_bench_tools({"service": "basalt", "launch_mode": "daemon"}, lambda *a, **k: None)
check("утилиты найдены в каталоге движка", tools["bench"] and tools["probe"] and str(BIN) in str(tools["bench"]))
presets = m.bench_presets(tools, t)
by_id = {p["id"]: p for p in presets}
check("пять пресетов, быстрый/полный/json, пробир probe",
      len(presets) == 5 and by_id["probe"]["binary"] == "probe" and "-o" in by_id["full"]["args"])

argv, err = m.build_bench_command(by_id["quick"], tools, MODEL)
check("быстрый: --model + -p 16384 -t conv,struct,prose -o json",
      not err and argv[0] == str(BIN / "basalt-bench") and "--model" in argv
      and argv[argv.index("-p") + 1] == "16384" and "json" in argv)
argv, err = m.build_bench_command(by_id["full"], tools, MODEL)
check("полный: два префила-списка + повторы -r 2", not err and argv[argv.index("-r") + 1] == "2")
argv, err = m.build_bench_command(by_id["hardware"], tools, MODEL)
check("только железо: --hardware без модели", not err and "--hardware" in argv and "--model" not in argv)
argv, err = m.build_bench_command(by_id["quick"], tools, MODEL, manual_args=["-p", "32768", "--greedy"])
check("manual_args заменяют флаги пресета, но --model остаётся",
      not err and argv[argv.index("-p") + 1] == "32768" and "--greedy" in argv
      and "-o" not in argv and "--model" in argv)
argv, err = m.build_bench_command(by_id["community"], tools, MODEL, submitter="ivan", manual_args=["-r", "9"])
check("manual_args игнорируются для эталонного (утилита строга)",
      not err and "-r" not in argv and "--community" in argv)
_, err = m.build_bench_command(by_id["community"], tools, MODEL, submitter="")
check("эталонный без имени → ошибка", err == "bench_submitter_bad")
_, err = m.build_bench_command(by_id["community"], tools, MODEL, submitter="two words")
check("эталонный: имя из двух слов отвергается", err == "bench_submitter_bad")
_, err = m.build_bench_command(by_id["community"], tools, MODEL, submitter="x" * 41)
check("эталонный: имя >40 символов отвергается", err == "bench_submitter_bad")
argv, err = m.build_bench_command(by_id["community"], tools, MODEL, submitter="ivan",
                                   community_dir=WORK / "comm")
check("эталонный: только --community/--submitter/--community-dir, без -o/-r/--seed",
      not err and "--community" in argv and "--submitter" in argv and "-o" not in argv
      and "-r" not in argv and "--seed" not in argv)
_, err = m.build_bench_command(by_id["quick"], {"bench": None, "probe": None, "fixtures_ok": True}, MODEL)
check("нет утилиты → bench_no_tool", err == "bench_no_tool")
no_fix = dict(tools); no_fix["fixtures_ok"] = False
_, err = m.build_bench_command(by_id["quick"], no_fix, MODEL)
check("нет фикстур → bench_no_fixtures", err == "bench_no_fixtures")

parsed = m.parse_bench_result("quick", "progress noise\n" + json.dumps({"decode_tps": 40.0, "x": {"accept_rate": 0.7}}))
head = dict(m.bench_headline(t, parsed["json"]))
check("парсер достаёт метрики из JSON (decode_tps/accept_rate)",
      parsed["json"] is not None and "decode_tps" in head and "accept_rate" in head)
parsed_txt = m.parse_bench_result("probe", "probe rate 123 GB/s\nno json here")
check("probe/hardware: нет JSON — текст как есть", parsed_txt["json"] is None and "123 GB/s" in parsed_txt["text"])
check("формат длительности", m.format_bench_elapsed(432) == "7:12" and m.format_bench_elapsed(3671) == "1:01:11")

# ---------- 2. история + оценка по факту ----------
m.record_bench_run("Qwen4-Test-NVFP4.basalt", {"preset": "quick", "preset_label": t["bench_preset_quick"],
                                               "when": "2026-12-08 10:00", "dur": 432, "ok": True,
                                               "cancelled": False, "code": 0, "run_dir": "/x"})
check("оценка по прошлогo прогону = 432 c", m.bench_last_estimate("Qwen4-Test-NVFP4.basalt", "quick") == 432)
check("у другого пресета оценки нет", m.bench_last_estimate("Qwen4-Test-NVFP4.basalt", "full") is None)
for i in range(60):
    m.record_bench_run("cap.test", {"preset": "quick", "dur": 10, "ok": True, "cancelled": False, "code": 0})
check("история урезается до 50", len(m.load_bench_history().get("cap.test", [])) == 50)


# ---------- 3. фейковый контроллер со ВСЕМИ методами ServiceTrayController ----------
class FakeController(m.ServiceTrayController):
    def __init__(self2):
        # намеренно НЕ зовём реальный __init__ (не создаём трей/таймеры/лок)
        self2.app = app
        self2.t = t
        self2.cfg = {"service": "basalt", "launch_mode": "command", "launch_command": str(BIN / "basalt") + " serve"}
        self2._transfers = {}
        self2._transfer_quitting = False
        self2._bench = None
        self2._bench_window = None
        self2.models_window = None
        self2._active = True
        self2.stops = 0
        self2.starts = 0
        self2.notices = []

    # стабы окружения
    def _current_tray_icon(self2):
        return QIcon()

    def _sudo_noninteractive(self2, args, body=None):
        import subprocess
        return subprocess.CompletedProcess(["sudo"], 1, "", "")

    def is_active(self2):
        return self2._active

    def _stop_backend(self2):
        self2.stops += 1
        self2._active = False
        return True, ""

    def _start_backend(self2):
        self2.starts += 1
        self2._active = True
        return True, ""

    def transfer_active_count(self2):
        return len(self2._transfers)

    def refresh_status(self2):
        pass

    def notify(self2, title, message, icon_type=None):
        self2.notices.append((title, message))


ctrl = FakeController()

# ask_question по умолчанию «да», QMessageBox — заглушки, чтобы не плодить окна.
answers = {"default": True}
m.ask_question = lambda parent, title, text, default_yes=True: answers.get(text, answers["default"])
boxes = []
m.QMessageBox.information = staticmethod(lambda parent, title, text, *a, **k: boxes.append(("info", title, text)) or 1)
m.QMessageBox.critical = staticmethod(lambda parent, title, text, *a, **k: boxes.append(("crit", title, text)) or 1)

row = {"name": MODEL.name, "installed": True, "path": MODEL}
row_slow = {"name": SLOW.name, "installed": True, "path": SLOW}

# гард: активная закачка блокирует запуск
ctrl._transfers["x"] = {"worker": None}
dlg = m.BenchDialog(ctrl.cfg, t, QIcon(), ctrl, row)
res = ctrl.run_bench({p["id"]: p for p in m.bench_presets(tools, t)}["quick"], dlg, row, "")
check("активная закачка → запуск запрещён", res is False and ctrl._bench is None
      and any(k == "info" and t["bench_busy_dl"] in x for k, _, x in boxes))
ctrl._transfers.clear()
boxes.clear()

# гард: незакрытая закачка блокирует и open_bench-путь не ломается
# эталонный с плохим именем → сообщение, не стартуем
comm = {p["id"]: p for p in m.bench_presets(tools, t)}["community"]
res = ctrl.run_bench(comm, dlg, row, "bad name")
check("плохое имя отправителя → старт отменён", res is False and ctrl._bench is None)

# промпт остановки движка: «Нет» → не запускаем и НЕ останавливаем движок
answers.clear(); answers["default"] = False
quickp = {p["id"]: p for p in m.bench_presets(tools, t)}["quick"]
res = ctrl.run_bench(quickp, dlg, row, "")
check("движок активен + «Нет» на остановку → старт отменён", res is False and ctrl.stops == 0 and ctrl._bench is None)

# промпт остановки движка: «Да» → останавливаем, гоняем, потом предлагаем запустить обратно («да»)
answers.clear(); answers["default"] = True
ctrl._bench_window = dlg
res = ctrl.run_bench(quickp, dlg, row, "")
check("движок остановлен и прогон пошёл", res is True and ctrl.stops == 1 and ctrl._bench is not None)
until(lambda: ctrl._bench is None, 20)  # ждём финала
check("прогон завершился, работа очищена", ctrl._bench is None)
check("после прогона движок снова запущен (согласие «да»)", ctrl.starts == 1 and ctrl._active)
hist = m.load_bench_history().get(MODEL.name, [])
check("факт прогона записан в историю", hist and hist[0]["preset"] == "quick" and hist[0]["ok"])
check("уведомление об успехе с длительностью", any("bench" in x[0].lower() or t["bench_action"] in x[0] for x in ctrl.notices))

# отмена длинного прогона
answers.clear(); answers["default"] = True
ctrl.notices.clear()
dlg2 = m.BenchDialog(ctrl.cfg, t, QIcon(), ctrl, row_slow)
ctrl._bench_window = dlg2
res = ctrl.run_bench(quickp, dlg2, row_slow, "")
check("длинный прогон стартовал", res is True and ctrl._bench is not None)
until(lambda: len(dlg2.log_view.toPlainText()) > 0, 10)
pump(0.2)
check("живой лог из stderr виден в окне", "tick" in dlg2.log_view.toPlainText())
ctrl.cancel_bench()
until(lambda: ctrl._bench is None, 20)
check("после отмены прогон сброшен", ctrl._bench is None)
hist_slow = m.load_bench_history().get(SLOW.name, [])
check("отмена записана как stopped (ok=False, cancelled=True)",
      hist_slow and hist_slow[0].get("cancelled") is True and hist_slow[0]["ok"] is False)

# --hardware не трогает движок (needs_engine=False) → промпта остановки нет
answers.clear(); answers["default"] = False  # если б спросил «нет» → вернул False
ctrl._active = True
ctrl.stops = 0
hw = {p["id"]: p for p in m.bench_presets(tools, t)}["hardware"]
dlg3 = m.BenchDialog(ctrl.cfg, t, QIcon(), ctrl, row)
ctrl._bench_window = dlg3
res = ctrl.run_bench(hw, dlg3, row, "")
until(lambda: ctrl._bench is None, 15)
check("только железо: движок не останавливался", res is True and ctrl.stops == 0)
check("результат --hardware (текст) попал в окно",
      "fake-cpu" in dlg3.result_view.toHtml() or "fake-cpu" in dlg3.result_view.toPlainText())

# прогон, который завершился кодом != 0 (community refuse)
os.environ["FAKE_COMMUNITY_FAIL"] = "1"
answers.clear(); answers["default"] = True
comm = {p["id"]: p for p in m.bench_presets(tools, t)}["community"]
dlg4 = m.BenchDialog(ctrl.cfg, t, QIcon(), ctrl, row)
ctrl._bench_window = dlg4
res = ctrl.run_bench(comm, dlg4, row, "ivan")
until(lambda: ctrl._bench is None, 20)
hist4 = m.load_bench_history().get(MODEL.name, [])
check("сбойный прогон: ok=False в истории", hist4 and hist4[0]["ok"] is False)
del os.environ["FAKE_COMMUNITY_FAIL"]

# ---------- 4. окно: режимы, строка истории, подхват ----------
dlg = m.BenchDialog(ctrl.cfg, t, QIcon(), ctrl, row)
radios = {pid: rb for pid, rb in dlg._mode_buttons.items()}
check("пять режимов в окне", len(radios) == 5)
check("имя модели в заголовке окна", MODEL.name in dlg.windowTitle())
radios["community"].setChecked(True)
app.processEvents()
check("для эталонного показывается поле отправителя", not dlg.community_row.isHidden())
radios["quick"].setChecked(True)
app.processEvents()
check("для быстрого поле отправителя скрыто", dlg.community_row.isHidden())
check("оценка «в прошлый раз» показана после истории", t["bench_est_last"].format(dur="7:12") in dlg.bench_desc_lbl.text())
# редактируемые параметры: под полем постоянно видна собранная команда, правка меняет её
check("команда показывает бинарник движка и флаги пресета",
      str(BIN / "basalt-bench") in dlg.cmd_lbl.text() and "-p" in dlg.cmd_lbl.text()
      and "16384" in dlg.cmd_lbl.text() and "--model" in dlg.cmd_lbl.text())
dlg.args_edit.setText("-p 32768 -t prose --greedy")
app.processEvents()
check("правка параметров меняет команду на живую",
      "32768" in dlg.cmd_lbl.text() and "16384" not in dlg.cmd_lbl.text()
      and "--greedy" in dlg.cmd_lbl.text() and "--model" in dlg.cmd_lbl.text())
dlg._mode_buttons["probe"].setChecked(True)
app.processEvents()
check("проба: команда с basalt-probe, без --print-command",
      str(BIN / "basalt-probe") in dlg.cmd_lbl.text() and "--print-command" not in dlg.cmd_lbl.text())
dlg._mode_buttons["community"].setChecked(True)
app.processEvents()
check("эталонный: поле параметров заблокировано (утилита строга к флагам)", not dlg.args_edit.isEnabled())
dlg._mode_buttons["quick"].setChecked(True)
app.processEvents()
check("возврат на быстрый: поле снова активно и предзаполнено", dlg.args_edit.isEnabled()
      and "16384" in dlg.args_edit.text())

# одна кнопка-трансформер: нет отдельной «Остановить», кнопка меняет текст при прогоне
check("отдельной кнопки «Остановить» больше нет", not hasattr(dlg, "stop_btn"))
check("в покое кнопка называется «Выполнить»", dlg.run_btn.text() == t["bench_run"])
check("история: 5 колонок, «Состояние» убрано, добавлена «Модель»",
      dlg.history_table.columnCount() == 5 and dlg.history_table.horizontalHeaderItem(1).text() == t["bench_h_model"])

check("вкладка истории заполнена прогонами этой модели",
      dlg.history_table.rowCount() >= len(m.load_bench_history().get(MODEL.name, [])) >= 1)
dlg.history_table.setCurrentCell(0, 0)
app.processEvents()
check("выбор строки истории открывает её результат", dlg.tabs.currentIndex() == dlg.tab_results)
check("выбранная строка истории включает кнопку «Удалить»", dlg.hist_delete_btn.isEnabled())

# удаление прогона: запись уходит из истории, папка результата (внутри CONFIG_DIR/bench) стирается;
# чужая папка (вне bench-корня) не трогается.
DELMODEL = "DelTest.basalt"
run_ok = m.CONFIG_DIR / "bench" / "20260101-000000"
run_ok.mkdir(parents=True, exist_ok=True)
(run_ok / "result.txt").write_text('{"decode_tps": 1.0}')
outbound = WORK / "outside"
outbound.mkdir()
(outbound / "keep.txt").write_text("keep")
m.record_bench_run(DELMODEL, {"preset": "quick", "preset_label": "q", "model": DELMODEL,
                              "when": "2026-01-01 00:00", "dur": 5, "ok": True, "cancelled": False,
                              "code": 0, "run_dir": str(run_ok)})
m.record_bench_run(DELMODEL, {"preset": "quick", "preset_label": "q", "model": DELMODEL,
                              "when": "2026-01-02 00:00", "dur": 6, "ok": True, "cancelled": False,
                              "code": 0, "run_dir": str(outbound)})
check("перед удалением: 2 записи, папки созданы",
      len(m.load_bench_history().get(DELMODEL, [])) == 2 and run_ok.is_dir())
m.delete_bench_run(DELMODEL, str(run_ok))
check("после удаления: запись снята из истории",
      all(r.get("run_dir") != str(run_ok) for r in m.load_bench_history().get(DELMODEL, [])))
check("папка прогона внутри CONFIG_DIR/bench удалена", not run_ok.exists())
check("папка вне bench-корня НЕ удалена", outbound.is_dir() and (outbound / "keep.txt").is_file())

# ---------- 5. строка «Последний бенчмарк…» в обзоре окна моделей ----------
m.scan_local_and_remote_models = lambda md, owner=None: {
    "local": [{
        "name": MODEL.name, "path": MODEL, "meta_path": None, "repo": "jesdga/X", "status": "up_to_date",
        "has_update": False, "local_size": MODEL.stat().st_size, "remote_size": MODEL.stat().st_size,
        "etag": "E", "remote_oid": "E", "mtime": "2026-12-08", "download_url": "",
    }],
    "remote_only": [], "catalog": {}, "hf_error": "",
}
m.load_engine_model_registry = lambda cfg, sudo_fn: []


class CtrlLite:
    def _refresh_loaded_models(self):
        pass

    def __init__(self2):
        self2.app = app; self2.t = t; self2.service = "basalt"; self2.cfg = {"hf_owner": "jesdga"}
        self2.models_window = None; self2._transfers = {}

    def notify(self2, *a, **k):
        pass

    def _sudo_noninteractive(self2, args, body=None):
        import subprocess
        return subprocess.CompletedProcess(["sudo"], 1, "", "")

    def attach_models_dialog(self2, d):
        self2.models_window = d

    def detach_models_dialog(self2, d):
        if self2.models_window is d:
            self2.models_window = None


lite = CtrlLite()
mdlg = m.ModelsManagerDialog(None, "jesdga", "basalt", t, QIcon(), lite, {"models_dir": str(WORK)})
mdlg.show()
mdlg.start_initial_load()
loop = QEventLoop()
mdlg.data_ready.connect(lambda p: loop.quit())
QTimer.singleShot(8000, loop.quit)
loop.exec()
names = [mdlg.table.item(i, 0).text() for i in range(mdlg.table.rowCount())]
mdlg.table.selectRow(names.index(MODEL.name))
mdlg.on_row_selected()
pump(0.2)
ov = mdlg.params_view.document().toPlainText()
hist_model = m.load_bench_history().get(MODEL.name, [])
last_dur = m.format_bench_elapsed(int(hist_model[0]["dur"])) if hist_model else ""
check("обзор показывает строку «Последний бенчмарк…» с последней длительностью",
      t["bench_last_run"].split("{")[0].strip() in ov and last_dur in ov)
check("кнопка бенчмарка активна для установленной модели", mdlg.bench_btn.isEnabled())
mdlg.close()
pump(0.3)

fails = [n for n, ok in checks if not ok]
print(f"\nИТОГ: {'ALL OK' if not fails else str(len(fails)) + ' FAIL: ' + '; '.join(fails)}")
sys.stdout.flush()
os._exit(1 if fails else 0)
