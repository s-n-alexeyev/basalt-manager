# -*- coding: utf-8 -*-
# PyInstaller-спецификация basalt-manager: один переносимый файл вместе с Qt и QtWebEngine.
# Оригинальный скрипт `basalt-manager` НЕ меняется: сюда он копируется под имя .py
# (PyInstaller требует расширение .py у точки входа).
import os
import shutil

APP = "basalt-manager"
SRC_DIR = os.path.abspath(SPECPATH)                       # каталог репозитория (где лежит этот spec)
SRC = os.path.join(SRC_DIR, APP)                          # исходник без расширения — как он живёт в проекте
# В namespace spec-файла нет переменной рабочей папки, поэтому каталог копии передаёт build.sh.
BUILD_SRC_DIR = os.environ.get("BASALT_BUILD_SRC", os.path.join("/tmp", "basalt-manager-build-src"))
os.makedirs(BUILD_SRC_DIR, exist_ok=True)
SCRIPT = os.path.join(BUILD_SRC_DIR, APP + ".py")
shutil.copy2(SRC, SCRIPT)

a = Analysis(
    [SCRIPT],
    pathex=[BUILD_SRC_DIR],
    binaries=[],
    # Переводы (gettext-каталог) — внутрь onefile: замораживаем в sys._MEIPASS/locales,
    # чтобы бинарь был самодостаточным (рядом locales/ не нужен).
    datas=[(os.path.join(SRC_DIR, "locales"), "locales")],
    # QtWebEngine подключается try/except — сборщик не обязан его увидеть, поэтому явно.
    hiddenimports=[
        "PyQt6.QtWebEngineWidgets",
        "PyQt6.QtWebEngineCore",
        "PyQt6.QtSvg",
        "PyQt6.QtNetwork",
    ],
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    # Явно не тянем то, чем приложение не пользуется (страховка: в основном и так не импортируется).
    excludes=[
        "tkinter",
        "PyQt6.QtTest",
        "PyQt6.Qt3DCore",
        "PyQt6.QtCharts",
        "PyQt6.QtDataVisualization",
        "PyQt6.QtMultimedia",
        "PyQt6.QtBluetooth",
        "PyQt6.QtSerialPort",
        "PyQt6.QtSql",
        "PyQt6.QtPdf",
    ],
    noarchive=False,
)

pyz = PYZ(a.pure)

# onefile: всё (интерпретатор, Qt, QtWebEngineProcess, ресурсы, локали) внутри одного файла.
exe = EXE(
    pyz,
    a.scripts,
    a.binaries,
    a.datas,
    [],
    name=APP,
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=False,
    # console=False: приложение — трей-агент, терминал ему не нужен. Диагностика выводится
    # через --self-test напрямую в fd 1/2, поэтому печать работает и в этом режиме.
    console=False,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
)
