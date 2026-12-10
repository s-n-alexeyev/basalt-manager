"""t23: живая смена языка всех окон (Models/Bench/Log/Monitor/About) — ноль кириллицы после ru→en.

Проверяет: retranslate() переставляет заголовки/кнопки/вкладки/шапки таблиц/плейсхолдеры/тултипы;
обратная смена en→ru; About пересобирает тело и размер; реестр переводов; единый опрос /v1/models.
"""
import json
import os
import re
import sys
import tempfile
from pathlib import Path

import pathlib as _p, importlib.util as _ilu
ROOT = _p.Path(__file__).resolve().parent.parent
_spec = _ilu.spec_from_file_location("basalt_manage_test", ROOT / "basalt-manager.py")
m = _ilu.module_from_spec(_spec)
sys.modules["basalt_manage_test"] = m
_spec.loader.exec_module(m)
from PyQt6.QtGui import QIcon
from PyQt6.QtWidgets import (QApplication, QComboBox, QGroupBox, QTabWidget, QTableWidget,
                             QTreeWidget, QWidget)


m.save_config = lambda cfg: None
m._save_window_size = lambda *a: None
m.PARTIAL_SOURCES_PATH = Path(tempfile.mkdtemp()) / "partial_sources.json"

app = QApplication(sys.argv)
LOC = {'locales_dir': str(ROOT / 'locales')}
RU = json.loads(Path(str(ROOT / 'locales') + '/Russian.json').read_text(encoding='utf-8'))['strings']

checks = []


def check(name, ok):
    checks.append((name, ok))
    print(("OK " if ok else "FAIL ") + name)


CYR = re.compile(r'[А-Яа-яЁё]')


def iter_texts(w):
    yield w.windowTitle()
    if isinstance(w, QGroupBox):
        yield w.title()
    for attr in ('text', 'placeholderText'):
        fn = getattr(w, attr, None)
        if callable(fn):
            try:
                yield str(fn())
            except TypeError:
                pass
    tip = getattr(w, 'toolTip', None)
    if callable(tip):
        yield str(tip())
    if isinstance(w, QTabWidget):
        for i in range(w.count()):
            yield w.tabText(i)
            yield w.tabToolTip(i)
    if isinstance(w, QComboBox):
        for i in range(w.count()):
            yield w.itemText(i)
    if isinstance(w, QTableWidget):
        for i in range(w.columnCount()):
            it = w.horizontalHeaderItem(i)
            if it is not None:
                yield it.text()
    if isinstance(w, QTreeWidget):
        for i in range(w.columnCount()):
            yield w.headerItem().text(i)
    for ch in w.children():
        if isinstance(ch, QWidget):
            yield from iter_texts(ch)


def all_text(w):
    return "\n".join(t for t in iter_texts(w) if t)


class CtrlLite:
    def _refresh_loaded_models(self):
        pass

    def attach_models_dialog(self, d):
        pass

    def detach_models_dialog(self, d):
        pass

    def transfer_busy(self):
        return False

    def transfer_active_count(self):
        return 0

    def transfer_cancelling(self, names):
        return False


windows = []


def switch(code):
    m.set_language(code, LOC)
    for w in windows:
        w.retranslate()


# ---------- ru: собрать окна ----------
m.set_language('ru', LOC)
t_ru = m.tr_dict('ru')
ctrl = CtrlLite()
mdir = Path(tempfile.mkdtemp())
cfg = {"models_dir": str(mdir), "launch_mode": "command", "launch_command": "sleep 5",
       "hf_search_filter": "basalt"}

models = m.ModelsManagerDialog(mdir, 'jesdga', 'basalt', t_ru, QIcon(), ctrl, dict(cfg))
bench = m.BenchDialog(dict(cfg), t_ru, QIcon(), ctrl, {"name": "X.basalt", "path": None})
log = m.LogWindow('basalt', '', 100, t_ru, QIcon(), dict(cfg), monitor_url='http://127.0.0.1:9')
monitor = m.MonitorWindow('http://127.0.0.1:9', 'basalt', t_ru, QIcon(), dict(cfg))
about = m.AboutDialog(QIcon())

windows = [models, bench, log, monitor, about]

check('ru: в окне моделей есть кириллица', bool(CYR.search(all_text(models))))
check('ru: кнопка Refresh по-русски', models.refresh_btn.text() == RU['Refresh / Check'])
check('ru: заголовок журнала по-русски', bool(CYR.search(log.windowTitle())))
check('ru: About по-русски', bool(CYR.search(about.body_label.text())))
check('ru: тултип bench_btn по-русски', bool(CYR.search(models.bench_btn.toolTip())))
check('реестр заполнен (models)', len(models._tr_registry) >= 8)
check('реестр заполнен (bench)', len(bench._tr_registry) >= 8)

# ---------- en: живая смена ----------
switch('en')

for name, w in (('models', models), ('bench', bench), ('log', log), ('monitor', monitor), ('about', about)):
    check(f'en: {name} — ноль кириллицы', not CYR.search(all_text(w)))

check('en: Refresh по-английски', models.refresh_btn.text() == 'Refresh / Check')
check('en: колонка Model', models.table.horizontalHeaderItem(0).text() == 'Model')
check('en: вкладка Overview', models.params_tabs.tabText(models.tab_overview) == 'Overview')
check('en: панель Model Parameters', models.right_group.title() == 'Model Parameters')
check('en: плейсхолдер поиска', 'Search all Hugging Face' in models.search_edit.placeholderText())
check('en: тултип bench_btn', models.bench_btn.toolTip() == "Measure the model with the engine's own benchmark utilities")
check('en: вкладки бенча Results/History/Log',
      bench.tabs.tabText(bench.tab_results) == 'Results' and bench.tabs.tabText(bench.tab_history) == 'History'
      and bench.tabs.tabText(bench.tab_log) == 'Log')
