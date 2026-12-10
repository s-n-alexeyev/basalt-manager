# -*- coding: utf-8 -*-
# PyInstaller spec for basalt-manager: one portable file bundling Qt and QtWebEngine.
# The original `basalt-manager.py` script is NOT modified: it is copied into a temporary
# working folder (where the collected Analysis data also lives).
import os
import shutil

APP = "basalt-manager"
SRC_DIR = os.path.abspath(SPECPATH)                       # repository directory (where this spec lives)
SRC = os.path.join(SRC_DIR, APP + ".py")                   # project source (already with .py)
# The spec namespace has no working-directory variable, so the copy directory is passed by build.sh.
BUILD_SRC_DIR = os.environ.get("BASALT_BUILD_SRC", os.path.join("/tmp", "basalt-manager-build-src"))
os.makedirs(BUILD_SRC_DIR, exist_ok=True)
SCRIPT = os.path.join(BUILD_SRC_DIR, APP + ".py")
shutil.copy2(SRC, SCRIPT)

a = Analysis(
    [SCRIPT],
    pathex=[BUILD_SRC_DIR],
    binaries=[],
    # Translations (gettext catalog) go inside the onefile: frozen into sys._MEIPASS/locales
    # so the binary is self-contained (no locales/ folder needed next to it).
    datas=[(os.path.join(SRC_DIR, "locales"), "locales")],
    # QtWebEngine is imported via try/except — the collector may not see it, so it is listed explicitly.
    hiddenimports=[
        "PyQt6.QtWebEngineWidgets",
        "PyQt6.QtWebEngineCore",
        "PyQt6.QtSvg",
        "PyQt6.QtNetwork",
    ],
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    # Explicitly exclude what the app does not use (safety net: mostly not imported anyway).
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

# onefile: everything (interpreter, Qt, QtWebEngineProcess, resources, locales) inside one file.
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
    # console=False: the app is a tray agent, it needs no terminal. Diagnostics are printed
    # via --self-test straight to fd 1/2, so printing works in this mode too.
    console=False,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
)
