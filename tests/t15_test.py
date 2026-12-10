"""t15: панель «Параметры модели» — парсер BASALTMF, секция meta, gguf_summary, рекомендации,
и трёхвкладочное представление (обзор / файл и секции / метаданные с фильтром)."""
import json
import os
import struct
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
from PyQt6.QtCore import QObject, QTimer, QEventLoop, QEvent, QPointF, Qt, pyqtSignal
from PyQt6.QtGui import QIcon, QMouseEvent
from PyQt6.QtWidgets import QApplication


m.save_config = lambda cfg: None
m._save_window_size = lambda *a: None
app = QApplication(sys.argv)
m.set_language('ru', {'locales_dir': str(ROOT / 'locales')})
import json as _j; _EN = _j.load(open(str(ROOT / 'tests' / 'legacy_en.json')))
t = {k: m.tr(v) for k, v in _EN.items()}

checks = []


def check(name, ok):
    checks.append((name, ok))
    print(("OK " if ok else "FAIL ") + name)


# ---------- синтетический .basalt ----------
GGUF_KV = {
    "general.architecture": "qwen4test",
    "general.name": "Qwen4-Test",
    "general.sampling.temp": 1.0,
    "general.sampling.top_k": 20,
    "qwen4test.block_count": 40,
    "qwen4test.context_length": 262144,
    "qwen4test.embedding_length": 2048,
    "qwen4test.attention.head_count": 16,
    "qwen4test.attention.head_count_kv": 2,
    "qwen4test.attention.key_length": 256,
    "qwen4test.expert_count": 256,
    "qwen4test.expert_used_count": 8,
    "qwen4test.ple.layer_multipliers": [9000000000000000001, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
    "tokenizer.ggml.tokens": ["a"] * 100,
}
META_JSON = json.dumps({
    "format": "basalt", "version": 2, "name": "Qwen4-Test",
    "sources": [{"path": "x.safetensors"}],
    "gguf_kv": GGUF_KV,
    "license": {"name": "Apache 2.0", "text": "…" * 50},
    "tensors": {"w": {"type": "NVFP4"}},
}, ensure_ascii=False).encode("utf-8")

SEC = [(b"meta", 65536, len(META_JSON)), (b"weights", 1 << 20, 10), (b"vision/mmproj", 2 << 20, 5)]
END = (2 << 20) + 5


def build_fake_basalt(path: Path) -> None:
    head = bytearray(65536)
    head[0:8] = b"BASALTMF"
    struct.pack_into("<II", head, 8, 2, len(SEC))
    struct.pack_into("<Q", head, 16, END)
    for i, (name, off, size) in enumerate(SEC):
        base = 64 + i * 128
        head[base:base + 64] = name + b"\0" * (64 - len(name))
        struct.pack_into("<QQ", head, base + 64, off, size)
        head[base + 80:base + 112] = bytes(range(32))
    data = bytearray(head)
    data.extend(META_JSON)
    while len(data) < END:
        data.extend(b"\0" * 4096)
    path.write_bytes(bytes(data))


WORK = Path(tempfile.mkdtemp(prefix='t15-'))
mdir = WORK / "models"
mdir.mkdir()
fake = mdir / "Qwen4-Test-NVFP4.basalt"
build_fake_basalt(fake)

# ---------- 1. заголовок и meta ----------
hdr = m.inspect_basalt_header(fake)
check('BASALTMF распознан (v2, 3 секции)', hdr.get("version") == 2 and len(hdr.get("sections") or []) == 3)
secs = {s["name"]: s for s in hdr["sections"]}
check('секции прочитаны с размерами',
      secs["meta"]["size"] == len(META_JSON) and secs["weights"]["size"] == 10
      and secs["vision/mmproj"]["offset"] == 2 << 20)
bad = WORK / "not-a-pack.basalt"
bad.write_bytes(b"GGUF" + b"\0" * 1000)
check('чужой файл → пустой dict', m.inspect_basalt_header(bad) == {})

pm = m.read_basalt_pack_meta(fake)
check('meta: имя, лицензия, gguf_kv, vision',
      pm.get("pack_name") == "Qwen4-Test" and pm.get("license") == "Apache 2.0"
      and pm.get("has_vision") is True and pm.get("gguf_kv", {}).get("general.architecture") == "qwen4test")
check('meta: не-паки дают {}', m.read_basalt_pack_meta(bad) == {})

summ = m.gguf_summary(pm)
check('gguf_summary: слои/heads/kv/experts из attention.*',
      summ["block_count"] == 40 and summ["n_head"] == 16 and summ["n_kv"] == 2
      and summ["head_dim"] == 256 and summ["experts"] == 256 and summ["expert_used"] == 8
      and summ["context"] == 262144 and summ["kv_layers"] == 40)
check('оценка KV: 2*слои*kv*head_dim', m.estimate_kv_per_token(summ) == 2 * 40 * 2 * 256)

HW_BW = {"gpus": [{"name": "RTX 5090", "vram": 32 * 1024**3, "cc": "12.0"}],
         "ram_total": 64 * 1024**3, "ram_avail": 60 * 1024**3, "cpus": 16}
HW_BW_SMALL = {"gpus": [{"name": "RTX 5070 Ti", "vram": 16 * 1024**3, "cc": "12.0"}],
               "ram_total": 64 * 1024**3, "ram_avail": 40 * 1024**3, "cpus": 16}
HW_NOGPU = {"gpus": [], "ram_total": 64 * 1024**3, "ram_avail": 60 * 1024**3, "cpus": 16}
HW_OLD = {"gpus": [{"name": "RTX 3090", "vram": 24 * 1024**3, "cc": "8.6"}],
          "ram_total": 64 * 1024**3, "ram_avail": 60 * 1024**3, "cpus": 16}
ENTRY_MOE = {"id": "Qwen4-Test", "type": "moe", "maxContext": 1048576, "maxGpus": 1,
             "input": ["text", "image"], "expertsInRam": True,
             "pack": "https://huggingface.co/jesdga/Qwen4-Test-Basalt"}

# Новая логика: только факты, без предсказаний «влезет/не влезет».
SUMM_DENSE = dict(summ)
SUMM_DENSE["experts"] = 0
SUMM_DENSE["expert_used"] = 0
FIT_KEYS = [t["rec_fits_vram"], t["rec_moe_ram"], t["rec_ram_only"], t["rec_ram_tight"]]

a = m.build_model_advice(t, 50 * 1024**3, summ, pm, HW_BW, ENTRY_MOE)
check('MoE на Blackwell → факты про экспертов + KV, без приговоров',
      any(t['rec_moe_facts'].split('{')[0] in x for x in a)
      and any(t['rec_kv_note'].split('{')[0] in x for x in a)
      and '256' in " ".join(a) and '8' in " ".join(a))
check('MoE сверх «VRAM» → НЕТ ни одного предсказателя fit',
      not any(any(fk in x for fk in FIT_KEYS) for x in a))
# Огромный MoE на маленьком железе НЕ должен называться «тесно/возьмите легче».
a_big = m.build_model_advice(t, 120 * 1024**3, summ, pm, HW_BW_SMALL, ENTRY_MOE)
check('гигантский MoE на малом железе → те же факты, без «впритык»',
      any(t['rec_moe_facts'].split('{')[0] in x for x in a_big)
      and not any(any(fk in x for fk in FIT_KEYS) for x in a_big))
# Dense — факт «весь объём в памяти», тоже без fit-приговоров.
a_d = m.build_model_advice(t, 24 * 1024**3, SUMM_DENSE, pm, HW_BW, {})
check('dense → факт про весь объём весов, без fit-приговоров',
      any(t['rec_dense_facts'].split('{')[0] in x for x in a_d)
      and not any(any(fk in x for fk in FIT_KEYS) for x in a_d))
a = m.build_model_advice(t, 50 * 1024**3, summ, pm, HW_NOGPU, ENTRY_MOE)
check('без GPU → совет только про отсутствие GPU', a == [t['rec_no_gpu']])
check('лимиты движка не дублируются в советах',
      not any(m.engine_entry_notes(t, ENTRY_MOE)[0] in x for x in a))
a = m.build_model_advice(t, 5 * 1024**3, summ, pm, HW_OLD, ENTRY_MOE)
check('не-Blackwell → предупреждение про sm', any(t['rec_gpu_not_blackwell'].split('{')[0] in x for x in a))

check('лимиты движка одной строкой', m.engine_entry_notes(t, ENTRY_MOE)
      and '1 048 576' in m.engine_entry_notes(t, ENTRY_MOE)[0])
check('пустой реестр → никаких выдуманных лимитов', m.engine_entry_notes(t, {}) == [])
check('реестр: совпадение по pack-URL',
      m.engine_registry_entry([ENTRY_MOE], {"repo": "jesdga/Qwen4-Test-Basalt", "name": "x.basalt"}).get("id") == "Qwen4-Test")
check('реестр: совпадение по имени файла',
      m.engine_registry_entry([ENTRY_MOE], {"repo": "", "name": "Qwen4-Test-NVFP4.basalt"}).get("id") == "Qwen4-Test")

real_run = m.subprocess.run


class _R:
    def __init__(self, out):
        self.stdout = out


m.subprocess.run = lambda *a, **k: _R("NVIDIA GeForce RTX 5070 Ti, 16303, 12.0\n")
hw_real = m.detect_hardware()
m.subprocess.run = real_run
check('detect_hardware: парсит nvidia-smi',
      hw_real["gpus"] and hw_real["gpus"][0]["vram"] == 16303 * 1024 * 1024
      and hw_real["gpus"][0]["cc"] == "12.0" and hw_real["ram_total"] > 0)

# ---------- 2. диалог: вкладки панели ----------
m.PARTIAL_SOURCES_PATH = WORK / "ps.json"
m.QMessageBox.information = staticmethod(lambda *a, **k: 1)
m.QMessageBox.critical = staticmethod(lambda *a, **k: 1)


def fake_scan(md, owner=None):
    return {
        "local": [{
            "name": fake.name, "path": fake, "meta_path": None, "repo": "jesdga/Qwen4-Test-Basalt",
            "status": "up_to_date", "has_update": False, "local_size": fake.stat().st_size,
            "remote_size": fake.stat().st_size, "etag": "E", "remote_oid": "E", "mtime": "2026-12-08",
            "download_url": "https://huggingface.co/jesdga/Qwen4-Test-Basalt/resolve/main/x.basalt",
        }],
        "remote_only": [{
            "name": "Catalog.basalt", "repo": "other/Catalog", "size": 700, "oid": "C1",
            "mtime": "", "download_url": "https://huggingface.co/other/Catalog/resolve/main/Catalog.basalt",
            "official": True,
        }],
        "catalog": {}, "hf_error": "",
    }


_REAL_SCAN = m.scan_local_and_remote_models
m.scan_local_and_remote_models = fake_scan
m.load_engine_model_registry = lambda cfg, sudo_fn: [ENTRY_MOE]


class Ctrl:
    def _refresh_loaded_models(self):
        pass

    def __init__(self2):
        self2.app = app
        self2.t = t
        self2.service = 'basalt'
        self2.cfg = {"hf_owner": "jesdga"}
        self2.models_window = None
        self2._transfers = {}

    def notify(self2, *a, **k):
        pass

    def _sudo_noninteractive(self2, args, body=None):
        import subprocess
        return subprocess.CompletedProcess(['sudo'], 1, '', '')

    def transfer_cancelling(self2, names=None):
        return False

    def attach_models_dialog(self2, d):
        self2.models_window = d

    def detach_models_dialog(self2, d):
        if self2.models_window is d:
            self2.models_window = None


def pump(seconds=0.2):
    t0 = time.time()
    while time.time() - t0 < seconds:
        app.processEvents()
        time.sleep(0.01)


def ptext():
    return dlg.params_view.document().toPlainText()


def names():
    return [dlg.table.item(i, 0).text() for i in range(dlg.table.rowCount())]


ctrl = Ctrl()
dlg = m.ModelsManagerDialog(None, 'jesdga', 'basalt', t, QIcon(), ctrl, {'models_dir': str(mdir)})
dlg.show()
dlg.start_initial_load()
loop = QEventLoop()
dlg.data_ready.connect(lambda p: loop.quit())
QTimer.singleShot(8000, loop.quit)
loop.exec()

check('три вкладки панели', dlg.params_tabs.count() == 3
      and dlg.params_tabs.tabText(dlg.tab_overview) == t['tab_overview'])
dlg.table.selectRow(names().index(fake.name))
dlg.on_row_selected()
check('у установленной строки все вкладки показаны',
      dlg.params_tabs.isTabVisible(dlg.tab_file) and dlg.params_tabs.isTabVisible(dlg.tab_meta))

check('обзор: ссылка на репозиторий',
      'https://huggingface.co/jesdga/Qwen4-Test-Basalt' in dlg.params_view.toHtml())
# ждём метаданные из фонового потока
t0 = time.time()
while time.time() - t0 < 20 and t['info_meta_loading'] in ptext():
    pump(0.1)
pump(0.2)
check('обзор: имя пака и значки MoE/vision', 'Qwen4-Test' in ptext()
      and t['ov_badge_moe'] in ptext() and t['ov_badge_vision'] in ptext())
check('обзор: архитектура и слои из gguf_kv', summ['arch'] in ptext() and f"{t['ov_layers']} 40" in ptext())
check('обзор: лимиты движка', '1 048 576' in ptext())
check('обзор: железо одной строкой', t['info_hw_title'] in ptext() and 'RTX' in ptext())
check('обзор: рекомендации списком, без горизонтальной прокрутки',
      t['info_rec_title'] in ptext()
      and dlg.params_view.horizontalScrollBar().maximum() == 0)
check('обзор: нет моноширинной простыни (обычный шрифт)',
      dlg.params_view.font().family().lower() != 'monospace')

# ---------- 3. вкладка «Секции»: только секции ----------
dlg.params_tabs.setCurrentWidget(dlg.file_tab)
pump(0.1)
check('вкладка называется просто «Секции»',
      dlg.params_tabs.tabText(dlg.tab_file) == t['info_sections'])
ZWSP = chr(0x200B)
check('обзор: полный путь и размер на диске, без невидимых символов',
      ZWSP not in ptext() and str(fake) in ptext()
      and m.format_bytes(fake.stat().st_size, t) in ptext())
check('обзор: «Размер на диске» над «HF размером»',
      ptext().find(t['meta_local_size']) < ptext().find(t['meta_hf_size']))
check('вкладка файла: больше не дублирует путь', str(fake) not in
      dlg.sections_caption.text() + " ".join(
          dlg.sections_table.item(i, j).text() or ""
          for i in range(dlg.sections_table.rowCount()) for j in range(3)))
order = [dlg.sections_table.item(i, 0).text() for i in range(dlg.sections_table.rowCount())]
check('секции: все три, по размеру по убыванию', order == ["meta", "weights", "vision/mmproj"])
check('секции: колонка доли заполнена', dlg.sections_table.item(0, 2).text().endswith('%'))
check('секции: подпись с числом и размером',
      str(len(SEC)) in dlg.sections_caption.text() and t['info_sections'] in dlg.sections_caption.text())
dlg.sections_table.horizontalHeader().sectionClicked.emit(0)
pump(0.1)
check('секции: клик по заголовку сортирует по имени',
      [dlg.sections_table.item(i, 0).text() for i in range(3)] == ["meta", "vision/mmproj", "weights"])
check('таблица секций без горизонтальной прокрутки',
      dlg.sections_table.horizontalScrollBar().maximum() == 0)

class _FakeShaThread15:
    def start(self):
        pass


_orig_sw15 = m.start_worker


_pending15: list = []


def _sync_start_worker15(worker, parent, connections=None, quit_on="done", start=True):
    for _sig, _slot in (connections or {}).items():
        getattr(worker, _sig).connect(_slot)
    _pending15.append(worker)
    return _FakeShaThread15()


m.start_worker = _sync_start_worker15
try:
    dlg.compute_selected_sha256()
finally:
    m.start_worker = _orig_sw15
for _w15p in _pending15:
    _w15p.run()
sha_expected = m.compute_file_sha256(fake)
check('SHA-256 попадает в обзор (секция файла удалена)',
      t['sha_value'] in ptext() and sha_expected.lower() in ptext().lower())

# ---------- SHA-проверка: воркер, отмена, отображение прогресса ----------
_w15 = m.ShasumWorker(fake, fake.name)
_progs15: list = []
_fin15: list = []
_w15.progress.connect(lambda _n, pct, done: _progs15.append((pct, done)))
_w15.finished.connect(lambda _n, ok, digest: _fin15.append((ok, digest)))
_w15.run()
check('SHA-воркер: digest совпадает, прогресс доходит до 100%',
      bool(_fin15) and _fin15[0][0] is True and _fin15[0][1] == sha_expected
      and bool(_progs15) and _progs15[-1][0] == 100.0 and _progs15[-1][1] == fake.stat().st_size)
_w15c = m.ShasumWorker(fake, fake.name)
_fin15c: list = []
_w15c.finished.connect(lambda _n, ok, digest: _fin15c.append((ok, digest)))
_w15c._cancelled = True
_w15c.run()
check('SHA-воркер после отмены — ok=False без digest (тихо)', bool(_fin15c) and _fin15c[0] == (False, ""))

captured15: list = []
m.start_worker = lambda worker, parent, connections=None, quit_on="done", start=True: (
    captured15.append(worker), _FakeShaThread15()
)[1]
try:
    dlg.compute_selected_sha256()
    _job15 = dlg._sha_active.get(fake.name)
    check('SHA-проверка идёт — кнопка становится «Отменить проверку»',
          dlg.sha_btn.text() == m.tr("Cancel verification") and _job15 is not None)
    idx15 = names().index(fake.name)
    _st15 = dlg.table.item(idx15, 3)
    check('статус-ячейка показывает процент проверки', _st15 is not None and _st15.text().endswith("%"))
    dlg.compute_selected_sha256()
    check('второй клик — отмена: worker.cancel(), кнопка блокируется',
          bool(captured15) and captured15[0]._cancelled
          and _job15 is not None and _job15.get("cancelling") and not dlg.sha_btn.isEnabled())
finally:
    m.start_worker = _orig_sw15
    dlg._sha_active = {}
    dlg._apply_model_action_state()
check('обзор: путь — ссылка «открыть папку»',
      dlg.PATH_LINK_SCHEME in dlg.params_view.toHtml()
      and m.tr("Click to open the folder") in dlg.params_view.toHtml())
_opened: list = []
_orig_open = m.QDesktopServices.openUrl
m.QDesktopServices.openUrl = lambda u: _opened.append(u.toString()) or True
dlg._on_overview_anchor(m.QUrl(dlg.PATH_LINK_SCHEME + m.quote(str(fake))))
m.QDesktopServices.openUrl = _orig_open
check('клик по пути открывает каталог модели',
      any(str(fake.parent) in u for u in _opened))

# ---------- 3b. сторонний репозиторий из metadata (чистая функция сканирования) ----------
third_repo = "klee100/DeepSeek-Test-Basalt"
third_name = fake.name
sd = WORK / "scan-third"
(sd / ".cache" / "huggingface" / "download").mkdir(parents=True, exist_ok=True)
(sd / third_name).write_bytes(b"x" * 10)
(sd / ".cache" / "huggingface" / "download" / f"{third_name}.metadata").write_text(
    f"https://huggingface.co/{third_repo}/resolve/main/{third_name}\n"
    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
    encoding="utf-8",
)
_real_fetch = m.fetch_hf_models_catalog
m.fetch_hf_models_catalog = lambda owner="jesdga": ([], {})
try:
    scan = _REAL_SCAN(sd, "jesdga")
finally:
    m.fetch_hf_models_catalog = _real_fetch
srow = [r for r in scan["local"] if r["name"] == third_name]
check('сторонний файл: репозиторий и «не найдена на HF» из metadata',
      len(srow) == 1 and srow[0]["repo"] == third_repo and srow[0]["status"] == "not_on_hf"
      and srow[0].get("official") is False)
check('сторонний файл: URL докачки из metadata',
      srow and srow[0]["download_url"] == f"https://huggingface.co/{third_repo}/resolve/main/{third_name}")

# ---------- 4. вкладка «Метаданные» ----------
dlg.params_tabs.setCurrentWidget(dlg.meta_tab)
pump(0.1)
def group_name(item):
    return item.text(0).split(" · ")[0]


groups = [group_name(dlg.meta_tree.topLevelItem(i)) for i in range(dlg.meta_tree.topLevelItemCount())]
check('метаданные: группы по префиксам', 'general' in groups and 'qwen4test.attention' in groups)
check('метаданные: по умолчанию всё свёрнуто',
      all(not dlg.meta_tree.topLevelItem(i).isExpanded()
          for i in range(dlg.meta_tree.topLevelItemCount())))
kids = {}
for i in range(dlg.meta_tree.topLevelItemCount()):
    it = dlg.meta_tree.topLevelItem(i)
    kids[group_name(it)] = {it.child(j).text(0): it.child(j).text(1) for j in range(it.childCount())}
check('метаданные: ключ без префикса и значение', kids['qwen4test.attention'].get('head_count_kv') == '2')
check('метаданные: длинный список показан размером', kids['tokenizer.ggml'].get('tokens') == '[100]')
check('метаданные: общее имя ключа — в тултипе',
      'tokenizer.ggml.tokens' in [dlg.meta_tree.topLevelItem(i).child(j).toolTip(0)
                                 for i in range(dlg.meta_tree.topLevelItemCount())
                                 for j in range(dlg.meta_tree.topLevelItem(i).childCount())])


def visible_children():
    out = []
    for i in range(dlg.meta_tree.topLevelItemCount()):
        it = dlg.meta_tree.topLevelItem(i)
        for j in range(it.childCount()):
            if not it.child(j).isHidden():
                out.append(it.child(j).text(0))
    return out


all_rows = len(visible_children())
dlg.meta_filter.setText("head_count")
pump(0.1)
vis = visible_children()
check('фильтр оставляет только подходящие ключи',
      0 < len(vis) < all_rows and all('head_count' in v for v in vis))
dlg.meta_filter.setText("")
pump(0.1)
check('пустой фильтр возвращает все ключи', len(visible_children()) == all_rows)
check('дерево метаданных без горизонтальной прокрутки',
      dlg.meta_tree.horizontalScrollBar().maximum() == 0)

# ---------- 5. кэш, чужая строка, закрытие ----------
dlg.table.clearSelection()
pump(0.1)
dlg.table.selectRow(names().index(fake.name))
dlg.on_row_selected()
pump(0.1)
check('повторный выбор — из кэша, без «читаём…»', t['info_meta_loading'] not in ptext())

dlg.table.selectRow(names().index("Catalog.basalt"))
dlg.on_row_selected()
pump(0.1)
check('для строки каталога деталей нет — только обзор',
      not dlg.params_tabs.isTabVisible(dlg.tab_file) and not dlg.params_tabs.isTabVisible(dlg.tab_meta)
      and 'other/Catalog' in dlg.params_view.toHtml())

dlg.table.selectRow(names().index(fake.name))
dlg.on_row_selected()
dlg._meta_cache.clear()
dlg.table.clearSelection()
dlg.table.selectRow(names().index(fake.name))
dlg.on_row_selected()
dlg.close()
pump(0.5)
check('закрытие посреди чтения метаданных не роняет приложение', True)

# ---------- 6. контекстное меню — все команды строки ----------
dlg2 = m.ModelsManagerDialog(None, 'jesdga', 'basalt', t, QIcon(), Ctrl(), {'models_dir': str(mdir)})
dlg2.show()
dlg2.start_initial_load()
_l = QEventLoop()
dlg2.data_ready.connect(lambda p: _l.quit())
QTimer.singleShot(8000, _l.quit)
_l.exec()


def menu_labels(d, name):
    d.table.selectRow(names().index(name))
    captured: dict = {}

    def _exec(self_m, _pos):
        captured["a"] = [a.text() for a in self_m.actions()]
        captured["e"] = [a.isEnabled() for a in self_m.actions()]

    orig_exec = m.QMenu.exec
    m.QMenu.exec = _exec
    try:
        d._show_table_menu(dlg2.table.viewport().rect().center())
    finally:
        m.QMenu.exec = orig_exec
    return captured


dlg2.table.selectRow(0)
dlg2.table.clearSelection()
cap = menu_labels(dlg2, fake.name)
L = cap.get("a", [])
E = dict(zip(L, cap.get("e", [])))
check('меню установленной: движок/удалить/SHA/конфиг/бенчмарк',
      m.tr("Load into Engine") in L and m.tr("Delete Selected") in L and m.tr("Compute SHA-256") in L
      and m.tr("Edit Config") in L and m.tr("Benchmark") in L)
check('меню установленной: «в движок» и «удалить» активны, «Обновить» выключен (актуальна)',
      E.get(m.tr("Load into Engine")) is True and E.get(m.tr("Delete Selected")) is True
      and E.get(m.tr("Update Selected")) is False)
cap2 = menu_labels(dlg2, "Catalog.basalt")
L2 = cap2.get("a", [])
E2 = dict(zip(L2, cap2.get("e", [])))
check('меню каталога: «Скачать» активно, пунктов движка/SHA/удалить нет',
      E2.get(m.tr("Download Model")) is True
      and m.tr("Load into Engine") not in L2 and m.tr("Compute SHA-256") not in L2
      and m.tr("Delete Selected") not in L2)
dlg2.close()
pump(0.3)

# ---------- «Проверка моделей» в конфиге движка + живая валидация и подсветка JSON ----------
_d15 = Path(tempfile.mkdtemp(prefix="t15-cfgd-"))
_md15 = _d15 / "models"
_md15.mkdir()
(_md15 / "Fresh.basalt").write_bytes(b"z" * 10)
(_md15 / "Real.basalt").write_bytes(b"y" * 10)
_eng15 = _d15 / "cfg.json"
_eng15.write_text(_j.dumps({"version": 2, "models": [
    {"alias": "gone", "model": str(_d15 / "Gone.basalt"), "kv": "fp8"},
    {"alias": "keep", "model": str(_md15 / "Real.basalt"), "kv": "fp8"},
]}), encoding="utf-8")
_asks15: list = []
_orig_ask15 = m.ask_question
_infos15: list = []
_orig_info15 = m.QMessageBox.information
_warns15: list = []
_orig_warn15 = m.QMessageBox.warning
m.ask_question = lambda *a, **k: _asks15.append(
    (str(a[1]) if len(a) > 1 else "", str(a[2]) if len(a) > 2 else "")) or True
m.QMessageBox.information = staticmethod(lambda *a, **k: _infos15.append(str(a[2]) if len(a) > 2 else ""))
m.QMessageBox.warning = staticmethod(lambda *a, **k: _warns15.append(str(a[2]) if len(a) > 2 else ""))
try:
    dlg_cfg = m.EngineConfigDialog(_eng15, _eng15.read_text(encoding="utf-8"), t, QIcon(), None, None,
                                   models_dir=_md15, hardware={})
    pump(0.3)
    _q_txt = m.tr(
        "Found {missing} model file(s) not in the config and {stale} config entries whose files no longer exist. Apply the changes in the editor?"
    ).format(missing=1, stale=1)
    check('открыли конфиг: автовпрос «1 вне конфигурации, 1 осела» с заголовком «Проверка моделей»',
          _asks15 == [(m.tr("Check Models"), _q_txt)])
    _txt = dlg_cfg.editor.toPlainText()
    check('согласие: недостающая модель добавлена в текст', "Fresh.basalt" in _txt)
    check('осевшая запись (файла нет) убрана, живая запись цела',
          "Gone.basalt" not in _txt and "Real.basalt" in _txt)
    _infos15.clear()
    dlg_cfg._check_models(True)
    check('повторная сверка совпала → info «уже соответствует»',
          any(m.tr("The config already matches the models directory.") in x for x in _infos15))
    check('кнопка переименована в «Проверка моделей»', dlg_cfg.missing_btn.text() == m.tr("Check Models"))

    dlg_cfg.editor.setPlainText("{ broken")
    pump(0.6)
    _v = dlg_cfg.json_status_lbl.text()
    _v_prefix = m.tr("Invalid JSON at line {line}, column {col}: {reason}").split("{")[0].strip()
    check('битый JSON — живой статус под редактором (строка/столбец)',
          dlg_cfg.json_status_lbl.isVisibleTo(dlg_cfg) and _v_prefix in _v and "1" in _v)
    _warns15.clear()
    dlg_cfg._check_models(True)
    check('битый редактор + «Проверка моделей» → warning «сначала почините»', len(_warns15) == 1)
    dlg_cfg.editor.setPlainText('{"k": 1, "b": true}')
    pump(0.6)
    check('валидный JSON — статус-строка скрыта', not dlg_cfg.json_status_lbl.isVisibleTo(dlg_cfg))
    dlg_cfg.show()
    pump(0.2)
    _lay = dlg_cfg.editor.document().findBlockByNumber(0).layout()
    _fm = {r.start: (r.length, r.format.foreground().color().name()) for r in (_lay.formats() if _lay else [])}
    check('подсветка JSON: ключ «k» подкрашен', _fm.get(1, (0, ""))[1] in {"#0451a5", "#9cdcfe"})
    check('подсветка JSON: число подкрашено', _fm.get(6, (0, ""))[1] in {"#098658", "#b5cea8"})
    check('подсветка JSON: literal «true» подкрашен', _fm.get(14, (0, ""))[1] in {"#0000ff", "#569cd6"})
    _w1 = dlg_cfg.editor.line_number_width()
    dlg_cfg.editor.setPlainText("x\n" * 250)
    pump(0.2)
    check('нумерация строк: колонка номеров растёт с числом строк',
          dlg_cfg.editor.line_number_width() > _w1
          and dlg_cfg.editor.viewportMargins().left() == dlg_cfg.editor.line_number_width())

    # ---------- панель ключей запуска ----------
    _help_sample15 = """\
/opt/basalt/bin/basalt --help
basalt serve --config FILE [--python PY] [server args...]
    runs the Python server (serve/) over this binary.
basalt --version
    prints the engine version

  --model FILE         the .basalt model file (required): the dense weights, experts, source tensors
                       (embedding, PLE table, native projections, head), draft layer and 8-bit
                       hyper-connection copies all come from it; the expert profile from
                       --expert-profile, else data/profiles
  --kv fp16|int8       KV storage: int8 codes + fp16 scale per 64 values, half the VRAM; default fp16
  --kv nvfp4           4-bit K/V: E2M1 codes + an E4M3 scale per 16 values
  --greedy             argmax (the default)
  --stop-eos           stop when the model emits an end-of-turn token
  --eos-ids LIST       the end-of-turn token ids for --stop-eos (default the pack's); implies it
  --top-k N --top-p F --temperature F
  --yarn-ext-factor F --yarn-attn-factor F --yarn-beta-fast F --yarn-beta-slow F
                       YaRN's knobs; defaults: -1 (auto: 1 for yarn), 1, 32, 1
  --expert-profile-save P  --serve: save what the adaptive tier learned (the experts in
                           VRAM, then the routing counted since the start) as a profile at P
  --vram-elastic       --serve (opt-in): the expert cache in segments (default 512)
  --profile            GPU stage times of the decode windows (serve path)
  --control-vector-layer-range A B  the layers it follows (inclusive; default 1 .. the last)
"""
    _parsed15 = m.parse_engine_cli_help(_help_sample15)
    _kd15 = {k: v for k, v in _parsed15}
    check('парсер: ключ без --, описание собрано из строк-продолжений',
          _kd15.get("model", "").startswith("the .basalt model file (required)")
          and "else data/profiles" in _kd15.get("model", ""))
    check('парсер: сгруппированные флаги — отдельные ключи с общим описанием блока',
          _kd15.get("top-k") == "" and _kd15.get("top-p") == "" and _kd15.get("temperature") == ""
          and "YaRN" in _kd15.get("yarn-ext-factor", "") and _kd15.get("yarn-ext-factor") == _kd15.get("yarn-beta-slow"))
    check('парсер: плейсхолдеры отсеяны, «--serve:» в описании — не флаг, прозаический --serve не стал ключом',
          _kd15.get("greedy") == "argmax (the default)"
          and _kd15.get("expert-profile-save", "").startswith("--serve:")
          and _kd15.get("vram-elastic", "").startswith("--serve (opt-in)")
          and "serve" not in _kd15)
    check('парсер: повторяющийся ключ слит (kv), «--stop-eos» в описании сохранён',
          sum(1 for k, _ in _parsed15 if k == "kv") == 1
          and _kd15.get("kv", "").startswith("KV storage") and "nvfp4 4-bit" in _kd15.get("kv", "")
          and _kd15.get("eos-ids", "").endswith("implies it"))

    _bin15 = _d15 / "bin" / "basalt"
    _bin15.parent.mkdir(parents=True, exist_ok=True)
    _bin15.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    os.chmod(_bin15, 0o755)
    _bin15c = _d15 / "bin2" / "basalt"
    _bin15c.parent.mkdir(parents=True, exist_ok=True)
    _bin15c.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    os.chmod(_bin15c, 0o755)

    class _RunRes15:
        def __init__(self, rc, out, err):
            self.returncode = rc
            self.stdout = out
            self.stderr = err

    _orig_run15 = m.subprocess.run
    try:
        m.subprocess.run = lambda *a, **k: _RunRes15(0, "", "usage: basalt ...\n  --kv fp16  KV storage")
        check('fetch help: stdout пуст — берём stderr (реальное поведение basalt)',
              m.fetch_engine_help_text(_bin15) == "usage: basalt ...\n  --kv fp16  KV storage")
        m.subprocess.run = lambda *a, **k: _RunRes15(0, "from stdout", "noise")
        check('fetch help: stdout есть — берём stdout',
              m.fetch_engine_help_text(_bin15) == "from stdout")
        m.subprocess.run = lambda *a, **k: _RunRes15(1, "", "usage error")
        check('fetch help: ненулевой код выхода — пустая строка',
              m.fetch_engine_help_text(_bin15) == "")

        def _raise_run15(*a, **k):
            raise OSError("noexec")

        m.subprocess.run = _raise_run15
        check('fetch help: сбой запуска — пустая строка',
              m.fetch_engine_help_text(_bin15) == "")
    finally:
        m.subprocess.run = _orig_run15

    _fetch_calls15: list = []
    _orig_fetch15 = m.fetch_engine_help_text
    m.fetch_engine_help_text = lambda p: (_fetch_calls15.append(str(p)), _help_sample15)[1]
    try:
        check('без бинаря кнопка «Launch keys» выключена с тултипом',
              dlg_cfg.keys_btn.isEnabled() is False
              and dlg_cfg.keys_btn.toolTip() == m.tr("Engine help is not available"))
        dlg_keys15 = m.EngineConfigDialog(_eng15, "{}", t, QIcon(), None, None, engine_bin=_bin15)
        dlg_keys15.show()
        pump(0.2)
        check('панель скрыта по умолчанию, кнопка не отмечена',
              dlg_keys15.keys_panel.isHidden() and not dlg_keys15.keys_btn.isChecked())
        dlg_keys15.keys_btn.setChecked(True)
        pump(0.3)
        _items15 = dlg_keys15.keys_items_host.findChildren(m._CliKeyItem)
        check('включение панели запускает --help в фоне и заполняет список',
              not dlg_keys15.keys_panel.isHidden() and len(_fetch_calls15) == 1
              and len(_items15) == len(_kd15)
              and all(not it.key.startswith("--") for it in _items15))
        check('описания на месте, kv слит в один элемент',
              any(it.key == "kv" and "nvfp4" in it.desc for it in _items15)
              and sum(1 for it in _items15 if it.key == "kv") == 1)
        dlg_keys15.keys_filter.setText("yarn")
        pump(0.1)
        _vis15 = [it for it in _items15 if not it.isHidden()]
        check('фильтр сужает список', len(_vis15) == 4 and all("yarn" in it.key for it in _vis15))
        dlg_keys15.keys_filter.setText("")
        pump(0.1)
        _clip15 = QApplication.clipboard()
        _clip15.setText("sentinel")
        _it_model15 = next(it for it in _items15 if it.key == "model")
        QApplication.sendEvent(_it_model15, QMouseEvent(
            QEvent.Type.MouseButtonPress, QPointF(5, 5), QPointF(5, 5),
            Qt.MouseButton.LeftButton, Qt.MouseButton.LeftButton, Qt.KeyboardModifier.NoModifier))
        pump(0.1)
        check('клик по ключу копирует его в буфер обмена и показывает фидбек в шапке',
              _clip15.text() == "model"
              and dlg_keys15.keys_title_lbl.text() == m.tr("Copied: {key}").format(key="model"))
        dlg_keys15.keys_hide_btn.click()
        pump(0.1)
        check('✖ в шапке панели скрывает её и снимает отметку с кнопки',
              dlg_keys15.keys_panel.isHidden() and not dlg_keys15.keys_btn.isChecked())
        _fetch_calls15.clear()
        dlg_keys15b = m.EngineConfigDialog(_eng15, "{}", t, QIcon(), None, None, engine_bin=_bin15)
        dlg_keys15b.keys_btn.setChecked(True)
        pump(0.3)
        check('кэш по mtime бинаря: повторное открытие не перезапускает --help',
              not _fetch_calls15
              and len(dlg_keys15b.keys_items_host.findChildren(m._CliKeyItem)) == len(_kd15))
        dlg_keys15b.close()
        m.fetch_engine_help_text = lambda p: ""
        dlg_keys15c = m.EngineConfigDialog(_eng15, "{}", t, QIcon(), None, None, engine_bin=_bin15c)
        dlg_keys15c.show()
        dlg_keys15c.keys_btn.setChecked(True)
        pump(0.3)
        check('сбой получения справки — подсказка в панели вместо списка',
              dlg_keys15c.keys_hint_lbl.isVisible()
              and dlg_keys15c.keys_hint_lbl.text() == m.tr("Engine help is not available")
              and not dlg_keys15c.keys_scroll.isVisible())
        dlg_keys15c.close()
        dlg_keys15.close()
    finally:
        m.fetch_engine_help_text = _orig_fetch15

    # ---------- перевод описаний ключей по ховеру (Google Translate) ----------
    check('парсер ответа Google Translate: сегменты склеиваются в один текст',
          m.parse_google_translate_json(json.dumps(
              [[["Привет, мир", "Hello, world", None, None, 10],
                [" ещё раз", " again", None, None, 10]], None, "en"])) == "Привет, мир ещё раз")
    check('парсер: мусор, пустой список и не-список — пустая строка',
          m.parse_google_translate_json("not json") == ""
          and m.parse_google_translate_json("[]") == ""
          and m.parse_google_translate_json("{}") == ""
          and m.parse_google_translate_json("[[]]") == "")

    _tr_calls15: list = []
    _tr_fail15 = {"v": False}
    _orig_trfetch15 = m.fetch_google_translation

    def _fake_trfetch15(nam, text, lang, on_done):
        _tr_calls15.append((text, lang))
        if _tr_fail15["v"]:
            on_done(False, "")
        else:
            on_done(True, f"[{lang}] {text}")

    m.fetch_google_translation = _fake_trfetch15
    m._TRANSLATE_CACHE.clear()
    try:
        dlg_tr15 = m.EngineConfigDialog(_eng15, "{}", t, QIcon(), None, None, engine_bin=_bin15)
        dlg_tr15.show()
        dlg_tr15._populate_keys([("kv", "KV storage"), ("greedy", "argmax")])
        pump(0.1)
        _items_tr15 = dlg_tr15.keys_items_host.findChildren(m._CliKeyItem)
        _it_kv15 = next(it for it in _items_tr15 if it.key == "kv")
        _it_kv15._tr_timer.timeout.emit()
        pump(0.1)
        check('ховер по описанию ключа: пузырёк с переводом на язык интерфейса',
              dlg_tr15._tr_bubble is not None
              and dlg_tr15._tr_bubble.text() == "[ru] KV storage"
              and dlg_tr15._tr_bubble.isVisible()
              and _tr_calls15 == [("KV storage", "ru")])
        _tr_calls15.clear()
        _it_kv15._tr_timer.timeout.emit()
        pump(0.1)
        check('повторный ховер того же описания: кэш, новых запросов нет',
              not _tr_calls15 and dlg_tr15._tr_bubble.isVisible())
        _it_kv15.hover_left.emit()
        pump(0.5)
        check('уход указателя скрывает пузырёк', not dlg_tr15._tr_bubble.isVisible())
        m.set_language('en', {'locales_dir': str(ROOT / 'locales')})
        _it_kv15._tr_timer.timeout.emit()
        pump(0.1)
        check('язык en: ховер ничего не переводит (источник и так английский)',
              not _tr_calls15 and not dlg_tr15._tr_bubble.isVisible())
        m.set_language('ru', {'locales_dir': str(ROOT / 'locales')})
        _tr_calls15.clear()
        _tr_fail15["v"] = True
        _it_greedy15 = next(it for it in _items_tr15 if it.key == "greedy")
        _it_greedy15._tr_timer.timeout.emit()
        pump(0.1)
        check('сбой перевода — запрос был, но тихо и без пузырька',
              _tr_calls15 == [("argmax", "ru")]
              and (dlg_tr15._tr_bubble is None or not dlg_tr15._tr_bubble.isVisible()))
        dlg_tr15.close()
    finally:
        m.fetch_google_translation = _orig_trfetch15
        m._TRANSLATE_CACHE.clear()
        m.set_language('ru', {'locales_dir': str(ROOT / 'locales')})

    # ---------- источник перевода: Google или загруженная модель ----------
    check('парсер chat-completions: content из choices[0] с обрезкой пробелов',
          m.parse_chat_completion_json(json.dumps(
              {"choices": [{"message": {"content": "  привет \n"}}]})) == "привет"
          and m.parse_chat_completion_json("nope") == ""
          and m.parse_chat_completion_json("{}") == "")

    _msgs15 = m.build_engine_tr_messages("max-context", "KV/state capacity (default 8192)", "ru")
    check('билдер контекста: system с доменом, именем ключа и правилами терминологии; user — чистый текст',
          len(_msgs15) == 2
          and _msgs15[0]["role"] == "system" and _msgs15[0]["content"].startswith("You translate")
          and "--max-context" in _msgs15[0]["content"] and "Russian" in _msgs15[0]["content"]
          and "key-value" in _msgs15[0]["content"]
          and _msgs15[1] == {"role": "user", "content": "KV/state capacity (default 8192)"}
          and "being described" not in m.build_engine_tr_messages("", "t", "ru")[0]["content"])

    class _TrReply15(QObject):
        finished = pyqtSignal()

        def __init__(self, payload: bytes):
            super().__init__()
            self._payload = payload

        def attribute(self, _attr):
            return 200

        def readAll(self):
            return self._payload

        def deleteLater(self):
            pass

    class _TrNam15(QObject):
        def __init__(self, payload: bytes):
            super().__init__()
            self.reply = _TrReply15(payload)
            self.body = b""

        def post(self, _request, body):
            self.body = bytes(body)
            return self.reply

    _nam15 = _TrNam15(json.dumps({"choices": [{"message": {"content": "ok"}}]}).encode())
    _got15: dict = {}
    m.fetch_engine_translation(
        _nam15, "http://x:8080", "k", "m1", "KV/state capacity", "ru",
        lambda ok, tr: _got15.update(ok=ok, tr=tr), key="max-context")
    _msgs_fetch15 = json.loads(_nam15.body.decode())["messages"]
    _nam15.reply.finished.emit()
    check('fetch шлёт body с messages из билдера и отдаёт перевод из choices',
          _msgs_fetch15 == m.build_engine_tr_messages("max-context", "KV/state capacity", "ru")
          and _got15 == {"ok": True, "tr": "ok"})

    _g_calls15: list = []
    _e_calls15: list = []
    _m_calls15: list = []
    _e_fail15 = {"v": False}
    _orig_g15 = m.fetch_google_translation
    _orig_e15 = m.fetch_engine_translation
    _orig_m15 = m.fetch_mymemory_translation
    m.fetch_google_translation = lambda nam, text, lang, on_done: (
        _g_calls15.append((text, lang)), on_done(True, f"[g:{lang}] {text}"))[0]
    m.fetch_mymemory_translation = lambda nam, text, lang, on_done: (
        _m_calls15.append((text, lang)), on_done(True, f"[m:{lang}] {text}"))[0]
    m.fetch_engine_translation = lambda nam, url, api_key, model_id, text, lang, on_done, key="": (
        _e_calls15.append((url, api_key, model_id, text, lang, key)),
        on_done(not _e_fail15["v"], "" if _e_fail15["v"] else f"[e:{lang}] {text}"))[0]
    m._TRANSLATE_CACHE.clear()

    def _item_enabled15(combo, idx):
        it = combo.model().item(idx)
        return it is not None and bool(it.flags() & Qt.ItemFlag.ItemIsEnabled)

    def _item_selectable15(combo, idx):
        it = combo.model().item(idx)
        return it is not None and bool(it.flags() & Qt.ItemFlag.ItemIsSelectable)

    try:
        _tcfg15 = {"key_translate_source": "google"}
        dlg_tr215 = m.EngineConfigDialog(
            _eng15, "{}", t, QIcon(), None, None, engine_bin=_bin15, cfg=_tcfg15,
            monitor_url="http://x:8080", api_key="k", loaded_models=[])
        dlg_tr215.show()
        dlg_tr215._populate_keys([("kv", "KV storage")])
        pump(0.1)
        _combo15 = dlg_tr215.translate_combo
        _it215 = dlg_tr215.keys_items_host.findChildren(m._CliKeyItem)[0]
        check('dwell — 1 с (ключ и значение)', _it215._tr_timer.interval() == 1000
              and dlg_tr215._hov_timer.interval() == 1000)
        check('без загруженной модели пункт «модель» выключен, выбор по умолчанию — Google',
              not _item_enabled15(_combo15, 2) and _combo15.currentData() == "google")
        _it215._tr_timer.timeout.emit()
        pump(0.1)
        check('ховер без модели идёт в Google-стаб', _g_calls15 == [("KV storage", "ru")])
        dlg_tr215.apply_loaded_models(["m1"])
        check('пуш загруженных моделей включает пункт «модель» (enabled + selectable — иначе кликабелен, но невыборим)',
              _item_enabled15(_combo15, 2) and _item_selectable15(_combo15, 2))
        _combo15.setCurrentIndex(2)
        check('выбор «модель» пишется в cfg', _tcfg15.get("key_translate_source") == "model")
        m._TRANSLATE_CACHE.clear()
        _g_calls15.clear()
        _it215._tr_timer.timeout.emit()
        pump(0.1)
        check('ховер с выбранной моделью идёт в chat-completions-стаб и прокидывает ключ элемента',
              _e_calls15 == [("http://x:8080", "k", "m1", "KV storage", "ru", "kv")]
              and not _g_calls15
              and dlg_tr215._tr_bubble is not None and dlg_tr215._tr_bubble.text() == "[e:ru] KV storage")
        _e_fail15["v"] = True
        _it215.hover_left.emit()
        pump(0.4)
        m._TRANSLATE_CACHE.pop(("KV storage", "ru", "model"), None)
        _e_calls15.clear()
        _g_calls15.clear()
        _it215._tr_timer.timeout.emit()
        pump(0.1)
        check('сбой модели — тихий фолбэк на Google в том же ховере',
              len(_e_calls15) == 1 and _g_calls15 == [("KV storage", "ru")]
              and dlg_tr215._tr_bubble.text() == "[g:ru] KV storage")
        m._TRANSLATE_CACHE.pop(("KV storage", "ru", "google"), None)
        _combo15.setCurrentIndex(0)
        _g_calls15.clear()
        _it215._tr_timer.timeout.emit()
        pump(0.1)
        check('смена источника перевода: ховер берёт перевод нового источника, а не кэш прежнего',
              _g_calls15 == [("KV storage", "ru")]
              and dlg_tr215._tr_bubble.text() == "[g:ru] KV storage")
        _combo15.setCurrentIndex(1)
        _g_calls15.clear()
        _m_calls15.clear()
        _it215._tr_timer.timeout.emit()
        pump(0.1)
        check('источник MyMemory: ховер идёт в mymemory-стаб',
              _m_calls15 == [("KV storage", "ru")]
              and not _g_calls15
              and dlg_tr215._tr_bubble.text() == "[m:ru] KV storage")
        _m_calls15.clear()
        _it215.hover_left.emit()
        pump(0.4)
        _it215._tr_timer.timeout.emit()
        pump(0.1)
        check('MyMemory кэширует per-source: повторный ховер без нового запроса',
              not _m_calls15
              and dlg_tr215._tr_bubble.text() == "[m:ru] KV storage")
        _defer15: list = []
        _orig_m2_15 = m.fetch_mymemory_translation
        m.fetch_mymemory_translation = lambda nam, text, lang, on_done: _defer15.append(on_done)
        m._TRANSLATE_CACHE.pop(("KV storage", "ru", "mymemory"), None)
        _it215.hover_left.emit()
        pump(0.4)
        _it215._tr_timer.timeout.emit()
        pump(0.1)
        check('курсор — ожидание, пока перевод запрашивается',
              QApplication.overrideCursor() is not None
              and QApplication.overrideCursor().shape() == Qt.CursorShape.BusyCursor)
        _defer15[0](True, "[m:ru] KV storage")
        pump(0.1)
        check('курсор — восстановлен после прихода перевода',
              QApplication.overrideCursor() is None)
        m.fetch_mymemory_translation = _orig_m2_15
        _combo15.setCurrentIndex(3)
        _g_calls15.clear()
        _e_calls15.clear()
        _it215._tr_timer.timeout.emit()
        pump(0.1)
        check('«Не переводить» в панели ключей: пузырёк не появляется, запросов нет, курсор не ставится',
              (dlg_tr215._tr_bubble is None or not dlg_tr215._tr_bubble.isVisible())
              and not _g_calls15 and not _e_calls15
              and QApplication.overrideCursor() is None)
        _combo15.setCurrentIndex(2)
        _e_fail15["v"] = False
        dlg_tr215.apply_loaded_models([])
        check('выгрузка модели при выбранной «модели» переключает выбор на Google',
              _combo15.currentData() == "google" and not _item_enabled15(_combo15, 2))
        dlg_tr215.close()
    finally:
        m.fetch_google_translation = _orig_g15
        m.fetch_engine_translation = _orig_e15
        m.fetch_mymemory_translation = _orig_m15
        m._TRANSLATE_CACHE.clear()

    # ---------- ховер по значениям в редакторе конфига (описание ключа + факты модели) ----------
    from PyQt6.QtCore import QPoint as _QP15

    _lines15 = [
        '{',
        '  "version": 2,',
        '  "models": [',
        '    {',
        '      "alias": "Qwen4-35B-A3B",',
        f'      "model": "{fake}",',
        '      "max-context": 262144,',
        '      "vision": "dynamic",',
        '      "kv": "int8"',
        '    }',
        '  ]',
        '}',
    ]
    check('хелпер _editor_hover_token: значение под ключом, курсор на ключе — (ключ, ""), литерал true — значение',
          m._editor_hover_token('      "max-context": 262144,', 26) == ("max-context", "262144")
          and m._editor_hover_token('      "kv": "int8"', 14) == ("kv", "int8")
          and m._editor_hover_token('      "vision": "dynamic"', 20) == ("vision", "dynamic")
          and m._editor_hover_token('      "kv": "int8"', 7) == ("kv", "")
          and m._editor_hover_token('      "prompt-cache": 4,', 10) == ("prompt-cache", "")
          and m._editor_hover_token('      "resident-experts": true,', 28) == ("resident-experts", "true")
          and m._editor_hover_token('  "version": 2,', 13) == ("version", "2"))
    check('хелпер _editor_entry_model: model из обрамляющей записи, за границу не лезет',
          m._editor_entry_model(_lines15, 8) == str(fake) and m._editor_entry_model(_lines15, 4) == "")

    _g_h15: list = []
    _e_h15: list = []
    _orig_g_h15 = m.fetch_google_translation
    _orig_e_h15 = m.fetch_engine_translation
    m.fetch_google_translation = lambda nam, text, lang, on_done: (
        _g_h15.append((text, lang)), on_done(True, f"[g:{lang}] {text}"))[0]
    m.fetch_engine_translation = lambda nam, url, api_key, model_id, text, lang, on_done, key="": (
        _e_h15.append((url, api_key, model_id, text, lang, key)),
        on_done(True, f"[e:{lang}] {text}"))[0]
    m._TRANSLATE_CACHE.clear()
    m._PACK_FACTS_CACHE.clear()
    m._PACK_FACTS_CACHE[str(fake)] = (0.0, {"arch": "qwen4exp", "context": 262144})
    try:
        _tcfg_h15 = {"key_translate_source": "model"}
        dlg_h15 = m.EngineConfigDialog(
            _eng15, "\n".join(_lines15), t, QIcon(), None, None, cfg=_tcfg_h15,
            monitor_url="http://x:8080", api_key="k", loaded_models=["m1"])
        dlg_h15.show()
        pump(0.2)
        check('комбо источника перевода — в нижнем ряду диалога, а не в панели ключей',
              dlg_h15.translate_combo.parent() is dlg_h15
              and not dlg_h15.keys_panel.findChildren(m.QComboBox)
              and dlg_h15.translate_combo.x() < dlg_h15.save_btn.x())
        dlg_h15._tr_hov = ("max-context", "262144", str(fake), _QP15(60, 60))
        dlg_h15._hov_timer.timeout.emit()
        pump(0.1)
        check('ховер по значению max-context (источник «модель»): пузырёк с переводом описания и контекстом модели',
              dlg_h15._tr_bubble is not None and dlg_h15._tr_bubble.isVisible()
              and dlg_h15._tr_bubble.text().startswith("[e:ru]")
              and "Контекст модели: 262144 токенов" in dlg_h15._tr_bubble.text()
              and _e_h15 == [("http://x:8080", "k", "m1", m._CONFIG_KEY_HELP["max-context"], "ru", "max-context")])
        _e_h15.clear()
        dlg_h15._hov_leave()
        pump(0.4)
        check('уход указателя из редактора скрывает пузырёк', not dlg_h15._tr_bubble.isVisible())
        m._TRANSLATE_CACHE.clear()
        dlg_h15._tr_hov = ("kv", "int8", str(fake), _QP15(60, 60))
        dlg_h15._hov_timer.timeout.emit()
        pump(0.1)
        check('ховер по kv при выбранной «модели»: запрос в chat-completions с ключом значения',
              _e_h15 == [("http://x:8080", "k", "m1", m._CONFIG_KEY_HELP["kv"], "ru", "kv")]
              and "Допустимые значения kv" in dlg_h15._tr_bubble.text()
              and "q4_0" in dlg_h15._tr_bubble.text())
        _e_h15.clear()
        m._TRANSLATE_CACHE.clear()
        dlg_h15._tr_hov = ("max-context", "262144", str(fake), _QP15(60, 60))
        m._PACK_FACTS_CACHE.pop(str(fake), None)
        dlg_h15._hov_timer.timeout.emit()
        pump(0.1)
        check('факты ещё не приехали — пузырёк без них, но перевод есть',
              "Контекст модели" not in dlg_h15._tr_bubble.text())
        m._PACK_FACTS_CACHE[str(fake)] = (0.0, {"arch": "qwen4exp", "context": 262144})
        dlg_h15._on_pack_facts({str(fake): (0.0, {"arch": "qwen4exp", "context": 262144})})
        check('факты приехали — пузырёк дописан при живом ховере',
              "Контекст модели: 262144 токенов" in dlg_h15._tr_bubble.text())
        m.set_language('en', {'locales_dir': str(ROOT / 'locales')})
        _g_h15.clear()
        _e_h15.clear()
        dlg_h15._tr_hov = ("max-context", "262144", str(fake), _QP15(60, 60))
        dlg_h15._hov_timer.timeout.emit()
        pump(0.1)
        check('язык en: ховер по значению ничего не переводит',
              not _g_h15 and not _e_h15)
        m.set_language('ru', {'locales_dir': str(ROOT / 'locales')})
        dlg_h15.translate_combo.setCurrentIndex(0)
        _g_h15.clear()
        _e_h15.clear()
        dlg_h15._tr_hov = ("vision", "dynamic", str(fake), _QP15(60, 60))
        dlg_h15._hov_timer.timeout.emit()
        pump(0.1)
        check('ховер по vision при Google-источнике: запрос в Google-стаб и факты про arch',
              _g_h15 == [(m._CONFIG_KEY_HELP["vision"], "ru")] and not _e_h15
              and dlg_h15._tr_bubble.text().startswith("[g:ru]")
              and "поддерживает vision" in dlg_h15._tr_bubble.text())
        _g_h15.clear()
        dlg_h15._tr_hov = ("resident-experts", "true", "", _QP15(60, 60))
        dlg_h15._hov_timer.timeout.emit()
        pump(0.1)
        _g_h15b = list(_g_h15)
        _g_h15.clear()
        dlg_h15._tr_hov = ("port", "8080", "", _QP15(60, 60))
        dlg_h15._hov_timer.timeout.emit()
        pump(0.1)
        check('секция engine/server: ховер по true-значению и по port — пузырёк с описанием',
              _g_h15b == [(m._CONFIG_KEY_HELP["resident-experts"], "ru")]
              and _g_h15 == [(m._CONFIG_KEY_HELP["port"], "ru")]
              and dlg_h15._tr_bubble.text().startswith("[g:ru]"))
        _g_h15.clear()
        _e_h15.clear()
        m._TRANSLATE_CACHE.clear()
        dlg_h15.translate_combo.setCurrentIndex(3)
        dlg_h15._tr_hov = ("max-context", "262144", str(fake), _QP15(60, 60))
        dlg_h15._hov_timer.timeout.emit()
        pump(0.1)
        check('«Не переводить» в редакторе конфига: перевод последним источником (Google) + факты модели',
              _g_h15 == [(m._CONFIG_KEY_HELP["max-context"], "ru")]
              and dlg_h15._tr_bubble is not None and dlg_h15._tr_bubble.isVisible()
              and dlg_h15._tr_bubble.text().startswith("[g:ru]")
              and "Контекст модели: 262144 токенов" in dlg_h15._tr_bubble.text())
        _g_h15.clear()
        m._TRANSLATE_CACHE.clear()
        dlg_h15.translate_combo.setCurrentIndex(2)
        dlg_h15._tr_hov = ("kv", "int8", str(fake), _QP15(60, 60))
        dlg_h15._hov_timer.timeout.emit()
        pump(0.1)
        check('выбор «модель» запоминается как последний не-none источник',
              _e_h15 == [("http://x:8080", "k", "m1", m._CONFIG_KEY_HELP["kv"], "ru", "kv")])
        _e_h15.clear()
        m._TRANSLATE_CACHE.clear()
        dlg_h15.translate_combo.setCurrentIndex(3)
        dlg_h15._tr_hov = ("vision", "dynamic", str(fake), _QP15(60, 60))
        dlg_h15._hov_timer.timeout.emit()
        pump(0.1)
        check('«Не переводить»: конфиг переводит последним источником (модель), в Google не уходит',
              _e_h15 == [("http://x:8080", "k", "m1", m._CONFIG_KEY_HELP["vision"], "ru", "vision")]
              and not _g_h15)
        dlg_h15.close()
    finally:
        m.fetch_google_translation = _orig_g_h15
        m.fetch_engine_translation = _orig_e_h15
        m._TRANSLATE_CACHE.clear()
        m._PACK_FACTS_CACHE.clear()
        m.set_language('ru', {'locales_dir': str(ROOT / 'locales')})

    # ---------- размер и положение окна редактора конфига ----------
    _wgeo15: list = []
    _orig_swg15 = m._save_window_geometry
    m._save_window_geometry = lambda cfg, key, w, h, x=None, y=None: _wgeo15.append((key, w, h, x, y))
    try:
        _ctrl15 = m.EngineConfigDialog(_eng15, "{}", t, QIcon(), None, None)
        dlg_sz15 = m.EngineConfigDialog(
            _eng15, "{}", t, QIcon(), None, None, cfg={"window_sizes": {"engine_config": [1000, 700]}})
        check('сохранённый размер окна редактора применяется',
              (dlg_sz15.width(), dlg_sz15.height()) == m._clamp_size_to_screen(1000, 700))
        check('старая запись [w, h] без позиции окно не двигает',
              (dlg_sz15.x(), dlg_sz15.y()) == (_ctrl15.x(), _ctrl15.y())
              and m._get_saved_window_pos({"window_sizes": {"engine_config": [1000, 700]}}, "engine_config") is None)
        dlg_sz15.resize(900, 640)
        dlg_sz15.close()
        check('закрытие окна редактора (крестик) сохраняет размер без позиции',
              _wgeo15 == [("engine_config", 900, 640, None, None)])
        _wgeo15.clear()
        _ctrl15.close()
        dlg_sz15c = m.EngineConfigDialog(
            _eng15, "{}", t, QIcon(), None, None,
            cfg={"window_sizes": {"engine_config": [1000, 700, 120, 80]}})
        check('сохранённое положение применяется при переоткрытии',
              (dlg_sz15c.x(), dlg_sz15c.y()) == (120, 80))
        dlg_sz15c.show()
        dlg_sz15c.resize(900, 640)
        dlg_sz15c.move(150, 90)
        dlg_sz15c.accept()
        pump(0.1)
        check('закрытие через accept (Save) сохраняет размер и положение',
              _wgeo15 == [("engine_config", 900, 640, 150, 90)])
        _wgeo15.clear()
        dlg_sz15d = m.EngineConfigDialog(
            _eng15, "{}", t, QIcon(), None, None,
            cfg={"window_sizes": {"engine_config": [1000, 700, 10 ** 7, 10 ** 7]}})
        check('позиция вне экрана игнорируется',
              (dlg_sz15d.x(), dlg_sz15d.y()) == (_ctrl15.x(), _ctrl15.y())
              and m._pos_on_any_screen(150, 90, 300, 200)
              and not m._pos_on_any_screen(10 ** 7, 10 ** 7, 900, 640))
        _wgeo15.clear()
        dlg_sz15b = m.EngineConfigDialog(_eng15, "{}", t, QIcon(), None, None)
        dlg_sz15b.close()
        check('диалог без cfg размер не сохраняет', not _wgeo15)
        dlg_sz15d.close()
    finally:
        m._save_window_geometry = _orig_swg15

    dlg_cfg.editor.setPlainText('{"k": 1, "b": true}')
    pump(0.5)
    dlg_cfg.close()
finally:
    m.ask_question = _orig_ask15
    m.QMessageBox.information = _orig_info15
    m.QMessageBox.warning = _orig_warn15

fails = [n for n, ok in checks if not ok]
print(f"\nИТОГ: {'ALL OK' if not fails else str(len(fails)) + ' FAIL: ' + '; '.join(fails)}")
sys.stdout.flush()
os._exit(1 if fails else 0)
