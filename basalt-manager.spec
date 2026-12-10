import os
import shutil

APP = "basalt-manager"
SRC_DIR = os.path.abspath(SPECPATH)
SRC = os.path.join(SRC_DIR, APP + ".py")
BUILD_SRC_DIR = os.environ.get("BASALT_BUILD_SRC", os.path.join("/tmp", "basalt-manager-build-src"))
os.makedirs(BUILD_SRC_DIR, exist_ok=True)
SCRIPT = os.path.join(BUILD_SRC_DIR, APP + ".py")
shutil.copy2(SRC, SCRIPT)

a = Analysis(
    [SCRIPT],
    pathex=[BUILD_SRC_DIR],
    binaries=[],
    datas=[(os.path.join(SRC_DIR, "locales"), "locales")],
    hiddenimports=[
        "PyQt6.QtWebEngineWidgets",
        "PyQt6.QtWebEngineCore",
        "PyQt6.QtSvg",
        "PyQt6.QtNetwork",
    ],
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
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
    console=False,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
)