check('en: run_btn Run', bench.run_btn.text() == 'Run')
check('en: Run mode group', bool(bench.findChildren(QGroupBox)) and all(g.title() == 'Run mode' for g in bench.findChildren(QGroupBox)))
check('en: шапка истории When', bench.history_table.horizontalHeaderItem(2).text() == 'When')
check('en: Log заголовок', log.windowTitle() == 'basalt Service Log')
check('en: Monitor заголовок', monitor.windowTitle() == 'basalt Monitoring')
check('en: About заголовок', about.windowTitle() == 'About basalt-manager')
check('en: About тело', 'System tray controller' in about.body_label.text())
check('en: About размер пересчитан', about.width() > 100 and about.height() > 50)
check('en: t обновлён (models)', models.t == {})
check('диалог больше не имеет своего таймера опроса', not hasattr(models, '_state_timer'))
check('apply_server_states есть', callable(getattr(models, 'apply_server_states', None)))

# ---------- обратно ru ----------
switch('ru')
check('ru2: Refresh снова по-русски', models.refresh_btn.text() == RU['Refresh / Check'])
check('ru2: колонка Модель', models.table.horizontalHeaderItem(0).text() == RU['Model'])
check('ru2: run_btn по-русски', bool(CYR.search(bench.run_btn.text())))
check('ru2: About тело по-русски', bool(CYR.search(about.body_label.text())))
check('ru2: monitor title по-русски', bool(CYR.search(monitor.windowTitle())))

# ---------- транзитные окна: редактор конфига, версия движка, параметры модели ----------
_eng_cfg_path = Path(tempfile.mkdtemp()) / "basalt_config.json"
_eng_cfg_path.write_text("{}", encoding="utf-8")
ver_dlg = m.EngineVersionDialog("v0.7.1", QIcon(), dict(cfg))
ver_dlg.set_releases([
    {"tag": "v0.7.1", "date": "2026-12-01", "url": "http://x/a.tar.gz", "prerelease": False},
    {"tag": "v0.6.0", "date": "2026-01-01", "url": "", "prerelease": True},
])
cfg_dlg = m.EngineConfigDialog(_eng_cfg_path, "{}", t_ru, QIcon(), None, None, engine_bin=None, cfg=dict(cfg))
form_dlg = m.ModelParamsForm(None, t_ru, "X.basalt", "qwen4", {"context": 262144}, {}, {}, icon=QIcon())
transient = [cfg_dlg, ver_dlg, form_dlg]
check('ru: транзитные окна содержат кириллицу', all(CYR.search(all_text(w)) for w in transient))
check('ru: шапка таблицы версий по-русски', ver_dlg.table.horizontalHeaderItem(0).text() == RU['Version'])

windows.extend(transient)
switch('en')
check('en: три транзитных окна — ноль кириллицы', not any(CYR.search(all_text(w)) for w in transient))
check('en: шапки таблицы версий', ver_dlg.table.horizontalHeaderItem(0).text() == 'Version'
      and ver_dlg.table.horizontalHeaderItem(1).text() == 'Date')
check('en: кнопка установки с версией', ver_dlg.install_btn.text() == 'Reinstall v0.7.1')
check('en: комбо источника перевода', cfg_dlg.translate_combo.itemText(0) == 'Google Translate'
      and cfg_dlg.translate_combo.itemText(1) == 'MyMemory'
      and cfg_dlg.translate_combo.itemText(2) == 'Model translation'
      and cfg_dlg.translate_combo.itemText(3) == "Don't translate")
check('en: плейсхолдер фильтра ключей', cfg_dlg.keys_filter.placeholderText() == 'Filter keys…')

switch('ru')
check('ru2: транзитные окна снова по-русски', all(CYR.search(all_text(w)) for w in transient))
check('ru2: шапка таблицы версий снова по-русски', ver_dlg.table.horizontalHeaderItem(0).text() == RU['Version'])


class CtrlLang:
    cfg = {"lang": "ru"}
    t = {}
    _transfers = {}
    settings_window = None
    about_window = None
    log_window = None
    monitor_window = None
    models_window = None
    _bench_window = None
    _config_dialog = cfg_dlg
    _engine_ver_window = ver_dlg
    _params_form = form_dlg

    def refresh_status(self):
        pass

    def _rebuild_tray_icons(self):
        pass

    def _rebuild_menu_icons(self):
        pass


for _w in transient:
    _w.show()
m.set_language('ru', LOC)
m.ServiceTrayController.set_app_language(CtrlLang(), 'en', persist=False)
check('wiring: set_app_language перерисовывает три транзитных окна',
      not any(CYR.search(all_text(w)) for w in transient))
for _w in transient:
    _w.hide()

# ---------- дефолт poll_ms (на вымышленном конфиге) ----------
tmp_cfg_dir = Path(tempfile.mkdtemp())
m._migrate_legacy_config = lambda: None
m.CONFIG_PATH = tmp_cfg_dir / "config.json"
check('poll_ms по умолчанию 5000', m.load_config().get('poll_ms') == 5000)

fails = [n for n, ok in checks if not ok]
print(f"\nпроверок: {len(checks)}, провалов: {len(fails)}")
for n in fails:
    print("FAIL:", n)
sys.stdout.flush()
os._exit(0 if not fails else 1)
