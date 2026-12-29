#!/usr/bin/env python3
import base64
import fcntl
import hashlib
import html as html_mod
import http.client
import hmac
import json
import math
import os
import platform
import re
import secrets
import shlex
import struct
import shutil
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
import zlib
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime
from pathlib import Path
from urllib.parse import quote, unquote, urlencode, urlsplit

from PyQt6.QtCore import (
    QByteArray,
    QEvent,
    QLocale,
    QObject,
    QPoint,
    QPointF,
    QProcess,
    QRect,
    QRectF,
    QSize,
    QThread,
    Qt,
    QTimer,
    QUrl,
    pyqtSignal,
)
from PyQt6.QtGui import (
    QAction,
    QBrush,
    QColor,
    QDesktopServices,
    QFont,
    QGuiApplication,
    QIcon,
    QKeySequence,
    QPainter,
    QPainterPath,
    QPalette,
    QPen,
    QPixmap,
    QShortcut,
    QSyntaxHighlighter,
    QTextCursor,
    QTextDocument,
)
from PyQt6.QtNetwork import QNetworkAccessManager, QNetworkReply, QNetworkRequest
from PyQt6.QtWidgets import (
    QAbstractItemView,
    QApplication,
    QButtonGroup,
    QCheckBox,
    QComboBox,
    QDialog,
    QFileDialog,
    QGridLayout,
    QGroupBox,
    QHBoxLayout,
    QHeaderView,
    QInputDialog,
    QLabel,
    QLineEdit,
    QMenu,
    QMessageBox,
    QPlainTextEdit,
    QPushButton,
    QRadioButton,
    QScrollArea,
    QSizePolicy,
    QSpinBox,
    QSplitter,
    QStyle,
    QStyledItemDelegate,
    QSystemTrayIcon,
    QTabWidget,
    QTableWidget,
    QTableWidgetItem,
    QTextBrowser,
    QTreeWidget,
    QTreeWidgetItem,
    QVBoxLayout,
    QWidget,
)

try:
    from PyQt6.QtWebEngineWidgets import QWebEngineView
    HAS_WEBENGINE = True
except ImportError:
    QWebEngineView = None
    HAS_WEBENGINE = False

DEFAULT_SERVICE = "basalt"
DEFAULT_HF_OWNER = "jesdga"
DEFAULT_HF_SEARCH_FILTER = "basalt"
DEFAULT_MONITOR_URL = "http://127.0.0.1:8080"
ENGINE_HOME_DIR = Path.home() / ".basalt"
ENGINE_DEFAULT_CONFIG = ENGINE_HOME_DIR / "basalt_config.json"
DEFAULT_MODELS_DIR = ENGINE_HOME_DIR / "models"

ENGINE_LOADED_STATES = frozenset({"loaded", "ready", "running"})
CRITICAL_SERVER_STATES = {
    "error": "Model load failed",
    "failed": "Model load failed",
    "unsupported": "The server does not support loading this model",
}


def _norm_server_state(value) -> str:
    return str(value or "").strip().lower().replace("-", "_")


def _pick_autostart_model_id(cfg: dict, ids: dict[str, str]) -> str:
    """Model selected at startup: the alias from cfg if it is still in the engine config, else the first entry;
        'none' (Don't load) means empty — load nothing."""
    want = str(cfg.get("autostart_model") or "").strip()
    if want == "none":
        return ""
    if want and want in ids.values():
        return want
    return next(iter(ids.values()), "") if ids else ""


ENGINE_REPO_URL = "https://github.com/jesdga95/basalt"
CONFIG_DIR = Path.home() / ".config" / "basalt-manager"
CONFIG_PATH = CONFIG_DIR / "config.json"
LEGACY_CONFIG_DIR = Path.home() / ".config" / "basalt-manage"
PARTIAL_SOURCES_PATH = CONFIG_DIR / "partial_sources.json"
BENCH_HISTORY_PATH = CONFIG_DIR / "bench_history.json"

APP_NAME = "basalt-manager"
APP_VERSION = "1.3.3"
AUTHOR_NAME = "Sergey Alexeyev"
AUTHOR_EMAIL = "s.n.alexeyev@gmail.com"
REPO_OWNER = "s-n-alexeyev"
REPO_NAME = "basalt-manager"
REPO_SLUG = f"{REPO_OWNER}/{REPO_NAME}"
REPO_URL = f"https://github.com/{REPO_SLUG}"
DOCS_URL = f"{REPO_URL}#readme"
LICENSE_NAME = "GNU GPL v3"
LICENSE_URL = "https://www.gnu.org/licenses/gpl-3.0.html"

DEFAULT_WINDOW_SIZES: dict[str, tuple[int, int]] = {
    "monitor": (980, 640),
    "models": (940, 580),
    "log": (760, 460),
    "engine_version": (560, 420),
    "engine_config": (860, 620),
}

HEX_POLYGONS = """
  <polygon points="42.27,3.70 51.52,9.04 51.52,19.72 42.27,25.06 33.02,19.72 33.02,9.04" fill="{h1}"/>
  <polygon points="52.55,21.50 61.80,26.84 61.80,37.52 52.55,42.86 43.30,37.52 43.30,26.84" fill="{h2}"/>
  <polygon points="42.27,39.30 51.52,44.64 51.52,55.32 42.27,60.66 33.02,55.32 33.02,44.64" fill="{h3}"/>
  <polygon points="21.73,39.30 30.98,44.64 30.98,55.32 21.73,60.66 12.48,55.32 12.48,44.64" fill="{h4}"/>
  <polygon points="11.45,21.50 20.70,26.84 20.70,37.52 11.45,42.86 2.20,37.52 2.20,26.84" fill="{h5}"/>
  <polygon points="21.73,3.70 30.98,9.04 30.98,19.72 21.73,25.06 12.48,19.72 12.48,9.04" fill="{h6}"/>
  <polygon points="32.00,21.50 41.25,26.84 41.25,37.52 32.00,42.86 22.75,37.52 22.75,26.84" fill="{center}"/>
"""


def _ring_colors(theme: str = "color", active: bool = False) -> tuple[list[str], str, str]:
    mode = (theme or "color").lower()
    if mode == "dark":
        ring = ["#F8FAFC", "#CBD5E1", "#94A3B8", "#64748B", "#475569", "#94A3B8"]
        idle_h2 = "#94A3B8"
        center = "#22C55E" if active else "#F59E0B"
    elif mode == "light":
        ring = ["#0F172A", "#334155", "#475569", "#64748B", "#94A3B8", "#334155"]
        idle_h2 = "#1E293B"
        center = "#22C55E" if active else "#EA580C"
    else:
        ring = ["#FFC566", "#F59E0B", "#F2662B", "#C9461C", "#475569", "#2C353E"]
        idle_h2 = "#222A31"
        center = "#22C55E" if active else "url(#ember)"
    return ring, idle_h2, center


def _svg_arc_around_center(cx: float, cy: float, r: float, start_deg: float, sweep_deg: float) -> str:
    a1 = math.radians(start_deg)
    a2 = math.radians(start_deg + sweep_deg)
    x1 = cx + r * math.cos(a1)
    y1 = cy + r * math.sin(a1)
    x2 = cx + r * math.cos(a2)
    y2 = cy + r * math.sin(a2)
    large_arc = 1 if abs(sweep_deg) > 180.0 else 0
    sweep_flag = 1 if sweep_deg >= 0 else 0
    return f"M {x1:.2f},{y1:.2f} A {r:.2f},{r:.2f} 0 {large_arc} {sweep_flag} {x2:.2f},{y2:.2f}"


def build_svg_icon(
    theme: str = "color",
    active: bool = False,
    spinning: bool = False,
    spin_step: int = 0,
    progress_pct: int = 0,
) -> str:
    mode = (theme or "color").lower()
    ring, idle_h2, base_center = _ring_colors(mode, active=active)

    if spinning:
        shift = spin_step % 6
        rotated = ring[shift:] + ring[:shift]
        palette = {
            "h1": rotated[0],
            "h2": rotated[1],
            "h3": rotated[2],
            "h4": rotated[3],
            "h5": rotated[4],
            "h6": rotated[5],
            "center": base_center,
        }
    else:
        palette = {
            "h1": ring[4] if mode == "color" else ring[1],
            "h2": idle_h2,
            "h3": ring[4] if mode == "color" else ring[1],
            "h4": ring[5] if mode == "color" else ring[2],
            "h5": ring[3] if mode == "color" else ring[0],
            "h6": ring[4] if mode == "color" else ring[1],
            "center": base_center,
        }

    defs = ""
    if mode == "color" and not active:
        defs = """  <defs>
    <linearGradient id="ember" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0" stop-color="#FFC566"/>
      <stop offset="0.55" stop-color="#F2662B"/>
      <stop offset="1" stop-color="#C9461C"/>
    </linearGradient>
  </defs>"""

    polys = HEX_POLYGONS.format(**palette).strip()
    anim_overlay = ""
    if spinning:
        ring_stroke = "#22C55E" if active else ("#F8FAFC" if mode == "dark" else ("#0F172A" if mode == "light" else "#F59E0B"))
        angle = (spin_step % 6) * 60.0
        arc_d = _svg_arc_around_center(32.0, 32.0, 14.5, angle - 55.0, 110.0)
        anim_overlay = f"""
  <circle cx="32.0" cy="32.0" r="14.5" fill="none" stroke="{ring_stroke}" stroke-width="2.0" stroke-opacity="0.28"/>
  <path d="{arc_d}" fill="none" stroke="{ring_stroke}" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.95"/>"""

    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64" role="img" aria-label="basalt">
{defs}
  {polys}{anim_overlay}
</svg>
"""


_BASE_LANG = "en"

_NET_ERR_EN = {
    "timeout": "The connection to the server timed out.",
    "reset": "The connection to the server dropped during the download.",
    "dns": "No internet connection: could not find the server address.",
    "refused": "The server refused the connection.",
    "server": "The server returned an error.",
    "http4xx": "The server returned an error.",
    "stream": "The download was interrupted before the file was complete.",
    "verify": "The downloaded file did not match the expected checksum.",
    "io": "Failed to write the file to disk.",
    "network": "A network error occurred.",
}
_BENCH_ERR_EN = {
    "bench_no_tool": "basalt-bench / basalt-probe not found next to the engine binary.",
    "bench_no_model": "The model file is not available.",
    "bench_no_fixtures": "Benchmark fixtures are missing (data/bench: conv.ids, struct.ids, prose.ids).",
    "bench_submitter_bad": "The submitter must be one word up to 40 characters, no spaces.",
}
_BENCH_PRESET_EN = {
    "quick": ("Quick", "One 16k prefill and the conv/struct/prose fixtures: a fast decode-and-prefill picture."),
    "full": ("Full", "Prefills 16k/32k/65k over 2 repeats: slower, with mean ± standard deviation."),
    "community": ("Community row", "The fixed public preset with int8 KV and cold engine processes: comparable numbers for the shared table. Needs a free GPU; refuse to submit if experts are read from disk."),
    "probe": ("Probe", "basalt-probe: rates, decode speeds and recommended values for this machine and model. Nothing is saved."),
    "hardware": ("Hardware only", "basalt-bench --hardware: CPU, RAM read speed, PCIe and copy speed per GPU. The engine is not started."),
}

_LANGS: dict[str, dict] = {}
_CURRENT: dict[str, str] = {}


def _program_dir() -> Path:
    prog = globals().get("_own_program_path")
    p = Path(prog()) if callable(prog) else Path(sys.argv[0] or ".")
    return p.parent if not p.is_dir() else p


def _locale_dirs(cfg: dict | None) -> list[Path]:
    """Language catalogs in EMBED order (low priority -> high): first the built-in
        ./locales next to the script/binary (base), then cfg[locales_dir], then $BASALT_LOCALES.
        A later catalog overrides earlier keys -> a single string can be overridden without copying everything."""
    out: list[Path] = []
    if getattr(sys, "frozen", False):
        mp = getattr(sys, "_MEIPASS", None)
        if mp:
            out.append(Path(mp) / "locales")
    out.append(_program_dir() / "locales")
    for raw in (str((cfg or {}).get("locales_dir") or "").strip(), os.environ.get("BASALT_LOCALES", "")):
        raw = (raw or "").strip()
        if not raw:
            continue
        d = Path(os.path.expanduser(raw))
        if not d.is_absolute():
            d = _program_dir() / d
        out.append(d)
    return out


def builtin_locales_dir() -> Path | None:
    """Catalog used for translations when locales_dir is unset: ./locales next to the program
        (or next to the unpacked onefile). None when the catalog is missing (then no translations at all)."""
    if getattr(sys, "frozen", False):
        mp = getattr(sys, "_MEIPASS", None)
        d = Path(mp) / "locales" if mp else _program_dir() / "locales"
    else:
        d = _program_dir() / "locales"
    return d if d.is_dir() else None


def load_languages(cfg: dict | None = None) -> int:
    """Read the language catalogs: built-in ./locales as base, locales_dir and $BASALT_LOCALES on top
        (by key; a new code = a new language). English is always added (identity).
        Returns the number of languages found, excluding en."""
    global _LANGS
    langs: dict[str, dict] = {}
    for d in _locale_dirs(cfg):
        if not d.is_dir():
            continue
        for p in sorted(d.glob("*.json")):
            try:
                data = json.loads(p.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                continue
            if not isinstance(data, dict):
                continue
            code = str(data.get("code") or p.stem).strip().lower()
            if not code:
                continue
            strings = data.get("strings")
            if not isinstance(strings, dict):
                continue
            base = langs.get(code, {})
            merged_strings = dict(base.get("strings", {}))
            merged_strings.update({str(k): str(v) for k, v in strings.items()})
            langs[code] = {
                "name": str(data.get("name") or base.get("name") or code),
                "strings": merged_strings,
            }
    en_strings = langs.get(_BASE_LANG, {}).get("strings", {})
    langs.setdefault(
        _BASE_LANG,
        {"name": "English", "strings": en_strings},
    )
    _LANGS = langs
    return len(langs) - 1


def available_languages() -> list[tuple[str, str]]:
    """List of (code, native_name) for the combo, sorted by name (case-insensitive). English is always included."""
    items = sorted(_LANGS.items(), key=lambda kv: str(kv[1].get("name") or kv[0]).casefold())
    return [(code, str(meta.get("name") or code)) for code, meta in items]


def detect_system_lang() -> str:
    locale_name = QLocale.system().name() or os.environ.get("LANG", "")
    code = locale_name.split("_")[0].split(".")[0].lower()
    return code if code in _LANGS else _BASE_LANG


def resolve_lang(lang_pref: str) -> str:
    lang = detect_system_lang() if lang_pref == "auto" else str(lang_pref or "").strip()
    return lang if lang in _LANGS else _BASE_LANG


_CURRENT_CODE = "en"


def current_lang() -> str:
    """Active language code (after set_language)."""
    return _CURRENT_CODE


def set_language(lang_pref: str, cfg: dict | None = None) -> str:
    """(Re)load the catalog and enable the language; return the actual code. Updates _CURRENT."""
    load_languages(cfg)
    code = resolve_lang(lang_pref)
    global _CURRENT, _CURRENT_CODE
    _CURRENT = dict(_LANGS.get(code, {}).get("strings", {}))
    _CURRENT_CODE = code
    return code


def tr(text: str, **fmt) -> str:
    """Translation by English literal; without a translation the literal itself. fmt = .format substitutions."""
    out = _CURRENT.get(text, text)
    return out.format(**fmt) if fmt else out


def tr_dict(lang_pref: str) -> dict[str, str]:
    """English-keyed map of a language (for the self.t heritage and presence checks)."""
    return dict(_LANGS.get(resolve_lang(lang_pref), {}).get("strings", {}))


def format_bytes(num: int | None, t: dict | None = None) -> str:
    if num is None or num < 0:
        return "—"
    units = [tr("B"), tr("KB"), tr("MB"), tr("GB"), tr("TB")]
    val = float(num)
    for idx, u in enumerate(units):
        if val < 1024.0 or idx == len(units) - 1:
            return f"{val:.2f} {u}" if idx > 0 else f"{int(val)} {u}"
        val /= 1024.0
    return f"{num} {tr('B')}"


def compute_file_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


BASALTMF_HEADER_SIZE = 65536
BASALTMF_ENTRY_SIZE = 128
BASALTMF_FIRST_ENTRY = 64
BASALTMF_META_MAX_BYTES = 24 * 1024 * 1024


def inspect_basalt_header(path: Path) -> dict:
    """
        The `.basalt` header (BASALTMF v2/v3): 64 KiB — magic, version, section count, total file size,
        the part index, the count of the parts after this one and the pack id, then the section tables of
        128 bytes each (name 64, offset 8, size 8, SHA-256 32, the part holding the section 1, reserved 15).
        A section offset is inside the file of its part. A file not in the format yields an empty dict."""
    info: dict[str, object] = {}
    try:
        with open(path, "rb") as f:
            raw_head = f.read(BASALTMF_HEADER_SIZE)
    except OSError:
        return info
    if raw_head[:8] != b"BASALTMF":
        return info
    version, n_sections = struct.unpack_from("<II", raw_head, 8)
    total_size, = struct.unpack_from("<Q", raw_head, 16)
    sections: list[dict] = []
    for i in range(min(n_sections, 511)):
        base = BASALTMF_FIRST_ENTRY + i * BASALTMF_ENTRY_SIZE
        if base + BASALTMF_ENTRY_SIZE > len(raw_head):
            break
        name = raw_head[base:base + 64].split(b"\x00", 1)[0].decode("utf-8", "replace")
        if not name:
            continue
        offset, size = struct.unpack_from("<QQ", raw_head, base + 64)
        sha = raw_head[base + 80:base + 112].hex()
        sec_part = raw_head[base + 112] if version >= 3 else 0
        sections.append({"name": name, "offset": offset, "size": size, "sha256": sha, "part": sec_part})
    info["version"] = version
    info["total_size"] = total_size
    info["sections"] = sections
    if version >= 3:
        info["part"] = raw_head[24]
        info["extra_parts"] = raw_head[25]
        info["pack_id"] = raw_head[32:64].hex()
    return info


def _pack_sibling_path(path: Path, part_index: int) -> Path | None:
    """The file of a multi-part pack part by its 0-based index (engine convention: NAME-01.basalt, NAME-02.basalt, ...).
        None — the file carries no part suffix and another part is needed."""
    if part_index <= 0:
        return path
    match = MODEL_PART_FILE_RE.match(path.name)
    if match is None:
        return None
    return path.with_name(f"{match.group('base')}-{part_index + 1:02d}.basalt")


def read_basalt_pack_meta(path: Path) -> dict:
    """
        The pack's `meta` section — JSON with gguf_kv (architecture, context, heads, sampling), name, license.
        Heavy (tens of MB), so only for background threads. A part pack keeps its sections spread over the part
        files — the meta section is read from the file of its part. Not BASALTMF / no section -> {}."""
    header = inspect_basalt_header(path)
    sections = header.get("sections") or []
    if not sections:
        return {}
    meta_sec = next((sec for sec in sections if sec["name"] == "meta"), None)
    if meta_sec is None:
        return {}
    source = _pack_sibling_path(path, int(meta_sec.get("part") or 0))
    if source is None or not source.is_file():
        return {}
    try:
        with open(source, "rb") as f:
            f.seek(meta_sec["offset"])
            blob = f.read(min(int(meta_sec["size"]), BASALTMF_META_MAX_BYTES))
    except OSError:
        return {}
    text = blob.decode("utf-8", "ignore")

    def _raw_decode_at(key: str) -> object:
        marker = '"' + key + '":'
        idx = text.find(marker)
        if idx < 0:
            return None
        try:
            value, _end = json.JSONDecoder().raw_decode(text, idx + len(marker))
            return value
        except ValueError:
            return None

    gguf_kv = _raw_decode_at("gguf_kv")
    if gguf_kv is None:
        try:
            parsed = json.loads(text)
        except ValueError:
            return {}
        gguf_kv = parsed.get("gguf_kv")
        pack_name = parsed.get("name")
        license_name = (parsed.get("license") or {}).get("name") if isinstance(parsed.get("license"), dict) else None
    else:
        pack_name = _raw_decode_at("name")
        license_block = _raw_decode_at("license")
        license_name = license_block.get("name") if isinstance(license_block, dict) else None
    if not isinstance(gguf_kv, dict):
        return {}
    has_vision = any(str(sec["name"]).startswith("vision/") for sec in sections)
    has_mtp = any(str(sec["name"]).startswith("mtp/") for sec in sections)
    return {
        "pack_name": str(pack_name) if pack_name else "",
        "license": str(license_name) if license_name else "",
        "gguf_kv": gguf_kv,
        "has_vision": has_vision,
        "has_mtp": has_mtp,
    }


def detect_hardware() -> dict:
    """GPU (nvidia-smi, with compute capability), RAM and core count. Only for background threads."""
    hw: dict[str, object] = {"gpus": [], "ram_total": 0, "ram_avail": 0, "cpus": os.cpu_count() or 0}
    try:
        res = subprocess.run(
            ["nvidia-smi", "--query-gpu=name,memory.total,compute_cap", "--format=csv,noheader,nounits"],
            capture_output=True, text=True, timeout=10,
        )
        for line in res.stdout.splitlines():
            parts = [chunk.strip() for chunk in line.split(",")]
            if len(parts) >= 2:
                try:
                    vram = int(float(parts[1])) * 1024 * 1024
                except ValueError:
                    vram = 0
                cc = ""
                if len(parts) >= 3 and re.match(r"^\d+\.\d+$", parts[2]):
                    cc = parts[2]
                hw["gpus"].append({"name": parts[0], "vram": vram, "cc": cc})
    except (OSError, subprocess.SubprocessError):
        pass
    try:
        for line in Path("/proc/meminfo").read_text().splitlines():
            if line.startswith("MemTotal:"):
                hw["ram_total"] = int(line.split()[1]) * 1024
            elif line.startswith("MemAvailable:"):
                hw["ram_avail"] = int(line.split()[1]) * 1024
    except (OSError, ValueError):
        pass
    return hw


def load_engine_model_registry(cfg: dict, sudo_fn) -> list[dict]:
    """docs/models/models.json from the engine install: id, type (moe/dense), maxContext, expertsInRam, pack URL."""
    candidates: list[Path] = []
    exec_path, work_dir = _resolve_engine_target(str(cfg.get("service") or DEFAULT_SERVICE), sudo_fn)
    if work_dir is not None:
        candidates.append(work_dir / "docs" / "models" / "models.json")
    if exec_path is not None and exec_path.parent.name == "bin":
        candidates.append(exec_path.parent.parent / "docs" / "models" / "models.json")
    candidates.append(Path("/opt") / str(cfg.get("service") or DEFAULT_SERVICE) / "docs" / "models" / "models.json")
    for cand in candidates:
        try:
            if not cand.is_file():
                continue
            data = json.loads(cand.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        if isinstance(data, dict) and isinstance(data.get("models"), list):
            return [m for m in data["models"] if isinstance(m, dict)]
    return []


def engine_registry_entry(registry: list[dict], row: dict, pack_name: str = "") -> dict:
    """Official models.json entry for a table row: matched by the repository pack-URL, then by name."""
    repo = str(row.get("repo") or "").strip().lower().rstrip("/")
    if repo:
        for entry in registry:
            pack = str(entry.get("pack") or "").strip().lower().rstrip("/")
            if not pack:
                continue
            pack_path = urlsplit(pack).path.strip("/").lower() if "://" in pack else pack
            if pack_path and (pack_path == repo or pack_path.endswith("/" + repo)):
                return entry
    names = {str(row.get("name") or ""), pack_name}
    best: tuple[int, dict] | None = None
    for entry in registry:
        for token in (str(entry.get("id") or ""), str(entry.get("name") or "")):
            token_l = token.lower()
            if not token_l:
                continue
            for fname in names:
                if token_l in fname.lower() and (best is None or len(token_l) > best[0]):
                    best = (len(token_l), entry)
    return best[1] if best else {}


ARCH_KV: dict[str, dict] = {
    "qwen4exp":   {"allowed": ["fp16", "int8", "nvfp4", "q4_0", "k8v4", "k8v5"], "rec": "int8", "small": "q4_0"},
    "qwen35":     {"allowed": ["fp16", "int8", "nvfp4", "k8v5"], "rec": "int8", "small": "k8v5"},
    "qwen35moe":  {"allowed": ["fp16", "int8", "nvfp4", "k8v5"], "rec": "int8", "small": "k8v5"},
    "deepseek41": {"allowed": ["fp8", "fp16"], "rec": "fp8", "small": "fp8"},
    "hy4flash":   {"allowed": ["fp16", "fp8"], "rec": "fp8", "small": "fp8"},
    "inkling2":   {"allowed": ["fp16", "fp8", "int8", "nvfp4"], "rec": "int8", "small": "int8"},
    "ernie55":    {"allowed": ["fp8", "fp16"], "rec": "fp8", "small": "fp8"},
    "gemma4":     {"allowed": ["fp16", "fp8"], "rec": "fp8", "small": "fp8"},
    "glm5next":   {"allowed": ["fp16"], "rec": "fp16", "small": "fp16"},
}
ARCH_VISION: dict[str, bool] = {
    "qwen4exp": True, "qwen35": True, "qwen35moe": True, "deepseek41": True, "hy4flash": True,
    "inkling2": True, "gemma4": True, "ernie55": False, "glm5next": False,
}
ARCH_PEER: dict[str, bool] = {
    "qwen4exp": True, "qwen35": True, "qwen35moe": True, "deepseek41": True, "hy4flash": True,
    "inkling2": True, "ernie55": True, "glm5next": True, "gemma4": False,
}
ROUTE_FLAG_ARCHS = frozenset({"qwen4exp", "deepseek41", "hy4flash", "ernie55"})
CTX_STEPS = [4096, 8192, 16384, 32768, 65536, 131072, 262144, 1048576]

_HARDWARE_CACHE: dict = {}


def get_hardware() -> dict:
    """Hardware cache (GPU/RAM/CPU). Empty until warmed — read only from the GUI thread,
        so nvidia-smi is not started here (see warm_hardware)."""
    return _HARDWARE_CACHE


def warm_hardware() -> dict:
    """Measure the hardware (heavy, nvidia-smi) and store it in the cache. Call from background threads."""
    global _HARDWARE_CACHE
    _HARDWARE_CACHE = detect_hardware()
    return _HARDWARE_CACHE


def _hardware_profile(hardware: dict) -> dict:
    """Machine profile: whether Blackwell is present (sm_120 — a hard requirement for GPU inference), how many
        such cards, free VRAM of the main one, little VRAM (<12 GiB) and the RAM size."""
    gpus = hardware.get("gpus") or []
    blackwell = [g for g in gpus if str(g.get("cc", "")).startswith("12.")]
    main_vram = int(blackwell[0].get("vram") or 0) if blackwell else 0
    return {
        "blackwell": bool(blackwell),
        "blackwell_count": len(blackwell),
        "main_vram": main_vram,
        "low_vram": bool(blackwell) and 0 < main_vram < 12 * 1024 * 1024 * 1024,
        "ram_total": int(hardware.get("ram_total") or 0),
        "known": bool(gpus),
    }


def suggest_model_entry(arch: str, summary: dict, hardware: dict, pack_size: int = 0) -> dict:
    """Initial model-entry fields for THIS machine and the pack's architecture.
        
        Only what the engine will accept for this arch (kv values from ARCH_KV: a wrong kv aborts
        the start) and what depends on the machine (little VRAM -> smaller kv/context and a bigger
        reserve; two Blackwell cards -> gpu 0,1 + peer). No 'will it fit' predictions: the engine
        refuses to take too much itself and lays out the expert tiers itself. Unknown arch ->
        only guaranteed-valid fields (the pack's context), no kv / card modes.
        
        A heavy MoE pack (its size over twice the machine's RAM+VRAM — the experts cannot stay in
        memory and spill to disk) gets the tuned set for that regime: a small context, a minimal
        VRAM reserve, the drafter windows off and, for the archs the engine accepts them, the
        lossy routing flags that favour the experts held in memory."""
    arch = str(arch or "")
    profile = _hardware_profile(hardware or {})
    entry: dict = {}
    spec = ARCH_KV.get(arch)
    if spec:
        kv = spec["small"] if profile["low_vram"] else spec["rec"]
        entry["kv"] = kv if kv in spec["allowed"] else spec["allowed"][0]
    if spec:
        entry["max-context"] = 65536 if profile["low_vram"] else 262144
    else:
        entry["max-context"] = int(summary.get("context") or 8192)
    if profile["low_vram"]:
        entry["vram-reserve-mib"] = 1024
    if ARCH_VISION.get(arch):
        entry["vision"] = "dynamic"
    if profile["blackwell"]:
        if profile["blackwell_count"] >= 2 and ARCH_PEER.get(arch):
            entry["gpu"] = "0,1"
            entry["gpu-mode"] = "peer"
        else:
            entry["gpu"] = "0"
    mem_total = profile["ram_total"] + profile["main_vram"]
    heavy_moe = bool(spec) and int(summary.get("experts") or 0) > 0 and mem_total > 0 and pack_size > 2 * mem_total
    if heavy_moe:
        entry["max-context"] = 65536
        entry["vram-reserve-mib"] = 100
        entry["spec"] = 0
        if arch in ROUTE_FLAG_ARCHS:
            entry["route-prior"] = True
            entry["route-tail-skip"] = True
    return entry


def _gguf_int(kv: dict, arch: str, *keys: str) -> int:
    for key in keys:
        for prefix in (arch + ".", "general."):
            value = kv.get(prefix + key)
            if isinstance(value, (int, float)) and not isinstance(value, bool):
                return int(value)
    return 0


def gguf_summary(pack_meta: dict) -> dict:
    """From the pack's gguf_kv: architecture, layers, heads/KV heads, context, experts, sampling — for the panel and the KV estimate."""
    kv = pack_meta.get("gguf_kv") or {}
    arch = str(kv.get("general.architecture") or "")
    block_count = _gguf_int(kv, arch, "block_count")
    context = _gguf_int(kv, arch, "context_length")
    n_head = _gguf_int(kv, arch, "attention.head_count", "head_count")
    n_kv = _gguf_int(kv, arch, "attention.head_count_kv", "head_count_kv", "attention.head_count")
    emb = _gguf_int(kv, arch, "embedding_length")
    head_dim = _gguf_int(kv, arch, "attention.key_length", "attention.value_length", "head_dim")
    if not head_dim and n_head and emb:
        head_dim = emb // n_head
    interval = max(1, _gguf_int(kv, arch, "full_attention_interval"))
    kv_layers = block_count // interval if block_count and interval > 1 else block_count
    return {
        "kv_layers": kv_layers,
        "arch": arch,
        "block_count": block_count,
        "context": context,
        "n_head": n_head,
        "n_kv": n_kv or n_head,
        "head_dim": head_dim,
        "embedding": emb,
        "experts": _gguf_int(kv, arch, "expert_count"),
        "expert_used": _gguf_int(kv, arch, "expert_used_count"),
        "sampling": {
            k[len("general.sampling."):]: kv[k]
            for k in kv
            if str(k).startswith("general.sampling.")
        },
    }


def estimate_kv_per_token(summary: dict) -> int:
    """Upper-bound KV cache per token at --kv int8 (1 byte per value, K and V, only the 'full' layers)."""
    layers = summary.get("kv_layers") or summary.get("block_count")
    if not layers or not summary.get("n_kv") or not summary.get("head_dim"):
        return 0
    return 2 * int(layers) * summary["n_kv"] * summary["head_dim"]


def engine_entry_notes(t: dict, entry: dict) -> list[str]:
    """Official model limits from the engine's docs/models/models.json (type, context, GPU, input)."""
    if not entry:
        return []
    mtype = str(entry.get("type") or "").strip()
    inputs = ", ".join(str(x) for x in (entry.get("input") or []) if x)
    max_context = int(entry.get("maxContext") or 0)
    max_gpus = int(entry.get("maxGpus") or 0)
    if not (mtype or inputs or max_context or max_gpus):
        return []

    def num(n: int) -> str:
        return f"{n:,}".replace(",", " ") if n else "?"

    return [tr("Engine limits: {type} model, context up to {ctx} tokens, up to {gpus} GPU(s), inputs: {inputs}.").format(
        type=mtype or "?", ctx=num(max_context), gpus=max_gpus or "?", inputs=inputs or "?",
    )]


def build_model_advice(t: dict, size: int, summary: dict, pack_meta: dict, hw: dict, entry: dict) -> list[str]:
    """What to say about the model on this machine. FACTS ONLY, no 'will it fit' predictions:
        last year's numeric guesses (whole file in VRAM/RAM) were wrong for MoE — there the engine keeps
        part of the weights in memory and pages the experts from disk, so a big model works fine.
        Hence no more 'tight / take a lighter quant': explain the essence and show the numbers; the
        honest speed comes from a measurement (benchmark history). The review prints hardware and engine limits separately."""
    advice: list[str] = []
    gpus = hw.get("gpus") or []
    if not gpus:
        advice.append(tr("GPU inference needs an NVIDIA Blackwell (sm_120) card; no GPU was detected, so this model will not run here."))
        return advice
    blackwell = [g for g in gpus if str(g.get("cc", "")).startswith("12.")]
    if not blackwell:
        g = gpus[0]
        advice.append(tr("{gpu} (sm {cc}) is not Blackwell: the engine runs GPU inference on Blackwell only (older cards serve as a second peer card for some models).").format(gpu=g["name"], cc=g.get("cc") or "?"))
        return advice

    experts = int(summary.get("experts") or 0)
    active = int(summary.get("expert_used") or 0)
    if experts:
        advice.append(tr("MoE: {experts} experts, {active} active. The whole pack is {size} — that is the point of MoE: part of the weights stays in memory, the rest streams from disk, so speed depends on the disk.").format(experts=experts, active=active, size=format_bytes(size, t)))
    elif size:
        advice.append(tr("Dense model: all {size} of weights must stay in memory.").format(size=format_bytes(size, t)))

    kv_rate = estimate_kv_per_token(summary)
    if kv_rate:
        advice.append(tr("KV cache estimate (--kv int8): up to {kv} per 1024 tokens.").format(kv=format_bytes(kv_rate * 1024, t)))
    return advice


def format_hw_hardware(t: dict, hw: dict) -> list[str]:
    lines = []
    gpus = hw.get("gpus") or []
    if not gpus:
        lines.append(tr("GPU: not detected"))
    else:
        for g in gpus:
            lines.append(tr("GPU: {gpu} — {vram} (sm {cc})").format(
                gpu=g["name"], vram=format_bytes(int(g["vram"]), t), cc=g.get("cc") or "?",
            ))
    if hw.get("ram_total"):
        lines.append(tr("RAM: {free} available of {total}").format(
            free=format_bytes(int(hw.get("ram_avail") or 0), t), total=format_bytes(int(hw["ram_total"]), t),
        ))
    if hw.get("cpus"):
        lines.append(tr("CPU: {n} cores").format(n=hw["cpus"]))
    return lines


def _find_target_config_file(models_dir: Path, service: str) -> Path:
    candidates = [
        ENGINE_DEFAULT_CONFIG,
        models_dir / "config.json",
        models_dir / "config" / "config.json",
        models_dir.parent / "config.json",
        models_dir.parent / "config" / "config.json",
        Path(f"/opt/{service}/config.json"),
        Path(f"/opt/{service}/config/config.json"),
        Path("/opt/Basalt/config.json"),
        Path("/opt/basalt/config.json"),
        Path.home() / ".config" / service / "config.json",
        Path.home() / ".config" / "basalt" / "config.json",
    ]
    for c in candidates:
        if c.is_file():
            return c

    for root in (models_dir, models_dir.parent, Path(f"/opt/{service}"), Path("/opt/Basalt"), ENGINE_HOME_DIR):
        if not root.is_dir():
            continue
        for ext in (".toml", ".yaml", ".yml", ".ini", ".conf", ".env"):
            for name in (f"config{ext}", f"settings{ext}", ".env"):
                p = root / name
                if p.is_file():
                    return p

    return models_dir / "config.json"


def resolve_basalt_config_path(cfg: dict, sudo_fn=None) -> Path | None:
    """Engine config path: the `basalt_config` setting wins, otherwise auto-detection."""
    configured = str(cfg.get("basalt_config") or "").strip()
    if configured:
        return Path(os.path.expanduser(configured))
    argv, work_dir = _service_argv_and_dir(cfg, sudo_fn)
    return _find_basalt_config_path(cfg, argv, work_dir)


def _write_text_file(path: Path, text: str, sudo_fn=None) -> str:
    """Write the file as the current user; sudo tee only if the direct write failed. '' on success."""
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return ""
    except OSError as exc:
        direct_err = str(exc)
    if sudo_fn is None:
        return direct_err
    parent = sudo_fn(["mkdir", "-p", str(path.parent)])
    if getattr(parent, "returncode", 1) != 0:
        return str(getattr(parent, "stderr", "") or "").strip() or direct_err
    res = sudo_fn(["tee", str(path)], text)
    if getattr(res, "returncode", 1) != 0:
        return str(getattr(res, "stderr", "") or "").strip() or f"exit {getattr(res, 'returncode', 1)}"
    return ""


def read_text_file_privileged(path: Path, sudo_fn=None) -> tuple[str, str]:
    """Reads a possibly root-owned file. Returns (text, error)."""
    try:
        return path.read_text(encoding="utf-8", errors="replace"), ""
    except OSError as exc:
        if sudo_fn is None:
            return "", str(exc)
    res = sudo_fn(["cat", str(path)])
    if getattr(res, "returncode", 1) != 0:
        return "", str(getattr(res, "stderr", "") or "").strip() or f"exit {getattr(res, 'returncode', 1)}"
    return str(getattr(res, "stdout", "") or ""), ""


def _backup_text_file(path: Path, sudo_fn=None) -> str:
    """Backup of an existing file before overwriting: <name>.bak-YYYYmmdd-HHMMSS. '' on success."""
    try:
        if not path.is_file():
            return ""
    except OSError as exc:
        return f"backup failed: {exc}"
    bak = path.with_name(f"{path.name}.bak-{time.strftime('%Y%m%d-%H%M%S')}")
    n = 1
    while bak.exists():
        bak = path.with_name(f"{path.name}.bak-{time.strftime('%Y%m%d-%H%M%S')}-{n}")
        n += 1
    direct_err = ""
    try:
        shutil.copy2(path, bak)
        return ""
    except OSError as exc:
        direct_err = str(exc)
        if sudo_fn is None:
            return f"backup failed: {direct_err}"
    try:
        res = sudo_fn(["cp", "-p", "--", str(path), str(bak)])
    except TypeError:
        return f"backup failed: {direct_err}"
    if getattr(res, "returncode", 1) != 0:
        stderr = str(getattr(res, "stderr", "") or "").strip()
        return f"backup failed: {stderr or 'cp exit ' + str(getattr(res, 'returncode', 1))}"
    return ""


def write_text_file_privileged(path: Path, text: str, sudo_fn=None) -> str:
    """Writes a possibly root-owned file. Returns '' on success, error text otherwise.
        Always creates a backup before overwriting; on backup failure the write is not performed."""
    backup_err = _backup_text_file(path, sudo_fn)
    if backup_err:
        return backup_err
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return ""
    except OSError as exc:
        direct_err = str(exc)
    if sudo_fn is None:
        return direct_err
    try:
        res = sudo_fn(["tee", str(path)], text)
    except TypeError:
        return direct_err
    if getattr(res, "returncode", 1) != 0:
        return str(getattr(res, "stderr", "") or "").strip() or f"exit {getattr(res, 'returncode', 1)}"
    return ""


def sudo_password_hash(password: str, salt: str) -> str:
    return hashlib.sha256((salt + password).encode("utf-8")).hexdigest()


def make_sudo_password_salt() -> str:
    return secrets.token_hex(16)


def remove_model_from_config(cfg_file: Path, model_path: Path, sudo_fn=None) -> int:
    """Remove the deleted model's entries from the engine config (dict entries, strings and legacy 'model').
        Matching: exact path, realpath, or a relative/single-dir entry with the same name.
        Returns the number of removed entries; raises OSError on write failure."""
    raw, _ = read_text_file_privileged(cfg_file, sudo_fn)
    if not raw.strip():
        return 0
    data = json.loads(raw)
    if not isinstance(data, dict):
        return 0
    target = str(model_path)
    try:
        resolved = str(model_path.resolve())
    except OSError:
        resolved = target

    def same(value: object) -> bool:
        v = str(value or "").strip()
        if not v:
            return False
        if v == target:
            return True
        cand = Path(os.path.expanduser(v))
        if cand.name != model_path.name:
            return False
        if not cand.is_absolute() or cand.parent == model_path.parent:
            return True
        try:
            return str(cand.resolve()) == resolved
        except OSError:
            return False

    removed = 0
    models = data.get("models")
    if isinstance(models, list):
        kept = [e for e in models if not same(e.get("model") if isinstance(e, dict) else e)]
        removed = len(models) - len(kept)
        if removed:
            data["models"] = kept
    single = data.get("model")
    if isinstance(single, str) and same(single):
        del data["model"]
        removed += 1
    if removed:
        err = write_text_file_privileged(cfg_file, json.dumps(data, ensure_ascii=False, indent=2) + "\n", sudo_fn)
        if err:
            raise OSError(err)
    return removed


MODEL_NAME_NOISE_TOKENS = {
    "nvfp4", "mxfp4", "fp8only", "ud", "fn", "it", "instruct", "chat", "base", "sft",
    "slim", "official", "gguf", "ggml", "unquantized", "original", "safetensors", "nohypo",
}
MODEL_QUANT_RE = re.compile(r"^(?P<pre>iq|dq|nq|qq|hqq|q|mx|nf|fp|f)(?P<num>\d+)(?P<sub>[a-z0-9_]*)$", re.IGNORECASE)
MODEL_FILE_SUFFIXES = (".basalt", ".gguf", ".ggml", ".safetensors", ".bin", ".model", ".updr")


def _model_file_stem(path: Path) -> str:
    stem = path.name
    lowered = stem.lower()
    for suffix in MODEL_FILE_SUFFIXES:
        if lowered.endswith(suffix):
            return stem[: -len(suffix)]
    return stem


MODEL_PART_FILE_RE = re.compile(r"^(?P<base>.+)-(?P<num>\d{2})\.basalt$")


def _model_pack_base(name: str) -> str:
    """Base name of a multi-part pack file (DeepSeek-X-01.basalt -> DeepSeek-X); '' when the name carries no -NN part suffix."""
    match = MODEL_PART_FILE_RE.match(str(name or ""))
    return match.group("base") if match else ""


def _model_pack_part_num(name: str) -> int:
    match = MODEL_PART_FILE_RE.match(str(name or ""))
    return int(match.group("num")) if match else 0


def _pack_part1_path(path: Path) -> Path:
    """Part 1 of the pack the file belongs to (the engine reads a pack through part 1; a plain file stays itself)."""
    if _model_pack_part_num(path.name) == 1:
        return path
    base = _model_pack_base(path.name)
    if not base:
        return path
    return path.with_name(f"{base}-01.basalt")


def _pack_complete_on_disk(path: Path) -> bool:
    """Every part of the pack the file belongs to is on disk (part 1's header carries the part count,
        the engine convention: NAME-01.basalt, NAME-02.basalt, ...). A plain single file — always True."""
    header = inspect_basalt_header(path)
    if not header:
        return True
    if int(header.get("part") or 0) == 0 and int(header.get("extra_parts") or 0) == 0:
        return True
    part1 = _pack_part1_path(path)
    if not part1.is_file():
        return False
    head1 = inspect_basalt_header(part1)
    if not head1:
        return False
    extra = int(head1.get("extra_parts") or 0)
    for k in range(2, extra + 2):
        sibling = _pack_sibling_path(part1, k - 1)
        if sibling is None or not sibling.is_file():
            return False
    return True


def _pack_total_size(path: Path) -> int:
    """Size of the whole pack the file belongs to (all part files on disk); a plain file — its own size."""
    try:
        if _model_pack_part_num(path.name) == 0:
            return path.stat().st_size
        base = _model_pack_base(path.name)
        total = 0
        num = 1
        while num <= 99:
            candidate = path.with_name(f"{base}-{num:02d}.basalt")
            if not candidate.is_file():
                break
            try:
                total += candidate.stat().st_size
            except OSError:
                break
            num += 1
        return total or path.stat().st_size
    except OSError:
        try:
            return path.stat().st_size
        except OSError:
            return 0


def suggest_model_alias(model_path: Path, existing_aliases: list[str]) -> str:
    """Build the alias in the style already used in the engine config: Qwen3.8-FN-UD-IQ3_XXS.basalt -> Qwen3.8-iq3.
        A multi-part pack part drops its -NN suffix (DeepSeek-X-01.basalt -> DeepSeek-X)."""
    stem = _model_file_stem(model_path)
    base = _model_pack_base(model_path.name)
    if base:
        stem = base
    tokens = [tok for tok in re.split(r"[- ]+", stem) if tok]

    quant = ""
    quant_idx = -1
    for idx in range(len(tokens) - 1, -1, -1):
        match = MODEL_QUANT_RE.fullmatch(tokens[idx])
        if match is None:
            continue
        prefix = match.group("pre").lower()
        sub = match.group("sub").strip("_").lower()
        if prefix in ("mx", "nf", "fp", "f"):
            quant = f"{prefix.upper()}{match.group('num')}"
        else:
            quant = f"{prefix}{match.group('num')}"
            if sub.startswith("k"):
                quant += sub.replace("_", "")
        quant_idx = idx
        break

    name_tokens = [
        tok for idx, tok in enumerate(tokens) if idx != quant_idx and tok.lower() not in MODEL_NAME_NOISE_TOKENS
    ]
    alias = "-".join(name_tokens + ([quant] if quant else [])) or model_path.stem

    taken = {a.strip().lower() for a in existing_aliases if a.strip()}
    if alias.lower() in taken:
        taken.add(alias)
        counter = 2
        while f"{alias}-{counter}".lower() in taken:
            counter += 1
        alias = f"{alias}-{counter}"
    return alias


def _model_entry_defaults(
    entries: list[dict],
    alias: str,
    *,
    arch: str | None = None,
    summary: dict | None = None,
    hardware: dict | None = None,
    pack_size: int = 0,
) -> dict:
    """Fields for a new model entry.
        
        If `arch` and `hardware` are given, the values are picked for the machine and the pack's
        architecture (`suggest_model_entry`), NOT copied from a neighbouring model: otherwise a DeepSeek
        could get `kv: int8` copied from Qwen, which the engine rejects. Otherwise (old path) — the fields
        are copied from a similar already-tuned model (max-context, vision, gpu, kv...)."""
    if arch is not None and hardware is not None:
        return suggest_model_entry(arch, summary or {}, hardware, pack_size=pack_size)
    named = [entry for entry in entries if isinstance(entry, dict)]
    if not named:
        return {}
    family = alias.lower().rsplit("-", 1)[0] if "-" in alias else alias.lower()
    match: dict | None = None
    if family:
        for entry in named:
            entry_alias = str(entry.get("alias") or "").lower()
            if entry_alias == family or entry_alias.startswith(family + "-"):
                match = entry
    if match is None:
        match = named[-1]
    return {key: value for key, value in match.items() if key not in ("alias", "model")}


def register_model_in_config(
    model_path: Path,
    models_dir: Path,
    service: str,
    cfg: dict | None = None,
    alias: str = "",
    sudo_fn=None,
    entry_defaults: dict | None = None,
) -> tuple[str, str]:
    """Add or update a model entry in the engine config. Returns (config path, alias).
        
        `entry_defaults` — ready fields for the new entry (hardware-suggested form). When given,
        they are used; otherwise the fields come from a similar entry (`_model_entry_defaults`)."""
    cfg_file = resolve_basalt_config_path(cfg or {}, sudo_fn)
    if cfg_file is None or not cfg_file.is_file():
        cfg_file = _find_target_config_file(models_dir, service)
    cfg_file.parent.mkdir(parents=True, exist_ok=True)
    model_str = str(model_path)

    if cfg_file.suffix.lower() == ".json":
        data: dict = {}
        raw, _ = read_text_file_privileged(cfg_file, sudo_fn)
        if raw.strip():
            try:
                loaded = json.loads(raw)
                if isinstance(loaded, dict):
                    data = loaded
            except ValueError:
                data = {}

        models_list = data.get("models")
        entries = [entry for entry in models_list if isinstance(entry, dict)] if isinstance(models_list, list) else []
        if isinstance(models_list, list) and (entries or entry_defaults is not None):
            final_alias = (alias or "").strip() or suggest_model_alias(
                model_path, [str(entry.get("alias") or "") for entry in entries]
            )
            defaults = entry_defaults if entry_defaults is not None else _model_entry_defaults(entries, final_alias)
            target = next((entry for entry in entries if str(entry.get("model") or "").strip() == model_str), None)
            if target is None:
                target = {"alias": final_alias, "model": model_str}
                models_list.append(target)
            target["alias"] = final_alias
            target["model"] = model_str
            for key, value in defaults.items():
                target.setdefault(key, value)
        elif isinstance(models_list, list):
            if model_str not in models_list:
                models_list.append(model_str)
            final_alias = model_path.name
        else:
            final_alias = (alias or "").strip() or suggest_model_alias(model_path, [])
            data["models"] = [{"alias": final_alias, "model": model_str}]

        if "model" in data:
            data["model"] = model_str

        err = write_text_file_privileged(
            cfg_file, json.dumps(data, ensure_ascii=False, indent=2) + "\n", sudo_fn
        )
        if err:
            raise OSError(err)
        return str(cfg_file), final_alias

    raw, _ = read_text_file_privileged(cfg_file, sudo_fn)
    lines = raw.splitlines()
    updated = False
    for idx, line in enumerate(lines):
        if re.match(r"^\s*model(?:_path)?\s*[:=]", line, re.IGNORECASE):
            sep = ":" if ":" in line and "=" not in line.split(":", 1)[0] else "="
            lines[idx] = f"model {sep} {json.dumps(model_str)}" if sep == ":" else f"model={json.dumps(model_str)}"
            updated = True
            break
    if not updated:
        lines.append(f"model={json.dumps(model_str)}")
    err = write_text_file_privileged(cfg_file, "\n".join(lines).lstrip("\n") + "\n", sudo_fn)
    if err:
        raise OSError(err)
    return str(cfg_file), (alias or "").strip() or model_path.name


def detect_system_icon_theme() -> str:
    app = QApplication.instance()
    if app is not None:
        win_color = app.palette().color(QPalette.ColorRole.Window)
        if win_color.isValid():
            return "light" if win_color.lightness() >= 128 else "dark"

    kdeglobals = Path.home() / ".config" / "kdeglobals"
    if kdeglobals.exists():
        try:
            text = kdeglobals.read_text(encoding="utf-8", errors="ignore").lower()
            for line in text.splitlines():
                if line.startswith(("colorscheme=", "lookandfeelpackage=")):
                    if "light" in line or ("breeze" in line and "dark" not in line):
                        return "light"
                    if "dark" in line or "obsidian" in line or "nord" in line:
                        return "dark"
        except Exception:
            pass

    gtk_theme = (os.environ.get("GTK_THEME") or "").lower()
    if "dark" in gtk_theme:
        return "dark"
    if "light" in gtk_theme:
        return "light"

    return "dark"


def _migrate_legacy_config() -> None:
    """basalt-manage -> basalt-manager: move the old settings directory once, wholesale."""
    try:
        if CONFIG_PATH.exists() or not (LEGACY_CONFIG_DIR / "config.json").is_file():
            return
        new_dir = CONFIG_PATH.parent
        if not new_dir.exists():
            new_dir.parent.mkdir(parents=True, exist_ok=True)
            os.rename(LEGACY_CONFIG_DIR, new_dir)
        else:
            new_dir.mkdir(parents=True, exist_ok=True)
            shutil.copy2(LEGACY_CONFIG_DIR / "config.json", CONFIG_PATH)
    except OSError:
        pass


def load_config() -> dict:
    _migrate_legacy_config()
    is_first_launch = not CONFIG_PATH.exists()
    defaults = {
        "service": DEFAULT_SERVICE,
        "launch_mode": "command",
        "launch_command": "",
        "models_dir": "",
        "basalt_config": "",
        "engine_dir": "",
        "setup_done": False,
        "hf_owner": DEFAULT_HF_OWNER,
        "monitor_url": DEFAULT_MONITOR_URL,
        "autostart_on_launch": True,
        "show_menu_icons": True,
        "click_left": "monitor",
        "click_middle": "log",
        "update_check_interval_h": 24,
        "keep_prev_versions": 0,
        "poll_ms": 5000,
        "log_lines": 150,
        "lang": "auto",
        "locales_dir": "",
        "icon_theme": detect_system_icon_theme() if is_first_launch else "color",
        "window_sizes": {k: list(v) for k, v in DEFAULT_WINDOW_SIZES.items()},
    }
    if CONFIG_PATH.exists():
        try:
            data = json.loads(CONFIG_PATH.read_text(encoding="utf-8"))
            if isinstance(data, dict):
                defaults.update(data)
        except Exception:
            pass
    if defaults.get("launch_mode") not in ("daemon", "command"):
        defaults["launch_mode"] = "command"
    return defaults


def save_config(cfg: dict) -> None:
    CONFIG_PATH.parent.mkdir(parents=True, exist_ok=True)
    CONFIG_PATH.write_text(json.dumps(cfg, ensure_ascii=False, indent=2), encoding="utf-8")


def _clamp_size_to_screen(w: int, h: int) -> tuple[int, int]:
    """The window must not open larger than the screen: a saved size may have come from a bigger
        monitor (or an HD laptop moved to a desktop). availableGeometry already excludes the taskbar."""
    try:
        screen = QGuiApplication.primaryScreen()
        if screen is None:
            return w, h
        avail = screen.availableGeometry()
        return min(w, int(avail.width() * 0.9)), min(h, int(avail.height() * 0.9))
    except Exception:
        return w, h


def _compact_spin(spin, width: int = 75) -> None:
    spin.setMaximumWidth(width)


def _get_saved_window_size(cfg: dict, key: str, fallback: tuple[int, int]) -> tuple[int, int]:
    sizes = cfg.get("window_sizes")
    if isinstance(sizes, dict):
        entry = sizes.get(key)
        if isinstance(entry, (list, tuple)) and len(entry) >= 2:
            try:
                w, h = int(entry[0]), int(entry[1])
                if w >= 200 and h >= 150:
                    return _clamp_size_to_screen(w, h)
            except (TypeError, ValueError):
                pass
    return _clamp_size_to_screen(*fallback)


def _get_saved_window_pos(cfg: dict, key: str) -> tuple[int, int] | None:
    sizes = cfg.get("window_sizes")
    if isinstance(sizes, dict):
        entry = sizes.get(key)
        if isinstance(entry, (list, tuple)) and len(entry) == 4:
            try:
                return int(entry[2]), int(entry[3])
            except (TypeError, ValueError):
                pass
    return None


def _pos_on_any_screen(x: int, y: int, w: int, h: int) -> bool:
    rect = QRect(x, y, w, h)
    try:
        screens = QGuiApplication.screens()
    except Exception:
        return True
    for screen in screens:
        if rect.intersects(screen.availableGeometry()):
            return True
    return False


def _save_window_size(cfg: dict, key: str, width: int, height: int) -> None:
    if width < 200 or height < 150:
        return
    sizes = cfg.get("window_sizes")
    if not isinstance(sizes, dict):
        sizes = {}
    if sizes.get(key) == [width, height]:
        return
    sizes[key] = [width, height]
    cfg["window_sizes"] = sizes
    save_config(cfg)


def _save_window_geometry(cfg: dict, key: str, width: int, height: int,
                          x: int | None = None, y: int | None = None) -> None:
    if width < 200 or height < 150:
        return
    sizes = cfg.get("window_sizes")
    if not isinstance(sizes, dict):
        sizes = {}
    entry = [width, height] + ([x, y] if x is not None and y is not None else [])
    if sizes.get(key) == entry:
        return
    sizes[key] = entry
    cfg["window_sizes"] = sizes
    save_config(cfg)


def _save_split_sizes(cfg: dict, key: str, sizes: list[int]) -> None:
    """Remember the model window's splitter section sizes."""
    clean = [int(s) for s in sizes if isinstance(s, int) and s > 0]
    if len(clean) < 2 or sum(clean) < 120:
        return
    saved = cfg.get("split_sizes")
    if not isinstance(saved, dict):
        saved = {}
    if saved.get(key) == clean:
        return
    saved[key] = clean
    cfg["split_sizes"] = saved
    save_config(cfg)


def _get_saved_split_sizes(cfg: dict, key: str) -> list[int]:
    saved = cfg.get("split_sizes")
    if isinstance(saved, dict):
        entry = saved.get(key)
        if isinstance(entry, list) and len(entry) >= 2 and all(isinstance(v, int) and v > 0 for v in entry):
            return list(entry)
    return []


def _extract_version_string(text: str) -> str:
    for line in (text or "").splitlines():
        s = line.strip()
        if not s:
            continue
        m = re.search(r"v?\d+\.\d+(?:\.\d+)?(?:[-+][A-Za-z0-9._-]+)?", s)
        if m:
            return m.group(0)
    return ""


def _query_systemd(sudo_fn, args: list[str]):
    """Read unit info without root; sudo is used only if the plain call fails."""
    res = None
    try:
        res = subprocess.run(["systemctl", *args], text=True, capture_output=True)
        if res.returncode == 0:
            return res
    except Exception:
        res = None
    if sudo_fn is None:
        return res
    try:
        fallback = sudo_fn(["systemctl", *args])
    except Exception:
        return res
    return fallback if getattr(fallback, "returncode", 1) == 0 else res


def _resolve_engine_target(service: str, sudo_fn) -> tuple[Path | None, Path | None]:
    exec_path: Path | None = None
    work_dir: Path | None = None

    res_show = _query_systemd(
        sudo_fn, ["show", service, "-p", "ExecStart", "-p", "WorkingDirectory", "--value"]
    )
    if res_show is not None and res_show.returncode == 0:
        lines = [ln.strip() for ln in res_show.stdout.splitlines() if ln.strip()]
        if lines:
            m_path = re.search(r"path=([^\s;]+)", lines[0])
            raw_exec = m_path.group(1) if m_path else ""
            if not raw_exec:
                try:
                    parts = shlex.split(lines[0])
                    if parts:
                        raw_exec = parts[0]
                except Exception:
                    raw_exec = ""
            if raw_exec:
                exec_path = Path(raw_exec)
        if len(lines) > 1 and lines[1] not in ("", "[not set]"):
            work_dir = Path(lines[1])

    if work_dir is None and exec_path is not None:
        parent = exec_path.parent
        if parent.name == "bin" and parent.parent not in (Path("/"), Path("/usr"), Path("/usr/local")):
            work_dir = parent.parent
        elif str(parent) not in ("", "/", "/usr/bin", "/bin", "/usr/local/bin"):
            work_dir = parent

    if work_dir is None:
        for cand in (Path(f"/opt/{service}"), *LEGACY_ENGINE_DIRS, ENGINE_DEFAULT_DIR):
            if cand.exists():
                work_dir = cand
                break

    return exec_path, work_dir


def _extract_paths_from_config_file(cfg_path: Path, base_dir: Path) -> list[Path]:
    found: list[Path] = []
    if not cfg_path.is_file():
        return found
    try:
        raw = cfg_path.read_text(encoding="utf-8", errors="ignore")
    except Exception:
        return found

    key_pattern = re.compile(
        r"""(?:models?[_-]?(?:dir|path|folder)|cache[_-]?dir|hf[_-]?(?:home|hub[_-]?cache)|data[_-]?dir)\s*[:=]\s*["']?([^"'\n,#;}\]]+)["']?""",
        re.IGNORECASE,
    )
    for m in key_pattern.finditer(raw):
        val = m.group(1).strip().rstrip(",")
        if not val:
            continue
        p = Path(os.path.expanduser(val))
        if not p.is_absolute():
            p = (base_dir / p).resolve()
        found.append(p.parent if p.suffix == ".basalt" else p)

    for m in re.finditer(r"""["']?([^\s"':=;,}\]]+\.basalt)["']?""", raw):
        p = Path(os.path.expanduser(m.group(1).strip()))
        if not p.is_absolute():
            p = (base_dir / p).resolve()
        found.append(p.parent)

    return found


def _is_systemd_path(p: Path) -> bool:
    s = str(p)
    return s == "/lib/systemd" or s.startswith(
        ("/lib/systemd/", "/etc/systemd/", "/usr/lib/systemd/", "/usr/share/systemd/", "/run/systemd/")
    )


def _is_system_last_resort(p: Path) -> bool:
    s = str(p)
    if p.name == "bin":
        return True
    for root in ("/etc", "/usr", "/run", "/proc", "/sys", "/dev", "/boot"):
        if s == root or s.startswith(root + "/"):
            return True
    return (s == "/var" or s.startswith("/var/")) and s != "/var/lib" and not s.startswith("/var/lib/")


def resolve_models_dir(cfg: dict, sudo_fn) -> Path:
    configured = str(cfg.get("models_dir") or "").strip()
    if configured:
        return Path(os.path.expanduser(configured))

    service = str(cfg.get("service") or DEFAULT_SERVICE)
    exec_path, work_dir = _resolve_engine_target(service, sudo_fn)
    candidate_dirs: list[Path] = []
    config_files: list[Path] = []

    for env_var in ("BASALT_MODELS_DIR", "MODELS_DIR", "HF_HUB_CACHE", "HF_HOME"):
        val = os.environ.get(env_var, "").strip()
        if val:
            p = Path(os.path.expanduser(val))
            candidate_dirs.append(p.parent if p.name == "huggingface" and p.parent.name == ".cache" else p)

    unit_texts: list[str] = []
    res_show = _query_systemd(
        sudo_fn, ["show", service, "-p", "ExecStart", "-p", "WorkingDirectory", "-p", "Environment", "--value"]
    )
    if res_show is not None and res_show.returncode == 0 and res_show.stdout:
        unit_texts.append(res_show.stdout)

    res_cat = _query_systemd(sudo_fn, ["cat", service])
    if res_cat is not None and res_cat.returncode == 0 and res_cat.stdout:
        unit_texts.append(res_cat.stdout)

    config_exts = {".json", ".toml", ".yaml", ".yml", ".ini", ".conf", ".env"}
    for txt in unit_texts:
        for tok in re.findall(r"(/[^\s\"';]+)", txt):
            p = Path(tok)
            if exec_path is not None and p == exec_path:
                continue
            if p.suffix.lower() in (".service", ".timer", ".socket", ".target") or _is_systemd_path(p):
                continue
            if p.suffix.lower() in config_exts:
                config_files.append(p)
            elif p.suffix == ".basalt":
                candidate_dirs.insert(0, p.parent)
            elif p.is_dir() and p.name != "bin":
                candidate_dirs.append(p)
            elif p.is_file() and p.parent.is_dir() and p.parent.name != "bin":
                candidate_dirs.append(p.parent)

    search_roots: list[Path] = []
    for root in (
        work_dir,
        Path(f"/opt/{service}"),
        *LEGACY_ENGINE_DIRS,
        ENGINE_DEFAULT_DIR,
        Path(f"/etc/{service}"),
        ENGINE_HOME_DIR,
        Path.home() / ".config" / service,
        Path.home() / ".config" / "basalt",
    ):
        if root is not None and root not in search_roots and root.is_dir():
            search_roots.append(root)

    for root in search_roots:
        for name in ("config.json", "config.toml", "config.yaml", "config.yml", "config.ini", "settings.json", ".env"):
            f = root / name
            if f.is_file() and f not in config_files:
                config_files.append(f)
        cfg_sub = root / "config"
        if cfg_sub.is_dir():
            for f in sorted(cfg_sub.iterdir()):
                if f.is_file() and f.suffix.lower() in config_exts and f not in config_files:
                    config_files.append(f)

    for cfg_file in config_files:
        base = work_dir if work_dir and work_dir.is_dir() else cfg_file.parent
        for p in _extract_paths_from_config_file(cfg_file, base):
            candidate_dirs.insert(0, p)

    if work_dir is not None and work_dir.name != "bin":
        candidate_dirs.append(work_dir)
    if exec_path is not None and exec_path.parent.name == "bin":
        parent_dir = exec_path.parent.parent
        if parent_dir not in (Path("/"), Path("/usr"), Path("/usr/local")):
            candidate_dirs.append(parent_dir)

    for fallback in (
        DEFAULT_MODELS_DIR,
        Path.home() / "Basalt",
        Path.home() / "Models",
        Path(f"/opt/{service}"),
        *LEGACY_ENGINE_DIRS,
        ENGINE_DEFAULT_DIR,
        Path(f"/var/lib/{service}"),
    ):
        candidate_dirs.append(fallback)

    seen: set[Path] = set()
    ordered: list[Path] = []
    for cand in candidate_dirs:
        if cand not in seen:
            seen.add(cand)
            ordered.append(cand)

    for cand in ordered:
        if not cand.is_dir():
            continue
        if list(cand.glob("*.basalt")):
            return cand
        for sub in cand.iterdir():
            if sub.is_dir() and sub.name != "bin" and list(sub.glob("*.basalt")):
                return sub

    for cand in ordered:
        if cand.is_dir() and (cand / ".cache" / "huggingface" / "download").is_dir():
            return cand

    for cand in ordered:
        if cand.is_dir() and cand.name != "bin" and not _is_system_last_resort(cand):
            return cand

    return DEFAULT_MODELS_DIR


def _models_dir_fingerprint(dir_path) -> tuple | None:
    try:
        entries = []
        for p in sorted(Path(dir_path).iterdir()):
            n = p.name
            if n.endswith(".basalt") or n.endswith(".part") or ".part.sha-bad-" in n:
                st = p.stat()
                entries.append((n, st.st_size, st.st_mtime_ns))
        return tuple(entries)
    except OSError:
        return None


def _http_open(url: str, timeout: int = 15, headers: dict[str, str] | None = None):
    req = urllib.request.Request(url, headers=headers or {"User-Agent": "basalt-manager"})
    return urllib.request.urlopen(req, timeout=timeout)


def _http_json(url: str, timeout: int = 15, headers: dict[str, str] | None = None):
    with _http_open(url, timeout, headers) as resp:
        return json.loads(resp.read().decode("utf-8", errors="replace"))


def fetch_hf_models_catalog(owner: str = DEFAULT_HF_OWNER) -> tuple[list[str], dict[str, dict[str, dict]]]:
    repos_raw = _http_json(f"https://huggingface.co/api/models?author={owner}&limit=100")
    repos = [item["id"] for item in repos_raw if item.get("id")]
    trees: dict[str, dict[str, dict]] = {}

    for r in repos:
        entries = _http_json(f"https://huggingface.co/api/models/{r}/tree/main")
        trees[r] = {
            x["path"]: x
            for x in entries
            if isinstance(x, dict) and "path" in x and str(x["path"]).endswith(".basalt")
        }

    return repos, trees


def search_hf_basalt_models(query: str, cancel=None, progress=None) -> tuple[list[dict], str]:
    """Search .basalt files across all suitable HF repositories (not only the official owner).
        
        HF searches its own repos by whole words only, so the query is treated broadly:
        we enumerate sources — the full query, each word alone (multi-word queries) and
        the tag filter=<first word> — each source is paged to its end (Link rel='next').
        Repository trees are walked in parallel; a repository counts as ours when
        the query is a substring of its id (any case), or all words are in the id,
        or it was found by the tag — from such a repo we take all .basalt files; from the others —
        files whose name contains a query word as a substring. Name dedup is case-insensitive.
        A partial result is normal: a failed source or repository is skipped."""
    tokens = [t.lower() for t in re.split(r"[^0-9A-Za-z]+", query.strip()) if t]
    if not tokens:
        return [], ""
    q = query.strip().lower()

    repos: dict[str, int] = {}
    tag_repos: set[str] = set()
    first_err = ""

    def _page(url: str):
        resp = _http_open(url)
        raw = resp.read().decode("utf-8", errors="replace")
        link = resp.headers.get("Link") or "" if hasattr(resp, "headers") else ""
        return json.loads(raw), link

    def _next_link(link: str) -> str:
        for part in link.split(","):
            if 'rel="next"' in part:
                url = part.split(";")[0].strip().strip("<>")
                return "https://huggingface.co" + url if url.startswith("/") else url
        return ""

    def _collect(src: str, is_tag: bool):
        nonlocal first_err
        url = f"https://huggingface.co/api/models?{src}&sort=downloads&direction=-1&limit=100"
        for _ in range(15):
            if cancel is not None and cancel():
                return
            try:
                items, link = _page(url)
            except Exception as exc:
                if not first_err:
                    first_err = str(exc)
                return
            for item in items if isinstance(items, list) else []:
                rid = item.get("id") if isinstance(item, dict) else None
                if rid and rid not in repos:
                    repos[rid] = len(repos)
                    if is_tag:
                        tag_repos.add(rid)
            url = _next_link(link)
            if not url:
                return

    sources = [(f"search={quote(query.strip())}", False)]
    if len(tokens) > 1:
        sources += [(f"search={quote(t)}", False) for t in tokens]
    sources.append((f"filter={quote(tokens[0])}", True))
    for src, is_tag in sources:
        _collect(src, is_tag)
    if not repos:
        return [], first_err

    candidates = list(repos)
    total = len(candidates)

    def scan(idx_repo: tuple[int, str]) -> tuple[int, list[dict]]:
        idx, r = idx_repo
        if cancel is not None and cancel():
            return idx, []
        rl = r.lower()
        keep_all = q in rl or all(t in rl for t in tokens) or r in tag_repos
        try:
            entries = _http_json(f"https://huggingface.co/api/models/{r}/tree/main")
        except Exception:
            return idx, []
        out: list[dict] = []
        for x in entries if isinstance(entries, list) else []:
            path = str(x.get("path") or "") if isinstance(x, dict) else ""
            if not path.endswith(".basalt") or "/" in path:
                continue
            pl = path.lower()
            if not (keep_all or any(t in pl for t in tokens)):
                continue
            lfs = (x.get("lfs") or {}) if isinstance(x.get("lfs"), dict) else {}
            out.append(
                {
                    "name": path,
                    "repo": r,
                    "size": lfs.get("size", x.get("size")),
                    "oid": str(lfs.get("oid") or ""),
                    "download_url": f"https://huggingface.co/{r}/resolve/main/{path}",
                    "official": False,
                }
            )
        return idx, out

    per_repo: dict[int, list[dict]] = {}
    with ThreadPoolExecutor(max_workers=6) as ex:
        futures = [ex.submit(scan, pair) for pair in enumerate(candidates)]
        done = 0
        for fut in as_completed(futures):
            try:
                idx, out = fut.result()
            except Exception:
                continue
            per_repo[idx] = out
            done += 1
            if progress is not None:
                progress(done, total)
            if cancel is not None and cancel():
                break

    found: dict[str, dict] = {}
    for i in range(total):
        for item in per_repo.get(i, []):
            key = str(item["name"]).lower()
            if key not in found:
                found[key] = item
    return list(found.values()), ""


def scan_local_and_remote_models(models_dir: Path, owner: str = DEFAULT_HF_OWNER) -> dict:
    if not models_dir.exists() or not models_dir.is_dir():
        raise FileNotFoundError(str(models_dir))

    meta_dir = models_dir / ".cache" / "huggingface" / "download"
    hf_error = ""
    hf_kind = "network"
    try:
        repos, trees = fetch_hf_models_catalog(owner=owner)
    except Exception as exc:
        repos, trees = [], {}
        hf_error = str(exc)
        hf_kind = classify_net_error(exc)[0]

    remote_by_file: dict[str, tuple[str, dict, str]] = {}
    for repo in repos:
        for fname, entry in trees.get(repo, {}).items():
            lfs = entry.get("lfs") or {}
            r_size = lfs.get("size", entry.get("size"))
            r_oid = str(lfs.get("oid") or "")
            download_url = f"https://huggingface.co/{repo}/resolve/main/{fname}"
            if fname not in remote_by_file:
                remote_by_file[fname] = (repo, {"size": r_size, "oid": r_oid, "raw": entry}, download_url)

    local_rows: list[dict] = []
    local_names: set[str] = set()

    for f in sorted(models_dir.glob("*.basalt")):
        fname = f.name
        local_names.add(fname)
        meta_path = meta_dir / f"{fname}.metadata"

        repo = None
        etag = ""
        meta_url = ""
        if meta_path.exists():
            mlines = meta_path.read_text(errors="ignore").splitlines()
            if len(mlines) > 0:
                meta_url = mlines[0].strip()
            if len(mlines) > 1:
                etag = mlines[1].strip().strip('"')
            m = re.search(r"https://huggingface\.co/([\w.-]+/[\w.-]+)/(?:resolve|raw)/", "\n".join(mlines))
            if m:
                repo = m.group(1)

        rem = remote_by_file.get(fname)
        found_repo = repo or (rem[0] if rem else "")
        r_size = rem[1]["size"] if rem else None
        r_oid = rem[1]["oid"] if rem else ""
        download_url = meta_url if meta_url.startswith("http") else (rem[2] if rem else "")

        l_size = f.stat().st_size
        mtime = datetime.fromtimestamp(f.stat().st_mtime).strftime("%Y-%m-%d %H:%M:%S")

        if rem is None:
            status = "not_on_hf"
            has_update = False
        else:
            hash_ok = (not etag) or (not r_oid) or (etag == r_oid)
            size_ok = (r_size is None) or (l_size == r_size)
            has_update = not (size_ok and hash_ok)
            status = "update_available" if has_update else "up_to_date"

        local_rows.append(
            {
                "name": fname,
                "path": f,
                "meta_path": meta_path if meta_path.exists() else None,
                "repo": found_repo,
                **({"official": False} if found_repo and not found_repo.startswith(owner + "/") else {}),
                "status": status,
                "has_update": has_update,
                "local_size": l_size,
                "remote_size": r_size,
                "etag": etag,
                "remote_oid": r_oid,
                "mtime": mtime,
                "download_url": download_url,
            }
        )

    remote_only: list[dict] = []
    for fname, (repo, rinfo, dl_url) in sorted(remote_by_file.items()):
        if fname not in local_names:
            remote_only.append(
                {
                    "name": fname,
                    "repo": repo,
                    "size": rinfo["size"],
                    "oid": rinfo["oid"],
                    "download_url": dl_url,
                }
            )

    return {"local": local_rows, "remote_only": remote_only, "catalog": trees, "hf_error": hf_error, "hf_kind": hf_kind}


def _repo_from_hf_url(url: str) -> str:
    """owner/name from an HF resolve URL ('.../co/<owner>/<name>/resolve/main/f') for the row label."""
    try:
        parts = urlsplit(str(url)).path.strip("/").split("/")
        i = parts.index("resolve")
        if i >= 2:
            return "/".join(parts[:i])
    except ValueError:
        pass
    return ""


def _load_partial_sources() -> dict:
    try:
        data = json.loads(PARTIAL_SOURCES_PATH.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def _write_partial_sources(sources: dict) -> None:
    try:
        PARTIAL_SOURCES_PATH.parent.mkdir(parents=True, exist_ok=True)
        PARTIAL_SOURCES_PATH.write_text(
            json.dumps(sources, ensure_ascii=False, indent=2), encoding="utf-8"
        )
    except OSError:
        pass


def register_partial_source(part_path: Path, url: str, oid: str = "", size: int | None = None) -> None:
    """Record where a .part is downloaded from — so it can be resumed after a restart, even from a third-party repo."""
    if not url:
        return
    entry: dict = {
        "url": url,
        "oid": str(oid or "").strip().lower(),
        "repo": _repo_from_hf_url(url),
        "ts": time.strftime("%Y-%m-%dT%H:%M:%S"),
    }
    try:
        if size and int(size) > 0:
            entry["size"] = int(size)
    except (TypeError, ValueError):
        pass
    sources = _load_partial_sources()
    sources[str(part_path)] = entry
    _write_partial_sources(sources)


def remove_partial_source(part_path: Path) -> None:
    sources = _load_partial_sources()
    if sources.pop(str(part_path), None) is not None:
        _write_partial_sources(sources)


def find_partial_downloads(models_dir: Path) -> list[dict]:
    if not models_dir.is_dir():
        return []
    meta_dir = models_dir / ".cache" / "huggingface" / "download"
    found: list[dict] = []
    for part_file in sorted(models_dir.glob(".*.part")):
        name = part_file.name
        if name.startswith(".") and name.endswith(".part"):
            target_name = name[1:-5]
        elif name.endswith(".part"):
            target_name = name[:-5]
        else:
            target_name = name
        dest_path = models_dir / target_name
        meta_path = meta_dir / f"{target_name}.metadata"
        url = ""
        oid = ""
        if meta_path.is_file():
            mlines = meta_path.read_text(errors="ignore").splitlines()
            if len(mlines) > 0 and mlines[0].strip().startswith("http"):
                url = mlines[0].strip()
            if len(mlines) > 1:
                oid = mlines[1].strip().strip('"').lower()
        found.append(
            {
                "name": target_name,
                "part_path": part_file,
                "dest_path": dest_path,
                "size": part_file.stat().st_size,
                "url": url,
                "oid": oid,
            }
        )
    for bad_file in sorted(models_dir.glob(".*.part.sha-bad-*")):
        marker = ".part.sha-bad-"
        base_name = bad_file.name[1:]
        cut = base_name.find(marker)
        if cut <= 0:
            continue
        target_name = base_name[:cut]
        found.append(
            {
                "name": target_name,
                "part_path": bad_file,
                "dest_path": models_dir / target_name,
                "size": bad_file.stat().st_size,
                "url": "",
                "oid": "",
                "src": {},
                "bad": True,
            }
        )
    sources = _load_partial_sources()
    alive = {str(item["part_path"]) for item in found}
    stale = [key for key in sources if key not in alive]
    if stale:
        for key in stale:
            sources.pop(key, None)
        _write_partial_sources(sources)
    for item in found:
        if item.get("bad"):
            item.setdefault("src", {})
            continue
        entry = sources.get(str(item["part_path"]))
        entry = entry if isinstance(entry, dict) else {}
        item["src"] = entry
        if entry.get("url") and not item["url"]:
            item["url"] = str(entry["url"])
        if entry.get("oid") and not item["oid"]:
            item["oid"] = str(entry["oid"])
    return found


def _parse_total_from_content_range(content_range: str) -> int:
    if not content_range or "/" not in content_range:
        return 0
    total_part = content_range.rsplit("/", 1)[-1].strip()
    if total_part.isdigit():
        return int(total_part)
    return 0


def _keep_previous_version(dest_path: Path) -> Path | None:
    """Keep the previous version before replacing an installed file.
        
        Hidden link .<name>.prev-<date>: a hardlink costs nothing on disk and stays out of the model
        list (the '*.basalt' glob skips hidden names). If hardlinks are unavailable (exFAT/FAT),
        the file is renamed — at least the old copy is not lost. Nothing happens on error."""
    if not dest_path.is_file():
        return None
    prev = dest_path.parent / f".{dest_path.name}.prev-{time.strftime('%Y%m%d-%H%M%S')}"
    try:
        os.link(dest_path, prev)
        return prev
    except OSError:
        pass
    try:
        os.replace(dest_path, prev)
        return prev
    except OSError:
        return None


def _prev_model_of(path: Path) -> str:
    """The model name a backup `.<name>.prev-<stamp>` belongs to ('' when the name is not recognised)."""
    base = path.name[1:] if path.name.startswith(".") else ""
    i = base.rfind(".prev-")
    return base[:i] if i > 0 else ""


def prev_backup_files(models_dir: Path, name: str | None = None) -> list[Path]:
    """Backups `.<name>.prev-*`, newest first (the timestamp is in the name)."""
    pattern = f".{name}.prev-*" if name else ".*.prev-*"
    try:
        return sorted(models_dir.glob(pattern), reverse=True)
    except OSError:
        return []


def prune_prev_backups(models_dir: Path, keep: int, name: str | None = None) -> tuple[int, int]:
    """Silently delete previous-version backups, keeping at most `keep` newest per model.
        
        keep<=0 -> keep none. Returns (removed_count, freed_bytes). We touch STRICTLY the
        `.*/prev-*` pattern: .part, .part.sha-bad-*, *.basalt and .cache are left alone."""
    try:
        keep = max(0, int(keep))
    except (TypeError, ValueError):
        keep = 0
    if models_dir is None or not models_dir.is_dir():
        return 0, 0
    groups: dict[str, list[Path]] = {}
    for p in prev_backup_files(models_dir, name):
        model = _prev_model_of(p) if name is None else name
        if model:
            groups.setdefault(model, []).append(p)
    removed = 0
    freed = 0
    for files in groups.values():
        for stale in files[keep:]:
            try:
                size = stale.stat().st_size
            except OSError:
                size = 0
            try:
                stale.unlink()
                removed += 1
                freed += size
            except OSError:
                pass
    return removed, freed


RESUMABLE_KINDS = frozenset({"timeout", "reset", "dns", "refused", "server", "stream", "network"})

_NET_ERR_KEYS = {
    "timeout": "models_err_timeout",
    "reset": "models_err_reset",
    "dns": "models_err_dns",
    "refused": "models_err_refused",
    "server": "models_err_server",
    "http4xx": "models_err_server",
    "stream": "models_err_stream",
    "verify": "models_err_verify",
    "io": "models_err_io",
    "network": "models_err_network",
}


def net_error_text(kind: str, t: dict | None = None) -> str:
    """Translate a stable network-error code into the interface language (gettext: English key)."""
    return tr(_NET_ERR_EN.get(kind, _NET_ERR_EN["network"]))


class TransferError(Exception):
    """Download failure with classification: kind — stable code for logic, detail — technical
        (usually English) string for the second line/tooltip, retryable — whether to transparently continue from the .part."""

    def __init__(self, kind: str, detail: str, retryable: bool = False):
        super().__init__(detail)
        self.kind = kind
        self.detail = detail
        self.retryable = retryable


def _classify_url_reason(reason: object) -> tuple[str, bool, str]:
    if isinstance(reason, (TimeoutError, socket.timeout)):
        return "timeout", True, str(reason)
    if isinstance(reason, (ConnectionResetError, BrokenPipeError)) or type(reason).__name__ == "RemoteDisconnected":
        return "reset", True, str(reason)
    if isinstance(reason, ConnectionRefusedError):
        return "refused", True, str(reason)
    if isinstance(reason, socket.gaierror):
        return "dns", True, str(reason)
    return "network", True, str(reason)


def classify_net_error(exc: Exception) -> tuple[str, bool, str]:
    """(kind, retryable, detail) from an exception. kind is language-independent — the localized
        text comes from net_error_text(kind, t), so the translation dictionary stays out of worker threads."""
    if isinstance(exc, TransferError):
        return exc.kind, exc.retryable, exc.detail
    status = getattr(exc, "status", None) or getattr(exc, "code", None)
    if isinstance(exc, urllib.error.HTTPError) and status is not None:
        code = int(status)
        if 500 <= code < 600:
            return "server", True, f"HTTP {code}: {exc}"
        return "http4xx", False, f"HTTP {code}: {exc}"
    if isinstance(exc, (TimeoutError, socket.timeout)):
        return "timeout", True, str(exc) or "read timeout"
    if isinstance(exc, urllib.error.URLError):
        reason = getattr(exc, "reason", None)
        if reason is not None:
            return _classify_url_reason(reason)
        return "network", True, str(exc) or "connection failed"
    if isinstance(exc, (ConnectionResetError, BrokenPipeError)) or type(exc).__name__ == "RemoteDisconnected":
        return "reset", True, str(exc) or "connection reset"
    if isinstance(exc, http.client.HTTPException):
        return "reset", True, f"{type(exc).__name__}: {exc}"
    if isinstance(exc, ConnectionRefusedError):
        return "refused", True, str(exc) or "connection refused"
    if isinstance(exc, socket.gaierror):
        return "dns", True, str(exc) or "name resolution failed"
    if isinstance(exc, OSError):
        return "io", False, f"{type(exc).__name__}: {exc}"
    return "network", False, str(exc) or type(exc).__name__


class CancellableWorker(QObject):
    """Common base for background workers: cancel flag + cancel()."""

    def __init__(self, parent=None):
        super().__init__(parent)
        self._cancelled = False

    def cancel(self) -> None:
        self._cancelled = True


def start_worker(
    worker,
    parent,
    connections: dict[str, object] | None = None,
    quit_on: str | None = "done",
    start: bool = True,
) -> QThread:
    """Typical worker launch in a separate thread: started->run, quit_on->quit, deleteLater on completion."""
    thread = QThread(parent)
    worker.moveToThread(thread)
    thread.started.connect(worker.run)
    for signal_name, slot in (connections or {}).items():
        getattr(worker, signal_name).connect(slot)
    if quit_on:
        getattr(worker, quit_on).connect(thread.quit)
    thread.finished.connect(worker.deleteLater)
    thread.finished.connect(thread.deleteLater)
    if start:
        thread.start()
    return thread


def park_zombie(pool: list, thread: QThread | None, worker) -> None:
    """Cancel a live worker and park the thread+worker pair in the pool until it finishes."""
    if thread is None or not thread.isRunning():
        return
    if worker is not None:
        worker.cancel()
    thread.setParent(None)
    zombie = (thread, worker)
    pool.append(zombie)
    thread.finished.connect(lambda: pool.remove(zombie))


class ModelTransferWorker(CancellableWorker):
    progress = pyqtSignal(float, str)
    finished = pyqtSignal(bool, bool, str, str)
    prev_kept = pyqtSignal(str)

    MAX_ATTEMPTS = 2
    RECONNECT_DELAY = 2.5

    def __init__(
        self,
        download_url: str,
        dest_path: Path,
        expected_oid: str = "",
        resume: bool = True,
        t: dict[str, str] | None = None,
        expected_size: int = 0,
        keep_prev: int = 0,
    ):
        super().__init__()
        self.download_url = download_url
        self.dest_path = dest_path
        self.expected_oid = expected_oid.strip().lower()
        try:
            self.expected_size = int(expected_size or 0)
        except (TypeError, ValueError):
            self.expected_size = 0
        try:
            self.keep_prev = max(0, int(keep_prev))
        except (TypeError, ValueError):
            self.keep_prev = 0
        self.resume = resume
        self.t = t or {}
        self._last_downloaded = 0
        self._last_total = 0

    def set_translations(self, t: dict[str, str]):
        self.t = t

    def _emit_progress(self, downloaded: int, total: int):
        if total > 0:
            exact_pct = (downloaded * 100.0) / total
            self.progress.emit(
                exact_pct,
                f"{format_bytes(downloaded, self.t)} / {format_bytes(total, self.t)} ({exact_pct:.2f}%)",
            )
        elif downloaded > 0:
            self.progress.emit(0.0, format_bytes(downloaded, self.t))

    def run(self):
        tmp_path = self.dest_path.parent / f".{self.dest_path.name}.part"
        try:
            self.dest_path.parent.mkdir(parents=True, exist_ok=True)
            if not self.resume and tmp_path.exists():
                tmp_path.unlink()

            for attempt in range(self.MAX_ATTEMPTS):
                if self._cancelled:
                    raise InterruptedError("cancelled")
                try:
                    self._stream_to(tmp_path)
                    break
                except TransferError as exc:
                    if attempt + 1 >= self.MAX_ATTEMPTS or not exc.retryable or self._cancelled:
                        raise
                    if not self._wait_reconnect():
                        raise InterruptedError("cancelled")
                    self._emit_reconnecting()

            self._finalize(tmp_path)
        except InterruptedError:
            self.finished.emit(False, True, "", "cancelled")
        except TransferError as exc:
            self.finished.emit(False, False, exc.detail, exc.kind)
        except Exception as exc:
            kind, _retry, detail = classify_net_error(exc)
            self.finished.emit(False, False, detail, kind)

    def _stream_to(self, tmp_path: Path) -> None:
        """One connection: resume from the .part via Range and read to EOF. A network break is TransferError(retryable)."""
        existing_size = tmp_path.stat().st_size if (self.resume and tmp_path.is_file()) else 0
        headers = {"User-Agent": "basalt-manager"}
        if existing_size > 0:
            headers["Range"] = f"bytes={existing_size}-"

        try:
            with _http_open(self.download_url, 60, headers) as resp:
                status_code = getattr(resp, "status", None) or resp.getcode()
                if existing_size > 0 and status_code == 206:
                    append_mode = True
                    downloaded = existing_size
                    crange = (resp.headers.get("Content-Range") or "").strip()
                    range_start = re.search(r"bytes\s+(\d+)-", crange)
                    if range_start and int(range_start.group(1)) != existing_size:
                        raise TransferError(
                            "http4xx",
                            f"server resumed at offset {range_start.group(1)}, not {existing_size}; part left intact",
                            retryable=False,
                        )
                    rem_len = int(resp.headers.get("Content-Length") or 0)
                    total = _parse_total_from_content_range(resp.headers.get("Content-Range") or "")
                    if total <= 0 and rem_len > 0:
                        total = existing_size + rem_len
                else:
                    if existing_size > 0 and status_code == 200:
                        existing_size = 0
                    append_mode = False
                    downloaded = 0
                    total = int(resp.headers.get("Content-Length") or 0)

                self._emit_progress(downloaded, total)

                file_mode = "ab" if append_mode else "wb"
                with open(tmp_path, file_mode) as out:
                    while True:
                        if self._cancelled:
                            raise InterruptedError("cancelled")
                        chunk = resp.read(1024 * 1024)
                        if not chunk:
                            break
                        if self._cancelled:
                            raise InterruptedError("cancelled")
                        out.write(chunk)
                        downloaded += len(chunk)
                        self._last_downloaded, self._last_total = downloaded, total
                        self._emit_progress(downloaded, total)
        except (InterruptedError, TransferError):
            raise
        except Exception as exc:
            kind, retry, detail = classify_net_error(exc)
            raise TransferError(kind, detail, retryable=retry) from exc

        written = tmp_path.stat().st_size if tmp_path.is_file() else 0
        if total > 0 and written < total:
            raise TransferError(
                "stream", f"stream ended early: got {written} of {total} bytes; part kept for resume", retryable=True
            )
        if total <= 0 and not self.expected_oid and self.expected_size and written < self.expected_size:
            raise TransferError(
                "stream", f"short read: got {written} of {self.expected_size}; part kept for resume", retryable=True
            )

    def _finalize(self, tmp_path: Path) -> None:
        """Integrity check and atomic replace. Deterministic failures (SHA/size) are not retried."""
        written = tmp_path.stat().st_size if tmp_path.is_file() else 0
        sha_known = bool(self.expected_oid and len(self.expected_oid) == 64)
        if not sha_known and self.expected_size and written != self.expected_size:
            raise TransferError(
                "verify", f"size mismatch: got {written}, expected {self.expected_size}; part kept", retryable=False
            )

        if sha_known:
            actual_sha256 = compute_file_sha256(tmp_path).lower()
            if actual_sha256 != self.expected_oid:
                bad_path = tmp_path.with_name(f"{tmp_path.name}.sha-bad-{time.strftime('%Y%m%d-%H%M%S')}")
                if tmp_path.exists():
                    os.replace(tmp_path, bad_path)
                raise TransferError(
                    "verify",
                    f"SHA-256 mismatch: expected {self.expected_oid[:12]}…, got {actual_sha256[:12]}…; "
                    f"downloaded part kept at {bad_path}",
                    retryable=False,
                )

        prev_path = _keep_previous_version(self.dest_path) if self.keep_prev > 0 else None
        os.replace(tmp_path, self.dest_path)
        if prev_path is not None:
            self.prev_kept.emit(str(prev_path))
            prune_prev_backups(self.dest_path.parent, self.keep_prev, self.dest_path.name)

        meta_dir = self.dest_path.parent / ".cache" / "huggingface" / "download"
        meta_dir.mkdir(parents=True, exist_ok=True)
        meta_file = meta_dir / f"{self.dest_path.name}.metadata"
        etag_line = self.expected_oid if self.expected_oid else ""
        meta_file.write_text(f"{self.download_url}\n{etag_line}\n", encoding="utf-8")

        self.progress.emit(100, "100%")
        self.finished.emit(True, False, str(self.dest_path), "ok")

    def _wait_reconnect(self) -> bool:
        """Short pause before the transparent reconnect; sleeps in chunks, listening for the Stop button."""
        deadline = time.monotonic() + self.RECONNECT_DELAY
        while time.monotonic() < deadline:
            if self._cancelled:
                return False
            time.sleep(0.2)
        return not self._cancelled

    def _emit_reconnecting(self) -> None:
        """During the reconnect pause keep the row alive and show the same percentage as before."""
        pct = 0
        if self._last_total > 0:
            exact = (self._last_downloaded * 100.0) / self._last_total
            pct = 1 if (self._last_downloaded > 0 and exact < 1.0) else min(100, int(exact))
        self.progress.emit(pct, tr("reconnecting after a drop…"))


class EngineUpdateCheckWorker(CancellableWorker):
    """Background engine version check: so a network GitHub cannot hang the tray start."""

    done = pyqtSignal(bool, str, str, str, str)

    def __init__(self, service: str, sudo_fn):
        super().__init__()
        self.service = service
        self.sudo_fn = sudo_fn

    def run(self):
        try:
            local = _detect_local_engine_version(self.service, self.sudo_fn)
            remote, url = _fetch_remote_engine_info(ENGINE_REPO_URL)
            self.done.emit(True, local, remote, url, "")
        except Exception as exc:
            self.done.emit(False, "", "", "", str(exc))


def _github_owner_repo(repo_url: str) -> tuple[str, str]:
    gh_repo = re.match(r"^https?://github\.com/([^/]+)/([^/#?]+?)(?:\.git)?/?$", repo_url.strip())
    if not gh_repo:
        raise ValueError("invalid github repository url")
    return gh_repo.group(1), gh_repo.group(2)


ENGINE_RELEASES_LIMIT = 15


def parse_engine_releases(data: list) -> list[dict]:
    """JSON answer of /releases -> normalized list {tag,url,date,prerelease} by descending version.
        Drafts are skipped, duplicate tags — the first wins; url is empty when no archive exists
        for the host architecture (such a version cannot be installed). Only the
        ENGINE_RELEASES_LIMIT newest versions are returned."""
    out: list[dict] = []
    seen: set[str] = set()
    for rel in data or []:
        if not isinstance(rel, dict) or rel.get("draft"):
            continue
        tag = str(rel.get("tag_name") or rel.get("name") or "").strip()
        if not tag or tag.lower() in seen:
            continue
        seen.add(tag.lower())
        out.append(
            {
                "tag": tag,
                "url": _select_arch_asset(rel.get("assets") or []) or "",
                "date": str(rel.get("published_at") or rel.get("created_at") or "")[:10],
                "prerelease": bool(rel.get("prerelease")),
            }
        )
    out.sort(key=lambda r: (_parse_version_tuple(r["tag"]), r["date"]), reverse=True)
    return out[:ENGINE_RELEASES_LIMIT]


def fetch_all_engine_releases(repo_url: str = ENGINE_REPO_URL) -> list[dict]:
    owner, repo = _github_owner_repo(repo_url)
    api_url = f"https://api.github.com/repos/{owner}/{repo}/releases?per_page=100"
    data = _http_json(api_url, 10)
    return parse_engine_releases(data if isinstance(data, list) else [])


class EngineReleasesWorker(CancellableWorker):
    """Background fetch of ALL engine releases + the local version (network — outside the UI thread)."""

    done = pyqtSignal(bool, list, str, str)

    def __init__(self, service: str, sudo_fn, known_local: str = ""):
        super().__init__()
        self.service = service
        self.sudo_fn = sudo_fn
        self.known_local = known_local

    def run(self):
        try:
            releases = fetch_all_engine_releases()
            local = self.known_local or _detect_local_engine_version(self.service, self.sudo_fn)
            self.done.emit(True, releases, local or "", "")
        except Exception as exc:
            self.done.emit(False, [], self.known_local or "", str(exc))


class EngineLocalVersionWorker(CancellableWorker):
    """One-shot read of the local engine version (the VERSION file may belong to root — sudo noninteractive)."""

    done = pyqtSignal(str)

    def __init__(self, service: str, sudo_fn):
        super().__init__()
        self.service = service
        self.sudo_fn = sudo_fn

    def run(self):
        ver = ""
        try:
            ver = _detect_local_engine_version(self.service, self.sudo_fn)
        except Exception:
            pass
        self.done.emit(ver or "")


class HardwareWarmWorker(CancellableWorker):
    done = pyqtSignal()

    def run(self):
        try:
            warm_hardware()
        except Exception:
            pass
        self.done.emit()


ROW_COLOR_SCHEME: dict[str, tuple[str, str]] = {
    "up_to_date": ("#4ADE80", "#15803D"),
    "update_available": ("#F59E0B", "#B45309"),
    "obsolete": ("#F59E0B", "#B45309"),
    "dup_hash": ("#F87171", "#B91C1C"),
    "models_state_downloading": ("#FBBF24", "#B45309"),
    "st_partial": ("#FB923C", "#C2410C"),
    "loaded": ("#4ADE80", "#15803D"),
}


def _is_dark_widget(widget: QWidget) -> bool:
    return widget.palette().color(QPalette.ColorRole.Base).lightness() < 128


def _theme_row_color(widget: QWidget, key: str) -> QColor | None:
    pair = ROW_COLOR_SCHEME.get(key)
    if pair is None:
        return None
    return QColor(pair[0] if _is_dark_widget(widget) else pair[1])


_AUTOSIZE_HANDLE_PX = 5


class HeaderAutosize(QObject):
    """Double-click on a column separator snaps that column to its contents; the width the user
    picked (double-click or drag) is remembered and survives table rebuilds."""

    def __init__(self, header: QHeaderView, table) -> None:
        super().__init__(header)
        self.header = header
        self.table = table
        self.user_widths: dict[int, int] = {}
        self._ignore = False
        self._drag_candidate = False
        header.installEventFilter(self)
        header.sectionResized.connect(self._on_section_resized)

    def eventFilter(self, obj, event) -> bool:
        et = event.type()
        if et == QEvent.Type.MouseButtonPress:
            self._drag_candidate = self._boundary_index(event.position().x()) is not None
        elif et == QEvent.Type.MouseButtonRelease:
            self._drag_candidate = False
        elif et == QEvent.Type.MouseButtonDblClick:
            target = self._boundary_index(event.position().x())
            if target is not None:
                self._resize_section_to_contents(target - 1)
                event.accept()
                return True
        return False

    def _boundary_index(self, x: float) -> int | None:
        h = self.header
        for i in range(1, h.count()):
            if abs(x - h.sectionPosition(i)) <= _AUTOSIZE_HANDLE_PX:
                return i
        return None

    def _resize_section_to_contents(self, i: int) -> None:
        h = self.header
        hint = int(self.table.sizeHintForColumn(i))
        if hint <= 0:
            return
        prev = h.sectionResizeMode(i)
        h.setSectionResizeMode(i, QHeaderView.ResizeMode.Interactive)
        if prev == QHeaderView.ResizeMode.Stretch and h.count() > i + 1:
            h.setStretchLastSection(True)
        w = max(hint, h.minimumSectionSize())
        self.user_widths[i] = w
        h.resizeSection(i, w)

    def _on_section_resized(self, logical: int, old: int, new: int) -> None:
        if self._ignore or not self._drag_candidate:
            return
        self.user_widths[logical] = new


def install_header_autosize(header: QHeaderView, table) -> HeaderAutosize:
    """The state object is kept on the table wrapper (dialogs hold it as an attribute, so it does
    not die with the transient header wrapper) and parented to the header in C++."""
    ag = HeaderAutosize(header, table)
    table._autosize_state = ag
    return ag


def fit_table_columns(table) -> None:
    """resizeColumnsToContents() that keeps the user's column widths."""
    header = table.horizontalHeader()
    ag = getattr(table, "_autosize_state", None)
    if ag is None:
        table.resizeColumnsToContents()
        return
    ag._ignore = True
    try:
        table.resizeColumnsToContents()
    finally:
        ag._ignore = False
    for i, w in list(ag.user_widths.items()):
        if 0 <= i < header.count():
            header.resizeSection(i, w)


class Retranslatable:
    """Registry of translatable texts for a window: statics are remembered at creation and re-applied on language change."""

    def _init_tr_registry(self) -> None:
        self._tr_registry: list[tuple[object, str, str, dict]] = []

    def _reg_text(self, w, en: str, **fmt) -> None:
        self._tr_registry.append((w, "text", en, fmt))
        self._set_widget_text(w, tr(en, **fmt))

    @staticmethod
    def _set_widget_text(w, text: str) -> None:
        if isinstance(w, QGroupBox):
            w.setTitle(text)
        else:
            w.setText(text)

    def _reg_title(self, w, en: str, **fmt) -> None:
        self._tr_registry.append((w, "title", en, fmt))
        w.setWindowTitle(tr(en, **fmt))

    def _reg_tip(self, w, en: str, **fmt) -> None:
        self._tr_registry.append((w, "tip", en, fmt))
        w.setToolTip(tr(en, **fmt))

    def _reg_ph(self, w, en: str, **fmt) -> None:
        self._tr_registry.append((w, "ph", en, fmt))
        w.setPlaceholderText(tr(en, **fmt))

    def _apply_tr_registry(self) -> None:
        for w, kind, en, fmt in self._tr_registry:
            text = tr(en, **fmt)
            if kind == "text":
                self._set_widget_text(w, text)
            elif kind == "title":
                w.setWindowTitle(text)
            elif kind == "tip":
                w.setToolTip(text)
            else:
                w.setPlaceholderText(text)


class EngineVersionDialog(Retranslatable, QDialog):
    """Engine version choice from the GitHub releases: install any one — downgrades included.
        The window opens at once, the release list is loaded in the background (like the models window)."""

    def __init__(self, current: str, icon: QIcon, cfg: dict, parent=None):
        super().__init__(parent)
        self._init_tr_registry()
        self.cfg = cfg if isinstance(cfg, dict) else {}
        self.current = str(current or "").strip()
        self.releases: list[dict] = []
        self.picked: dict | None = None
        self._status: tuple[str, dict] | None = None
        self._busy_en = "Loading data…"
        self._reg_title(self, "Engine Version")
        if not icon.isNull():
            self.setWindowIcon(icon)
        w, h = _get_saved_window_size(self.cfg, "engine_version", DEFAULT_WINDOW_SIZES["engine_version"])
        self.resize(w, h)

        layout = QVBoxLayout(self)
        self.head_lbl = QLabel(tr("Current version: {version}").format(version=self.current or "unknown"), self)
        bold = self.head_lbl.font()
        bold.setBold(True)
        self.head_lbl.setFont(bold)
        layout.addWidget(self.head_lbl)

        self.status_lbl = QLabel("", self)
        self.status_lbl.setWordWrap(True)
        self.status_lbl.hide()
        layout.addWidget(self.status_lbl)

        self.table = QTableWidget(0, 2, self)
        self.table.setHorizontalHeaderLabels([tr("Version"), tr("Date")])
        self.table.verticalHeader().setVisible(False)
        self.table.setSelectionBehavior(QAbstractItemView.SelectionBehavior.SelectRows)
        self.table.setSelectionMode(QAbstractItemView.SelectionMode.SingleSelection)
        self.table.setEditTriggers(QAbstractItemView.EditTrigger.NoEditTriggers)
        header = self.table.horizontalHeader()
        header.setSectionResizeMode(0, QHeaderView.ResizeMode.ResizeToContents)
        header.setSectionResizeMode(1, QHeaderView.ResizeMode.ResizeToContents)
        header.setStretchLastSection(True)
        install_header_autosize(header, self.table)
        self.table.itemSelectionChanged.connect(self._sync_button)
        layout.addWidget(self.table, 1)

        btns = QHBoxLayout()
        btns.addStretch()
        self.install_btn = QPushButton(tr("Install"), self)
        self.install_btn.clicked.connect(self._on_install)
        self.cancel_btn = QPushButton(tr("Cancel"), self)
        self._reg_text(self.cancel_btn, "Cancel")
        self.cancel_btn.clicked.connect(self.reject)
        btns.addWidget(self.install_btn)
        btns.addWidget(self.cancel_btn)
        layout.addLayout(btns)

        self.busy_overlay = BusyOverlay(self, tr(self._busy_en))
        self.busy_overlay.start()
        self._sync_button()

    def set_current(self, version: str):
        """The local version may have arrived together with the release list (the cache was empty)."""
        version = str(version or "").strip()
        if version and version != self.current:
            self.current = version
            self.head_lbl.setText(tr("Current version: {version}").format(version=self.current))

    def set_error(self, en: str, **fmt):
        """The load failed — drop the overlay, show the explanation inside the window."""
        self.busy_overlay.stop()
        self._status = (en, fmt)
        self.status_lbl.setText(tr(en, **fmt))
        self.status_lbl.show()
        self._sync_button()

    def retranslate(self):
        self._apply_tr_registry()
        self.head_lbl.setText(tr("Current version: {version}").format(version=self.current or "unknown"))
        self.table.setHorizontalHeaderLabels([tr("Version"), tr("Date")])
        self.busy_overlay.set_text(tr(self._busy_en))
        if self.releases:
            rows = self.table.selectionModel().selectedRows()
            sel = rows[0].row() if rows else -1
            self.set_releases(self.releases)
            if 0 <= sel < self.table.rowCount():
                self.table.selectRow(sel)
        if self._status is not None:
            en, fmt = self._status
            self.status_lbl.setText(tr(en, **fmt))

    def set_releases(self, releases: list[dict]):
        self.releases = releases
        self.busy_overlay.stop()
        self.status_lbl.hide()
        self.table.setRowCount(len(releases))
        loaded_bg = QBrush(_theme_row_color(self.table, "loaded"))
        first_selectable = -1
        for row, rel in enumerate(releases):
            installed = self.is_installed(rel["tag"])
            tip_parts: list[str] = []
            if installed:
                tip_parts.append(tr("installed"))
            if rel.get("prerelease"):
                tip_parts.append(tr("pre-release"))
            if not rel["url"]:
                tip_parts.append(tr("No archive for this platform"))
            tooltip = " · ".join(tip_parts)
            for col, text in enumerate((rel["tag"], rel["date"])):
                item = QTableWidgetItem(text)
                if not rel["url"]:
                    item.setFlags(item.flags() & ~Qt.ItemFlag.ItemIsSelectable & ~Qt.ItemFlag.ItemIsEnabled)
                if installed:
                    item.setBackground(loaded_bg)
                if tooltip:
                    item.setToolTip(tooltip)
                self.table.setItem(row, col, item)
            if first_selectable < 0 and rel["url"]:
                first_selectable = row
        if first_selectable >= 0:
            self.table.selectRow(first_selectable)
        self._sync_button()

    def is_installed(self, tag: str) -> bool:
        return bool(self.current) and not _is_newer_version(self.current, tag) and not _is_newer_version(tag, self.current)

    def _selected(self) -> dict | None:
        rows = self.table.selectionModel().selectedRows()
        if not rows:
            return None
        return self.releases[rows[0].row()]

    def _sync_button(self):
        rel = self._selected()
        if rel is None:
            self.install_btn.setEnabled(False)
            self.install_btn.setText(tr("Install"))
            return
        self.install_btn.setEnabled(bool(rel["url"]))
        if self.is_installed(rel["tag"]):
            self.install_btn.setText(tr("Reinstall {version}").format(version=rel["tag"]))
        else:
            self.install_btn.setText(tr("Install {version}").format(version=rel["tag"]))

    def _on_install(self):
        rel = self._selected()
        if rel is None or not rel["url"]:
            return
        self.picked = rel
        self.accept()

    def closeEvent(self, event):
        _save_window_size(self.cfg, "engine_version", self.width(), self.height())
        super().closeEvent(event)


class AboutDialog(Retranslatable, QDialog):
    def __init__(
        self,
        icon: QIcon,
        parent=None,
    ):
        super().__init__(parent)
        self._init_tr_registry()
        self._reg_title(self, "About {app}", app=APP_NAME)
        self.setModal(True)
        self._was_active = False
        self._closing_soon = False
        self._deactivate_pending = False
        if not icon.isNull():
            self.setWindowIcon(icon)

        palette = self.palette()
        is_dark = palette.color(QPalette.ColorRole.Window).lightness() < 128
        muted_color = palette.color(QPalette.ColorRole.PlaceholderText).name()
        link_color = "#CBD5E1" if is_dark else "#1E293B"

        self.setStyleSheet(
            f"""
            QDialog {{
                background-color: {palette.color(QPalette.ColorRole.Window).name()};
                color: {palette.color(QPalette.ColorRole.WindowText).name()};
            }}
            QLabel {{
                background: transparent;
            }}
            QLabel a {{
                color: {link_color};
                text-decoration: none;
            }}
            QLabel a:hover {{
                text-decoration: underline;
            }}
            """
        )

        root_layout = QVBoxLayout(self)
        root_layout.setContentsMargins(24, 22, 24, 20)
        root_layout.setSpacing(14)

        header_layout = QHBoxLayout()
        header_layout.setSpacing(14)

        if not icon.isNull():
            icon_label = QLabel()
            icon_label.setPixmap(icon.pixmap(48, 48))
            icon_label.setFixedSize(48, 48)
            header_layout.addWidget(icon_label, alignment=Qt.AlignmentFlag.AlignTop)

        title_box = QVBoxLayout()
        title_box.setSpacing(3)

        title_label = QLabel(APP_NAME)
        title_font = QFont(title_label.font())
        title_font.setPointSize(title_font.pointSize() + 5)
        title_font.setBold(True)
        title_label.setFont(title_font)

        version_label = QLabel()
        self._reg_text(version_label, "Version {version}", version=APP_VERSION)
        version_font = QFont(version_label.font())
        version_font.setPointSize(max(version_font.pointSize() - 1, 9))
        version_label.setFont(version_font)
        version_label.setStyleSheet(f"color: {muted_color};")

        title_box.addWidget(title_label)
        title_box.addWidget(version_label)
        header_layout.addLayout(title_box)
        header_layout.addStretch()

        root_layout.addLayout(header_layout)

        body_label = QLabel()
        self.body_label = body_label
        body_label.setWordWrap(True)
        body_label.setTextFormat(Qt.TextFormat.RichText)
        body_label.setTextInteractionFlags(
            Qt.TextInteractionFlag.TextBrowserInteraction
        )
        body_label.setOpenExternalLinks(True)
        self._rebuild_body()
        root_layout.addWidget(body_label)

        escape_shortcut = QShortcut(QKeySequence(Qt.Key.Key_Escape), self)
        escape_shortcut.activated.connect(self.reject)
        quit_shortcut = QShortcut(QKeySequence("Ctrl+Q"), self)
        quit_shortcut.activated.connect(self.reject)

        self.adjustSize()
        self.setFixedSize(self.size())
        self._center_on_screen()

    def _rebuild_body(self) -> None:
        """Window body: translations are rebuilt and the size recomputed for the new text."""
        desc_html = tr("System tray controller and model manager for the <b>basalt</b> engine.")
        license_html = tr("Licensed under <a href=\"{license_url}\">{license_name}</a>. <br>Source code: <a href=\"{repo_url}\">{repo_url}</a>.").format(
            license_url=LICENSE_URL,
            license_name=LICENSE_NAME,
            repo_url=REPO_URL,
        )
        author_html = tr("Author: {author} (<a href=\"mailto:{email}\">{email}</a>) · <a href=\"{docs_url}\">Documentation</a>").format(
            author=AUTHOR_NAME,
            email=AUTHOR_EMAIL,
            docs_url=DOCS_URL,
        )
        self.body_label.setText(
            f"<p style='margin: 0 0 12px 0; line-height: 1.45;'>{desc_html}</p>"
            f"<p style='margin: 0 0 12px 0; line-height: 1.45;'>{license_html}</p>"
            f"<p style='margin: 0 0 12px 0; line-height: 1.45;'>{author_html}</p>"
        )
        doc = QTextDocument()
        doc.setDefaultFont(self.body_label.font())
        doc.setDocumentMargin(0)
        doc.setHtml(self.body_label.text())
        screen = QGuiApplication.primaryScreen()
        max_w = int(screen.availableGeometry().width() * 0.5) if screen else 640
        width = min(max(doc.idealWidth(), 240.0), float(max_w))
        doc.setTextWidth(width)
        self.body_label.setFixedSize(math.ceil(width), math.ceil(doc.size().height()))

    def retranslate(self) -> None:
        self._apply_tr_registry()
        self._rebuild_body()
        self.adjustSize()
        self.setFixedSize(self.size())

    def _center_on_screen(self) -> None:
        screen = (
            self.parent().screen()
            if self.parent() and self.parent().screen()
            else QGuiApplication.primaryScreen()
        )
        if screen:
            geo = screen.availableGeometry()
            self.move(
                geo.center().x() - self.width() // 2,
                geo.center().y() - self.height() // 2,
            )

    def event(self, ev) -> bool:
        """Close the window when it stops being active (a click outside, switching applications)."""
        if ev.type() == QEvent.Type.WindowActivate:
            self._was_active = True
            self._deactivate_pending = False
        elif ev.type() == QEvent.Type.WindowDeactivate and self._was_active:
            self._was_active = False
            self._request_lost_focus_close()
        return super().event(ev)

    def focusOutEvent(self, event) -> None:
        super().focusOutEvent(event)
        if self._was_active and not self.isActiveWindow():
            self._was_active = False
            self._request_lost_focus_close()

    def _request_lost_focus_close(self) -> None:
        """
            close() from the WindowDeactivate handler kills the dialog (finished drops the reference
            in the controller) in the middle of activation events — on Wayland that crashed the whole
            application. We close on the next event-loop tick; if the window is re-focused
            (WindowActivate), the close is cancelled."""
        self._deactivate_pending = True
        if self._closing_soon or not self.isVisible():
            return
        self._closing_soon = True

        def finish():
            self._closing_soon = False
            if self._deactivate_pending and self.isVisible():
                self.close()

        QTimer.singleShot(0, finish)


class MonitorWindow(Retranslatable, QDialog):
    def __init__(self, url: str, service: str, t: dict[str, str], icon: QIcon, cfg: dict, parent=None):
        super().__init__(parent)
        self.setAttribute(Qt.WidgetAttribute.WA_DeleteOnClose, True)
        self._init_tr_registry()
        self.url = url
        self.cfg = cfg
        self._reg_title(self, "{service} Monitoring", service=service)
        self.setWindowIcon(icon)
        w, h = _get_saved_window_size(cfg, "monitor", DEFAULT_WINDOW_SIZES["monitor"])
        self.resize(w, h)

        layout = QVBoxLayout(self)

        if HAS_WEBENGINE and QWebEngineView is not None:
            self.web_view = QWebEngineView(self)
            self.web_view.setUrl(QUrl(self.url))
            layout.addWidget(self.web_view, stretch=1)
        else:
            self.web_view = None
            info_lbl = QLabel(self)
            self._reg_text(info_lbl, "PyQt6-WebEngine is not installed. Install python-pyqt6-webengine to view monitoring in a standalone window.")
            info_lbl.setWordWrap(True)
            layout.addWidget(info_lbl, stretch=1)

        btn_row = QHBoxLayout()
        self.url_lbl = QLabel(self.url, self)
        btn_row.addWidget(self.url_lbl)
        btn_row.addStretch()

        if self.web_view is not None:
            reload_btn = QPushButton(theme_icon(["view-refresh"], "🔄"), "", self)
            self._reg_text(reload_btn, "Reload")
            reload_btn.clicked.connect(self.web_view.reload)
            btn_row.addWidget(reload_btn)

        close_btn = QPushButton(theme_icon(["window-close", "dialog-close"], "❌"), "", self)
        self._reg_text(close_btn, "Close")
        close_btn.clicked.connect(self.close)
        btn_row.addWidget(close_btn)
        layout.addLayout(btn_row)

    def retranslate(self):
        self._apply_tr_registry()

    def set_url(self, url: str):
        self.url = url
        if self.web_view is not None:
            self.web_view.setUrl(QUrl(url))
        self.url_lbl.setText(url)

    def closeEvent(self, event):
        _save_window_size(self.cfg, "monitor", self.width(), self.height())
        super().closeEvent(event)


_JSON_TOKEN_RE = re.compile(r'"(?:\\.|[^"\\])*"|[^\s{}\[\],:]+|[{}\[\],:]')
_JSON_NUM_RE = re.compile(r"-?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?")


class _JsonHighlighter(QSyntaxHighlighter):
    """JSON highlighting without external dependencies: keys, strings, numbers, literals, punctuation."""

    _DARK = {"key": "#9cdcfe", "str": "#ce9178", "num": "#b5cea8", "lit": "#569cd6", "punc": "#8b8b8b"}
    _LIGHT = {"key": "#0451a5", "str": "#a31515", "num": "#098658", "lit": "#0000ff", "punc": "#7f7f7f"}

    def __init__(self, doc, dark: bool):
        super().__init__(doc)
        self._c = {key: QColor(value) for key, value in (self._DARK if dark else self._LIGHT).items()}

    def highlightBlock(self, text: str):
        for m in _JSON_TOKEN_RE.finditer(text):
            tok = m.group(0)
            if tok.startswith('"'):
                tail = text[m.end():]
                lead = len(tail) - len(tail.lstrip())
                color = self._c["key"] if tail[lead:lead + 1] == ":" else self._c["str"]
            elif tok in ("true", "false", "null"):
                color = self._c["lit"]
            elif _JSON_NUM_RE.fullmatch(tok):
                color = self._c["num"]
            elif len(tok) == 1 and tok in "{}[],:":
                color = self._c["punc"]
            else:
                continue
            self.setFormat(m.start(), len(tok), color)


class _LineNumberArea(QWidget):
    def __init__(self, editor):
        super().__init__(editor)
        self._editor = editor

    def sizeHint(self):
        return QSize(self._editor.line_number_width(), 0)

    def paintEvent(self, event):
        self._editor.paint_line_numbers(event)


class JsonCodeEditor(QPlainTextEdit):
    """Monospaced field with a line-number column on the left; used by the engine config editor."""

    def __init__(self, parent=None):
        super().__init__(parent)
        self._ln_area = _LineNumberArea(self)
        self.blockCountChanged.connect(lambda _n: self._update_ln_width())
        self.updateRequest.connect(self._on_ln_update)
        self.cursorPositionChanged.connect(self._ln_area.update)
        self._update_ln_width()

    def line_number_width(self) -> int:
        digits = max(1, len(str(self.blockCount())))
        return 14 + 4 + self.fontMetrics().horizontalAdvance("9") * digits

    def _update_ln_width(self) -> None:
        self.setViewportMargins(self.line_number_width(), 0, 0, 0)

    def _on_ln_update(self, rect, dy: int) -> None:
        if dy:
            self._ln_area.scroll(0, dy)
        else:
            self._ln_area.update(0, rect.y(), self._ln_area.width(), rect.height())
        if rect.contains(self.viewport().rect()):
            self._update_ln_width()

    def resizeEvent(self, event) -> None:
        super().resizeEvent(event)
        cr = self.contentsRect()
        self._ln_area.setGeometry(QRect(cr.left(), cr.top(), self.line_number_width(), cr.height()))

    def paint_line_numbers(self, event) -> None:
        painter = QPainter(self._ln_area)
        pal = self.palette()
        painter.fillRect(event.rect(), pal.color(QPalette.ColorRole.Base))
        muted = QColor(pal.color(QPalette.ColorRole.Text))
        muted.setAlpha(140)
        active_color = pal.color(QPalette.ColorRole.Text)
        block = self.firstVisibleBlock()
        block_number = block.blockNumber()
        top = round(self.blockBoundingGeometry(block).translated(self.contentOffset()).top())
        bottom = top + round(self.blockBoundingRect(block).height())
        cursor_block = self.textCursor().blockNumber()
        width = self._ln_area.width()
        height = self.fontMetrics().height()
        while block.isValid() and top <= event.rect().bottom():
            if block.isVisible() and bottom >= event.rect().top():
                painter.setPen(active_color if block_number == cursor_block else muted)
                painter.drawText(
                    0, top, width - 8, height, Qt.AlignmentFlag.AlignRight, str(block_number + 1)
                )
            block = block.next()
            top = bottom
            bottom = top + round(self.blockBoundingRect(block).height())
            block_number += 1
        painter.end()


_CLI_FLAG_TOKEN_RE = re.compile(r"--[A-Za-z0-9][A-Za-z0-9-]*\Z")
_CLI_PLACEHOLDER_WORDS = frozenset(
    "FILE PATH LIST NAME MODE DIR ID SECONDS MS MIN CHUNK VALUE LAMBDA".split()
)


def _cli_token_is_flag(tok: str) -> bool:
    return tok.startswith("--") and len(tok) > 2 and bool(_CLI_FLAG_TOKEN_RE.match(tok))


def _cli_token_is_placeholder(tok: str) -> bool:
    if tok in _CLI_PLACEHOLDER_WORDS:
        return True
    if len(tok) == 1 and tok.isalpha() and tok.isupper():
        return True
    return any(ch in tok for ch in "|=[,")


def parse_engine_cli_help(text: str) -> list[tuple[str, str]]:
    """Keys from `basalt --help` output: (name without --, description). Flags are lines indented by 2 spaces,
        description continuations — lines with a larger indent; several flags in one line become separate keys
        sharing the block's description; a repeated key is joined with the new one by a newline."""
    entries: list[list] = []
    cur_ids: list[int] = []
    in_flags = False
    for raw in text.splitlines():
        if raw.startswith("  --") and len(raw) > 3 and raw[3] != " ":
            in_flags = True
            toks = [(mo.group(0), mo.start(), mo.end()) for mo in re.finditer(r"\S+", raw)]
            if not toks or not _cli_token_is_flag(toks[0][0]):
                cur_ids = []
                continue
            cur = [toks[0][0][2:], []]
            entries.append(cur)
            cur_ids = [len(entries) - 1]
            desc_started = False
            prev_end: int | None = None
            for tok, start, end in toks[1:]:
                gap_ok = prev_end is not None and start - prev_end <= 2
                prev_end = end
                if not desc_started and _cli_token_is_placeholder(tok):
                    continue
                if not desc_started and gap_ok and _cli_token_is_flag(tok):
                    cur = [tok[2:], []]
                    entries.append(cur)
                    cur_ids.append(len(entries) - 1)
                    continue
                cur[1].append(tok)
                desc_started = True
            continue
        if not raw.strip():
            in_flags = False
            cur_ids = []
            continue
        if in_flags and cur_ids and raw.startswith("  "):
            frag = raw.strip()
            for ei in cur_ids:
                entries[ei][1].append(frag)
            continue
        if not raw.startswith(" "):
            in_flags = False
            cur_ids = []
    result: list[tuple[str, str]] = []
    pos: dict[str, int] = {}
    for key, parts in entries:
        desc = " ".join(p for p in parts if p).strip()
        if key in pos:
            old_key, old_desc = result[pos[key]]
            result[pos[key]] = (old_key, f"{old_desc}\n{desc}" if desc else old_desc)
        else:
            pos[key] = len(result)
            result.append((key, desc))
    return result


def fetch_engine_help_text(bin_path: Path) -> str:
    """Output of `basalt --help` of the installed binary; empty string on any failure."""
    try:
        proc = subprocess.run([str(bin_path), "--help"], capture_output=True, text=True, timeout=15)
    except (OSError, subprocess.SubprocessError):
        return ""
    if proc.returncode != 0:
        return ""
    text = proc.stdout or ""
    if not text.strip():
        text = proc.stderr or ""
    return text


class EngineHelpWorker(CancellableWorker):
    finished = pyqtSignal(bool, str)

    def __init__(self, bin_path: Path):
        super().__init__()
        self.bin_path = bin_path

    def run(self):
        text = fetch_engine_help_text(self.bin_path)
        self.finished.emit(bool(text.strip()), text)


_ENGINE_HELP_CACHE: dict[str, tuple[float, list]] = {}

_GOOGLE_TRANSLATE_URL = "https://translate.googleapis.com/translate_a/single"
_TRANSLATE_CACHE: dict[tuple[str, str, str], str] = {}


def parse_google_translate_json(raw: str) -> str:
    try:
        rows = json.loads(raw)[0]
    except (TypeError, ValueError, IndexError, KeyError):
        return ""
    if not isinstance(rows, list):
        return ""
    parts: list[str] = []
    for row in rows:
        if isinstance(row, list) and row and isinstance(row[0], str):
            parts.append(row[0])
    return "".join(parts)


def fetch_google_translation(nam: QNetworkAccessManager, text: str, lang: str, on_done):
    query = urlencode({"client": "gtx", "sl": "auto", "tl": lang, "dt": "t", "q": text})
    request = QNetworkRequest(QUrl(f"{_GOOGLE_TRANSLATE_URL}?{query}"))
    request.setTransferTimeout(6000)
    reply = nam.get(request)

    def _done():
        status = None
        raw = b""
        try:
            status = reply.attribute(QNetworkRequest.Attribute.HttpStatusCodeAttribute)
            if status == 200:
                raw = bytes(reply.readAll())
        except (RuntimeError, OSError):
            pass
        reply.deleteLater()
        translated = parse_google_translate_json(raw.decode("utf-8", errors="replace")) if raw else ""
        on_done(bool(translated), translated)

    reply.finished.connect(_done)
    return reply


_MYMEMORY_TRANSLATE_URL = "https://api.mymemory.translated.net/get"


def parse_mymemory_json(raw: str) -> str:
    try:
        data = json.loads(raw)
        if data.get("responseStatus") != 200:
            return ""
        text = data["responseData"]["translatedText"]
    except (TypeError, ValueError, KeyError):
        return ""
    return text.strip() if isinstance(text, str) else ""


def fetch_mymemory_translation(nam: QNetworkAccessManager, text: str, lang: str, on_done):
    query = urlencode({"q": text, "langpair": f"en|{lang}"})
    request = QNetworkRequest(QUrl(f"{_MYMEMORY_TRANSLATE_URL}?{query}"))
    request.setTransferTimeout(6000)
    reply = nam.get(request)

    def _done():
        status = None
        raw = b""
        try:
            status = reply.attribute(QNetworkRequest.Attribute.HttpStatusCodeAttribute)
            if status == 200:
                raw = bytes(reply.readAll())
        except (RuntimeError, OSError):
            pass
        reply.deleteLater()
        translated = parse_mymemory_json(raw.decode("utf-8", errors="replace")) if raw else ""
        on_done(bool(translated), translated)

    reply.finished.connect(_done)
    return reply


_LANG_EN_NAMES = {
    "ar": "Arabic",
    "be": "Belarusian",
    "de": "German",
    "en": "English",
    "es": "Spanish",
    "fr": "French",
    "it": "Italian",
    "ja": "Japanese",
    "kk": "Kazakh",
    "ko": "Korean",
    "pl": "Polish",
    "pt": "Portuguese",
    "ru": "Russian",
    "tr": "Turkish",
    "uk": "Ukrainian",
    "zh": "Chinese",
}


def lang_english_name(code: str) -> str:
    name = _LANG_EN_NAMES.get(code)
    if name:
        return name
    return str((_LANGS.get(code) or {}).get("name") or code)


def parse_chat_completion_json(raw: str) -> str:
    try:
        content = json.loads(raw)["choices"][0]["message"]["content"]
    except (TypeError, ValueError, IndexError, KeyError):
        return ""
    return content.strip() if isinstance(content, str) else ""


def build_engine_tr_messages(key: str, text: str, lang: str) -> list[dict]:
    system = (
        f"You translate descriptions of command-line options of a local LLM inference engine "
        f"(Basalt) into {lang_english_name(lang)}."
    )
    if key:
        system += f" The option being described is --{key}."
    system += (
        " Rules: output only the translated text, no commentary; keep option names, flag "
        "identifiers and code identifiers exactly as in the source; use established technical "
        "terminology of the target language for LLM inference; in this domain \"KV\" means the "
        "key-value attention cache (never kilovolt, voltage or electrical power), \"state\" "
        "means the KV-cache or model state (never a political state), \"prompt cache\" means a "
        "cache of prompt prefixes; render \"(default N)\" idiomatically."
    )
    return [
        {"role": "system", "content": system},
        {"role": "user", "content": text},
    ]


def fetch_engine_translation(nam, url: str, api_key: str, model_id: str, text: str, lang: str, on_done, key: str = ""):
    body = json.dumps(
        {"model": model_id, "stream": False, "messages": build_engine_tr_messages(key, text, lang)}
    ).encode("utf-8")
    request = QNetworkRequest(QUrl(url.rstrip("/") + "/v1/chat/completions"))
    request.setHeader(QNetworkRequest.KnownHeaders.ContentTypeHeader, "application/json")
    if api_key:
        request.setRawHeader(b"Authorization", f"Bearer {api_key}".encode("utf-8"))
    request.setTransferTimeout(30000)
    reply = nam.post(request, body)

    def _done():
        status = None
        raw = b""
        try:
            status = reply.attribute(QNetworkRequest.Attribute.HttpStatusCodeAttribute)
            if status == 200:
                raw = bytes(reply.readAll())
        except (RuntimeError, OSError):
            pass
        reply.deleteLater()
        translated = parse_chat_completion_json(raw.decode("utf-8", errors="replace")) if raw else ""
        on_done(bool(translated), translated)

    reply.finished.connect(_done)
    return reply


_CONFIG_KEY_HELP: dict[str, str] = {
    "alias": "Model name the engine serves under in the API (the \"model\" field of chat requests).",
    "model": "Path to the model pack file on disk.",
    "max-context": "Maximum context length in tokens for this model. Engine default: 8192. The engine refuses "
                   "values the model does not support; every model has its own maximum context.",
    "kv": "KV cache quantization type (key-value attention cache). A wrong value for the architecture "
          "stops the engine start.",
    "vision": "Vision input mode; \"dynamic\" enables the vision encoder only for requests with images.",
    "gpu": "Comma-separated GPU indices the model may use, e.g. \"0\" or \"0,1\".",
    "gpu-mode": "How the listed GPUs cooperate: \"peer\" enables direct P2P access between them.",
    "vram-reserve-mib": "VRAM reserved for the engine's overhead, in MiB.",
    "ram-reserve-mib": "System RAM reserved for the engine's overhead, in MiB.",
    "prompt-cache": "Number of prompt prefixes kept in cache.",
    "resident-experts": "Keep MoE expert weights resident in memory instead of streaming them from disk.",
    "resident-budget-gib": "RAM budget for resident MoE experts, in GiB.",
    "spec": "Size of the speculative-decoding verification window in tokens; 0 or 1 turns speculation off. "
            "Engine default depends on the model's drafter (8 for MTP, 6 for DSpark).",
    "suffix-draft": "Prompt-lookup drafting: fill a window from an earlier repeat of at least N tokens; "
                    "0 leaves only the drafter. Engine default: 3.",
    "route-prior": "MoE routing prior: adds a bonus (LAMBDA) to the router scores of the experts held in "
                   "memory, so fewer experts are read from disk. true uses the model's default bonus. "
                   "Changes the output.",
    "route-tail-skip": "Skips the experts that no GPU holds when they rank low (R or worse) in every window "
                       "entry. true uses the default rank. Changes the output.",
    "port": "Server port the engine listens on.",
}

_PACK_FACTS_CACHE: dict[str, tuple[float, dict]] = {}

_EDITOR_VALUE_TOKEN_RE = re.compile(r'"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?|true|false|null')
_EDITOR_KEY_RE = re.compile(r'"([A-Za-z0-9_-]+)"\s*:\s*')


def _editor_hover_token(line: str, col: int) -> tuple[str, str] | None:
    """(key, value) when the cursor is on a value under a key; (key, '') on the key itself;
        otherwise None."""
    key = None
    for m in _EDITOR_KEY_RE.finditer(line):
        if m.end() <= col:
            key = m.group(1)
        else:
            break
    for m in _EDITOR_VALUE_TOKEN_RE.finditer(line):
        if m.start() <= col < m.end():
            tok = m.group(0)
            if tok.startswith('"'):
                if line[m.end():m.end() + 1] == ":":
                    return tok[1:-1], ""
                return (key, tok[1:-1]) if key else None
            return (key, tok) if key else None
    return None


def _editor_entry_model(lines: list, block_no: int) -> str:
    """Path from the 'model' of the nearest model entry above line block_no (up to the entry boundary)."""
    for i in range(min(block_no, len(lines) - 1), -1, -1):
        s = lines[i].strip()
        if not s:
            continue
        if s[0] in "{}[]":
            break
        m = re.search(r'"model"\s*:\s*"((?:[^"\\]|\\.)*)"', lines[i])
        if m:
            try:
                return json.loads('"' + m.group(1) + '"')
            except ValueError:
                return m.group(1)
    return ""


def config_value_facts(key: str, facts: dict | None) -> list:
    """Facts about the model for the value bubble: its context, the kv allowed for its arch,
        vision support and the card peer mode this architecture has."""
    out: list = []
    facts = facts or {}
    arch = str(facts.get("arch") or "")
    if key == "max-context" and int(facts.get("context") or 0):
        out.append(tr("Model context: {n} tokens").format(n=int(facts["context"])))
    if key == "kv" and arch in ARCH_KV:
        out.append(tr("Allowed kv values for this model: {values}").format(
            values=", ".join(ARCH_KV[arch]["allowed"])))
    if key == "vision" and arch:
        out.append(tr("Vision is supported by this model's architecture.") if ARCH_VISION.get(arch)
                   else tr("Vision is not supported by this model's architecture."))
    if key in ("gpu", "gpu-mode") and arch:
        out.append(tr("Peer GPU mode is supported by this model's architecture.") if ARCH_PEER.get(arch)
                   else tr("Peer GPU mode is not supported by this model's architecture."))
    return out


class PackFactsWorker(CancellableWorker):
    done = pyqtSignal(dict)

    def __init__(self, paths: list):
        super().__init__()
        self.paths = paths

    def run(self):
        out: dict = {}
        for p in self.paths:
            if self._cancelled:
                break
            path = Path(p)
            try:
                mtime = path.stat().st_mtime
            except OSError:
                continue
            summary = gguf_summary(read_basalt_pack_meta(path))
            if summary.get("arch") or summary.get("context"):
                out[p] = (mtime, {"arch": str(summary.get("arch") or ""),
                                  "context": int(summary.get("context") or 0)})
        self.done.emit(out)


class _TrBubble(QLabel):
    enter_hold = pyqtSignal()
    left = pyqtSignal()

    def __init__(self, parent=None):
        super().__init__(parent)
        self.setWordWrap(True)
        self.setMouseTracking(True)

    def enterEvent(self, event):
        self.enter_hold.emit()
        super().enterEvent(event)

    def leaveEvent(self, event):
        self.left.emit()
        super().leaveEvent(event)


class _CliKeyItem(QWidget):
    clicked = pyqtSignal(str)
    hover_desc = pyqtSignal(str)
    hover_left = pyqtSignal()

    def __init__(self, key: str, desc: str, parent=None):
        super().__init__(parent)
        self.key = key
        self.desc = desc
        lay = QVBoxLayout(self)
        lay.setContentsMargins(4, 3, 4, 3)
        lay.setSpacing(1)
        key_lbl = QLabel(key, self)
        kf = QFont()
        kf.setBold(True)
        kf.setStyleHint(QFont.StyleHint.Monospace)
        key_lbl.setFont(kf)
        lay.addWidget(key_lbl)
        self.desc_lbl: QLabel | None = None
        if desc:
            desc_lbl = QLabel(desc, self)
            desc_lbl.setWordWrap(True)
            desc_lbl.setMouseTracking(True)
            c = self.palette().color(QPalette.ColorRole.Text)
            desc_lbl.setStyleSheet(f"color: rgba({c.red()},{c.green()},{c.blue()},150);")
            desc_lbl.installEventFilter(self)
            lay.addWidget(desc_lbl)
            self.desc_lbl = desc_lbl
        self._tr_timer = QTimer(self)
        self._tr_timer.setSingleShot(True)
        self._tr_timer.setInterval(1000)
        self._tr_timer.timeout.connect(lambda: self.hover_desc.emit(self.desc))

    def eventFilter(self, obj, event):
        if obj is self.desc_lbl:
            if event.type() == QEvent.Type.Enter:
                self._tr_timer.start()
            elif event.type() == QEvent.Type.Leave:
                self._tr_timer.stop()
                self.hover_left.emit()
        return super().eventFilter(obj, event)

    def mousePressEvent(self, event):
        if event.button() == Qt.MouseButton.LeftButton:
            self.clicked.emit(self.key)
        super().mousePressEvent(event)


class EngineConfigDialog(Retranslatable, QDialog):
    """View and edit the engine config file; the write goes through sudo when the file belongs to root."""

    _help_zombies: list = []
    _facts_zombies: list = []
    settled = pyqtSignal()

    def __init__(
        self,
        path: Path,
        text: str,
        t: dict[str, str],
        icon: QIcon,
        sudo_fn,
        parent=None,
        models_dir: Path | None = None,
        hardware: dict | None = None,
        engine_bin: Path | None = None,
        cfg: dict | None = None,
        monitor_url: str = "",
        api_key: str = "",
        loaded_models: list | None = None,
    ):
        super().__init__(parent)
        self._init_tr_registry()
        self.path = path
        self.t = t
        self.sudo_fn = sudo_fn
        self.models_dir = models_dir
        self.hardware = hardware or {}
        self.engine_bin = engine_bin
        self.cfg = cfg if isinstance(cfg, dict) else None
        self.monitor_url = monitor_url or ""
        self.api_key = api_key or ""
        self._loaded_model_ids: list[str] = [str(i) for i in (loaded_models or []) if i]
        self.changed = False
        self._orig_text = text
        self._mapped = False
        self._keys_state = "idle"
        self._help_worker = None
        self._help_thread = None
        self._tr_nam: QNetworkAccessManager | None = None
        self._tr_bubble: _TrBubble | None = None
        self._tr_item = None
        self._tr_inflight: set = set()
        self._tr_source_epoch = 0
        self._tr_cursor = False
        self._tr_hide_timer = QTimer(self)
        self._tr_hide_timer.setSingleShot(True)
        self._tr_hide_timer.setInterval(300)
        self._tr_hide_timer.timeout.connect(self._tr_hide_now)
        self._tr_hov: tuple | None = None
        self._tr_base_text = ""
        self._hov_timer = QTimer(self)
        self._hov_timer.setSingleShot(True)
        self._hov_timer.setInterval(1000)
        self._hov_timer.timeout.connect(self._editor_hover_show)
        self._facts_worker = None
        self._facts_thread = None

        self._reg_title(self, "Engine config — {path}", path=str(path))
        self.setWindowIcon(icon)
        w_sz, h_sz = _get_saved_window_size(self.cfg or {}, "engine_config", DEFAULT_WINDOW_SIZES["engine_config"])
        self.resize(w_sz, h_sz)
        pos = _get_saved_window_pos(self.cfg or {}, "engine_config")
        if pos is not None and _pos_on_any_screen(pos[0], pos[1], w_sz, h_sz):
            self.move(pos[0], pos[1])
        self.finished.connect(self._persist_geometry)

        layout = QVBoxLayout(self)

        self.editor = JsonCodeEditor(self)
        font = QFont("monospace")
        font.setStyleHint(QFont.StyleHint.Monospace)
        self.editor.setFont(font)
        self.editor.setLineWrapMode(QPlainTextEdit.LineWrapMode.NoWrap)
        self.editor.setPlainText(text)

        self.highlighter = _JsonHighlighter(self.editor.document(), _is_dark_widget(self))
        self.editor.viewport().setMouseTracking(True)
        self.editor.viewport().installEventFilter(self)
        self.json_status_lbl = QLabel("", self)
        self.json_status_lbl.setTextInteractionFlags(Qt.TextInteractionFlag.TextSelectableByMouse)
        self.json_status_lbl.setVisible(False)

        self.splitter = QSplitter(Qt.Orientation.Horizontal, self)
        left_pane = QWidget(self)
        left_lay = QVBoxLayout(left_pane)
        left_lay.setContentsMargins(0, 0, 0, 0)
        left_lay.addWidget(self.editor)
        left_lay.addWidget(self.json_status_lbl)
        self.splitter.addWidget(left_pane)
        self.keys_panel = self._build_keys_panel()
        self.keys_panel.setVisible(False)
        self.splitter.addWidget(self.keys_panel)
        self.splitter.setStretchFactor(0, 1)
        self.splitter.setSizes([860, 0])
        layout.addWidget(self.splitter)

        self._json_timer = QTimer(self)
        self._json_timer.setSingleShot(True)
        self._json_timer.setInterval(350)
        self._json_timer.timeout.connect(self._validate_json)
        self.editor.textChanged.connect(lambda: self._json_timer.start())

        btns = QHBoxLayout()
        self.translate_combo = QComboBox(self)
        self.translate_combo.addItem(tr("Google Translate"), "google")
        self.translate_combo.addItem(tr("MyMemory"), "mymemory")
        self.translate_combo.addItem(tr("Model translation"), "model")
        self.translate_combo.addItem(tr("Don't translate"), "none")
        self._reg_tip(
            self.translate_combo,
            "Translation method for key descriptions on hover; the model option needs a model loaded in the engine",
        )
        self.translate_combo.currentIndexChanged.connect(self._on_translate_source_changed)
        saved_source = str((self.cfg or {}).get("key_translate_source") or "google")
        saved_idx = self.translate_combo.findData(saved_source)
        if saved_idx > 0:
            self.translate_combo.blockSignals(True)
            self.translate_combo.setCurrentIndex(saved_idx)
            self.translate_combo.blockSignals(False)
        btns.addWidget(self.translate_combo)
        btns.addStretch()
        self.save_btn = QPushButton(theme_icon(["document-save", "dialog-ok-apply"], "💾"), tr("Save"), self)
        self._reg_text(self.save_btn, "Save")
        self.save_btn.clicked.connect(self._save)
        save_shortcut = QShortcut(QKeySequence("Ctrl+S"), self)
        save_shortcut.activated.connect(self._save)
        btns.addWidget(self.save_btn)
        close_btn = QPushButton(theme_icon(["dialog-cancel"], "✖"), tr("Close"), self)
        self._reg_text(close_btn, "Close")
        close_btn.clicked.connect(self.reject)
        btns.addWidget(close_btn)
        layout.addLayout(btns)

        self.missing_btn = QPushButton(theme_icon(["system-search", "edit-find"], "🔍"), tr("Check Models"), self)
        self._reg_text(self.missing_btn, "Check Models")
        self.missing_btn.clicked.connect(lambda: self._check_models(True))
        self.missing_btn.setVisible(self.models_dir is not None and self.models_dir.is_dir())
        btns.insertWidget(0, self.missing_btn)
        self.keys_btn = QPushButton(
            theme_icon(["format-list-bulleted", "format-justify-fill"], "🔑"), tr("Launch keys"), self
        )
        self._reg_text(self.keys_btn, "Launch keys")
        self.keys_btn.setCheckable(True)
        self.keys_btn.toggled.connect(self._toggle_keys_panel)
        if self.engine_bin is None:
            self.keys_btn.setEnabled(False)
            self._reg_tip(self.keys_btn, "Engine help is not available")
        btns.insertWidget(0, self.keys_btn)
        self._refresh_translate_combo()
        self._start_pack_facts()
        QTimer.singleShot(0, self._validate_json)
        if not self.missing_btn.isHidden():
            QTimer.singleShot(0, lambda: self._check_models(False))

    def _build_keys_panel(self) -> QWidget:
        panel = QWidget(self)
        lay = QVBoxLayout(panel)
        lay.setContentsMargins(8, 0, 0, 0)
        lay.setSpacing(4)
        header = QHBoxLayout()
        self.keys_title_lbl = QLabel(tr("Launch keys"), panel)
        self._reg_text(self.keys_title_lbl, "Launch keys")
        tf = self.keys_title_lbl.font()
        tf.setBold(True)
        self.keys_title_lbl.setFont(tf)
        header.addWidget(self.keys_title_lbl)
        header.addStretch()
        self.keys_hide_btn = QPushButton(theme_icon(["dialog-cancel"], "✖"), "", panel)
        self._reg_tip(self.keys_hide_btn, "Hide keys")
        self.keys_hide_btn.clicked.connect(lambda: self.keys_btn.setChecked(False))
        header.addWidget(self.keys_hide_btn)
        lay.addLayout(header)
        self.keys_filter = QLineEdit(panel)
        self._reg_ph(self.keys_filter, "Filter keys…")
        self.keys_filter.textChanged.connect(self._apply_keys_filter)
        lay.addWidget(self.keys_filter)
        self.keys_hint_lbl = QLabel("", panel)
        self.keys_hint_lbl.setWordWrap(True)
        self.keys_hint_lbl.setVisible(False)
        lay.addWidget(self.keys_hint_lbl)
        self.keys_scroll = QScrollArea(panel)
        self.keys_scroll.setWidgetResizable(True)
        self.keys_scroll.verticalScrollBar().valueChanged.connect(self._tr_hide_now)
        self.keys_scroll.horizontalScrollBar().valueChanged.connect(self._tr_hide_now)
        self.keys_items_host = QWidget()
        self.keys_items_box = QVBoxLayout(self.keys_items_host)
        self.keys_items_box.setContentsMargins(0, 0, 0, 0)
        self.keys_scroll.setWidget(self.keys_items_host)
        lay.addWidget(self.keys_scroll, 1)
        self._keys_title_base = self.keys_title_lbl.text()
        self._copy_feedback_timer = QTimer(self)
        self._copy_feedback_timer.setSingleShot(True)
        self._copy_feedback_timer.timeout.connect(lambda: self.keys_title_lbl.setText(self._keys_title_base))
        return panel

    def _toggle_keys_panel(self, show: bool):
        self.keys_panel.setVisible(show)
        if show:
            w = max(400, self.width())
            self.splitter.setSizes([int(w * 0.62), int(w * 0.38)])
            self._ensure_keys_loaded()

    def _ensure_keys_loaded(self):
        if self._keys_state in ("loading", "ok"):
            return
        bin_path = self.engine_bin
        if bin_path is None:
            return
        try:
            mtime = bin_path.stat().st_mtime
        except OSError:
            self._keys_state = "error"
            self._show_keys_hint(tr("Engine help is not available"))
            return
        cached = _ENGINE_HELP_CACHE.get(str(bin_path))
        if cached is not None and cached[0] == mtime:
            self._keys_state = "ok"
            self._populate_keys(cached[1])
            return
        self._keys_state = "loading"
        self._show_keys_hint(tr("Loading engine help…"))
        worker = EngineHelpWorker(bin_path)
        thread = start_worker(
            worker,
            self,
            {"finished": lambda ok, text: self._on_engine_help_finished(ok, text)},
            quit_on="finished",
            start=False,
        )
        self._help_worker = worker
        self._help_thread = thread
        thread.start()

    def _on_engine_help_finished(self, ok: bool, text: str):
        self._help_worker = None
        self._help_thread = None
        entries = parse_engine_cli_help(text) if ok else []
        if not entries:
            self._keys_state = "error"
            self._show_keys_hint(tr("Engine help is not available"))
            return
        mtime = 0.0
        if self.engine_bin is not None:
            try:
                mtime = self.engine_bin.stat().st_mtime
            except OSError:
                pass
            _ENGINE_HELP_CACHE[str(self.engine_bin)] = (mtime, entries)
        self._keys_state = "ok"
        self._populate_keys(entries)

    def _show_keys_hint(self, text: str):
        self.keys_scroll.setVisible(False)
        self.keys_hint_lbl.setText(text)
        self.keys_hint_lbl.setVisible(True)

    def _populate_keys(self, entries: list):
        while self.keys_items_box.count():
            item = self.keys_items_box.takeAt(0)
            widget = item.widget()
            if widget is not None:
                widget.deleteLater()
        self.keys_hint_lbl.setVisible(False)
        self.keys_scroll.setVisible(True)
        for key, desc in entries:
            item = _CliKeyItem(key, desc, self.keys_items_host)
            item.clicked.connect(self._copy_key)
            item.hover_desc.connect(lambda text, it=item: self._on_key_hover(it, text))
            item.hover_left.connect(self._tr_schedule_hide)
            self.keys_items_box.addWidget(item)
        self.keys_items_box.addStretch()
        self._apply_keys_filter()

    def _apply_keys_filter(self):
        query = self.keys_filter.text().strip().lower()
        for item in self.keys_items_host.findChildren(_CliKeyItem):
            item.setVisible(not query or query in item.key.lower() or query in item.desc.lower())

    def _copy_key(self, key: str):
        self._tr_hide_now()
        QApplication.clipboard().setText(key)
        self.keys_title_lbl.setText(tr("Copied: {key}").format(key=key))
        self._copy_feedback_timer.start(1500)

    def _tr_net(self) -> QNetworkAccessManager:
        if self._tr_nam is None:
            self._tr_nam = QNetworkAccessManager(self)
        return self._tr_nam

    def _ensure_tr_bubble(self) -> _TrBubble:
        if self._tr_bubble is None:
            bubble = _TrBubble(self)
            base = self.palette().color(QPalette.ColorRole.Base)
            text_c = self.palette().color(QPalette.ColorRole.Text)
            line = self.palette().color(QPalette.ColorRole.Mid)
            bubble.setStyleSheet(
                "QLabel { background-color: %s; color: %s; border: 1px solid %s;"
                " border-radius: 6px; padding: 6px 8px; }" % (base.name(), text_c.name(), line.name())
            )
            bubble.setMaximumHeight(260)
            bubble.enter_hold.connect(self._tr_hide_timer.stop)
            bubble.left.connect(self._tr_schedule_hide)
            self._tr_bubble = bubble
        return self._tr_bubble

    def _tr_source(self) -> str:
        return str(self.translate_combo.currentData() or "google")

    def _refresh_translate_combo(self):
        has_model = bool(self._loaded_model_ids)
        item = self.translate_combo.model().item(2)
        if item is not None:
            if has_model:
                item.setFlags(item.flags() | Qt.ItemFlag.ItemIsEnabled)
            else:
                item.setFlags(item.flags() & ~Qt.ItemFlag.ItemIsEnabled)
        if not has_model and self.translate_combo.currentData() == "model":
            self.translate_combo.blockSignals(True)
            self.translate_combo.setCurrentIndex(0)
            self.translate_combo.blockSignals(False)

    def _on_translate_source_changed(self, _idx: int = 0):
        self._tr_source_epoch += 1
        self._tr_hide_now()
        if self.cfg is None:
            return
        self.cfg["key_translate_source"] = self._tr_source()
        save_config(self.cfg)

    def apply_loaded_models(self, ids: list):
        ids = [str(i) for i in ids if i]
        if ids == self._loaded_model_ids:
            return
        self._loaded_model_ids = ids
        self._refresh_translate_combo()

    def retranslate(self):
        self._apply_tr_registry()
        self.translate_combo.setItemText(0, tr("Google Translate"))
        self.translate_combo.setItemText(1, tr("MyMemory"))
        self.translate_combo.setItemText(2, tr("Model translation"))
        self.translate_combo.setItemText(3, tr("Don't translate"))
        self._validate_json()

    def _tr_anchor_target(self):
        return self._tr_item if self._tr_item is not None else self._tr_hov

    def _tr_hover_key(self) -> str:
        if self._tr_item is not None:
            return str(getattr(self._tr_item, "key", ""))
        return str(self._tr_hov[0]) if self._tr_hov else ""

    def _start_tr_for(self, text: str, lang: str):
        source = self._tr_source()
        if source == "none":
            if self._tr_item is not None:
                self._tr_hide_now()
                return
            self._show_tr_bubble(text)
            return
        if source == "model" and (not self._loaded_model_ids or not self.monitor_url):
            source = "google"
        cached = _TRANSLATE_CACHE.get((text, lang, source))
        if cached is not None:
            self._show_tr_bubble(cached)
            return
        self._start_tr_fetch(text, lang, source)

    def _on_key_hover(self, item, text: str):
        lang = current_lang()
        if not text or lang == "en":
            return
        self._tr_hide_timer.stop()
        self._tr_hov = None
        self._tr_item = item
        self._start_tr_for(text, lang)

    def eventFilter(self, obj, event):
        if obj is self.editor.viewport():
            if event.type() == QEvent.Type.MouseMove:
                self._editor_hover_at(event.pos())
            elif event.type() == QEvent.Type.Leave:
                self._hov_leave()
        return super().eventFilter(obj, event)

    def _editor_hover_at(self, vpos):
        cur = self.editor.cursorForPosition(vpos)
        block = self.editor.document().findBlockByNumber(cur.blockNumber())
        token = _editor_hover_token(block.text() if block.isValid() else "", cur.columnNumber())
        if token is None or token[0] not in _CONFIG_KEY_HELP:
            if self._tr_hov is not None or self._hov_timer.isActive():
                self._hov_leave()
            return
        if self._tr_hov is not None and self._tr_hov[:2] == token:
            return
        lines = self.editor.toPlainText().splitlines()
        model_path = _editor_entry_model(lines, cur.blockNumber())
        self._hov_timer.stop()
        self._tr_hide_now()
        self._tr_item = None
        self._tr_hov = (
            token[0], token[1], model_path,
            self.editor.viewport().mapTo(self, QPoint(vpos.x(), vpos.y() + self.editor.fontMetrics().height() + 6)),
        )
        self._hov_timer.start()

    def _hov_leave(self):
        self._hov_timer.stop()
        if self._tr_hov is not None:
            self._tr_hov = None
            self._tr_item = None
            self._tr_schedule_hide()

    def _editor_hover_show(self):
        if self._tr_hov is None or not self.isVisible():
            return
        lang = current_lang()
        if lang == "en":
            self._tr_hide_now()
            return
        self._tr_hide_timer.stop()
        self._start_tr_for(_CONFIG_KEY_HELP[self._tr_hov[0]], lang)

    def _tr_cursor_on(self, on: bool):
        if on and not self._tr_cursor:
            self._tr_cursor = True
            QApplication.setOverrideCursor(Qt.CursorShape.BusyCursor)
        elif not on and self._tr_cursor:
            self._tr_cursor = False
            QApplication.restoreOverrideCursor()

    def _start_tr_fetch(self, text: str, lang: str, source: str):
        if (text, lang, source) in self._tr_inflight:
            return
        self._tr_inflight.add((text, lang, source))
        self._tr_cursor_on(True)
        target = self._tr_anchor_target()
        epoch = self._tr_source_epoch

        def _on_done(ok: bool, translated: str):
            self._tr_inflight.discard((text, lang, source))
            self._tr_cursor_on(bool(self._tr_inflight))
            if not ok or not translated:
                if source == "model" and epoch == self._tr_source_epoch \
                        and target is self._tr_anchor_target():
                    self._start_tr_fetch(text, lang, "google")
                return
            _TRANSLATE_CACHE[(text, lang, source)] = translated
            if not self.isVisible() or current_lang() != lang \
                    or epoch != self._tr_source_epoch:
                return
            if target is not self._tr_anchor_target():
                return
            self._show_tr_bubble(translated)

        if source == "model":
            fetch_engine_translation(
                self._tr_net(), self.monitor_url, self.api_key,
                self._loaded_model_ids[0], text, lang, _on_done,
                key=self._tr_hover_key(),
            )
        elif source == "mymemory":
            fetch_mymemory_translation(self._tr_net(), text, lang, _on_done)
        else:
            fetch_google_translation(self._tr_net(), text, lang, _on_done)

    def _show_tr_bubble(self, translated: str):
        self._tr_base_text = translated
        self._render_tr_bubble()

    def _render_tr_bubble(self):
        if not self._tr_base_text:
            return
        if self._tr_hov is not None:
            facts = config_value_facts(self._tr_hov[0], self._pack_facts_for(self._tr_hov[2]))
            text = self._tr_base_text + ("\n" + "\n".join(facts) if facts else "")
        else:
            text = self._tr_base_text
        bubble = self._ensure_tr_bubble()
        bubble.setText(text)
        bubble.setMaximumWidth(min(480, max(160, self.width() - 24)))
        bubble.adjustSize()
        bw, bh = bubble.width(), bubble.height()
        if self._tr_item is not None:
            x = self._tr_item.mapTo(self, QPoint(0, self._tr_item.height() + 4)).x()
            y = self._tr_item.mapTo(self, QPoint(0, self._tr_item.height() + 4)).y()
            y_up = self._tr_item.mapTo(self, QPoint(0, -bh - 4)).y()
        elif self._tr_hov is not None:
            x, y = self._tr_hov[3].x(), self._tr_hov[3].y()
            y_up = max(8, y - bh - 4)
        else:
            return
        x = min(max(8, x), max(8, self.width() - bw - 8))
        if y + bh > self.height() - 8:
            y = y_up
        bubble.move(x, y)
        bubble.show()
        bubble.raise_()

    def _pack_facts_for(self, path: str):
        entry = _PACK_FACTS_CACHE.get(str(path)) if path else None
        return entry[1] if entry else None

    def _editor_model_paths(self) -> list:
        try:
            data = json.loads(self.editor.toPlainText())
        except ValueError:
            return []
        models_list = data.get("models") if isinstance(data, dict) else None
        out: list = []
        if isinstance(models_list, list):
            for item in models_list:
                if isinstance(item, dict):
                    p = str(item.get("model") or "").strip()
                    if p and Path(p).is_file():
                        out.append(p)
        return out

    def _start_pack_facts(self):
        paths = [p for p in self._editor_model_paths() if p not in _PACK_FACTS_CACHE]
        if not paths:
            return
        worker = PackFactsWorker(paths)
        thread = start_worker(
            worker, self,
            {"done": lambda facts: self._on_pack_facts(facts)},
            quit_on="done", start=False,
        )
        self._facts_worker = worker
        self._facts_thread = thread
        thread.start()

    def _on_pack_facts(self, facts: dict):
        self._facts_worker = None
        self._facts_thread = None
        for path, entry in facts.items():
            _PACK_FACTS_CACHE[path] = entry
        if self._tr_hov is not None and self._tr_bubble is not None and self._tr_bubble.isVisible():
            self._render_tr_bubble()

    def _tr_schedule_hide(self):
        if self._tr_bubble is None or not self._tr_bubble.isVisible():
            self._tr_item = None
            return
        self._tr_hide_timer.start(300)

    def _tr_hide_now(self):
        self._tr_hide_timer.stop()
        self._tr_item = None
        if self._tr_bubble is not None:
            self._tr_bubble.hide()

    def _config_model_info(self):
        """(paths/names already added, aliases, entries) from the editor text; None when the JSON cannot be read."""
        try:
            data = json.loads(self.editor.toPlainText())
        except ValueError:
            return None
        models_list = data.get("models") if isinstance(data, dict) else None
        entries = [item for item in models_list if isinstance(item, dict)] if isinstance(models_list, list) else []
        names: set[str] = set()
        aliases: list[str] = []
        if isinstance(models_list, list):
            for item in models_list:
                value = ""
                if isinstance(item, dict):
                    value = str(item.get("model") or "").strip()
                    aliases.append(str(item.get("alias") or ""))
                elif isinstance(item, str):
                    value = item.strip()
                if value:
                    names.add(os.path.realpath(value))
                    names.add(os.path.basename(value))
        return names, aliases, entries

    def _missing_model_files(self) -> list[Path]:
        if self.models_dir is None or not self.models_dir.is_dir():
            return []
        info = self._config_model_info()
        if info is None:
            return []
        listed = info[0]
        return [
            f
            for f in sorted(self.models_dir.glob("*.basalt"))
            if _model_pack_part_num(f.name) <= 1
            and os.path.realpath(str(f)) not in listed and f.name not in listed
        ]

    def _validate_json(self):
        if self.path.suffix.lower() != ".json":
            self.json_status_lbl.setVisible(False)
            return
        try:
            json.loads(self.editor.toPlainText())
        except ValueError as exc:
            reason = str(getattr(exc, "msg", "") or "").strip() or str(exc)
            text = tr("Invalid JSON at line {line}, column {col}: {reason}").format(
                line=getattr(exc, "lineno", 0), col=getattr(exc, "colno", 0), reason=reason
            )
            color = "#f28b82" if _is_dark_widget(self) else "#b3261e"
            self.json_status_lbl.setText(f'<span style="color:{color};">{html_mod.escape(text)}</span>')
            self.json_status_lbl.setVisible(True)
            return
        self.json_status_lbl.setVisible(False)

    def _stale_config_entries(self, models_list: list) -> list:
        """Config entries whose files no longer exist (absolute paths only — relative ones
            resolve against the engine CWD, deleting them by isfile() would be a mistake)."""
        stale: list = []
        for item in models_list:
            value = ""
            if isinstance(item, dict):
                value = str(item.get("model") or "").strip()
            elif isinstance(item, str):
                value = item.strip()
            if not value:
                continue
            cand = Path(os.path.expanduser(value))
            if cand.is_absolute() and not cand.is_file():
                stale.append(item)
        return stale

    def _check_models(self, interactive: bool):
        """Bidirectional reconcile of the editor against the models directory: missing files will be added,
            stale entries (files gone) — removed. Edits stay in the editor; disk writes happen via Save."""
        if self.models_dir is None or not self.models_dir.is_dir():
            return
        if self._config_model_info() is None:
            if interactive:
                warn_box(self, tr("Error"), tr("Invalid JSON in the editor — fix it first."))
            return
        data = json.loads(self.editor.toPlainText())
        models_list = data.get("models") if isinstance(data, dict) else None
        if not isinstance(models_list, list):
            models_list = []
            data["models"] = models_list
        missing = self._missing_model_files()
        stale = self._stale_config_entries(models_list)
        if not missing and not stale:
            if interactive:
                info_box(self, tr("Check Models"), tr("The config already matches the models directory."))
            return
        if not ask_question(
            self,
            tr("Check Models"),
            tr(
                "Found {missing} model file(s) not in the config and {stale} config entries whose files no longer exist. Apply the changes in the editor?"
            ).format(missing=len(missing), stale=len(stale)),
        ):
            return
        added, removed = self._apply_models_check(data, missing, stale)
        info_box(
            self,
            tr("Check Models"),
            tr("Added {added} and removed {removed} entries. Review the text and save the file.").format(added=added, removed=removed),
        )

    def _apply_models_check(self, data: dict, missing: list[Path], stale: list) -> tuple[int, int]:
        models_list = data.get("models")
        if not isinstance(models_list, list):
            models_list = []
        removed = 0
        if stale:
            stale_ids = {id(item) for item in stale}
            kept = [item for item in models_list if id(item) not in stale_ids]
            removed = len(models_list) - len(kept)
            models_list = kept
            data["models"] = kept
        info = self._config_model_info()
        if info is not None:
            _names, aliases, entries = info
        else:
            aliases, entries = [], []
        added = 0
        for f in missing:
            alias = suggest_model_alias(f, aliases)
            entry: dict = {"alias": alias, "model": str(f)}
            arch = ""
            summary: dict = {}
            hw = self.hardware if self.hardware.get("gpus") else None
            if hw:
                try:
                    summary = gguf_summary(read_basalt_pack_meta(f))
                    arch = str(summary.get("arch") or "")
                except Exception:
                    summary = {}
            for key, value in _model_entry_defaults(
                entries, alias, arch=arch, summary=summary, hardware=hw, pack_size=_pack_total_size(f)
            ).items():
                entry[key] = value
            models_list.append(entry)
            entries.append(entry)
            aliases.append(alias)
            added += 1
        self.editor.setPlainText(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
        return added, removed

    def _save(self):
        text = self.editor.toPlainText()
        if text == self._orig_text:
            self.accept()
            return
        if self.path.suffix.lower() == ".json":
            try:
                json.loads(text)
            except ValueError as exc:
                if not ask_question(
                    self, tr("Error"), tr("The text is not valid JSON:\n{err}\n\nSave anyway?").format(err=exc), default_yes=False
                ):
                    return
        err = write_text_file_privileged(self.path, text.rstrip("\n") + "\n", self.sudo_fn)
        if err:
            crit_box(
                self, tr("Error"), tr("Cannot save {path}: {err}").format(path=str(self.path), err=err)
            )
            return
        self.changed = True
        self.accept()

    def showEvent(self, event):
        self._mapped = True
        super().showEvent(event)

    def hideEvent(self, event):
        self.settled.emit()
        super().hideEvent(event)

    def _persist_geometry(self):
        if self.cfg is None:
            return
        x = self.x() if self._mapped else None
        y = self.y() if self._mapped else None
        _save_window_geometry(self.cfg, "engine_config", self.width(), self.height(), x, y)

    def closeEvent(self, event):
        self._tr_hide_now()
        self._tr_cursor_on(False)
        self._persist_geometry()
        park_zombie(EngineConfigDialog._help_zombies, self._help_thread, self._help_worker)
        self._help_thread = None
        self._help_worker = None
        park_zombie(EngineConfigDialog._facts_zombies, self._facts_thread, self._facts_worker)
        self._facts_thread = None
        self._facts_worker = None
        super().closeEvent(event)


class ModelParamsForm(Retranslatable, QDialog):
    """Editable startup parameters for a model launch. Prefilled with the hardware and pack-architecture
        suggestion (`suggest_model_entry`). We show only what the engine will accept for this
        arch: a wrong kv or card mode aborts the start, so for an unknown arch `kv`/`gpu-mode`/
        `vision` are disabled and `values()` does not return them. Nested limits ('will it fit') are not
        predicted — the engine refuses too much itself and lays out the expert tiers itself."""

    def __init__(self, parent, t, name, arch, summary, hardware, initial, icon=None):
        super().__init__(parent)
        self._init_tr_registry()
        self.t = t
        self._reserve_touched = False
        self._reg_title(self, "Launch parameters — {name}", name=name)
        if icon is not None:
            self.setWindowIcon(icon)
        self.resize(480, 480)

        grid = QGridLayout(self)
        grid.setColumnStretch(1, 1)
        row = 0
        intro = QLabel(tr("Chosen from this machine and the pack's architecture. Everything is editable; the engine applies its own limits."), self)
        self._reg_text(intro, "Chosen from this machine and the pack's architecture. Everything is editable; the engine applies its own limits.")
        intro.setWordWrap(True)
        grid.addWidget(intro, row, 0, 1, 2)
        row += 1

        profile = _hardware_profile(hardware or {})
        spec = ARCH_KV.get(str(arch or ""))
        known = spec is not None

        self.kv_combo = QComboBox(self)
        if spec:
            self.kv_combo.addItems(spec["allowed"])
        else:
            self.kv_combo.setEnabled(False)
        kv_lbl = QLabel(tr("KV cache (kv)"), self)
        self._reg_text(kv_lbl, "KV cache (kv)")
        grid.addWidget(kv_lbl, row, 0)
        grid.addWidget(self.kv_combo, row, 1)
        row += 1

        self.ctx_combo = QComboBox(self)
        cap = 262144 if known else int(summary.get("context") or 1048576)
        steps = [s for s in CTX_STEPS if s <= cap] or [cap]
        for s in steps:
            self.ctx_combo.addItem(str(s), s)
        ctx_lbl = QLabel(tr("Max context (max-context)"), self)
        self._reg_text(ctx_lbl, "Max context (max-context)")
        grid.addWidget(ctx_lbl, row, 0)
        grid.addWidget(self.ctx_combo, row, 1)
        row += 1

        self.gpu_edit = QLineEdit(self)
        gpu_lbl = QLabel(tr("GPUs (gpu)"), self)
        self._reg_text(gpu_lbl, "GPUs (gpu)")
        grid.addWidget(gpu_lbl, row, 0)
        grid.addWidget(self.gpu_edit, row, 1)
        row += 1

        self.mode_combo = QComboBox(self)
        self.mode_combo.addItems(["", "peer", "split", "pool"])
        mode_lbl = QLabel(tr("GPU mode"), self)
        self._reg_text(mode_lbl, "GPU mode")
        grid.addWidget(mode_lbl, row, 0)
        grid.addWidget(self.mode_combo, row, 1)
        row += 1

        self.vision_combo = QComboBox(self)
        self.vision_combo.addItems(["", "dynamic", "cpu", "off"])
        vision_lbl = QLabel(tr("Vision"), self)
        self._reg_text(vision_lbl, "Vision")
        grid.addWidget(vision_lbl, row, 0)
        grid.addWidget(self.vision_combo, row, 1)
        row += 1

        self.reserve_spin = QSpinBox(self)
        self.reserve_spin.setRange(64, 16384)
        self.reserve_spin.setSingleStep(128)
        self.reserve_spin.setValue(500)
        _compact_spin(self.reserve_spin)
        self.reserve_spin.valueChanged.connect(lambda *_: setattr(self, "_reserve_touched", True))
        reserve_lbl = QLabel(tr("VRAM reserve, MiB"), self)
        self._reg_text(reserve_lbl, "VRAM reserve, MiB")
        grid.addWidget(reserve_lbl, row, 0)
        grid.addWidget(self.reserve_spin, row, 1)
        row += 1

        def _flag_combo(items: list) -> QComboBox:
            combo = QComboBox(self)
            combo.addItem(tr("Engine default"), None)
            for value in items:
                combo.addItem("true" if value is True else str(value), value)
            return combo

        self.spec_combo = _flag_combo(list(range(0, 9)))
        spec_lbl = QLabel(tr("Spec windows (spec)"), self)
        self._reg_text(spec_lbl, "Spec windows (spec)")
        grid.addWidget(spec_lbl, row, 0)
        grid.addWidget(self.spec_combo, row, 1)
        row += 1

        self.suffix_combo = _flag_combo(list(range(0, 9)))
        suffix_lbl = QLabel(tr("Suffix draft (suffix-draft)"), self)
        self._reg_text(suffix_lbl, "Suffix draft (suffix-draft)")
        grid.addWidget(suffix_lbl, row, 0)
        grid.addWidget(self.suffix_combo, row, 1)
        row += 1

        self.prior_combo = _flag_combo([True, 0.5, 1, 2])
        prior_lbl = QLabel(tr("Route prior (route-prior)"), self)
        self._reg_text(prior_lbl, "Route prior (route-prior)")
        grid.addWidget(prior_lbl, row, 0)
        grid.addWidget(self.prior_combo, row, 1)
        row += 1

        self.tail_combo = _flag_combo([True, 1, 2, 3])
        tail_lbl = QLabel(tr("Route tail skip (route-tail-skip)"), self)
        self._reg_text(tail_lbl, "Route tail skip (route-tail-skip)")
        grid.addWidget(tail_lbl, row, 0)
        grid.addWidget(self.tail_combo, row, 1)
        row += 1

        self._hint_keys: list[str] = []
        if profile["low_vram"]:
            self._hint_keys.append("Low-VRAM card: a smaller KV cache and context were chosen.")
        if not known:
            self._hint_keys.append("Unknown architecture: only safe fields are set — the engine applies its defaults.")
            self.mode_combo.setEnabled(False)
            self.vision_combo.setEnabled(False)
            self.spec_combo.setEnabled(False)
            self.suffix_combo.setEnabled(False)
            self.prior_combo.setEnabled(False)
            self.tail_combo.setEnabled(False)
        self._hint_lbl: QLabel | None = None
        if self._hint_keys:
            self._hint_lbl = QLabel("", self)
            self._hint_lbl.setWordWrap(True)
            grid.addWidget(self._hint_lbl, row, 0, 1, 2)
            row += 1
            self._render_hints()

        self._preselect(initial or {})

        btns = QHBoxLayout()
        btns.addStretch()
        ok_btn = QPushButton(tr("Save"), self)
        self._reg_text(ok_btn, "Save")
        ok_btn.setDefault(True)
        ok_btn.clicked.connect(self.accept)
        btns.addWidget(ok_btn)
        cancel_btn = QPushButton(tr("Close"), self)
        self._reg_text(cancel_btn, "Close")
        cancel_btn.clicked.connect(self.reject)
        btns.addWidget(cancel_btn)
        grid.addLayout(btns, row, 0, 1, 2)

    def _render_hints(self):
        if self._hint_lbl is not None:
            self._hint_lbl.setText(" · ".join(tr(k) for k in self._hint_keys))

    def retranslate(self):
        self._apply_tr_registry()
        for combo in (self.spec_combo, self.suffix_combo, self.prior_combo, self.tail_combo):
            combo.setItemText(0, tr("Engine default"))
        self._render_hints()

    def _select(self, combo, value):
        idx = combo.findText(str(value))
        if idx >= 0:
            combo.setCurrentIndex(idx)

    def _select_data(self, combo, value):
        for idx in range(combo.count()):
            data = combo.itemData(idx)
            if isinstance(value, bool):
                if data is value:
                    combo.setCurrentIndex(idx)
                    return
            elif data == value and not isinstance(data, bool):
                combo.setCurrentIndex(idx)
                return

    def _preselect(self, initial):
        if initial.get("kv"):
            self._select(self.kv_combo, initial["kv"])
        mc = initial.get("max-context")
        if mc:
            vals = [self.ctx_combo.itemData(i) for i in range(self.ctx_combo.count())]
            if mc in vals:
                self.ctx_combo.setCurrentIndex(vals.index(mc))
            else:
                self.ctx_combo.addItem(str(mc), mc)
                self.ctx_combo.setCurrentIndex(self.ctx_combo.count() - 1)
        if initial.get("gpu") is not None:
            self.gpu_edit.setText(str(initial["gpu"]))
        if initial.get("gpu-mode"):
            self._select(self.mode_combo, initial["gpu-mode"])
        if initial.get("vision"):
            self._select(self.vision_combo, initial["vision"])
        if initial.get("vram-reserve-mib"):
            self.reserve_spin.setValue(int(initial["vram-reserve-mib"]))
            self._reserve_touched = True
        if initial.get("spec") is not None:
            self._select_data(self.spec_combo, int(initial["spec"]))
        if initial.get("suffix-draft") is not None:
            self._select_data(self.suffix_combo, int(initial["suffix-draft"]))
        if initial.get("route-prior") is not None:
            self._select_data(self.prior_combo, initial["route-prior"])
        if initial.get("route-tail-skip") is not None:
            self._select_data(self.tail_combo, initial["route-tail-skip"])

    def values(self) -> dict:
        out: dict = {}
        if self.kv_combo.isEnabled() and self.kv_combo.currentText().strip():
            out["kv"] = self.kv_combo.currentText().strip()
        mc = self.ctx_combo.currentData()
        if mc:
            out["max-context"] = int(mc)
        if self.gpu_edit.text().strip():
            out["gpu"] = self.gpu_edit.text().strip()
        if self.mode_combo.isEnabled() and self.mode_combo.currentText().strip():
            out["gpu-mode"] = self.mode_combo.currentText().strip()
        if self.vision_combo.isEnabled() and self.vision_combo.currentText().strip():
            out["vision"] = self.vision_combo.currentText().strip()
        if self._reserve_touched:
            out["vram-reserve-mib"] = int(self.reserve_spin.value())
        if self.spec_combo.isEnabled():
            spec_val = self.spec_combo.currentData()
            if spec_val is not None:
                out["spec"] = int(spec_val)
        if self.suffix_combo.isEnabled():
            suffix_val = self.suffix_combo.currentData()
            if suffix_val is not None:
                out["suffix-draft"] = int(suffix_val)
        if self.prior_combo.isEnabled():
            prior_val = self.prior_combo.currentData()
            if prior_val is not None:
                out["route-prior"] = prior_val if prior_val is True else float(prior_val)
        if self.tail_combo.isEnabled():
            tail_val = self.tail_combo.currentData()
            if tail_val is not None:
                out["route-tail-skip"] = tail_val if tail_val is True else int(tail_val)
        return out


class BusyOverlay(QWidget):
    """Semi-transparent overlay with a spinning arc and a caption: shows that a load is in progress."""

    def __init__(self, parent: QWidget, text: str = ""):
        super().__init__(parent)
        self._text = text
        self._angle = 0
        self.setCursor(Qt.CursorShape.WaitCursor)
        self.hide()
        self._timer = QTimer(self)
        self._timer.setInterval(50)
        self._timer.timeout.connect(self._tick)

    def _tick(self):
        self._angle = (self._angle + 24) % 360
        self.update()

    def start(self, text: str | None = None):
        if text is not None:
            self._text = text
        self.setGeometry(self.parentWidget().rect())
        self.raise_()
        self.show()
        self._timer.start()

    def set_text(self, text: str):
        if self._text != text:
            self._text = text
            self.update()

    def stop(self):
        self._timer.stop()
        self.hide()

    def event(self, e):
        if e.type() in (
            QEvent.Type.MouseButtonPress,
            QEvent.Type.MouseButtonRelease,
            QEvent.Type.MouseButtonDblClick,
            QEvent.Type.Wheel,
        ):
            return True
        return super().event(e)

    def paintEvent(self, event):
        p = QPainter(self)
        p.setRenderHint(QPainter.RenderHint.Antialiasing)
        p.fillRect(self.rect(), QColor(10, 14, 20, 130))

        cx, cy = self.width() / 2, self.height() / 2 - 16
        r = 22.0
        for start, span, alpha in ((0, 100, 70), (100, 90, 140), (190, 160, 235)):
            pen = QPen(QColor(96, 165, 250, alpha))
            pen.setWidthF(4.5)
            pen.setCapStyle(Qt.PenCapStyle.RoundCap)
            p.setPen(pen)
            p.drawArc(QRectF(cx - r, cy - r, 2 * r, 2 * r), (start + self._angle) * 16, span * 16)

        if self._text:
            pen = QPen(self.palette().color(self.palette().ColorRole.WindowText))
            p.setPen(pen)
            p.drawText(QRectF(0, cy + r + 14, self.width(), 40), Qt.AlignmentFlag.AlignHCenter | Qt.AlignmentFlag.AlignTop, self._text)
        p.end()


class ShasumWorker(CancellableWorker):
    progress = pyqtSignal(str, float, int)
    finished = pyqtSignal(str, bool, str)

    def __init__(self, path: Path, name: str):
        super().__init__()
        self.path = path
        self.name = name

    def run(self) -> None:
        try:
            total = self.path.stat().st_size
        except OSError:
            self.finished.emit(self.name, False, "")
            return
        h = hashlib.sha256()
        done = 0
        last_emit = 0.0
        try:
            with self.path.open("rb") as f:
                while True:
                    if self._cancelled:
                        self.finished.emit(self.name, False, "")
                        return
                    chunk = f.read(1024 * 1024)
                    if not chunk:
                        break
                    h.update(chunk)
                    done += len(chunk)
                    now = time.monotonic()
                    if total and (done >= total or now - last_emit >= 0.25):
                        last_emit = now
                        self.progress.emit(self.name, done * 100.0 / total, done)
        except OSError:
            self.finished.emit(self.name, False, "")
            return
        self.finished.emit(self.name, True, h.hexdigest())


class ModelsInitWorker(CancellableWorker):
    """The models window data is prepared outside the UI thread: directory resolve, file scan, HF, server URL/key."""

    done = pyqtSignal(dict)

    def __init__(self, cfg: dict, owner: str, service: str, sudo_fn, models_dir: Path | None):
        super().__init__()
        self.cfg = cfg
        self.owner = owner
        self.service = service
        self.sudo_fn = sudo_fn
        self.models_dir = models_dir

    def run(self):
        try:
            models_dir = self.models_dir
            if models_dir is None:
                models_dir = resolve_models_dir(self.cfg, self.sudo_fn)
            if self._cancelled:
                self.done.emit({"ok": False, "err": "cancelled", "models_dir": str(models_dir)})
                return
            if not models_dir.exists() or not models_dir.is_dir():
                self.done.emit({"ok": False, "err": "dir", "models_dir": str(models_dir)})
                return
            data = scan_local_and_remote_models(models_dir, owner=self.owner)
            if self._cancelled:
                self.done.emit({"ok": False, "err": "cancelled", "models_dir": str(models_dir)})
                return
            try:
                prune_prev_backups(models_dir, self.cfg.get("keep_prev_versions", 0))
            except OSError:
                pass
            try:
                server_url = resolve_monitor_url(self.cfg, self.sudo_fn)
            except Exception:
                server_url = ""
            try:
                api_key = resolve_api_key(self.cfg, self.sudo_fn)
            except Exception:
                api_key = ""
            self.done.emit(
                {
                    "ok": True,
                    "models_dir": str(models_dir),
                    "data": data,
                    "server_url": server_url,
                    "api_key": api_key,
                }
            )
        except Exception as exc:
            self.done.emit({"ok": False, "err": str(exc), "err_kind": classify_net_error(exc)[0], "models_dir": str(self.models_dir or "")})


class ModelMetaWorker(CancellableWorker):
    """Pack metadata (meta section) + hardware — outside the UI thread: tens of MB reads and nvidia-smi."""

    done = pyqtSignal(dict)

    def __init__(self, path: Path):
        super().__init__()
        self.path = path

    def run(self):
        try:
            if self._cancelled:
                self.done.emit({"ok": False, "err": "cancelled", "path": str(self.path)})
                return
            pack_meta = read_basalt_pack_meta(self.path)
            hw = warm_hardware()
            if self._cancelled:
                self.done.emit({"ok": False, "err": "cancelled", "path": str(self.path)})
                return
            self.done.emit({"ok": True, "path": str(self.path), "pack_meta": pack_meta, "hw": hw})
        except Exception as exc:
            self.done.emit({"ok": False, "err": str(exc), "path": str(self.path)})


class ModelSearchWorker(CancellableWorker):
    """Search .basalt across all of HF outside the UI thread (same cancel pattern as ModelsInitWorker)."""

    done = pyqtSignal(dict)
    progress = pyqtSignal(int, int)

    def __init__(self, query: str):
        super().__init__()
        self.query = query

    def run(self):
        try:
            rows, err = search_hf_basalt_models(
                self.query,
                cancel=lambda: self._cancelled,
                progress=lambda done, total: (
                    None if self._cancelled else self.progress.emit(int(done), int(total))
                ),
            )
            err_kind = "network" if err else ""
        except Exception as exc:
            rows, err = [], str(exc)
            err_kind = classify_net_error(exc)[0]
        if self._cancelled:
            self.done.emit({"ok": False, "err": "cancelled", "rows": [], "query": self.query})
            return
        self.done.emit({"ok": True, "err": err, "err_kind": err_kind, "rows": rows, "query": self.query})


def _model_family(name: str) -> str:
    """File family by name without the last segment (quantization): Qwen3.8-FN-UD-IQ1_M -> Qwen3.8-FN-UD."""
    stem = name[: -len(".basalt")] if name.lower().endswith(".basalt") else name
    parts = stem.split("-")
    if len(parts) < 2:
        return ""
    return "-".join(parts[:-1])


class RowProgressDelegate(QStyledItemDelegate):
    """Download progress is painted as a bar right over the table row — a separate progress bar is not needed."""

    def __init__(self, dialog: "ModelsManagerDialog"):
        super().__init__(dialog.table)
        self.dialog = dialog

    def paint(self, painter, option, index):
        super().paint(painter, option, index)
        try:
            self._paint_progress(painter, option, index)
        except Exception:
            pass

    def _paint_progress(self, painter, option, index):
        d = self.dialog
        rows = d.rows
        if index.row() >= len(rows):
            return
        row = rows[index.row()]
        name = str(row.get("name") or "")
        pct = d._row_progress_pct(row)
        if pct <= 0:
            if name in d._anim_names:
                self._paint_sweep(painter, option, d.table, d._anim_phase)
            return
        table = d.table
        total_w = table.viewport().width()
        filled = total_w * min(1.0, pct / 100.0)
        rect = option.rect
        w = max(0.0, min(float(rect.right() + 1), filled) - float(rect.left()))
        if w <= 0:
            return
        painter.save()
        painter.setPen(Qt.PenStyle.NoPen)
        painter.setBrush(QColor(56, 189, 248, 60))
        painter.drawRect(QRectF(float(rect.left()), float(rect.top()), w, float(rect.height())))
        edge_x = filled - 1.5
        if float(rect.left()) <= edge_x <= float(rect.right() + 1):
            painter.setBrush(QColor(56, 189, 248, 190))
            painter.drawRect(QRectF(edge_x, float(rect.top()), 1.5, float(rect.height())))
        painter.restore()

    def _paint_sweep(self, painter, option, table, phase: float) -> None:
        """An undefined 'sweeper' (the engine has no percentage): a glowing band walks across the row."""
        total_w = float(table.viewport().width())
        if total_w <= 0:
            return
        band = max(60.0, total_w * 0.25)
        left = -band + phase * (total_w + 2.0 * band)
        rect = option.rect
        w = max(0.0, min(float(rect.right() + 1), left + band) - float(rect.left()))
        if w <= 0:
            return
        painter.save()
        painter.setPen(Qt.PenStyle.NoPen)
        painter.setBrush(QColor(56, 189, 248, 55))
        painter.drawRect(QRectF(float(rect.left()), float(rect.top()), w, float(rect.height())))
        edge_x = left + band - 1.5
        if float(rect.left()) <= edge_x <= float(rect.right() + 1):
            painter.setBrush(QColor(56, 189, 248, 170))
            painter.drawRect(QRectF(edge_x, float(rect.top()), 1.5, float(rect.height())))
        painter.restore()


class ModelsManagerDialog(Retranslatable, QDialog):
    _zombie_workers: list = []
    PATH_LINK_SCHEME = "basalt-dir://"
    START_WAIT_MS = 90_000

    data_ready = pyqtSignal(str)

    def __init__(
        self,
        models_dir: Path | None,
        owner: str,
        service: str,
        t: dict[str, str],
        icon: QIcon,
        controller: "ServiceTrayController",
        cfg: dict,
        parent=None,
    ):
        super().__init__(parent)
        self._init_tr_registry()
        self.models_dir = models_dir
        self.owner = owner
        self.service = service
        self.t = t
        self.controller = controller
        self.cfg = cfg
        self.local_models: list[dict] = []
        self.remote_models: list[dict] = []
        self._local_raw: list[dict] = []
        self._remote_raw: list[dict] = []
        self.rows: list[dict] = []
        self._computed_hashes: dict[str, str] = {}
        self._dl_busy = False
        self._dl_active: dict[str, tuple[float, str]] = {}
        self._sha_active: dict[str, dict] = {}
        self._partials: dict[str, int] = {}
        self._partial_src: dict[str, dict] = {}
        self._partials_bad: dict[str, int] = {}
        self._partial_paths: dict[str, Path] = {}
        self._server_url = ""
        self._api_key = ""
        self._model_ids: dict[str, str] = {}
        self._server_model_states: dict[str, str] = {}
        self._crit_notified: set[tuple[str, str]] = set()
        self._action_reply = None
        self._action_pending = ""
        self._action_model_name = ""
        self._retry_after_start = ""
        self._auto_started = False
        self._restart_used = False
        self._restart_pending = False
        self._anim_names: set[str] = set()
        self._anim_phase = 0.0
        self._anim_timer: QTimer | None = None
        self._start_wait_timer: QTimer | None = None
        self._api_nam = QNetworkAccessManager(self)
        self._catalog: dict = {}
        self._sizes_applied = False
        self._closing = False
        self._load_thread: QThread | None = None
        self._load_worker: ModelsInitWorker | None = None
        self._reload_pending = False
        self._search_thread: QThread | None = None
        self._search_worker: ModelSearchWorker | None = None
        self._search_rows: list[dict] = []
        self._meta_thread: QThread | None = None
        self._meta_worker: ModelMetaWorker | None = None
        self._meta_key: tuple | None = None
        self._meta_cache: dict[tuple, dict] = {}
        self._panel_row: dict | None = None
        self._panel_repo = ""
        self._panel_entry: dict = {}
        self._panel_payload: dict | None = None
        self._panel_dirty: set[int] = set()
        self._panel_sections: list[dict] = []
        self._sections_sort: tuple[int, bool] = (1, True)
        self._remote_catalog_raw: list[dict] = []
        self._sort_col = 0
        self._sort_desc = False
        self._group_signature: tuple[frozenset, frozenset] | None = None

        dir_text = str(models_dir) if models_dir is not None else "…"
        self.setWindowTitle(tr("Models — {dir}").format(dir=dir_text))
        self.setWindowIcon(icon)
        w, h = _get_saved_window_size(cfg, "models", DEFAULT_WINDOW_SIZES["models"])
        self.resize(w, h)

        main_layout = QVBoxLayout(self)

        splitter = QSplitter(Qt.Orientation.Horizontal, self)
        splitter.setChildrenCollapsible(False)
        self.splitter = splitter

        left_group = QGroupBox(dir_text, splitter)
        self.models_group = left_group
        left_layout = QVBoxLayout(left_group)

        self.table = QTableWidget(0, 4, left_group)
        self.table.setHorizontalHeaderLabels([
            tr("Model"),
            tr("Size"),
            tr("Repository"),
            tr("Status"),
        ])
        self.table.setSelectionBehavior(QTableWidget.SelectionBehavior.SelectRows)
        self.table.setSelectionMode(QTableWidget.SelectionMode.ExtendedSelection)
        self.table.setEditTriggers(QTableWidget.EditTrigger.NoEditTriggers)
        header = self.table.horizontalHeader()
        header.setStretchLastSection(True)
        header.setSectionsClickable(True)
        header.setSortIndicatorShown(True)
        header.setSortIndicator(self._sort_col, Qt.SortOrder.AscendingOrder)
        header.sectionClicked.connect(self._on_header_sort)
        install_header_autosize(header, self.table)
        self.table.itemSelectionChanged.connect(self.on_row_selected)
        self.table.setContextMenuPolicy(Qt.ContextMenuPolicy.CustomContextMenu)
        self.table.customContextMenuRequested.connect(self._show_table_menu)
        self.table.setMinimumHeight(120)
        self.progress_delegate = RowProgressDelegate(self)
        self.table.setItemDelegate(self.progress_delegate)
        left_layout.addWidget(self.table, stretch=1)

        table_actions_row = QHBoxLayout()
        self.refresh_btn = QPushButton(theme_icon(["view-refresh"], "🔄"), "", left_group)
        self._reg_text(self.refresh_btn, "Refresh / Check")
        self.refresh_btn.clicked.connect(self.reload_models)
        table_actions_row.addWidget(self.refresh_btn)

        self.update_btn = QPushButton(theme_icon(["folder-download", "document-save"], "⬇"), tr("Update Selected"), left_group)
        self.update_btn.clicked.connect(self.on_update_btn_clicked)
        table_actions_row.addWidget(self.update_btn)

        self.delete_btn = QPushButton(theme_icon(["edit-delete", "list-remove"], "🗑"), "", left_group)
        self._reg_text(self.delete_btn, "Delete Selected")
        self.delete_btn.clicked.connect(self.delete_selected_model)
        table_actions_row.addWidget(self.delete_btn)

        self.search_edit = QLineEdit(left_group)
        self._reg_ph(
            self.search_edit, "Search all Hugging Face (Enter: {filter})",
            filter=str(cfg.get("hf_search_filter") or DEFAULT_HF_SEARCH_FILTER),
        )
        self.search_edit.setMinimumWidth(120)
        self.search_edit.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        search_act = self.search_edit.addAction(
            theme_icon(["system-search", "edit-find"], "🔎"), QLineEdit.ActionPosition.TrailingPosition
        )
        search_act.triggered.connect(self.start_hf_search)
        self.search_edit.returnPressed.connect(self.start_hf_search)
        table_actions_row.addWidget(self.search_edit, 1)

        table_actions_row.addStretch()
        left_layout.addLayout(table_actions_row)
        splitter.addWidget(left_group)

        right_group = QGroupBox("", splitter)
        self.right_group = right_group
        self._reg_text(self.right_group, "Model Parameters")
        right_layout = QVBoxLayout(right_group)

        self.params_tabs = QTabWidget(right_group)
        self.params_tabs.setDocumentMode(True)
        right_layout.addWidget(self.params_tabs, stretch=1)
        mono = QFont("monospace")
        mono.setStyleHint(QFont.StyleHint.Monospace)

        self.params_view = QTextBrowser(self.params_tabs)
        self.params_view.setOpenExternalLinks(True)
        self.params_view.anchorClicked.connect(self._on_overview_anchor)
        self.tab_overview = self.params_tabs.addTab(self.params_view, tr("Overview"))

        self.file_tab = QWidget(self.params_tabs)
        file_layout = QVBoxLayout(self.file_tab)
        file_layout.setContentsMargins(4, 4, 4, 4)
        self.sections_caption = QLabel("", self.file_tab)
        file_layout.addWidget(self.sections_caption)
        self.sections_table = QTableWidget(0, 3, self.file_tab)
        self.sections_table.setHorizontalHeaderLabels([tr("Section"), tr("Size"), tr("Share")])
        self.sections_table.verticalHeader().hide()
        self.sections_table.setEditTriggers(QAbstractItemView.EditTrigger.NoEditTriggers)
        self.sections_table.setSelectionMode(QAbstractItemView.SelectionMode.NoSelection)
        self.sections_table.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.sections_table.setFont(mono)
        self.sections_table.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        sec_hdr = self.sections_table.horizontalHeader()
        sec_hdr.setSectionResizeMode(0, QHeaderView.ResizeMode.Stretch)
        sec_hdr.setSectionResizeMode(1, QHeaderView.ResizeMode.ResizeToContents)
        sec_hdr.setSectionResizeMode(2, QHeaderView.ResizeMode.ResizeToContents)
        sec_hdr.setSortIndicatorShown(False)
        sec_hdr.sectionClicked.connect(self._on_section_header_click)
        install_header_autosize(sec_hdr, self.sections_table)
        file_layout.addWidget(self.sections_table, stretch=1)
        self.tab_file = self.params_tabs.addTab(self.file_tab, tr("Sections"))

        self.meta_tab = QWidget(self.params_tabs)
        meta_layout = QVBoxLayout(self.meta_tab)
        meta_layout.setContentsMargins(4, 4, 4, 4)
        self.meta_filter = QLineEdit(self.meta_tab)
        self._reg_ph(self.meta_filter, "Filter parameters…")
        self.meta_filter.setClearButtonEnabled(True)
        self.meta_filter.setFont(mono)
        self.meta_filter.textChanged.connect(self._apply_meta_filter)
        meta_layout.addWidget(self.meta_filter)
        self.meta_tree = QTreeWidget(self.meta_tab)
        self.meta_tree.setColumnCount(2)
        self.meta_tree.setHeaderLabels([tr("Parameter"), tr("Value")])
        self.meta_tree.setFont(mono)
        self.meta_tree.setUniformRowHeights(True)
        self.meta_tree.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        meta_hdr = self.meta_tree.header()
        meta_hdr.setSectionResizeMode(0, QHeaderView.ResizeMode.ResizeToContents)
        meta_hdr.setSectionResizeMode(1, QHeaderView.ResizeMode.Stretch)
        install_header_autosize(meta_hdr, self.meta_tree)
        meta_layout.addWidget(self.meta_tree, stretch=1)
        self.tab_meta = self.params_tabs.addTab(self.meta_tab, tr("Pack Metadata"))
        self.params_tabs.currentChanged.connect(self._on_panel_tab)
        self.params_tabs.setTabVisible(self.tab_file, False)
        self.params_tabs.setTabVisible(self.tab_meta, False)

        engine_actions_row = QHBoxLayout()
        self.engine_btn = QPushButton(theme_icon(["system-run", "media-playback-start"], "▶"), tr("Load into Engine"), right_group)
        self.engine_btn.setToolTip(tr("Start the selected model in the running engine's memory"))
        self.engine_btn.setEnabled(False)
        self.engine_btn.clicked.connect(self.engine_toggle)
        engine_actions_row.addWidget(self.engine_btn)

        self.config_btn = QPushButton(
            theme_icon(["document-edit", "accessories-text-editor"], "📝"), "", right_group
        )
        self._reg_text(self.config_btn, "Edit Config")
        self.config_btn.clicked.connect(self.edit_engine_config)
        engine_actions_row.addWidget(self.config_btn)

        self.sha_btn = QPushButton(theme_icon(["accessories-calculator", "applications-utilities"], "🔢"), "", right_group)
        self._reg_text(self.sha_btn, "Compute SHA-256")
        self.sha_btn.clicked.connect(self.compute_selected_sha256)
        engine_actions_row.addWidget(self.sha_btn)

        self.bench_btn = QPushButton(theme_icon(["speedometer", "system-run"], "📊"), "", right_group)
        self._reg_text(self.bench_btn, "Benchmark")
        self._reg_tip(self.bench_btn, "Measure the model with the engine's own benchmark utilities")
        self.bench_btn.clicked.connect(self._on_bench_clicked)
        self.bench_btn.setEnabled(False)
        engine_actions_row.addWidget(self.bench_btn)

        engine_actions_row.addStretch()
        right_layout.addLayout(engine_actions_row)

        splitter.addWidget(right_group)
        splitter.setSizes([640, 400])
        main_layout.addWidget(splitter, stretch=1)


        self.busy_overlay = BusyOverlay(self, tr("Loading data…"))

        self.controller.attach_models_dialog(self)

    def start_initial_load(self):
        """Start the background data load; the overlay blocks the interface until it finishes."""
        self._start_data_load()

    def start_cached_load(self, payload: dict):
        """Open from cache: the same data without network and overlay (hf_error and cached URL are not carried over)."""
        data = dict(payload.get("data") or {})
        data.pop("hf_error", None)
        data.pop("hf_kind", None)
        cached = dict(payload)
        cached["data"] = data
        cached.pop("server_url", None)
        cached.pop("api_key", None)
        self._on_data_loaded(cached)

    def _set_inputs_enabled(self, enabled: bool):
        for w in (
            self.refresh_btn,
            self.update_btn,
            self.delete_btn,
            self.engine_btn,
            self.config_btn,
            self.sha_btn,
            self.table,
            self.params_tabs,
            self.search_edit,
        ):
            w.setEnabled(enabled)

    def _start_data_load(self, silent: bool = False):
        self._last_load_silent = silent
        if self._load_thread is not None:
            self._reload_pending = True
            return
        if not silent:
            self._set_inputs_enabled(False)
            self.busy_overlay.start(tr("Loading data…"))
        worker = ModelsInitWorker(
            self.cfg, self.owner, self.service, self.controller._sudo_noninteractive, self.models_dir
        )
        thread = start_worker(worker, self, {"done": self._on_data_loaded})
        self._load_thread = thread
        self._load_worker = worker

    def start_hf_search(self):
        """Search .basalt across all HF repositories; an empty query — the default filter from the config."""
        if self._load_thread is not None or self._search_thread is not None:
            return
        query = self.search_edit.text().strip() or str(
            self.cfg.get("hf_search_filter") or DEFAULT_HF_SEARCH_FILTER
        )
        self.search_edit.setText(query)
        self.cfg["hf_search_filter"] = query
        save_config(self.cfg)
        self._set_inputs_enabled(False)
        self.busy_overlay.start(tr("Searching Hugging Face…"))
        worker = ModelSearchWorker(query)
        thread = start_worker(
            worker, self, {"progress": self._on_search_progress, "done": self._on_search_done}
        )
        self._search_thread = thread
        self._search_worker = worker

    def _on_search_progress(self, done: int, total: int):
        if self.busy_overlay.isVisible():
            self.busy_overlay.set_text(tr("Checked repositories: {done}/{total}").format(done=done, total=total))

    def _on_search_done(self, payload: dict):
        if self._closing:
            return
        self._search_thread = None
        self._search_worker = None
        self.busy_overlay.stop()
        self._set_inputs_enabled(True)
        if self._dl_busy:
            self._apply_transfer_view()
        if not payload.get("ok"):
            return
        self._search_rows = payload.get("rows") or []
        self._populate_models({"local": self._local_raw, "remote_only": self._remote_catalog_raw})
        if payload.get("err"):
            self.controller.notify(
                self.service,
                tr("Failed to check models: {err}").format(err=net_error_text(payload.get("err_kind", "network"), self.t)),
                QSystemTrayIcon.MessageIcon.Warning,
            )
        self.controller.notify(
            self.service, tr("Hugging Face search: {count} file(s) found").format(count=len(self._search_rows))
        )

    def _on_data_loaded(self, payload: dict):
        if self._closing:
            return
        self._load_thread = None
        self._load_worker = None
        self.busy_overlay.stop()
        self._set_inputs_enabled(True)
        if self._dl_busy:
            self._apply_transfer_view()

        if not payload.get("ok"):
            if payload.get("err") == "cancelled":
                return
            if payload.get("err") == "dir":
                crit_box(
                    self,
                    tr("Error"),
                    tr("Models directory not found: {dir}").format(dir=payload.get("models_dir", "")),
                )
            else:
                box = QMessageBox(self)
                box.setIcon(QMessageBox.Icon.Critical)
                box.setWindowTitle(tr("Error"))
                box.setText(
                    tr("Failed to check models: {err}").format(err=net_error_text(payload.get("err_kind", "network"), self.t))
                )
                if payload.get("err"):
                    box.setInformativeText(str(payload.get("err")))
                box.setStandardButtons(QMessageBox.StandardButton.Ok)
                _exec_message_box(box)
            return

        self.models_dir = Path(payload["models_dir"])
        self.models_group.setTitle(str(self.models_dir))
        self.setWindowTitle(tr("Models — {dir}").format(dir=str(self.models_dir)))
        if payload.get("server_url"):
            self._server_url = payload["server_url"]
        if payload.get("api_key"):
            self._api_key = payload["api_key"]

        data = payload["data"]
        self._catalog = data.get("catalog") or {}
        self._populate_models(data)
        self.controller._models_cache = {
            "models_dir": str(self.models_dir),
            "owner": self.owner,
            "fingerprint": _models_dir_fingerprint(self.models_dir),
            "payload": payload,
        }
        if data.get("hf_error"):
            self.controller.notify(
                self.service,
                tr("Failed to check models: {err}").format(err=net_error_text(data.get("hf_kind", "network"), self.t)),
                QSystemTrayIcon.MessageIcon.Warning,
            )

        self.controller._refresh_loaded_models()
        self.data_ready.emit(str(self.models_dir))

        if self._reload_pending:
            self._reload_pending = False
            self._start_data_load(getattr(self, "_last_load_silent", False))

    def showEvent(self, event):
        super().showEvent(event)
        if not self._sizes_applied:
            self._sizes_applied = True
            main_sizes = _get_saved_split_sizes(self.cfg, "models_main")
            if main_sizes:
                self.splitter.setSizes(main_sizes)
        if self.busy_overlay.isVisible():
            self.busy_overlay.setGeometry(self.rect())

    def resizeEvent(self, event):
        super().resizeEvent(event)
        if self.busy_overlay.isVisible():
            self.busy_overlay.setGeometry(self.rect())

    def _selected_row(self) -> dict | None:
        idx = self.table.currentRow()
        if 0 <= idx < len(self.rows):
            return self.rows[idx]
        return None

    def _selected_rows(self) -> list[dict]:
        sel = self.table.selectionModel()
        if sel is None:
            return []
        idxs = {i.row() for i in sel.selectedRows()}
        return [self.rows[i] for i in sorted(idxs) if 0 <= i < len(self.rows)]

    def _row_by_name(self, name: str) -> dict | None:
        for row in self.rows:
            if row["name"] == name:
                return row
        return None

    def _prompt_partial_action(self, dest_path: Path) -> str | None:
        part_path = dest_path.parent / f".{dest_path.name}.part"
        if not part_path.is_file():
            return "resume"
        part_size = part_path.stat().st_size
        box = QMessageBox(self)
        box.setIcon(QMessageBox.Icon.Question)
        box.setWindowIcon(make_question_icon())
        box.setWindowTitle(tr("Partial Download Found"))
        box.setText(
            tr("An incomplete file '{name}' ({size}) already exists:\n{path}\n\nResume download or delete the incomplete file and start over?").format(
                name=dest_path.name,
                size=format_bytes(part_size, self.t),
                path=str(part_path),
            )
        )
        resume_btn = box.addButton(tr("Resume"), QMessageBox.ButtonRole.AcceptRole)
        box.addButton(tr("Cancel"), QMessageBox.ButtonRole.RejectRole)
        box.setDefaultButton(resume_btn)
        _exec_message_box(box)

        return "resume" if box.clickedButton() == resume_btn else None

    def _begin_download_with_partial_check(
        self,
        url: str,
        dest_path: Path,
        expected_oid: str,
        done_msg_template: str,
        expected_size: int | None = None,
    ):
        part_path = dest_path.parent / f".{dest_path.name}.part"
        if part_path.is_file() and self._prompt_partial_action(dest_path) is None:
            return

        self.controller.start_model_download(
            url=url,
            dest_path=dest_path,
            models_dir=self.models_dir,
            expected_oid=expected_oid,
            done_msg_template=done_msg_template,
            resume=True,
            expected_size=expected_size,
        )

    def set_busy_state(self, busy: bool):
        self._dl_busy = busy
        if not busy:
            self._dl_active = {}
            self._refresh_partials()
        self._apply_transfer_view()

    def set_active_transfers(self, active: dict):
        """The controller reports the concurrent downloads: name -> (pct, detail)."""
        self._dl_active = {str(n): (float(pct), str(detail)) for n, (pct, detail) in active.items()}
        self._apply_transfer_view()

    def apply_progress(self, name: str, pct: float, detail: str):
        if name not in self._dl_active:
            return
        self._dl_active[name] = (float(pct), str(detail or ""))
        self._apply_transfer_view()

    def _dim_color(self) -> QColor:
        dim = QColor(self.table.palette().color(QPalette.ColorRole.Text))
        dim.setAlpha(140)
        return dim

    def _row_color(self, key: str) -> QColor:
        color = _theme_row_color(self.table, key)
        return color if color is not None else self._dim_color()

    def _row_status_color(self, row: dict) -> QColor:
        return self._row_color(str(row.get("status") or ""))

    def _row_override(self, row: dict) -> tuple[str | None, str]:
        names = self._row_transfer_names(row)
        active = [(n, self._dl_active[n]) for n in names if n in self._dl_active]
        if active:
            pct = sum(p for _, (p, _d) in active) / len(active)
            return "models_state_downloading", f"{pct:.2f}%"
        sha_job = self._sha_job_for_row(row)
        if sha_job:
            return "models_state_downloading", f"{float(sha_job.get("pct") or 0.0):.2f}%"
        for n in names:
            part_bytes = self._partials.get(n)
            if part_bytes:
                if row.get("installed"):
                    return "st_partial", tr("{status} · partial").format(status=self._status_label(row))
                return "st_partial", tr("Partial")
        for n in names:
            bad_bytes = self._partials_bad.get(n)
            if bad_bytes:
                return "st_sha_bad", tr("Corrupt part: {size}").format(size=format_bytes(bad_bytes, self.t))
        return None, ""

    def _override_tooltip(self, key: str | None, row: dict) -> str:
        names = self._row_transfer_names(row)
        if key == "models_state_downloading":
            sha_job = self._sha_job_for_row(row)
            if sha_job is not None:
                text = "{done} / {total} ({pct:.2f}%)".format(
                    done=format_bytes(int(sha_job.get("done") or 0), self.t),
                    total=format_bytes(int(sha_job.get("total") or 0), self.t),
                    pct=float(sha_job.get("pct") or 0.0),
                )
                targets = sha_job.get("targets") or []
                if len(targets) > 1:
                    text = tr("Part {current} of {total}").format(
                        current=int(sha_job.get("idx") or 0) + 1, total=len(targets)
                    ) + f" — {text}"
                return text
            entries = [(n, self._dl_active[n]) for n in names if n in self._dl_active]
            if len(entries) == 1:
                return str(entries[0][1][1]) if entries[0][1][1] else ""
            lines = []
            for n, (pct, detail) in entries:
                line = f"{n} — {pct:.2f}%"
                if detail:
                    line += f" {detail}"
                lines.append(line)
            return "\n".join(lines)
        if key == "st_partial" and self.models_dir is not None:
            for n in names:
                part_bytes = self._partials.get(n)
                if part_bytes:
                    path = str(self._partial_paths.get(n) or (self.models_dir / f".{n}.part"))
                    return f"{path} ({format_bytes(part_bytes, self.t)})"
            path = str(self._partial_paths.get(names[0] if names else "") or (self.models_dir / f".{names[0] if names else ''}.part"))
            return path
        if key == "st_sha_bad":
            for n in names:
                path = self._partial_paths.get(n)
                if path is not None:
                    return tr("SHA-256 mismatch — the app renamed the downloaded part, it cannot be resumed: {path}").format(path=str(path))
            if self.models_dir is not None:
                path = self.models_dir / f".{names[0] if names else ''}.part"
                return tr("SHA-256 mismatch — the app renamed the downloaded part, it cannot be resumed: {path}").format(path=str(path))
        return ""

    def _refresh_row_status(self, idx: int, row: dict):
        key, text = self._row_override(row)
        item = self.table.item(idx, 3)
        if item is None or not item.text():
            return
        if key:
            item.setText(text)
            item.setForeground(self._row_color(key))
            item.setToolTip(self._override_tooltip(key, row))
        else:
            base = self._status_label(row)
            if item.text() != base:
                item.setText(base)
                item.setForeground(self._row_status_color(row))
                hint = row.get("hint")
                item.setToolTip(tr(hint[0]).format(name=hint[1]) if hint else "")

    def _apply_transfer_view(self):
        if self._current_group_sig() != self._group_signature:
            self._rebuild_rows()
            return
        self._apply_model_action_state()
        for idx, row in enumerate(self.rows):
            self._refresh_row_status(idx, row)
        self._apply_row_colors()
        self.table.viewport().update()

    def stop_selected_downloads(self):
        """Stop the downloads of the selected rows — the same button as Download, in stop mode."""
        names = self._selected_downloading_names()
        if names:
            self.controller.cancel_transfers(names)
            self._apply_transfer_view()

    def reload_models(self, silent: bool = False):
        """Reload the list: likewise in the background under the overlay, the UI does not freeze.
            silent=True — without overlay and input lock (live Settings application)."""
        self._start_data_load(silent)

    def _populate_models(self, data: dict):
        self._local_raw = data["local"]
        self._remote_catalog_raw = data["remote_only"]
        self._refresh_partials()
        merged = list(self._remote_catalog_raw)
        known = {r["name"] for r in merged} | {r["name"] for r in self._local_raw}
        for r in sorted(self._search_rows, key=lambda s: str(s.get("name") or "").lower()):
            if r.get("name") in known:
                continue
            known.add(r["name"])
            merged.append(r)
        for name in sorted(set(self._partials) | set(self._partials_bad)):
            if name in known:
                continue
            known.add(name)
            src = self._partial_src.get(name) or {}
            repo = str(src.get("repo") or "")
            merged.append(
                {
                    "name": name,
                    "repo": repo,
                    "size": int(src.get("size") or 0)
                    or int(self._partials.get(name) or self._partials_bad.get(name) or 0)
                    or None,
                    "oid": str(src.get("oid") or ""),
                    "download_url": str(src.get("url") or ""),
                    "official": bool(repo) and repo.split("/", 1)[0] == self.owner,
                    "orphan_part": True,
                }
            )
        self._remote_raw = merged
        self.local_models = self._local_raw
        self.remote_models = self._remote_raw
        try:
            self._model_ids = self.controller.basalt_model_ids()
        except Exception:
            self._model_ids = {}
        self._rebuild_rows()

    def _refresh_partials(self):
        """How many bytes are already in the .part for each model (for the 'Partial' status)."""
        if self.models_dir is None:
            self._partials = {}
            self._partial_src = {}
            self._partials_bad = {}
            self._partial_paths = {}
            return
        try:
            found = find_partial_downloads(self.models_dir)
        except OSError:
            found = []
        good = [p for p in found if not p.get("bad")]
        bad = [p for p in found if p.get("bad")]
        self._partials = {str(p["name"]): int(p.get("size") or 0) for p in good}
        self._partial_src = {str(p["name"]): (p.get("src") or {}) for p in good}
        self._partials_bad = {str(p["name"]): int(p.get("size") or 0) for p in bad}
        self._partial_paths = {str(p["name"]): Path(p["part_path"]) for p in good + bad}

    def _row_transfer_names(self, row: dict) -> list[str]:
        """Names the row's transfers and partials are keyed by: the part file names for a pack,
            the row name otherwise."""
        if row.get("pack"):
            return [str(p.get("name") or "") for p in (row.get("parts") or {}).values() if p.get("name")]
        return [str(row.get("name") or "")]

    def _row_config_name(self, row: dict) -> str:
        """The name the engine config knows this row by: the part 1 file name for a pack, the row name otherwise."""
        if row.get("pack"):
            return str(row.get("part1_name") or row.get("name") or "")
        return str(row.get("name") or "")

    def _row_progress_pct(self, row: dict) -> float:
        names = self._row_transfer_names(row)
        dl = [self._dl_active[n][0] for n in names if n in self._dl_active]
        if dl:
            return sum(dl) / len(dl)
        for n in names:
            if n in self._sha_active:
                return float(self._sha_active[n].get("pct") or 0.0)
        return 0.0

    def _pack_bases(self) -> dict[str, dict]:
        """Bases of the multi-part packs: names carrying a -NN part suffix with at least two files
            between the local files and the HF catalog."""
        bases: dict[str, dict] = {}
        for item in self._local_raw:
            base = _model_pack_base(str(item.get("name") or ""))
            if base:
                bases.setdefault(base, {"local": [], "remote": []})["local"].append(item)
        for r in self._remote_raw:
            base = _model_pack_base(str(r.get("name") or ""))
            if base:
                bases.setdefault(base, {"local": [], "remote": []})["remote"].append(r)
        return {b: v for b, v in bases.items() if len(v["local"]) + len(v["remote"]) >= 2}

    def _pack_row(self, base: str, members: dict) -> dict | None:
        """One row for a multi-part pack: summed sizes, aggregated status, part 1 as the engine-facing file.
            None — fewer than two distinct parts (a lone -NN-named file stays a plain row)."""
        parts: dict[int, dict] = {}
        for item in members["local"]:
            num = _model_pack_part_num(str(item.get("name") or ""))
            parts.setdefault(num, {})["local"] = item
        for r in members["remote"]:
            num = _model_pack_part_num(str(r.get("name") or ""))
            parts.setdefault(num, {})["remote"] = r
        if len(parts) < 2:
            return None
        for num, p in parts.items():
            loc = p.get("local")
            rem = p.get("remote")
            p["name"] = str((loc or rem or {}).get("name") or f"{base}-{num:02d}.basalt")
        part1 = parts.get(1, {})
        local1 = part1.get("local")
        remote1 = part1.get("remote")
        local_size = 0
        remote_size = 0
        remote_known = False
        needs = False
        any_remote = False
        for p in parts.values():
            loc = p.get("local")
            rem = p.get("remote")
            if loc is not None:
                local_size += int(loc.get("local_size") or 0)
            loc_known = loc is not None and str(loc.get("status") or "") in ("up_to_date", "update_available")
            if rem is not None or loc_known:
                any_remote = True
            r_size = rem.get("size") if rem is not None else (loc.get("remote_size") if loc is not None else None)
            if r_size:
                remote_size += int(r_size)
                remote_known = True
            if loc is None and rem is not None:
                needs = True
            elif loc is not None and str(loc.get("status") or "") == "update_available":
                needs = True
        repo = ""
        official = True
        for num in sorted(parts):
            p = parts[num]
            src = p.get("local") if p.get("local") is not None else p.get("remote")
            if src is None:
                continue
            cand = str(src.get("repo") or "")
            if cand:
                repo = cand
                official = src.get("official", True) is not False
                break
        installed = local1 is not None
        has_files = any(p.get("local") is not None for p in parts.values())
        if not any_remote:
            status = "not_on_hf"
        elif not installed:
            status = "not_installed"
        elif needs:
            status = "update_available"
        else:
            status = "up_to_date"
        return {
            "name": base,
            "pack": True,
            "parts": parts,
            "part1_name": f"{base}-01.basalt",
            "installed": installed,
            "has_files": has_files,
            "status": status,
            "has_update": needs,
            "local_size": local_size or None,
            "remote_size": remote_size if remote_known else None,
            "repo": repo or None,
            "official": official,
            "path": local1.get("path") if local1 is not None else None,
            "meta_path": local1.get("meta_path") if local1 is not None else None,
            "etag": str((local1 or {}).get("etag") or self._computed_hashes.get(f"{base}-01.basalt", "")),
            "remote_oid": str((remote1 or {}).get("oid") or (local1 or {}).get("remote_oid") or ""),
            "download_url": (local1 or {}).get("download_url") or (remote1 or {}).get("download_url") or "",
            "mtime": (local1 or {}).get("mtime", ""),
            "hint": None,
        }

    def _build_rows(self) -> list[dict]:
        """Merge of local files and the HF catalog: matched by name, then by SHA-256 (oid).
            Multi-part packs (NAME-01.basalt, NAME-02.basalt, ...) merge into one row per pack."""
        rows: list[dict] = []
        consumed_remote: set[str] = set()
        pack_local_names: set[str] = set()
        pack_remote_names: set[str] = set()
        pack_bases = self._pack_bases()
        for base in sorted(pack_bases):
            members = pack_bases[base]
            pr = self._pack_row(base, members)
            if pr is None:
                continue
            rows.append(pr)
            for item in members["local"]:
                pack_local_names.add(str(item.get("name") or ""))
            for r in members["remote"]:
                pack_remote_names.add(str(r.get("name") or ""))

        for item in self._local_raw:
            if str(item.get("name") or "") in pack_local_names:
                continue
            row = dict(item)
            row["installed"] = True
            digest = self._computed_hashes.get(row["name"])
            if digest:
                row["etag"] = digest
            rows.append(row)

        local_by_oid: dict[str, str] = {}
        for row in rows:
            oid = str(row.get("etag") or "")
            if oid:
                local_by_oid.setdefault(oid, row["name"])
        remote_by_oid: dict[str, dict] = {}
        for r in self._remote_raw:
            oid = str(r.get("oid") or "")
            if oid and oid not in remote_by_oid:
                remote_by_oid[oid] = r

        for row in rows:
            row.setdefault("hint", None)
            if row.get("pack"):
                continue
            if row["status"] in ("up_to_date", "update_available"):
                r_oid = str(row.get("remote_oid") or "")
                etag = str(row.get("etag") or "")
                if r_oid and etag:
                    row["status"] = "up_to_date" if etag == r_oid else "update_available"
                    row["has_update"] = row["status"] == "update_available"
                continue
            etag = str(row.get("etag") or "")
            match = remote_by_oid.get(etag) if etag else None
            if (
                match is not None
                and match["name"] != row["name"]
                and match["name"] not in consumed_remote
                and (match.get("size") in (None, 0) or match.get("size") == row.get("local_size"))
            ):
                consumed_remote.add(match["name"])
                row["status"] = "up_to_date"
                row["repo"] = match["repo"] or row["repo"]
                row["remote_size"] = match.get("size") or row.get("remote_size")
                row["remote_oid"] = match.get("oid") or ""
                row["download_url"] = match.get("download_url") or row.get("download_url")
                row["hint"] = ("File renamed on HF: {name}", match["name"])
                continue
            if etag and local_by_oid.get(etag) != row["name"]:
                row["status"] = "dup_hash"
                row["hint"] = ("Hash duplicate of {name}", local_by_oid[etag])
                continue
            fam = _model_family(row["name"])
            if fam:
                cands = sorted(
                    r["name"]
                    for r in self._remote_raw
                    if r["name"] not in consumed_remote
                    and r["name"] != row["name"]
                    and _model_family(r["name"]) == fam
                )
                if cands:
                    row["status"] = "obsolete"
                    row["replacement"] = cands[0]
                    row["hint"] = ("Obsolete: replacement {name}", cands[0])

        for r in self._remote_raw:
            if r["name"] in consumed_remote or r["name"] in pack_remote_names:
                continue
            if r.get("orphan_part") and not (
                self._partials.get(str(r["name"])) or self._partials_bad.get(str(r["name"]))
            ):
                continue
            rows.append(
                {
                    "name": r["name"],
                    "repo": r["repo"],
                    "installed": False,
                    "status": "not_installed",
                    "has_update": False,
                    "local_size": None,
                    "remote_size": r.get("size"),
                    "etag": "",
                    "remote_oid": r.get("oid") or "",
                    "download_url": r.get("download_url"),
                    "path": None,
                    "hint": None,
                    "official": bool(r.get("official", True)),
                }
            )
        rows.sort(key=self._row_sort_key, reverse=self._sort_desc)
        rows.sort(key=self._row_group)
        return rows

    def _status_label(self, row: dict) -> str:
        hint = row.get("hint")
        if hint:
            return tr(hint[0]).format(name=hint[1])
        plain = {
            "up_to_date": tr("Up to date"),
            "update_available": tr("Update available"),
            "not_on_hf": tr("Not on HF"),
            "not_installed": tr("Not installed"),
        }
        return plain.get(row["status"], row["status"])

    def _on_header_sort(self, col: int):
        """Header click: sort by column; clicking the same one again — reverse order."""
        if col == self._sort_col:
            self._sort_desc = not self._sort_desc
        else:
            self._sort_col = col
            self._sort_desc = False
        self.table.horizontalHeader().setSortIndicator(
            col, Qt.SortOrder.DescendingOrder if self._sort_desc else Qt.SortOrder.AscendingOrder
        )
        self._rebuild_rows()

    def _row_group(self, row: dict) -> int:
        """Table block order top to bottom: installed -> downloading -> partial -> catalog -> third-party."""
        if row.get("installed"):
            return 0
        names = self._row_transfer_names(row)
        if any(n in self._dl_active for n in names):
            return 1
        if any(self._partials.get(n) or self._partials_bad.get(n) for n in names):
            return 2
        return 3 if row.get("official") is not False else 4

    def _row_sort_key(self, row: dict):
        col = self._sort_col
        if col == 1:
            size = row.get("local_size") if row.get("installed") else row.get("remote_size")
            try:
                return (1, float(size))
            except (TypeError, ValueError):
                return (0, 0.0)
        if col == 2:
            return str(row.get("repo") or "").lower()
        if col == 3:
            return self._status_label(row).lower()
        return str(row.get("name") or "").lower()

    def _current_group_sig(self) -> tuple[frozenset, frozenset]:
        """Composition of the pinned groups: names of downloading and partial files."""
        return (
            frozenset(self._dl_active),
            frozenset(n for n, sz in self._partials.items() if sz)
            | frozenset(n for n, sz in self._partials_bad.items() if sz),
        )

    def _rebuild_rows(self):
        self._group_signature = self._current_group_sig()
        selected_name = ""
        cur = self._selected_row()
        if cur is not None:
            selected_name = str(cur["name"])
        self.rows = self._build_rows()

        self.table.setRowCount(len(self.rows))
        for idx, row in enumerate(self.rows):
            if row.get("pack"):
                name_text = "{name} ({count})".format(
                    name=row["name"], count=tr("{count} parts").format(count=len(row.get("parts") or {}))
                )
            else:
                name_text = row["name"]
            name_it = QTableWidgetItem(name_text)
            sz_text = ""
            if row.get("installed"):
                sz_text = format_bytes(row["local_size"], self.t)
                rs = row.get("remote_size")
                if rs is not None and rs != row["local_size"]:
                    sz_text += f" / {format_bytes(rs, self.t)}"
            else:
                sz_text = format_bytes(row.get("remote_size"), self.t) if row.get("remote_size") else "—"
            sz_it = QTableWidgetItem(sz_text)
            repo_it = QTableWidgetItem(row.get("repo") or "—")
            if row.get("official") is False:
                repo_it.setToolTip(tr("Third-party repository: {repo}").format(repo=row.get("repo") or ""))
            key, override = self._row_override(row)
            st_it = QTableWidgetItem(override or self._status_label(row))

            if key:
                st_it.setForeground(self._row_color(key))
                st_it.setToolTip(self._override_tooltip(key, row))
            else:
                st_it.setForeground(self._row_status_color(row))
                hint = row.get("hint")
                if hint:
                    st_it.setToolTip(tr(hint[0]).format(name=hint[1]))
            if not row.get("installed"):
                dim = self._dim_color()
                for it in (name_it, sz_it, repo_it):
                    it.setForeground(dim)
            elif self._row_is_loaded(row):
                loaded_color = self._row_color("loaded")
                for it in (name_it, sz_it, repo_it, st_it):
                    it.setForeground(loaded_color)
                name_it.setToolTip(tr("Model loaded"))
                if key:
                    st_it.setForeground(self._row_color(key))
                    st_it.setToolTip(self._override_tooltip(key, row))

            self.table.setItem(idx, 0, name_it)
            self.table.setItem(idx, 1, sz_it)
            self.table.setItem(idx, 2, repo_it)
            self.table.setItem(idx, 3, st_it)

        fit_table_columns(self.table)
        keep = -1
        if selected_name:
            for idx, row in enumerate(self.rows):
                if row["name"] == selected_name:
                    keep = idx
                    break
        if keep >= 0:
            self.table.selectRow(keep)
        elif self.rows:
            self.table.selectRow(0)
        else:
            self.params_view.clear()
        self.on_row_selected()
        self.table.viewport().update()

    def on_row_selected(self):
        row = self._selected_row()
        self._cancel_meta_load()
        self._meta_key = None
        if row is None:
            self._panel_row = None
            self._panel_payload = None
            self._panel_dirty = set()
            self.params_view.clear()
            self.params_tabs.setTabVisible(self.tab_file, False)
            self.params_tabs.setTabVisible(self.tab_meta, False)
            self._apply_model_action_state()
            return

        repo = str(row.get("repo") or "") or _repo_from_hf_url(str(row.get("download_url") or ""))
        installed = bool(row.get("installed"))
        payload: dict | None = None
        if installed:
            path = row.get("path")
            if isinstance(path, Path) and path.is_file():
                try:
                    st = path.stat()
                except OSError:
                    st = None
                if st is not None:
                    key = (str(path), st.st_size, st.st_mtime_ns)
                    self._meta_key = key
                    payload = self._meta_cache.get(key)
                    if payload is None:
                        self._start_meta_load(path, key)

        self._panel_row = row
        self._panel_repo = repo
        self._panel_entry = engine_registry_entry(self._engine_registry(), row) if installed else {}
        self._panel_payload = payload
        self._panel_dirty = {self.tab_overview, self.tab_file, self.tab_meta}
        self.params_tabs.setTabVisible(self.tab_file, installed)
        self.params_tabs.setTabVisible(self.tab_meta, installed)
        self._render_panel_tab(self.params_tabs.currentIndex())
        self._apply_model_action_state()

    def _on_panel_tab(self, idx: int) -> None:
        """Tabs render lazily: only the one actually shown, and only when the data changed."""
        if idx in self._panel_dirty:
            self._render_panel_tab(idx)

    def _render_panel_tab(self, idx: int) -> None:
        self._panel_dirty.discard(idx)
        try:
            if idx == self.tab_file:
                self._render_file_tab()
            elif idx == self.tab_meta:
                self._render_meta_tab()
            else:
                self._render_overview()
        except Exception as exc:
            self.params_view.setPlainText(tr("Failed to check models: {err}").format(err=str(exc)))

    @staticmethod
    def _num(value: int) -> str:
        return f"{value:,}".replace(",", " ")

    @staticmethod
    def _meta_value_text(value: object) -> tuple[str, str]:
        """(what to show, tooltip) for a gguf_kv value: lists and long strings do not inflate the panel."""
        if isinstance(value, list):
            joined = ", ".join(str(v) for v in value)
            return f"[{len(value)}]", (joined if len(joined) <= 4000 else joined[:4000] + "…")
        text = str(value)
        if len(text) > 64:
            return f"{text[:28]}…{text[-16:]}", text
        return text, text

    def _facts_html(self, pairs: list[tuple[str, str]]) -> str:
        """Two-column 'label : value' table: in the overview and on the file tab without row gluing."""
        rows = "".join(f"<tr><td>{label}</td><td>&nbsp;{value}</td></tr>" for label, value in pairs)
        return f'<table cellspacing="0" cellpadding="1">{rows}</table>'

    def _overview_head_html(self) -> str:
        t = self.t
        row = self._panel_row or {}
        pack_meta = (self._panel_payload or {}).get("pack_meta") or {}
        summary = gguf_summary(pack_meta) if pack_meta else {}
        entry = self._panel_entry or {}
        badges: list[str] = []
        if str(entry.get("type") or "") == "moe" or int(summary.get("experts") or 0) > 0:
            badges.append(tr("MoE"))
        elif str(entry.get("type") or "") == "dense":
            badges.append(tr("dense"))
        if pack_meta.get("has_vision"):
            badges.append(tr("vision"))
        if pack_meta.get("has_mtp"):
            badges.append(tr("MTP"))
        if row.get("official") is False:
            badges.append(tr("Third-party"))
        head = html_mod.escape(str(pack_meta.get("pack_name") or row.get("name") or ""))
        if badges:
            head += " · " + " · ".join(html_mod.escape(b) for b in badges)
        return f"<p><big><b>{head}</b></big></p>"

    def _render_overview(self) -> None:
        """Overview tab: what the model is and how it fares on this machine — on one screen, with wrapping."""
        t = self.t
        row = self._panel_row
        if not isinstance(row, dict):
            self.params_view.clear()
            return
        payload = self._panel_payload
        pack_meta = (payload or {}).get("pack_meta") or {}
        summary = gguf_summary(pack_meta) if pack_meta else {}
        entry = self._panel_entry or {}
        hw = (payload or {}).get("hw") or {}

        parts: list[str] = [self._params_repo_html(row, self._panel_repo, entry), self._overview_head_html()]

        arch_bits: list[str] = []
        if summary.get("arch"):
            arch_bits.append(str(summary["arch"]))
        if summary.get("block_count"):
            arch_bits.append(f"{tr('layers')} {summary['block_count']}")
        if summary.get("embedding"):
            arch_bits.append(f"{tr('hidden')} {summary['embedding']}")
        if summary.get("n_head"):
            arch_bits.append(f"{tr('heads')} {summary['n_head']}/{summary.get('n_kv') or summary['n_head']}")
        if summary.get("experts"):
            bits = f"{tr('experts')} {summary['experts']}"
            if summary.get("expert_used"):
                bits += f" ({tr('active')} {summary['expert_used']})"
            arch_bits.append(bits)
        if arch_bits:
            parts.append("<p>" + html_mod.escape(" · ".join(arch_bits)) + "</p>")

        engine_note = engine_entry_notes(t, entry)
        if engine_note:
            parts.append("<p>" + html_mod.escape(engine_note[0]) + "</p>")
        elif summary.get("context"):
            parts.append("<p>" + html_mod.escape(tr("Model context: {ctx} tokens").format(ctx=self._num(int(summary["context"])))) + "</p>")

        esc = html_mod.escape
        facts: list[tuple[str, str]] = [(esc(tr("Status")), esc(self._status_label(row)))]
        if row.get("installed"):
            facts.append((esc(tr("Disk size")), esc(format_bytes(int(row.get("local_size") or 0), t))))
        facts.append((esc(tr("HF size")), esc(format_bytes(row.get("remote_size"), t))))
        part_names = self._row_transfer_names(row)
        part_bytes = sum(int(self._partials.get(n) or 0) for n in part_names)
        active_pcts = [self._dl_active[n][0] for n in part_names if n in self._dl_active]
        total_size = int(row.get("remote_size") or 0)
        if (part_bytes or active_pcts) and total_size > 0:
            done = part_bytes or int(total_size * (sum(active_pcts) / len(active_pcts)) / 100.0)
            facts.append((
                esc(tr("Downloaded")),
                esc("{} / {} ({:.1f}%)".format(
                    format_bytes(done, t), format_bytes(total_size, t), done * 100.0 / total_size)),
            ))
        if row.get("installed"):
            facts.append((esc(tr("Modified")), esc(str(row.get("mtime") or "—"))))
            raw_path = str(row.get("path") or "")
            if raw_path:
                href = f"{self.PATH_LINK_SCHEME}{quote(raw_path)}"
                path_html = (
                    f'<a href="{esc(href)}" title="{esc(tr("Click to open the folder"))}">{esc(raw_path)}</a>'
                )
            else:
                path_html = ""
            facts.append((esc(tr("Path")), path_html))
        sha = self._computed_hashes.get(self._row_config_name(row)) or str(row.get("remote_oid") or "")
        if sha:
            facts.append((esc(tr("SHA-256")), esc(sha)))
        parts.append(self._facts_html(facts))

        if hw:
            parts.append(
                "<p><b>" + esc(tr("Hardware")) + "</b></p><p>"
                + esc(" · ".join(format_hw_hardware(t, hw)))
                + "</p>"
            )
        elif row.get("installed") and payload is None:
            parts.append("<p>" + esc(tr("Reading pack metadata…")) + "</p>")

        advice = build_model_advice(
            t,
            int(row.get("local_size") or row.get("remote_size") or 0),
            summary,
            pack_meta,
            hw,
            entry,
        ) if hw else []
        if advice:
            items = "".join("<li>" + esc(a) + "</li>" for a in advice)
            parts.append("<p><b>" + esc(tr("Recommendations")) + "</b></p><ul>" + items + "</ul>")

        hist = load_bench_history().get(str(row.get("name") or ""), [])
        if hist:
            last = hist[0]
            parts.append(
                "<p>"
                + esc(
                    tr("Last benchmark: {when} · {state} · {dur}").format(
                        when=str(last.get("when") or ""),
                        dur=format_bench_elapsed(int(last.get("dur") or 0)),
                        state=(tr("Done") if last.get("ok") else tr("Failed")),
                    )
                )
                + "</p>"
            )

        self.params_view.setHtml("<div>" + "".join(parts) + "</div>")

    def _render_file_tab(self) -> None:
        """Sections tab: only the pack's sections — the file fields live in the overview and are not duplicated."""
        t = self.t
        row = self._panel_row
        self.sections_table.setRowCount(0)
        self._panel_sections = []
        if not isinstance(row, dict) or not row.get("installed"):
            self.sections_caption.setText(tr("The model is not installed — only the overview is available."))
            return

        header = inspect_basalt_header(Path(row["path"])) if isinstance(row.get("path"), Path) else {}
        self._panel_sections = list(header.get("sections") or [])
        total = int(header.get("total_size") or 0) or int(row.get("local_size") or 0)
        if self._panel_sections:
            self.sections_caption.setText(
                f"{tr('Sections')} · "
                + tr("total {n} · {size}").format(n=len(self._panel_sections), size=format_bytes(total, t))
            )
        else:
            self.sections_caption.setText(tr("Sections"))
        self._populate_sections_table()

    def _on_overview_anchor(self, url) -> None:
        """The 'Path' link in the overview — open the directory with the file; external http links go as they are."""
        target = url.toString()
        if not target.startswith(self.PATH_LINK_SCHEME):
            return
        raw = unquote(target[len(self.PATH_LINK_SCHEME):])
        if raw:
            QDesktopServices.openUrl(QUrl.fromLocalFile(str(Path(raw).parent)))

    def _on_section_header_click(self, col: int) -> None:
        prev_col, prev_desc = self._sections_sort
        self._sections_sort = (col, not prev_desc) if col == prev_col else (col, col != 0)
        self._populate_sections_table()

    def _populate_sections_table(self) -> None:
        """Pack sections: by default by size descending — immediately visible what took the space."""
        t = self.t
        col, desc = self._sections_sort
        total = sum(int(sec["size"]) for sec in self._panel_sections) or 1

        def key(sec: dict) -> object:
            if col == 0:
                return str(sec["name"]).lower()
            return int(sec["size"])

        ordered = sorted(self._panel_sections, key=key, reverse=desc)
        self.sections_table.setSortingEnabled(False)
        self.sections_table.setRowCount(len(ordered))
        for idx, sec in enumerate(ordered):
            size = int(sec["size"])
            name_it = QTableWidgetItem(str(sec["name"]))
            name_it.setToolTip(str(sec.get("sha256") or ""))
            size_it = QTableWidgetItem(format_bytes(size, t))
            size_it.setTextAlignment(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
            share_it = QTableWidgetItem(f"{size * 100.0 / total:.1f} %")
            share_it.setTextAlignment(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
            for item, value in ((name_it, str(sec["name"]).lower()), (size_it, size), (share_it, size)):
                item.setData(Qt.ItemDataRole.UserRole, value)
            self.sections_table.setItem(idx, 0, name_it)
            self.sections_table.setItem(idx, 1, size_it)
            self.sections_table.setItem(idx, 2, share_it)
        fit_table_columns(self.sections_table)

    def _render_meta_tab(self) -> None:
        """Pack metadata tab: gguf_kv as a tree by key prefixes + filter."""
        t = self.t
        self.meta_tree.setUpdatesEnabled(False)
        self.meta_tree.clear()
        payload = self._panel_payload
        if payload is None:
            self._add_meta_placeholder(tr("Reading pack metadata…"))
            return
        pack_meta = payload.get("pack_meta") or {}
        kv = pack_meta.get("gguf_kv") or {}
        if not kv:
            self._add_meta_placeholder(tr("No readable pack metadata (not a .basalt v2 file?)"))
            return

        arch = str(gguf_summary(pack_meta).get("arch") or "")
        groups: dict[str, list[tuple[str, str, str, str]]] = {}
        for key in kv:
            parts = str(key).split(".")
            group = ".".join(parts[:-1]) if len(parts) > 1 else "—"
            shown, tip = self._meta_value_text(kv[key])
            groups.setdefault(group, []).append((parts[-1], shown, str(key), tip))

        def order(group: str) -> tuple[int, str]:
            if group == "general":
                bucket = 0
            elif group == arch or group.startswith(arch + "."):
                bucket = 1
            elif group.startswith("tokenizer"):
                bucket = 2
            else:
                bucket = 3
            return (bucket, group)

        for group in sorted(groups, key=order):
            items = groups[group]
            group_it = QTreeWidgetItem([f"{group} · {len(items)}", ""])
            bold = group_it.font(0)
            bold.setBold(True)
            group_it.setFont(0, bold)
            group_it.setFirstColumnSpanned(True)
            for tail, shown, full, tip in sorted(items):
                child = QTreeWidgetItem([tail, shown])
                child.setToolTip(0, full)
                child.setToolTip(1, tip if tip != shown else "")
                child.setData(0, Qt.ItemDataRole.UserRole, full.lower())
                group_it.addChild(child)
            self.meta_tree.addTopLevelItem(group_it)
        self.meta_tree.setUpdatesEnabled(True)
        self._apply_meta_filter(self.meta_filter.text())

    def _add_meta_placeholder(self, text: str) -> None:
        item = QTreeWidgetItem([text, ""])
        item.setDisabled(True)
        self.meta_tree.addTopLevelItem(item)
        self.meta_tree.setUpdatesEnabled(True)

    def _apply_meta_filter(self, text: str | None = None) -> None:
        needle = (text if text is not None else self.meta_filter.text()).strip().lower()
        try:
            self._apply_meta_filter_rows(needle)
        except Exception:
            pass

    def _apply_meta_filter_rows(self, needle: str) -> None:
        self.meta_tree.setUpdatesEnabled(False)
        for group_idx in range(self.meta_tree.topLevelItemCount()):
            group_it = self.meta_tree.topLevelItem(group_idx)
            if group_it is None:
                continue
            matched = 0
            for child_idx in range(group_it.childCount()):
                child = group_it.child(child_idx)
                if child is None:
                    continue
                haystack = " ".join(
                    [
                        str(child.data(0, Qt.ItemDataRole.UserRole) or ""),
                        child.text(0).lower(),
                        child.text(1).lower(),
                    ]
                )
                hit = not needle or needle in haystack
                child.setHidden(not hit)
                matched += 1 if hit else 0
            if needle:
                group_it.setHidden(matched == 0)
            else:
                group_it.setHidden(False)
        if needle:
            self.meta_tree.expandAll()
        else:
            self.meta_tree.collapseAll()
        self.meta_tree.setUpdatesEnabled(True)

    def _start_meta_load(self, path: Path, key: tuple) -> None:
        if self._meta_thread is not None:
            if self._meta_worker is not None:
                self._meta_worker.cancel()
            park_zombie(ModelsManagerDialog._zombie_workers, self._meta_thread, self._meta_worker)
            self._meta_thread = None
            self._meta_worker = None
        worker = ModelMetaWorker(path)
        thread = start_worker(worker, self, {"done": self._on_meta_loaded})
        self._meta_thread = thread
        self._meta_worker = worker

    def _on_meta_loaded(self, payload: dict) -> None:
        if self._closing:
            return
        self._meta_thread = None
        self._meta_worker = None
        if payload.get("err") == "cancelled":
            return
        try:
            stat_path = Path(str(payload.get("path") or ""))
            st = stat_path.stat()
            key = (str(stat_path), st.st_size, st.st_mtime_ns)
        except OSError:
            return
        if payload.get("ok"):
            self._meta_cache[key] = payload
        if self._meta_key == key:
            self._panel_payload = payload if payload.get("ok") else None
            self._panel_dirty = {self.tab_overview, self.tab_file, self.tab_meta}
            self._render_panel_tab(self.params_tabs.currentIndex())

    def _cancel_meta_load(self) -> None:
        if self._meta_worker is not None:
            self._meta_worker.cancel()

    def _params_repo_html(self, row: dict, repo: str, entry: dict | None = None) -> str:
        label = html_mod.escape(tr("Repository"))
        if not repo:
            pack = str((entry or {}).get("pack") or "")
            if pack.startswith("http"):
                repo = pack.split("://", 1)[-1].rstrip("/")
                url = pack
            else:
                return f"{label} : —"
        else:
            url = f"https://huggingface.co/{repo}"
        return f"{label} : <a href=\"{html_mod.escape(url, quote=True)}\">{html_mod.escape(repo)}</a>"

    def _engine_registry(self) -> list[dict]:
        if not hasattr(self, "_registry_cache"):
            try:
                self._registry_cache = load_engine_model_registry(self.cfg, self.controller._sudo_noninteractive)
            except Exception:
                self._registry_cache = []
        return self._registry_cache

    def _selected_server_id(self) -> str:
        row = self._selected_row()
        if row is None or not row.get("installed"):
            return ""
        name = self._row_config_name(row)
        return self._model_ids.get(name, name)

    def _row_server_state(self, name: str) -> str:
        state = self._server_model_states.get(self._model_ids.get(name, name), "")
        if not state and len(self._server_model_states) == 1 and len(self.local_models) == 1:
            state = next(iter(self._server_model_states.values()))
        return state

    def _selected_server_state(self) -> str:
        row = self._selected_row()
        if row is None or not row.get("installed"):
            return ""
        return self._row_server_state(self._row_config_name(row))

    LOADED_STATES = ENGINE_LOADED_STATES

    def _row_is_loaded(self, row: dict) -> bool:
        if not row.get("installed"):
            return False
        normalized = _norm_server_state(self._row_server_state(self._row_config_name(row)))
        return normalized in self.LOADED_STATES

    def _row_by_name(self, name: str) -> dict | None:
        for r in self.rows:
            if str(r.get("name") or "") == name:
                return r
        return None

    def _sync_row_animation(self) -> None:
        """Rows the engine loads/unloads get a walking animation (no percentage —
            the engine does not report one); it also covers our pending load until the server answers."""
        names: set[str] = set()
        if self._server_model_states:
            for row in self.rows:
                if not row.get("installed"):
                    continue
                cfg_name = self._row_config_name(row)
                state = _norm_server_state(self._server_model_states.get(self._model_ids.get(cfg_name, cfg_name)))
                if state in ("loading", "unloading"):
                    names.add(str(row.get("name") or ""))
        if (self._action_pending or self._retry_after_start) and self._action_model_name:
            names.add(self._action_model_name)
        if names != self._anim_names:
            self._anim_names = names
        self._update_row_animation()

    def _update_row_animation(self) -> None:
        if self._anim_timer is None:
            self._anim_timer = QTimer(self)
            self._anim_timer.timeout.connect(self._on_anim_tick)
        if self._anim_names and not getattr(self, "_closing", False):
            if not self._anim_timer.isActive():
                self._anim_timer.start(60)
        elif self._anim_timer.isActive():
            self._anim_timer.stop()
        self.table.viewport().update()

    def _on_anim_tick(self) -> None:
        self._anim_phase = (self._anim_phase + 0.025) % 1.0
        if not self._anim_names and self._anim_timer is not None:
            self._anim_timer.stop()
        self.table.viewport().update()

    def _notify_critical_states(self, prev: dict[str, str], states: dict[str, str]) -> None:
        """A model transitioning into an engine error — in a separate popup: once per
            model+state pair; leaving the error and failing again — the popup repeats."""
        self._crit_notified = {
            k for k in self._crit_notified if _norm_server_state(states.get(k[0])) == k[1]
        }
        names = {v: k for k, v in self._model_ids.items()}
        lines: list[str] = []
        for model_id, state in states.items():
            norm = _norm_server_state(state)
            if norm not in CRITICAL_SERVER_STATES or _norm_server_state(prev.get(model_id)) == norm:
                continue
            pair = (model_id, norm)
            if pair in self._crit_notified:
                continue
            self._crit_notified.add(pair)
            lines.append(f"{names.get(model_id, model_id)} — {tr(CRITICAL_SERVER_STATES[norm])}")
        if lines:
            crit_box(self, tr("Models Manager"), "\n".join(lines))

    def _apply_row_colors(self):
        """Recolor rows by server state without rebuilding the table (poller tick)."""
        default_brush = QBrush()
        for idx, row in enumerate(self.rows):
            installed = bool(row.get("installed"))
            loaded = self._row_is_loaded(row)
            base_color = self._dim_color() if not installed else (self._row_color("loaded") if loaded else default_brush)
            for col in range(3):
                item = self.table.item(idx, col)
                if item is not None:
                    item.setForeground(base_color)
            name_it = self.table.item(idx, 0)
            if name_it is not None:
                name_it.setToolTip(tr("Model loaded") if loaded else "")
            st_it = self.table.item(idx, 3)
            row_names = self._row_transfer_names(row)
            if st_it is not None and not any(n in self._dl_active for n in row_names) and not any(
                self._partials.get(n) for n in row_names
            ):
                st_it.setForeground(self._row_color("loaded") if loaded else self._row_status_color(row))

    def _on_bench_clicked(self) -> None:
        row = self._selected_row()
        if row is not None:
            self.controller.open_bench(row)

    def _show_table_menu(self, pos) -> None:
        item = self.table.itemAt(pos)
        if item is not None:
            self.table.selectRow(item.row())
        rows_sel = self._selected_rows()
        single = rows_sel[0] if len(rows_sel) == 1 else None
        menu = QMenu(self.table)
        if single is not None and single.get("installed"):
            loaded = self._row_is_loaded(single)
            act = menu.addAction(tr("Unload from Engine") if loaded else tr("Load into Engine"))
            act.setEnabled(not self._action_pending and str(self._selected_server_state()).strip().lower() not in ("loading", "unloading"))
            act.triggered.connect(self.engine_toggle)
        dl_names = self._selected_downloading_names()
        if dl_names:
            act = menu.addAction(tr("Stop Download"))
            act.setEnabled(not self.controller.transfer_cancelling(dl_names))
            act.triggered.connect(self.stop_selected_downloads)
        elif rows_sel:
            want_dl = single is not None and (not single.get("installed") or single["status"] == "obsolete")
            if len(rows_sel) > 1:
                label = tr("Download selected ({count})").format(count=len(rows_sel))
                can = any(self._row_download_spec(r) is not None for r in rows_sel)
            else:
                label = tr("Download Model") if want_dl else tr("Update Selected")
                can = self._row_download_spec(single) is not None
            act = menu.addAction(label)
            act.setEnabled(bool(can))
            act.triggered.connect(self.on_update_btn_clicked)
        if single is not None:
            single_names = self._row_transfer_names(single)
            has_partial = any(self._partial_paths.get(n) is not None or self._partials.get(n) or self._partials_bad.get(n) for n in single_names)
            if single.get("installed") or single.get("has_files") or has_partial:
                act = menu.addAction(tr("Delete Selected"))
                act.setEnabled(not any(n in self._dl_active for n in single_names))
                act.triggered.connect(self.delete_selected_model)
        if single is not None and single.get("installed"):
            sha_active = str(single.get("name") or "") in self._sha_active
            act = menu.addAction(tr("Cancel verification") if sha_active else tr("Compute SHA-256"))
            act.triggered.connect(self.compute_selected_sha256)
        menu.addSeparator()
        act = menu.addAction(tr("Edit Config"))
        act.triggered.connect(self.edit_engine_config)
        act = menu.addAction(tr("Benchmark"))
        act.setEnabled(bool(single and single.get("installed")))
        act.triggered.connect(lambda: self.controller.open_bench(single))
        menu.exec(self.table.viewport().mapToGlobal(pos))

    def refresh_bench_line(self) -> None:
        """Redraw the active overview tab — the 'Last benchmark...' line may have changed."""
        if hasattr(self, "params_tabs") and self.params_tabs.currentIndex() == self.tab_overview:
            self._panel_dirty.add(self.tab_overview)
            self._render_panel_tab(self.tab_overview)

    def _apply_model_action_state(self):
        if not hasattr(self, "engine_btn"):
            return
        state = self._selected_server_state()
        pending = self._action_pending
        row = self._selected_row()
        rows_sel = self._selected_rows()
        multi = len(rows_sel) > 1
        single = rows_sel[0] if len(rows_sel) == 1 else None
        installed = bool(single and single.get("installed"))
        loaded = bool(single and self._row_is_loaded(single))

        icon_run = theme_icon(["system-run", "media-playback-start"], "▶")
        icon_eject = theme_icon(["media-eject", "process-stop"], "⏏")
        if pending:
            self.engine_btn.setText(tr("Starting engine…") if self._retry_after_start else (tr("Loading…") if pending == "load" else tr("Unloading…")))
            self.engine_btn.setIcon(icon_eject if pending == "unload" else icon_run)
            self.engine_btn.setEnabled(False)
        elif loaded:
            self.engine_btn.setText(tr("Unload from Engine"))
            self.engine_btn.setIcon(icon_eject)
            self.engine_btn.setToolTip(tr("Remove the selected model from the engine's memory"))
            self.engine_btn.setEnabled(True)
        else:
            self.engine_btn.setText(tr("Load into Engine"))
            self.engine_btn.setIcon(icon_run)
            self.engine_btn.setToolTip(tr("Start the selected model in the running engine's memory"))
            self.engine_btn.setEnabled(installed and str(state).strip().lower() not in ("loading", "unloading"))
        sha_name = self._selected_sha_name()
        if sha_name:
            self.sha_btn.setText(tr("Cancel verification"))
            self.sha_btn.setIcon(theme_icon(["dialog-cancel", "process-stop"], "✖"))
            self.sha_btn.setEnabled(not (self._sha_active.get(sha_name) or {}).get("cancelling"))
        else:
            self.sha_btn.setText(tr("Compute SHA-256"))
            self.sha_btn.setIcon(theme_icon(["accessories-calculator", "applications-utilities"], "🔢"))
            self.sha_btn.setEnabled(installed)
        self.bench_btn.setEnabled(installed)

        stopping = self._selected_downloading_names()
        if stopping:
            self.update_btn.setText(tr("Stop Download"))
            self.update_btn.setIcon(theme_icon(["dialog-cancel", "process-stop"], "✖"))
            self.update_btn.setEnabled(not self.controller.transfer_cancelling(stopping))
        else:
            icon_dl = theme_icon(["folder-download", "document-save"], "⬇")
            icon_upd = theme_icon(["system-software-update", "view-refresh"], "⬆")
            if multi:
                can_dl = any(self._row_download_spec(r) is not None for r in rows_sel)
                self.update_btn.setText(tr("Download selected ({count})").format(count=len(rows_sel)))
                self.update_btn.setIcon(icon_dl)
            else:
                can_dl = row is not None and self._row_download_spec(row) is not None
                wants_download = row is not None and (
                    not row.get("installed") or row["status"] == "obsolete"
                )
                self.update_btn.setText(tr("Download Model") if wants_download else tr("Update Selected"))
                self.update_btn.setIcon(icon_dl if wants_download else icon_upd)
            self.update_btn.setEnabled(can_dl)
        sel_names = set()
        for r in rows_sel:
            sel_names.update(self._row_transfer_names(r))
        partial_del = bool(single is not None) and any(
            self._partials.get(n) or self._partials_bad.get(n) for n in self._row_transfer_names(single)
        ) and not (sel_names & set(self._dl_active))
        sel_downloading = bool(sel_names & set(self._dl_active))
        self.delete_btn.setEnabled((installed or partial_del or bool(single and single.get("has_files"))) and not sel_downloading)
        self._sync_row_animation()

    def _selected_sha_name(self) -> str:
        row = self._selected_row()
        name = str(row.get("name") or "") if row is not None else ""
        return name if name in self._sha_active else ""

    def _selected_downloading_names(self) -> list[str]:
        names: list[str] = []
        for r in self._selected_rows():
            for n in self._row_transfer_names(r):
                if n in self._dl_active and n not in names:
                    names.append(n)
        return names

    def apply_server_states(self, states: dict[str, str]):
        if self._retry_after_start and not (self._restart_pending and not states):
            self._on_server_online()
        if states == self._server_model_states:
            self._sync_row_animation()
            return
        prev_states = self._server_model_states
        self._server_model_states = states
        self._apply_row_colors()
        self._apply_model_action_state()
        self._notify_critical_states(prev_states, states)

    def retranslate(self):
        self.t = tr_dict(current_lang())
        self._apply_tr_registry()
        self.setWindowTitle(tr("Models — {dir}").format(dir=str(self.models_dir) if self.models_dir is not None else "…"))
        self.table.setHorizontalHeaderLabels([tr("Model"), tr("Size"), tr("Repository"), tr("Status")])
        self.sections_table.setHorizontalHeaderLabels([tr("Section"), tr("Size"), tr("Share")])
        self.meta_tree.setHeaderLabels([tr("Parameter"), tr("Value")])
        self.params_tabs.setTabText(self.tab_overview, tr("Overview"))
        self.params_tabs.setTabText(self.tab_file, tr("Sections"))
        self.params_tabs.setTabText(self.tab_meta, tr("Pack Metadata"))
        self.busy_overlay.set_text(tr("Loading data…"))
        self._rebuild_rows()
        self._apply_row_colors()
        self._apply_model_action_state()
        self._panel_dirty.update(range(self.params_tabs.count()))
        self._render_panel_tab(self.params_tabs.currentIndex())

    def engine_toggle(self):
        row = self._selected_row()
        self._model_action("unload" if row is not None and self._row_is_loaded(row) else "load")

    def _model_action(self, action: str):
        row = self._selected_row()
        if row is None or not row.get("installed") or self._action_pending:
            return
        self._restart_used = False
        if action == "load":
            name = self._row_config_name(row)
            if name and name not in self._model_ids:
                try:
                    self._model_ids = self.controller.basalt_model_ids()
                except Exception:
                    pass
                if name not in self._model_ids:
                    if not self._offer_add_model_to_config(row):
                        return
                    self._restart_engine_and_retry(action, row)
                    return
        if not self._server_url:
            url, key = self.controller._cached_monitor_access()
            if url:
                self._server_url, self._api_key = url, key
        if not self._server_url:
            self._start_engine_and_retry(action, row)
            return
        self._do_model_action(action, row)

    def _start_engine_and_retry(self, action: str, row: dict):
        """The engine does not answer — we do not show an error but start it and repeat the request
            once the server appears (push from the controller). The 'into engine' button is the consent."""
        model_id = self._selected_server_id()
        self._action_pending = action
        self._action_model_name = str(row.get("name") or model_id)
        self._retry_after_start = action
        self._auto_started = True
        if self._start_wait_timer is None:
            self._start_wait_timer = QTimer(self)
            self._start_wait_timer.setSingleShot(True)
            self._start_wait_timer.timeout.connect(self._on_start_wait_timeout)
        self._start_wait_timer.start(self.START_WAIT_MS)
        self._apply_model_action_state()
        if not self.controller.is_active():
            self.controller._start_backend()

    def _restart_engine_and_retry(self, action: str, row: dict):
        """The engine answers but the model is not in memory — the engine reads the config only at start.
            We do not ask: we restart the engine and repeat the request when a non-empty model list
            returns (empty pushes from a dying service are ignored by the gate in apply_server_states)."""
        model_id = self._selected_server_id()
        self._restart_used = True
        self._action_pending = action
        self._action_model_name = str(row.get("name") or model_id)
        self._retry_after_start = action
        self._auto_started = True
        self._restart_pending = True
        if self._start_wait_timer is None:
            self._start_wait_timer = QTimer(self)
            self._start_wait_timer.setSingleShot(True)
            self._start_wait_timer.timeout.connect(self._on_start_wait_timeout)
        self._start_wait_timer.start(self.START_WAIT_MS)
        self._apply_model_action_state()
        self.controller._stop_backend()
        self.controller._start_backend()

    def _offer_add_model_to_config(self, row: dict) -> bool:
        """The model is not in the engine config (the engine reads the config only at start, it does not
            know such a model) — we offer to add it with the same pipeline as after a download: Blackwell guard,
            alias confirmation, parameters form. True — the entry was added, the engine can be restarted."""
        name = str(row.get("name") or "")
        path_raw = str(row.get("path") or "")
        if not name or not path_raw:
            return False
        if not ask_question(
            self,
            tr("Load into Engine"),
            tr("Model {name} is not in the engine configuration. Add it there and load?").format(name=name),
        ):
            return False
        try:
            cfg_path = self.controller._register_downloaded_model(Path(path_raw), self.models_dir)
        except Exception as exc:
            warn_box(
                self,
                tr("Models Manager"),
                tr("Could not add the model to the engine config: {err}").format(err=str(exc)),
            )
            return False
        if not cfg_path:
            return False
        try:
            self._model_ids = self.controller.basalt_model_ids()
        except Exception:
            pass
        return True

    def _on_server_online(self):
        if not self._retry_after_start:
            return
        action = self._retry_after_start
        self._retry_after_start = ""
        self._restart_pending = False
        if self._start_wait_timer is not None:
            self._start_wait_timer.stop()
        row = self._selected_row()
        if row is None or not row.get("installed"):
            self._action_pending = ""
            self._apply_model_action_state()
            return
        url, key = self.controller._cached_monitor_access()
        if url:
            self._server_url, self._api_key = url, key
        self._do_model_action(action, row)

    def _on_start_wait_timeout(self):
        if not self._retry_after_start:
            return
        self._retry_after_start = ""
        self._restart_pending = False
        self._action_pending = ""
        self._apply_model_action_state()
        url = self._server_url or str(self.cfg.get("monitor_url") or DEFAULT_MONITOR_URL)
        warn_box(
            self,
            tr("Models Manager"),
            tr("The Basalt server is unreachable at {url}").format(url=url),
        )

    def _do_model_action(self, action: str, row: dict):
        model_id = self._selected_server_id()
        self._action_pending = action
        self._action_model_name = str(row.get("name") or model_id)
        self._apply_model_action_state()

        request = QNetworkRequest(QUrl(self._server_url.rstrip("/") + f"/v1/{action}"))
        request.setHeader(QNetworkRequest.KnownHeaders.ContentTypeHeader, "application/json")
        if self._api_key:
            request.setRawHeader(b"Authorization", f"Bearer {self._api_key}".encode("utf-8"))
        payload = QByteArray(json.dumps({"model": model_id}).encode("utf-8"))
        reply = self._api_nam.post(request, payload)
        self._action_reply = reply
        reply.finished.connect(lambda: self._on_model_action(action))

    def _on_model_action(self, action: str):
        reply = self._action_reply
        self._action_reply = None
        if reply is None:
            return

        status = reply.attribute(QNetworkRequest.Attribute.HttpStatusCodeAttribute)
        raw = bytes(reply.readAll())
        reply.deleteLater()
        self._action_pending = ""
        name = self._action_model_name
        self._apply_model_action_state()

        if status == 200:
            try:
                payload = json.loads(raw.decode("utf-8", errors="replace"))
            except (TypeError, ValueError):
                payload = {}
            result = str(payload.get("status") or "") if isinstance(payload, dict) else ""
            if result not in ("loaded", "unloaded"):
                warn_box(
                    self,
                    tr("Models Manager"),
                    tr("Model action failed: {err}").format(err=result or "unknown status"),
                )
        elif status == 404:
            if action == "load" and not self._restart_used:
                row = self._row_by_name(name)
                if row is not None and row.get("installed"):
                    try:
                        self._model_ids = self.controller.basalt_model_ids()
                    except Exception:
                        pass
                    if name in self._model_ids:
                        self._restart_engine_and_retry(action, row)
                    else:
                        if self._offer_add_model_to_config(row):
                            self._restart_engine_and_retry(action, row)
                    return
            warn_box(
                self,
                tr("Models Manager"),
                tr("Model action failed: {err}").format(err=self._response_error(raw, status)),
            )
        elif status == 409:
            warn_box(self, tr("Models Manager"), tr("The server is busy with a request; try again later"))
        elif status == 401:
            warn_box(self, tr("Models Manager"), tr("Basalt requires an API key; add --api-key KEY or --api-key-file FILE to the launch command."))
        elif status is None:
            if self._auto_started:
                self._auto_started = False
            elif not self.controller.is_active():
                row = self._selected_row()
                if row is not None and row.get("installed"):
                    self._start_engine_and_retry(action, row)
                    return
            warn_box(
                self,
                tr("Models Manager"),
                tr("The Basalt server is unreachable at {url}").format(url=self._server_url),
            )
        else:
            warn_box(
                self,
                tr("Models Manager"),
                tr("Model action failed: {err}").format(err=self._response_error(raw, status)),
            )
        self._auto_started = False
        QTimer.singleShot(500, self.controller._refresh_loaded_models)

    @staticmethod
    def _response_error(raw: bytes, status) -> str:
        message = ""
        try:
            data = json.loads(raw.decode("utf-8", errors="replace"))
            if isinstance(data, dict):
                err = data.get("error")
                if isinstance(err, dict):
                    message = str(err.get("message") or err.get("type") or "")
                elif isinstance(err, str):
                    message = err
                if not message:
                    message = str(data.get("message") or data.get("detail") or "")
        except (TypeError, ValueError):
            pass
        return message or f"HTTP {status}"

    def edit_engine_config(self):
        """Open the engine config file (path from the settings) for viewing and editing."""
        existing = self.controller._config_dialog
        if existing is not None and existing.isVisible():
            existing.raise_()
            existing.activateWindow()
            return
        sudo_fn = getattr(self.controller, "_run_sudo", None)
        path = resolve_basalt_config_path(self.cfg, sudo_fn)
        if path is None or not path.exists():
            warn_box(self, tr("Models Manager"), tr("Engine config file was not found"))
            return
        text, err = read_text_file_privileged(path, sudo_fn)
        if err:
            warn_box(
                self, tr("Models Manager"), tr("Cannot read {path}: {err}").format(path=str(path), err=err)
            )
            return
        url, key = self.controller._cached_monitor_access()
        dlg = EngineConfigDialog(
            path,
            text,
            self.t,
            self.windowIcon(),
            sudo_fn,
            self,
            models_dir=self.models_dir,
            hardware=get_hardware(),
            engine_bin=resolve_engine_bin(self.cfg),
            cfg=self.cfg,
            monitor_url=url,
            api_key=key,
            loaded_models=self.controller._loaded_models,
        )
        self.controller._config_dialog = dlg
        settled_done = [False]

        def finish():
            if settled_done[0]:
                return
            settled_done[0] = True
            if self.controller._config_dialog is dlg:
                self.controller._config_dialog = None
            if dlg.changed:
                self.reload_models()
                self.controller._offer_engine_restart(self)

        dlg.settled.connect(finish)
        dlg.show()

    def compute_selected_sha256(self):
        row = self._selected_row()
        if not row or not row.get("installed"):
            return
        name = str(row.get("name") or "")
        if name in self._sha_active:
            job = self._sha_active[name]
            if not job.get("cancelling"):
                job["cancelling"] = True
                if job.get("worker") is not None:
                    job["worker"].cancel()
                self._apply_transfer_view()
            return
        targets: list[tuple[str, Path]] = []
        if row.get("pack"):
            for num in sorted(row.get("parts") or {}):
                loc = (row["parts"][num] or {}).get("local")
                if loc is not None and loc.get("path"):
                    p = Path(str(loc["path"]))
                    if p.is_file():
                        targets.append((str(loc.get("name") or p.name), p))
        else:
            path: Path = row["path"]
            if not path.is_file():
                return
            targets.append((name, path))
        if not targets:
            return
        sizes: list[int] = []
        total = 0
        for _, p in targets:
            try:
                sz = p.stat().st_size
            except OSError:
                sz = 0
            sizes.append(sz)
            total += sz
        if total <= 0:
            return
        job = {
            "targets": targets,
            "sizes": sizes,
            "idx": 0,
            "done_bytes": 0,
            "worker": None,
            "thread": None,
            "pct": 0.0,
            "done": 0,
            "total": total,
            "cancelling": False,
        }
        self._sha_active[name] = job
        self._start_sha_target(name)
        self._apply_transfer_view()

    def _sha_job_for_label(self, label: str) -> tuple[str, dict] | None:
        for owner, job in self._sha_active.items():
            if any(l == label for l, _ in job.get("targets") or []):
                return owner, job
        return None

    def _sha_job_for_row(self, row: dict) -> dict | None:
        own = self._sha_active.get(str(row.get("name") or ""))
        if own is not None:
            return own
        for n in self._row_transfer_names(row):
            found = self._sha_job_for_label(n)
            if found is not None:
                return found[1]
        return None

    def _start_sha_target(self, name: str):
        job = self._sha_active.get(name)
        if job is None or job.get("cancelling"):
            return
        targets = job.get("targets") or []
        idx = int(job.get("idx") or 0)
        if idx >= len(targets):
            return
        label, path = targets[idx]
        worker = ShasumWorker(path, label)
        thread = start_worker(
            worker,
            self,
            {
                "progress": lambda name_, pct, done: self._on_sha_progress(name_, pct, done),
                "finished": lambda name_, ok, digest: self._on_sha_finished(name_, ok, digest),
            },
            quit_on="finished",
            start=False,
        )
        job["worker"] = worker
        job["thread"] = thread
        thread.start()

    def _on_sha_progress(self, name: str, pct: float, done: int):
        found = self._sha_job_for_label(name)
        if found is None:
            return
        _owner, job = found
        done_bytes = int(job.get("done_bytes") or 0)
        total = int(job.get("total") or 0)
        job["done"] = done_bytes + int(done)
        job["pct"] = (done_bytes + int(done)) * 100.0 / total if total else 0.0
        self._apply_transfer_view()

    def _on_sha_finished(self, name: str, ok: bool, digest: str):
        found = self._sha_job_for_label(name)
        if found is None:
            self._apply_transfer_view()
            return
        owner, job = found
        if not ok or not digest:
            self._sha_active.pop(owner, None)
            self._apply_transfer_view()
            return
        self._computed_hashes[name] = digest
        idx = int(job.get("idx") or 0)
        sizes = job.get("sizes") or []
        if idx < len(sizes):
            job["done_bytes"] = int(job.get("done_bytes") or 0) + int(sizes[idx])
        job["idx"] = idx + 1
        job["worker"] = None
        job["thread"] = None
        if job.get("cancelling") or int(job.get("idx") or 0) >= len(job.get("targets") or []):
            self._sha_active.pop(owner, None)
            self._rebuild_rows()
            self._apply_model_action_state()
            self._panel_dirty.add(self.tab_overview)
            self._render_panel_tab(self.tab_overview)
            self._panel_dirty.add(self.tab_file)
            self._render_panel_tab(self.tab_file)
            return
        self._start_sha_target(owner)
        self._apply_transfer_view()

    def _download_remote_row(self, target: dict):
        """Download a catalog file (or a replacement for an outdated row) into the models directory."""
        text = tr("Download '{name}' from {repo} ({size}) into:\n{dir}?").format(
            name=target["name"],
            repo=target.get("repo") or self.owner,
            size=format_bytes(target.get("remote_size"), self.t),
            dir=str(self.models_dir),
        )
        if target.get("official") is False:
            text += "\n\n" + tr("Warning: the file comes from the third-party repository \"{repo}\". Download only if you trust the source.").format(repo=target.get("repo") or "")
        if not ask_question(self, tr("Download Model"), text):
            return

        dest = self.models_dir / target["name"]
        self._begin_download_with_partial_check(
            url=target["download_url"],
            dest_path=dest,
            expected_oid=str(target.get("remote_oid") or ""),
            expected_size=target.get("remote_size"),
            done_msg_template=tr("Downloaded {name} to {dir}\nConfig: {cfg}").format(
                name=target["name"],
                dir=str(self.models_dir),
                cfg="{cfg}",
            ),
        )

    def _row_download_spec(self, row: dict) -> dict | None:
        """Download parameters for a row; None — when there is nothing to download (up to date / not updatable).
            A pack row yields one batch spec: the missing and stale parts together."""
        if row.get("pack"):
            subs: list[dict] = []
            for num in sorted(row.get("parts") or {}):
                p = row["parts"][num]
                loc = p.get("local")
                rem = p.get("remote")
                pname = str(p.get("name") or f"{row['name']}-{num:02d}.basalt")
                if loc is None:
                    if rem is None:
                        continue
                    url = str(rem.get("download_url") or "")
                    if not url and rem.get("repo"):
                        url = f"https://huggingface.co/{rem['repo']}/resolve/main/{pname}"
                    if not url:
                        continue
                    subs.append(
                        {
                            "url": url,
                            "dest": self.models_dir / pname,
                            "oid": str(rem.get("oid") or ""),
                            "size": rem.get("size"),
                            "fresh": True,
                        }
                    )
                elif str(loc.get("status") or "") == "update_available":
                    url = str(loc.get("download_url") or "")
                    repo = str(loc.get("repo") or row.get("repo") or "")
                    if not url and repo:
                        url = f"https://huggingface.co/{repo}/resolve/main/{pname}"
                    if not url:
                        continue
                    subs.append(
                        {
                            "url": url,
                            "dest": Path(str(loc.get("path"))) if loc.get("path") else self.models_dir / pname,
                            "oid": str(loc.get("remote_oid") or ""),
                            "size": loc.get("remote_size") or loc.get("local_size"),
                            "fresh": False,
                        }
                    )
            if not subs:
                return None
            return {"batch": subs, "name": row["name"], "repo": row.get("repo"), "official": row.get("official")}
        if not row.get("installed"):
            if not row.get("download_url"):
                return None
            return {
                "url": row["download_url"],
                "dest": self.models_dir / row["name"],
                "oid": str(row.get("remote_oid") or ""),
                "size": row.get("remote_size"),
                "template": tr("Downloaded {name} to {dir}\nConfig: {cfg}").format(
                    name=row["name"], dir=str(self.models_dir), cfg="{cfg}"
                ),
            }
        if row["status"] == "obsolete":
            replacement = self._row_by_name(str(row.get("replacement") or ""))
            return self._row_download_spec(replacement) if replacement is not None else None
        if row["status"] != "update_available" or not (row.get("download_url") or row.get("repo")):
            return None
        return {
            "url": row.get("download_url") or f"https://huggingface.co/{row['repo']}/resolve/main/{row['name']}",
            "dest": Path(row["path"]) if row.get("path") else self.models_dir / row["name"],
            "oid": str(row.get("remote_oid") or ""),
            "size": row.get("remote_size") or row.get("local_size"),
            "template": tr("Updated {name} from {repo}\nConfig: {cfg}").format(
                name=row["name"], repo=row.get("repo") or self.owner, cfg="{cfg}"
            ),
        }

    def _download_rows(self, rows_sel: list[dict]):
        """Batch download: one confirmation for the whole queue, then resumable downloads."""
        specs = [s for s in (self._row_download_spec(r) for r in rows_sel) if s is not None]
        if not specs:
            info_box(
                self,
                tr("Models Manager"),
                tr("Model '{name}' is already up to date.").format(name=", ".join(str(r["name"]) for r in rows_sel)),
            )
            return
        total_size = sum(
            int(s.get("size") or 0) if not s.get("batch") else sum(int(sub.get("size") or 0) for sub in s["batch"])
            for s in specs
        )
        multi_text = tr("Download {count} models totaling {size} to {dir}?").format(
            count=len(specs), size=format_bytes(total_size, self.t), dir=str(self.models_dir)
        )
        third_repos = sorted({str(r.get("repo") or "") for r in rows_sel if r.get("official") is False})
        if third_repos:
            multi_text += "\n\n" + tr("Warning: the file comes from the third-party repository \"{repo}\". Download only if you trust the source.").format(repo=", ".join(third_repos))
        if not ask_question(self, tr("Download Model"), multi_text):
            return

        part_items = []
        for s in specs:
            dests = [sub["dest"] for sub in s["batch"]] if s.get("batch") else [s["dest"]]
            for dest in dests:
                part_path = dest.parent / f".{dest.name}.part"
                if part_path.is_file():
                    part_items.append((dest, part_path))
        if part_items:
            total_part = 0
            for _, p in part_items:
                try:
                    total_part += p.stat().st_size
                except OSError:
                    pass
            box = QMessageBox(self)
            box.setIcon(QMessageBox.Icon.Question)
            box.setWindowIcon(make_question_icon())
            box.setWindowTitle(tr("Partial Download Found"))
            box.setText(
                tr("Found {count} unfinished downloads ({size} on disk). Resume them all?").format(
                    count=len(part_items), size=format_bytes(total_part, self.t)
                )
            )
            resume_btn = box.addButton(tr("Resume all"), QMessageBox.ButtonRole.AcceptRole)
            box.addButton(tr("Not now"), QMessageBox.ButtonRole.RejectRole)
            box.setDefaultButton(resume_btn)
            _exec_message_box(box)
            if box.clickedButton() != resume_btn:
                return

        for s in specs:
            if s.get("batch"):
                self._start_pack_batch(s)
                continue
            self.controller.start_model_download(
                url=s["url"],
                dest_path=s["dest"],
                models_dir=self.models_dir,
                expected_oid=s["oid"],
                done_msg_template=s["template"],
                resume=True,
                expected_size=s.get("size"),
            )

    def _pack_done_template(self, spec: dict) -> str:
        """The completion message of a pack batch: fresh download or update, parts counted."""
        subs = spec.get("batch") or []
        count = len(subs)
        if any(s.get("fresh") for s in subs):
            return tr("Downloaded pack {name} ({count} parts) to {dir}\nConfig: {cfg}").format(
                name=spec.get("name") or "", count=count, dir=str(self.models_dir), cfg="{cfg}"
            )
        return tr("Updated pack {name} ({count} parts) from {repo}\nConfig: {cfg}").format(
            name=spec.get("name") or "", count=count, repo=spec.get("repo") or self.owner, cfg="{cfg}"
        )

    def _start_pack_batch(self, spec: dict):
        self.controller.start_model_download_batch(
            spec["batch"], models_dir=self.models_dir, done_msg_template=self._pack_done_template(spec)
        )

    def _download_pack_row(self, row: dict):
        """One confirmation for the whole pack, one resume question for its unfinished parts."""
        spec = self._row_download_spec(row)
        if spec is None or not spec.get("batch"):
            info_box(
                self,
                tr("Models Manager"),
                tr("Model '{name}' is already up to date.").format(name=row["name"]),
            )
            return
        subs = spec["batch"]
        total = sum(int(s.get("size") or 0) for s in subs)
        if any(s.get("fresh") for s in subs):
            text = tr("Download {count} parts of '{name}' ({size}) from {repo} into:\n{dir}?").format(
                count=len(subs),
                name=row["name"],
                size=format_bytes(total, self.t),
                repo=row.get("repo") or self.owner,
                dir=str(self.models_dir),
            )
        else:
            text = tr("Update {count} parts of '{name}' ({size}) from {repo}?").format(
                count=len(subs),
                name=row["name"],
                size=format_bytes(total, self.t),
                repo=row.get("repo") or self.owner,
            )
        if row.get("official") is False:
            text += "\n\n" + tr("Warning: the file comes from the third-party repository \"{repo}\". Download only if you trust the source.").format(repo=row.get("repo") or "")
        if not ask_question(self, tr("Download Model"), text):
            return
        unfinished = []
        for s in subs:
            part_path = s["dest"].parent / f".{s['dest'].name}.part"
            if part_path.is_file():
                unfinished.append(part_path)
        if unfinished:
            total_part = 0
            for p in unfinished:
                try:
                    total_part += p.stat().st_size
                except OSError:
                    pass
            if not ask_question(
                self,
                tr("Partial Download Found"),
                tr("Found {count} unfinished downloads ({size} on disk). Resume them all?").format(
                    count=len(unfinished), size=format_bytes(total_part, self.t)
                ),
            ):
                return
        self._start_pack_batch(spec)

    def on_update_btn_clicked(self):
        if self._selected_downloading_names():
            self.stop_selected_downloads()
            return
        self.update_selected_model()

    def update_selected_model(self):
        rows_sel = self._selected_rows()
        if len(rows_sel) > 1:
            self._download_rows(rows_sel)
            return
        row = rows_sel[0] if rows_sel else self._selected_row()
        if row is None:
            return
        if row.get("pack"):
            self._download_pack_row(row)
            return
        if not row.get("installed"):
            self._download_remote_row(row)
            return
        if row["status"] == "obsolete":
            replacement = self._row_by_name(str(row.get("replacement") or ""))
            if replacement is None or not replacement.get("download_url"):
                info_box(
                    self,
                    tr("Models Manager"),
                    tr("Model '{name}' is already up to date.").format(name=row["name"]),
                )
                return
            self._download_remote_row(replacement)
            return
        if not row["has_update"]:
            info_box(
                self,
                tr("Models Manager"),
                tr("Model '{name}' is already up to date.").format(name=row["name"]),
            )
            return

        if not ask_question(
            self,
            tr("Update Selected"),
            tr("Update model '{name}' from {repo}?\nLocal: {local_size} | Remote: {remote_size}").format(
                name=row["name"],
                repo=row["repo"] or self.owner,
                local_size=format_bytes(row["local_size"], self.t),
                remote_size=format_bytes(row["remote_size"], self.t),
            ),
        ):
            return

        url = row["download_url"] or f"https://huggingface.co/{row['repo']}/resolve/main/{row['name']}"
        self._begin_download_with_partial_check(
            url=url,
            dest_path=row["path"],
            expected_oid=row["remote_oid"],
            expected_size=row.get("remote_size"),
            done_msg_template=tr("Updated {name} from {repo}\nConfig: {cfg}").format(
                name=row["name"],
                repo=row["repo"] or self.owner,
                cfg="{cfg}",
            ),
        )

    def delete_selected_model(self):
        row = self._selected_row()
        if row is None:
            return
        name = str(row.get("name") or "")
        if row.get("pack"):
            self._delete_pack_row(row)
            return
        if not row.get("installed"):
            bad_bytes = int(self._partials_bad.get(name) or 0)
            part_path = self._partial_paths.get(name) or (self.models_dir / f".{name}.part")
            part_bytes = int(self._partials.get(name) or 0) or bad_bytes
            if not (part_bytes and part_path.is_file()):
                return
            if not ask_question(
                self,
                tr("Delete Selected"),
                tr(
                    'Delete the corrupt part "{name}" ({size})? The downloaded bytes will be lost.'
                    if bad_bytes
                    else 'Delete the partial download file "{name}" ({size})? The download will have to start over.'
                ).format(
                    name=name, size=format_bytes(part_bytes, self.t)
                ),
                default_yes=False,
            ):
                return
            try:
                part_path.unlink()
            except Exception as exc:
                crit_box(self, tr("Error"), str(exc))
                return
            remove_partial_source(part_path)
            info_box(self, tr("Models Manager"), tr("Deleted {name}").format(name=name))
            self.reload_models()
            return
        path: Path = row["path"]
        confirm_text = tr("Delete local model '{name}'?\n{path}").format(name=row["name"], path=str(path))
        prev_files: list[Path] = []
        leftover = int(self._partials.get(name) or 0) or int(self._partials_bad.get(name) or 0)
        if leftover:
            confirm_text += "\n\n" + tr("The unfinished part ({size}) will be deleted together with the model.").format(
                size=format_bytes(leftover, self.t)
            )
        if not ask_question(
            self,
            tr("Delete Selected"),
            confirm_text,
            default_yes=False,
        ):
            return

        try:
            prev_files = sorted(path.parent.glob(f".{name}.prev-*"))
            if prev_files:
                confirm_text += "\n\n" + tr("{count} hidden previous version(s) of this file will be deleted too.").format(count=len(prev_files))
                if not ask_question(self, tr("Delete Selected"), confirm_text, default_yes=False):
                    return
            if path.exists():
                path.unlink()
            meta_path: Path | None = row.get("meta_path")
            if meta_path is not None and meta_path.exists():
                meta_path.unlink()
            part_path = path.parent / f".{path.name}.part"
            if part_path.exists():
                part_path.unlink()
                remove_partial_source(part_path)
            for prev in prev_files:
                try:
                    prev.unlink()
                except OSError:
                    pass
        except Exception as exc:
            crit_box(self, tr("Error"), str(exc))
            return

        cfg_err = ""
        if self.controller is not None:
            try:
                cfg_err = self.controller.unregister_model_in_config(path)
            except Exception as exc:
                cfg_err = str(exc)
        if cfg_err:
            warn_box(
                self,
                tr("Models Manager"),
                tr("Model deleted, but its entry could not be removed from the engine config: {err}").format(err=cfg_err),
            )
        else:
            info_box(self, tr("Models Manager"), tr("Deleted {name}").format(name=row["name"]))
        self.reload_models()

    def _delete_pack_row(self, row: dict):
        """Deleting a pack removes every part file, its metadata and its unfinished parts together."""
        base = str(row.get("name") or "")
        part_paths: list[Path] = []
        meta_paths: list[Path] = []
        for num in sorted(row.get("parts") or {}):
            loc = (row["parts"][num] or {}).get("local")
            if loc is None:
                continue
            if loc.get("path"):
                part_paths.append(Path(str(loc["path"])))
            if loc.get("meta_path"):
                meta_paths.append(Path(str(loc["meta_path"])))
        leftover = 0
        for n in self._row_transfer_names(row):
            leftover += int(self._partials.get(n) or 0) or int(self._partials_bad.get(n) or 0)
        total_bytes = 0
        for p in part_paths:
            try:
                total_bytes += p.stat().st_size
            except OSError:
                pass
        count = len(part_paths) or len(row.get("parts") or {})
        confirm_text = tr("Delete local model '{name}' ({count} parts{size_note})?").format(
            name=base,
            count=count,
            size_note=(f", {format_bytes(total_bytes, self.t)}" if total_bytes else ""),
        )
        if leftover:
            confirm_text += "\n\n" + tr("The unfinished part ({size}) will be deleted together with the model.").format(
                size=format_bytes(leftover, self.t)
            )
        if not ask_question(self, tr("Delete Selected"), confirm_text, default_yes=False):
            return
        try:
            for p in part_paths:
                for extra in sorted(p.parent.glob(f".{p.name}.prev-*")):
                    try:
                        extra.unlink()
                    except OSError:
                        pass
                p.unlink()
            for m in meta_paths:
                if m.exists():
                    m.unlink()
            for n in self._row_transfer_names(row):
                part_path = self._partial_paths.get(n) or (self.models_dir / f".{n}.part")
                if part_path.exists():
                    part_path.unlink()
                    remove_partial_source(part_path)
        except Exception as exc:
            crit_box(self, tr("Error"), str(exc))
            return
        cfg_err = ""
        if self.controller is not None:
            try:
                part1 = self.models_dir / f"{base}-01.basalt" if self.models_dir is not None else None
                if part1 is not None:
                    cfg_err = self.controller.unregister_model_in_config(part1)
            except Exception as exc:
                cfg_err = str(exc)
        if cfg_err:
            warn_box(
                self,
                tr("Models Manager"),
                tr("Model deleted, but its entry could not be removed from the engine config: {err}").format(err=cfg_err),
            )
        else:
            info_box(self, tr("Models Manager"), tr("Deleted {name}").format(name=base))
        self.reload_models()

    def closeEvent(self, event):
        self._closing = True
        for attr in ("_action_reply",):
            reply = getattr(self, attr, None)
            if reply is not None:
                setattr(self, attr, None)
                reply.abort()
                reply.deleteLater()
        self._action_pending = ""
        self._retry_after_start = ""
        self._restart_pending = False
        self._anim_names = set()
        if self._anim_timer is not None:
            self._anim_timer.stop()
        _save_window_size(self.cfg, "models", self.width(), self.height())
        _save_split_sizes(self.cfg, "models_main", self.splitter.sizes())

        for thread, worker in (
            (self._load_thread, self._load_worker),
            (self._search_thread, self._search_worker),
            (self._meta_thread, self._meta_worker),
        ):
            park_zombie(ModelsManagerDialog._zombie_workers, thread, worker)
        for name, job in list(self._sha_active.items()):
            job["cancelling"] = True
            if job.get("worker") is not None:
                job["worker"].cancel()
            park_zombie(ModelsManagerDialog._zombie_workers, job.get("thread"), job.get("worker"))
        self._sha_active = {}
        self._load_thread = None
        self._load_worker = None
        self._search_thread = None
        self._search_worker = None
        self._meta_thread = None
        self._meta_worker = None

        self.controller.detach_models_dialog(self)
        super().closeEvent(event)


class LogWindow(Retranslatable, QDialog):
    def __init__(
        self,
        service: str,
        password: str,
        lines: int,
        t: dict[str, str],
        icon: QIcon,
        cfg: dict,
        monitor_url: str = "",
        api_key: str | None = None,
        parent=None,
    ):
        super().__init__(parent)
        self._init_tr_registry()
        self.cfg = cfg
        self.t = t
        self._monitor_url_override = (monitor_url or "").strip()
        self._api_key_override = api_key
        self._limit = max(1, int(lines))
        self._reg_title(self, "{service} Service Log", service=service)
        self.setWindowIcon(icon)
        w, h = _get_saved_window_size(cfg, "log", DEFAULT_WINDOW_SIZES["log"])
        self.resize(w, h)

        layout = QVBoxLayout(self)
        self.text_edit = QPlainTextEdit(self)
        self.text_edit.setReadOnly(True)
        self.text_edit.setLineWrapMode(QPlainTextEdit.LineWrapMode.NoWrap)
        font = QFont("monospace")
        font.setStyleHint(QFont.StyleHint.Monospace)
        self.text_edit.setFont(font)
        layout.addWidget(self.text_edit)

        btn_layout = QHBoxLayout()
        btn_layout.addStretch()
        close_btn = QPushButton(theme_icon(["window-close", "dialog-close"], "❌"), "", self)
        self._reg_text(close_btn, "Close")
        close_btn.clicked.connect(self.close)
        btn_layout.addWidget(close_btn)
        layout.addLayout(btn_layout)

        self.proc = QProcess(self)
        self.proc.setProcessChannelMode(QProcess.ProcessChannelMode.MergedChannels)
        self.proc.readyReadStandardOutput.connect(self._on_output)

        self._api_nam: QNetworkAccessManager | None = None
        self._api_reply = None
        self._api_url = ""
        self._api_key = ""
        self._api_last_id = 0
        self._api_initial = True
        self._api_failures = 0
        self._api_stopped = False
        self._fallback_started = False
        self._command_mode = (
            str(cfg.get("launch_mode", "daemon")) == "command"
            and bool(str(cfg.get("launch_command") or "").strip())
        )
        self._log_path = _command_output_log_path(cfg) if self._command_mode else None
        self._api_timer = QTimer(self)
        self._api_timer.setInterval(1000)
        self._api_timer.timeout.connect(self._poll_api_logs)

        if self._command_mode:
            self._start_api_logs()
        else:
            self._reg_ph(self.text_edit, "{service} Service Log", service=service)
            self.proc.start("sudo", ["-S", "journalctl", "-u", service, "-n", str(self._limit), "-f"])
            self.proc.write((password + "\n").encode("utf-8"))
            self.proc.closeWriteChannel()

    def _start_api_logs(self):
        base = self._monitor_url_override
        if not base:
            base = str(self.cfg.get("monitor_url") or DEFAULT_MONITOR_URL).strip() or DEFAULT_MONITOR_URL
        parts = urlsplit(base)
        if parts.scheme not in ("http", "https") or not parts.netloc:
            base = DEFAULT_MONITOR_URL
            parts = urlsplit(base)
        self._api_url = f"{parts.scheme}://{parts.netloc}/api/logs"
        self._api_key = (
            self._api_key_override
            if self._api_key_override is not None
            else _launch_command_api_key(self.cfg)
        )
        self._api_nam = QNetworkAccessManager(self)
        self._reg_ph(self.text_edit, "Waiting for Basalt logs at {url}…", url=self._api_url)
        self._api_timer.start()
        self._poll_api_logs()

    def _poll_api_logs(self):
        if self._api_nam is None or self._api_reply is not None or self._api_stopped:
            return

        query: dict[str, int] = {"limit": min(self._limit, 500)}
        if not self._api_initial and self._api_last_id > 0:
            query["after"] = self._api_last_id
            query["limit"] = 500

        url = QUrl(self._api_url)
        url.setQuery(urlencode(query))
        request = QNetworkRequest(url)
        request.setTransferTimeout(3000)
        if self._api_key:
            request.setRawHeader(b"Authorization", f"Bearer {self._api_key}".encode("utf-8"))
        reply = self._api_nam.get(request)
        self._api_reply = reply
        reply.finished.connect(self._on_api_logs)

    def _on_api_logs(self):
        reply = self._api_reply
        self._api_reply = None
        if reply is None:
            return

        status = reply.attribute(QNetworkRequest.Attribute.HttpStatusCodeAttribute)
        error = reply.error()
        raw = bytes(reply.readAll())
        reply.deleteLater()

        if status == 401:
            self._api_stopped = True
            self._api_timer.stop()
            self.text_edit.setPlaceholderText(tr("Basalt requires an API key; add --api-key KEY or --api-key-file FILE to the launch command."))
            self._start_command_fallback()
            return

        if status != 200 or error != QNetworkReply.NetworkError.NoError:
            self._api_failures += 1
            if self._api_failures >= 3:
                self._start_command_fallback()
            return

        try:
            payload = json.loads(raw.decode("utf-8", errors="replace"))
            if not isinstance(payload, dict):
                raise ValueError("logs payload is not an object")
            fresh = payload.get("lines") or []
            if not isinstance(fresh, list):
                raise ValueError("logs lines is not a list")
            last = int(payload.get("last") or 0)
        except (TypeError, ValueError):
            self._api_failures += 1
            if self._api_failures >= 3:
                self._start_command_fallback()
            return

        self._api_failures = 0

        if self._fallback_started:
            self._stop_command_fallback()
            self.text_edit.clear()
            self._api_last_id = 0
            self._api_initial = True
            self._poll_api_logs()
            return

        if not self._api_initial and last < self._api_last_id:
            self.text_edit.clear()
            self._api_last_id = 0
            self._api_initial = True
            self._poll_api_logs()
            return

        rows: list[str] = []
        for line in fresh:
            if not isinstance(line, dict):
                continue
            message = str(line.get("msg") or "").rstrip()
            if not message:
                continue
            try:
                stamp = datetime.fromtimestamp(float(line.get("t") or 0)).strftime("%H:%M:%S")
            except (TypeError, ValueError, OSError, OverflowError):
                stamp = ""
            source = str(line.get("src") or "")
            tag = {"srv": "server", "eng": "engine"}.get(source, source)
            prefix = " ".join(part for part in (stamp, tag) if part)
            rows.append(f"{prefix} {message}" if prefix else message)

        if rows:
            self.text_edit.appendPlainText("\n".join(rows))
            self.text_edit.moveCursor(QTextCursor.MoveOperation.End)

        fresh_last = 0
        if fresh and isinstance(fresh[-1], dict):
            try:
                fresh_last = int(fresh[-1].get("id") or 0)
            except (TypeError, ValueError):
                fresh_last = 0
        self._api_last_id = fresh_last or last
        self._api_initial = False

    def _start_command_fallback(self):
        if self._fallback_started or self.proc.state() != QProcess.ProcessState.NotRunning:
            return
        command = str(self.cfg.get("launch_command") or "").strip()
        if not command:
            return
        log_path = self._log_path or _command_output_log_path(self.cfg)
        if log_path is None:
            return
        self._log_path = log_path
        self._fallback_started = True
        self.proc.start("tail", ["-n", str(self._limit), "-F", str(log_path)])

    def _stop_command_fallback(self):
        if self.proc.state() != QProcess.ProcessState.NotRunning:
            self.proc.terminate()
            if not self.proc.waitForFinished(1000):
                self.proc.kill()
        self._fallback_started = False

    def _on_output(self):
        data = self.proc.readAllStandardOutput().data().decode("utf-8", errors="replace")
        lines = [line for line in data.splitlines() if not line.startswith("[sudo] password")]
        if lines:
            self.text_edit.appendPlainText("\n".join(lines))
            self.text_edit.moveCursor(QTextCursor.MoveOperation.End)

    def retranslate(self):
        self._apply_tr_registry()

    def closeEvent(self, event):
        _save_window_size(self.cfg, "log", self.width(), self.height())
        self._api_timer.stop()
        if self._api_reply is not None:
            reply = self._api_reply
            self._api_reply = None
            reply.abort()
            reply.deleteLater()
        if self.proc.state() != QProcess.ProcessState.NotRunning:
            self.proc.terminate()
            if not self.proc.waitForFinished(1000):
                self.proc.kill()
        super().closeEvent(event)


class _SettingsSizeGuard(QObject):
    def __init__(self, dlg, size_fn=None):
        super().__init__(dlg)
        self._dlg = dlg
        self._size_fn = size_fn
        self._snapping = False

    def eventFilter(self, obj, ev):
        if obj is not self._dlg:
            return False
        et = ev.type()
        if et == QEvent.Type.WindowStateChange:
            st = self._dlg.windowState()
            if st & (Qt.WindowState.WindowMaximized | Qt.WindowState.WindowFullScreen):
                self._snapping = True
                self._dlg.setWindowState(Qt.WindowState.WindowNoState)
                self._snapping = False
        elif et == QEvent.Type.Resize and not self._snapping:
            if self._size_fn is not None:
                w, h = self._size_fn()
                if (self._dlg.width(), self._dlg.height()) != (w, h):
                    self._snapping = True
                    self._dlg.setFixedSize(w, h)
                    self._snapping = False
            elif self._dlg.width() != 520:
                self._snapping = True
                self._dlg.setFixedSize(520, self._dlg.sizeHint().height())
                self._snapping = False
        return False


class SettingsDialog(QDialog):
    def __init__(self, cfg: dict, t: dict[str, str], icon: QIcon, controller=None, parent=None):
        super().__init__(parent)
        self.cfg = cfg
        self.controller = controller
        self.t = t
        self.open_wizard_after = False
        service = cfg.get("service", DEFAULT_SERVICE)
        self._service = service
        self._title_en = "Settings — {service}"
        self._tr_labels: list[tuple[QLabel, str]] = []
        self._tr_texts: list[tuple[object, str]] = []
        self._tr_tooltips: list[tuple[object, str]] = []
        self.setWindowTitle(tr(self._title_en).format(service=service))
        self.setWindowIcon(icon)

        layout = QVBoxLayout(self)
        form = QGridLayout()
        form.setColumnStretch(0, 0)
        form.setColumnStretch(1, 1)
        _row_idx = [0]

        def add_row(en_label: str, field, tip_en: str = ""):
            r = _row_idx[0]
            _row_idx[0] += 1
            widgets = []
            if en_label:
                lbl = QLabel(tr(en_label), self)
                self._tr_labels.append((lbl, en_label))
                form.addWidget(lbl, r, 0, Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
                widgets.append(lbl)
            if isinstance(field, QHBoxLayout):
                form.addLayout(field, r, 1)
                for i in range(field.count()):
                    w = field.itemAt(i).widget()
                    if w is not None:
                        widgets.append(w)
            else:
                form.addWidget(field, r, 1)
                widgets.append(field)
            if tip_en:
                for w in widgets:
                    w.setToolTip(tr(tip_en))
                    self._tr_tooltips.append((w, tip_en))

        self.service_edit = QLineEdit(service, self)
        add_row("Systemd service name:", self.service_edit)

        self.sudo_status_lbl = QLabel("", self)
        sudo_row = QHBoxLayout()
        sudo_row.addWidget(self.sudo_status_lbl, 1)
        self.sudo_set_btn = QPushButton(tr("Set…"), self)
        self.sudo_set_btn.clicked.connect(self._set_sudo_password)
        sudo_row.addWidget(self.sudo_set_btn)
        self.sudo_reset_btn = QPushButton(tr("Forget"), self)
        self.sudo_reset_btn.clicked.connect(self._reset_sudo_password)
        sudo_row.addWidget(self.sudo_reset_btn)
        self._tr_texts.append((self.sudo_set_btn, "Set…"))
        self._tr_texts.append((self.sudo_reset_btn, "Forget"))
        add_row("sudo password:", sudo_row)
        self._refresh_sudo_status()

        self.launch_mode_combo = QComboBox(self)
        self._fill_launch_mode_combo(self.launch_mode_combo, cfg.get("launch_mode", "daemon"))
        add_row("Launch mode:", self.launch_mode_combo)

        launch_text = str(cfg.get("launch_command") or "").strip()
        if not launch_text:
            eng_dir_raw = str(cfg.get("engine_dir") or "").strip() or str(ENGINE_DEFAULT_DIR)
            cfg_file_raw = str(cfg.get("basalt_config") or "").strip()
            launch_text = _engine_launch_command(
                Path(os.path.expanduser(eng_dir_raw)),
                Path(os.path.expanduser(cfg_file_raw)) if cfg_file_raw else None,
                lazy=bool(cfg.get("autostart_on_launch", True)),
            )
        self.launch_cmd_edit = QLineEdit(launch_text, self)
        add_row("Launch command:", self.launch_cmd_edit)

        self.autostart_cb = QCheckBox(self)
        self.autostart_cb.setChecked(bool(cfg.get("autostart_on_launch", True)))
        add_row("Load the engine on app start:", self.autostart_cb,
                "Start the engine automatically when the app launches.")

        self.autostart_model_combo = QComboBox(self)
        self._fill_autostart_model_combo(self.autostart_model_combo, cfg.get("autostart_model"))
        add_row("Model at startup:", self.autostart_model_combo,
                "Which model the engine loads at startup: the first in its config, a chosen one, or none.")

        models_val = str(cfg.get("models_dir") or "").strip()
        if not models_val:
            detected_dir = resolve_models_dir(cfg, None)
            models_val = str(detected_dir) if detected_dir is not None else str(DEFAULT_MODELS_DIR)
        self.models_dir_edit = QLineEdit(models_val, self)
        models_row = QHBoxLayout()
        models_row.addWidget(self.models_dir_edit)
        models_browse_btn = QPushButton("…", self)
        models_browse_btn.setFixedWidth(34)
        models_browse_btn.clicked.connect(self._browse_models_dir)
        models_row.addWidget(models_browse_btn)
        add_row("Models directory:", models_row)

        basalt_cfg_val = str(cfg.get("basalt_config") or "").strip()
        if not basalt_cfg_val:
            detected = resolve_basalt_config_path(cfg, None)
            basalt_cfg_val = str(detected) if detected is not None else str(ENGINE_DEFAULT_CONFIG)
        self.basalt_config_edit = QLineEdit(basalt_cfg_val, self)
        config_row = QHBoxLayout()
        config_row.addWidget(self.basalt_config_edit)
        browse_btn = QPushButton("…", self)
        browse_btn.setFixedWidth(34)
        browse_btn.clicked.connect(self._browse_basalt_config)
        config_row.addWidget(browse_btn)
        add_row("Engine config file:", config_row)

        self.poll_spin = QSpinBox(self)
        self.poll_spin.setRange(500, 60000)
        self.poll_spin.setSingleStep(500)
        self.poll_spin.setValue(int(cfg.get("poll_ms", 5000)))
        _compact_spin(self.poll_spin)
        add_row("Status poll interval (ms):", self.poll_spin,
                "How often the app refreshes the engine and service status, in milliseconds.")

        self.lines_spin = QSpinBox(self)
        self.lines_spin.setRange(10, 10000)
        self.lines_spin.setSingleStep(50)
        self.lines_spin.setValue(int(cfg.get("log_lines", 150)))
        _compact_spin(self.lines_spin)
        add_row("Initial log lines:", self.lines_spin,
                "How many recent log lines the log window loads when it opens.")

        self.icon_combo = QComboBox(self)
        self._fill_icon_combo(self.icon_combo, cfg.get("icon_theme", "color"))
        add_row("Tray icon style:", self.icon_combo)

        self.menu_icons_cb = QCheckBox(self)
        self.menu_icons_cb.setChecked(bool(cfg.get("show_menu_icons", True)))
        add_row("Show menu item icons:", self.menu_icons_cb)

        self.click_left_combo = QComboBox(self)
        self._fill_click_combo(self.click_left_combo, cfg.get("click_left", "monitor"))
        add_row("Left mouse button click:", self.click_left_combo)

        self.click_middle_combo = QComboBox(self)
        self._fill_click_combo(self.click_middle_combo, cfg.get("click_middle", "log"))
        add_row("Middle mouse button click:", self.click_middle_combo)

        self.update_interval_combo = QComboBox(self)
        self._fill_update_interval_combo(self.update_interval_combo, cfg.get("update_check_interval_h", 24))
        add_row("Basalt update:", self.update_interval_combo,
                "How often the app checks for a newer engine version (Never disables all checks).")

        self.keep_prev_combo = QComboBox(self)
        self._keep_prev_tip_en = "How many copies of the previous model version to keep after an update (0 = keep none, saves disk space)"
        self._fill_keep_prev_combo(self.keep_prev_combo, cfg.get("keep_prev_versions", 0))
        add_row("Keep old versions:", self.keep_prev_combo, tip_en=self._keep_prev_tip_en)

        self.lang_combo = QComboBox(self)
        self._fill_lang_combo(self.lang_combo, cfg.get("lang", "auto"))
        add_row("Interface language:", self.lang_combo)
        self.lang_combo.currentIndexChanged.connect(self._on_lang_changed)

        self.locales_dir_edit = QLineEdit(str(cfg.get("locales_dir") or ""), self)
        self._locales_placeholder()
        self._locales_tip_en = "If set, <lang>.json files from this folder override built-in translations key by key (edit a language without rebuilding); invalid files are ignored. Env BASALT_LOCALES takes priority."
        self.locales_dir_edit.setToolTip(tr(self._locales_tip_en))
        self._tr_tooltips.append((self.locales_dir_edit, self._locales_tip_en))
        locales_row = QHBoxLayout()
        locales_row.addWidget(self.locales_dir_edit)
        locales_browse_btn = QPushButton("…", self)
        locales_browse_btn.setFixedWidth(34)
        locales_browse_btn.clicked.connect(self._browse_locales_dir)
        locales_row.addWidget(locales_browse_btn)
        add_row("Translations folder:", locales_row)

        layout.addLayout(form)

        self.launch_mode_combo.currentIndexChanged.connect(self._sync_launch_mode_fields)
        self._sync_launch_mode_fields()

        btns = QHBoxLayout()
        self.wizard_btn = QPushButton(make_mono_menu_icon("wand", 20), tr("Engine setup wizard…"), self)
        self._tr_texts.append((self.wizard_btn, "Engine setup wizard…"))
        self._wizard_tip_en = "Re-run the setup wizard: engine directory, launch mode, config file, models directory and global engine parameters."
        self.wizard_btn.setToolTip(tr(self._wizard_tip_en))
        self._tr_tooltips.append((self.wizard_btn, self._wizard_tip_en))
        self.wizard_btn.clicked.connect(self._on_wizard_btn)
        btns.addWidget(self.wizard_btn)
        btns.addStretch()
        self.save_btn = QPushButton(theme_icon(["document-save", "dialog-ok-apply"], "💾"), tr("Save"), self)
        self.save_btn.clicked.connect(self.accept)
        self.cancel_btn = QPushButton(theme_icon(["dialog-cancel"], "✖"), tr("Cancel"), self)
        self.cancel_btn.clicked.connect(self.reject)
        self._tr_texts.append((self.save_btn, "Save"))
        self._tr_texts.append((self.cancel_btn, "Cancel"))
        btns.addWidget(self.save_btn)
        btns.addWidget(self.cancel_btn)
        layout.addLayout(btns)

        self.setFixedSize(520, self.sizeHint().height())

    def _sync_launch_mode_fields(self):
        is_cmd = self.launch_mode_combo.currentData() == "command"
        self.launch_cmd_edit.setEnabled(is_cmd)

    def _on_wizard_btn(self):
        self.open_wizard_after = True
        self.accept()

    def _fill_launch_mode_combo(self, combo: QComboBox, current):
        for value, label in (
            ("daemon", tr("Systemd daemon service")),
            ("command", tr("Direct command (no daemon)")),
        ):
            combo.addItem(label, value)
        idx = combo.findData(str(current or "daemon"))
        if idx >= 0:
            combo.setCurrentIndex(idx)

    def _fill_icon_combo(self, combo: QComboBox, current):
        for value, label in (
            ("color", tr("Color")),
            ("dark", tr("Dark theme")),
            ("light", tr("Light theme")),
        ):
            combo.addItem(label, value)
        idx = combo.findData(str(current or "color"))
        if idx >= 0:
            combo.setCurrentIndex(idx)

    def _fill_autostart_model_combo(self, combo: QComboBox, current):
        combo.addItem(tr("First in config"), "")
        combo.addItem(tr("Don't load"), "none")
        try:
            ids = _basalt_config_model_ids(self.cfg, None)
        except Exception:
            ids = {}
        seen: set[str] = set()
        for alias in ids.values():
            if alias and alias not in seen:
                seen.add(alias)
                combo.addItem(alias, alias)
        cur = str(current or "")
        idx = combo.findData(cur)
        combo.setCurrentIndex(idx if idx >= 0 else 0)

    def _fill_lang_combo(self, combo: QComboBox, current):
        combo.addItem(tr("Auto-detect"), "auto")
        for code, label in available_languages():
            combo.addItem(label, code)
        idx = combo.findData(str(current or "auto"))
        if idx >= 0:
            combo.setCurrentIndex(idx)

    def _locales_placeholder(self):
        """Placeholder of the 'Translations folder' field: built-in catalog/binary — depends on the language."""
        if getattr(sys, "frozen", False):
            self.locales_dir_edit.setPlaceholderText(tr("Built into the executable"))
            return
        bl = builtin_locales_dir()
        if bl is not None:
            self.locales_dir_edit.setPlaceholderText(str(bl))
        else:
            self.locales_dir_edit.setPlaceholderText(tr("Empty = built-in translations only"))

    def _retranslate_combo(self, combo: QComboBox, fill):
        cur = combo.currentData()
        combo.blockSignals(True)
        combo.clear()
        fill(combo, cur)
        combo.blockSignals(False)

    def _fill_click_combo(self, combo: QComboBox, current):
        items = [
            ("monitor", tr("Monitoring")),
            ("log", tr("View Logs")),
            ("toggle", tr("Start / stop service")),
            ("models", tr("Models Manager")),
            ("settings", tr("Settings")),
        ]
        for value, label in items:
            combo.addItem(label, value)
        idx = combo.findData(str(current or "monitor"))
        combo.setCurrentIndex(idx if idx >= 0 else 0)

    def _fill_update_interval_combo(self, combo: QComboBox, current):
        items = [
            (0, tr("Never")),
            (6, tr("Every 6 hours")),
            (12, tr("Every 12 hours")),
            (24, tr("Every day")),
            (72, tr("Every 3 days")),
            (168, tr("Every week")),
        ]
        for value, label in items:
            combo.addItem(label, value)
        try:
            cur = int(current)
        except (TypeError, ValueError):
            cur = 24
        idx = combo.findData(cur)
        combo.setCurrentIndex(idx if idx >= 0 else 3)

    def _fill_keep_prev_combo(self, combo: QComboBox, current):
        items = [
            (0, tr("None (no backups)")),
            (1, tr("Last version (1)")),
            (2, tr("Last 2 versions")),
        ]
        for value, label in items:
            combo.addItem(label, value)
        try:
            cur = int(current)
        except (TypeError, ValueError):
            cur = 0
        idx = combo.findData(cur)
        combo.setCurrentIndex(idx if idx >= 0 else 0)

    def _browse_models_dir(self):
        start = self.models_dir_edit.text().strip() or str(resolve_models_dir(self.cfg, None) or "")
        chosen = QFileDialog.getExistingDirectory(self, tr("Models directory:"), start)
        if chosen:
            self.models_dir_edit.setText(chosen)

    def _browse_basalt_config(self):
        start = self.basalt_config_edit.text().strip() or str(resolve_basalt_config_path(self.cfg, None) or "")
        chosen, _selected = QFileDialog.getOpenFileName(self, tr("Engine config file:"), start)
        if chosen:
            self.basalt_config_edit.setText(chosen)

    def _browse_locales_dir(self):
        start = self.locales_dir_edit.text().strip() or str(Path(_own_program_path()).parent)
        chosen = QFileDialog.getExistingDirectory(self, tr("Translations folder"), start)
        if chosen:
            self.locales_dir_edit.setText(chosen)

    def _refresh_sudo_status(self):
        stored = self.controller is not None and self.controller.sudo_password_stored()
        entered = self.controller is not None and bool(self.controller.password)
        if stored:
            text = tr("Saved")
        elif entered:
            text = tr("Entered")
        else:
            text = tr("Not saved")
        self.sudo_status_lbl.setText(text)
        self.sudo_set_btn.setEnabled(self.controller is not None)
        self.sudo_reset_btn.setEnabled(stored or entered)

    def _on_lang_changed(self):
        code = self.lang_combo.currentData()
        if self.controller is not None:
            self.controller.set_app_language(code, persist=False)
        self.retranslate()

    def retranslate(self):
        self.setWindowTitle(tr(self._title_en).format(service=self._service))
        for lbl, en in self._tr_labels:
            lbl.setText(tr(en))
        for w, en in self._tr_texts:
            w.setText(tr(en))
        for w, en in self._tr_tooltips:
            w.setToolTip(tr(en))
        self._retranslate_combo(self.launch_mode_combo, self._fill_launch_mode_combo)
        self._retranslate_combo(self.autostart_model_combo, self._fill_autostart_model_combo)
        self._retranslate_combo(self.icon_combo, self._fill_icon_combo)
        self._retranslate_combo(self.click_left_combo, self._fill_click_combo)
        self._retranslate_combo(self.click_middle_combo, self._fill_click_combo)
        self._retranslate_combo(self.update_interval_combo, self._fill_update_interval_combo)
        self._retranslate_combo(self.keep_prev_combo, self._fill_keep_prev_combo)
        self._retranslate_combo(self.lang_combo, self._fill_lang_combo)
        self._locales_placeholder()
        self._refresh_sudo_status()
        self.setFixedSize(520, self.sizeHint().height())

    def _set_sudo_password(self):
        if self.controller is None:
            return
        self.controller.set_sudo_password_interactively(self)
        self._refresh_sudo_status()

    def _reset_sudo_password(self):
        if self.controller is None:
            return
        self.controller.forget_sudo_password()
        self._refresh_sudo_status()

    def get_values(self) -> dict:
        svc = self.service_edit.text().strip() or DEFAULT_SERVICE
        mode = self.launch_mode_combo.currentData()
        if mode not in ("daemon", "command"):
            mode = "daemon"
        return {
            "service": svc,
            "launch_mode": mode,
            "launch_command": self.launch_cmd_edit.text().strip(),
            "models_dir": self.models_dir_edit.text().strip(),
            "basalt_config": self.basalt_config_edit.text().strip(),
            "autostart_on_launch": self.autostart_cb.isChecked(),
            "autostart_model": str(self.autostart_model_combo.currentData() or ""),
            "show_menu_icons": self.menu_icons_cb.isChecked(),
            "click_left": str(self.click_left_combo.currentData() or "monitor"),
            "click_middle": str(self.click_middle_combo.currentData() or "log"),
            "update_check_interval_h": int(self.update_interval_combo.currentData() or 0),
            "keep_prev_versions": int(self.keep_prev_combo.currentData() or 0),
            "poll_ms": self.poll_spin.value(),
            "log_lines": self.lines_spin.value(),
            "icon_theme": self.icon_combo.currentData(),
            "lang": self.lang_combo.currentData(),
            "locales_dir": self.locales_dir_edit.text().strip(),
        }


def _detect_local_engine_version(service: str, sudo_fn) -> str:
    exec_path, work_dir = _resolve_engine_target(service, sudo_fn)
    candidates_dirs = [
        d
        for d in (
            str(work_dir) if work_dir else "",
            str(exec_path.parent) if exec_path else "",
            f"/opt/{service}",
            "/opt/Basalt",
            "/opt/basalt",
            f"/usr/local/share/{service}",
        )
        if d
    ]
    for d in candidates_dirs:
        p = Path(d)
        ver_file = p / "VERSION"
        if ver_file.is_file():
            try:
                v = _extract_version_string(ver_file.read_text(encoding="utf-8", errors="ignore"))
                if v:
                    return v
            except Exception:
                pass
        if (p / ".git").exists():
            git_res = subprocess.run(
                ["git", "-C", str(p), "describe", "--tags", "--always"],
                text=True,
                capture_output=True,
            )
            if git_res.returncode == 0 and git_res.stdout.strip():
                return git_res.stdout.strip()

    if exec_path is not None and exec_path.is_file() and os.access(exec_path, os.X_OK):
        for flag in ("--version", "-version", "-v", "-V"):
            try:
                proc = subprocess.run([str(exec_path), flag], text=True, capture_output=True, timeout=3)
                v = _extract_version_string(f"{proc.stdout}\n{proc.stderr}")
                if v:
                    return v
            except Exception:
                continue
    return ""


def _parse_version_tuple(ver: str) -> tuple[int, ...]:
    return tuple(int(x) for x in re.findall(r"\d+", ver or ""))


def _is_newer_version(remote: str, local: str) -> bool:
    r, l = remote.strip(), local.strip()
    if not r:
        return False
    if not l:
        return True
    if r == l:
        return False
    rt, lt = _parse_version_tuple(r), _parse_version_tuple(l)
    if rt and lt and rt != lt:
        return rt > lt
    return r != l


def _host_arch_aliases() -> tuple[str, list[str], str]:
    machine = (platform.machine() or "").lower()
    if machine in ("x86_64", "amd64"):
        return "x86_64", ["x86_64", "amd64", "x64", "linux_amd64", "linux-x86_64"], "x86-64"
    if machine in ("aarch64", "arm64"):
        return "aarch64", ["aarch64", "arm64", "linux_arm64", "linux-aarch64"], "ARM aarch64"
    return machine, [machine], machine


def _select_arch_asset(assets: list[dict]) -> str | None:
    _, aliases, _ = _host_arch_aliases()
    opposite_tokens = (
        ["aarch64", "arm64"]
        if any(a in ("x86_64", "amd64") for a in aliases)
        else ["x86_64", "amd64", "x64"]
    )
    candidates: list[tuple[int, str]] = []
    for asset in assets:
        name = str(asset.get("name") or "").lower()
        dl = str(asset.get("browser_download_url") or "").strip()
        if not dl or (any(tok in name for tok in opposite_tokens) and not any(tok in name for tok in aliases)):
            continue
        score = 0
        if any(tok in name for tok in aliases):
            score += 10
        if "linux" in name:
            score += 3
        if not name.endswith((".sha256", ".sha512", ".sig", ".asc", ".txt", ".json")):
            score += 2
        candidates.append((score, dl))
    if candidates:
        candidates.sort(key=lambda item: item[0], reverse=True)
        return candidates[0][1]
    for asset in assets:
        name = str(asset.get("name") or "").lower()
        dl = str(asset.get("browser_download_url") or "").strip()
        if dl and not any(tok in name for tok in opposite_tokens):
            return dl
    return None


def _verify_elf_matches_host(bin_path: Path) -> None:
    if not bin_path.is_file():
        return
    header = bin_path.read_bytes()[:20]
    if len(header) < 20 or header[:4] != b"\x7fELF":
        return
    e_machine = int.from_bytes(header[18:20], "little" if header[5] == 1 else "big")
    elf_arch = {0x3E: "x86_64", 0xB7: "aarch64"}.get(e_machine)
    host_arch, _, expected_desc = _host_arch_aliases()
    if elf_arch and elf_arch != host_arch:
        raise RuntimeError(f"Downloaded binary is '{elf_arch}', expected '{host_arch}' ({expected_desc})")


def _fetch_remote_engine_info(repo_url: str = ENGINE_REPO_URL) -> tuple[str, str | None]:
    owner, repo = _github_owner_repo(repo_url)
    api_url = f"https://api.github.com/repos/{owner}/{repo}/releases/latest"
    try:
        data = _http_json(api_url, 10)
        tag = str(data.get("tag_name") or data.get("name") or "").strip()
        dl_url = _select_arch_asset(data.get("assets") or []) or data.get("tarball_url") or data.get("zipball_url")
        if tag:
            return tag, dl_url
    except urllib.error.HTTPError as exc:
        if exc.code != 404:
            raise

    for branch in ("main", "master"):
        ver_url = f"https://raw.githubusercontent.com/{owner}/{repo}/{branch}/VERSION"
        try:
            with _http_open(ver_url, 10) as vresp:
                ver_txt = vresp.read().decode("utf-8", errors="replace").strip().splitlines()
            if ver_txt and ver_txt[0].strip():
                return ver_txt[0].strip(), f"https://github.com/{owner}/{repo}/archive/refs/heads/{branch}.tar.gz"
        except urllib.error.HTTPError:
            continue

    raise RuntimeError(f"Could not resolve release or VERSION for {owner}/{repo}")


def _engine_bin_path(target_dir: Path) -> Path:
    return target_dir / "bin" / "basalt"


def _engine_config_path(target_dir: Path) -> Path:
    return target_dir / "config" / "basalt_config.json"


def _engine_launch_command(target_dir: Path, config_path: Path | None = None, lazy: bool = False) -> str:
    cfg_path = config_path or _engine_config_path(target_dir)
    cmd = f"{shlex.quote(str(_engine_bin_path(target_dir)))} serve --config {shlex.quote(str(cfg_path))}"
    return f"{cmd} --lazy" if lazy else cmd


def _replace_config_token(command: str, config_path: Path) -> str:
    """Change (or add) --config in the launch command, keeping the other user flags."""
    try:
        argv = shlex.split(command)
    except ValueError:
        argv = command.split()
    out: list[str] = []
    replaced = False
    i = 0
    while i < len(argv):
        if argv[i] == "--config" and i + 1 < len(argv):
            out += ["--config", str(config_path)]
            replaced = True
            i += 2
            continue
        if argv[i].startswith("--config="):
            out.append(f"--config={config_path}")
            replaced = True
            i += 1
            continue
        out.append(argv[i])
        i += 1
    if not replaced:
        out += ["--config", str(config_path)]
    return shlex.join(out)


def _set_flag_token(command: str, flag: str, enabled: bool) -> str:
    """Add (enabled=True) or remove (False) a single-token flag in the launch command, keeping the rest."""
    try:
        argv = shlex.split(command)
    except ValueError:
        argv = command.split()
    if (flag in argv) == enabled:
        return command
    out = [t for t in argv if t != flag]
    if enabled:
        out.append(flag)
    return shlex.join(out)


def _set_unit_exec_flag(unit_text: str, flag: str, enabled: bool) -> tuple[str, bool]:
    """Same for the ExecStart line inside a systemd unit text: it edits only that line, the rest of the file is kept.
        Returns (new text, something changed)."""
    out_lines: list[str] = []
    changed = False
    for line in unit_text.splitlines():
        if not changed and line.strip().startswith("ExecStart="):
            head = "ExecStart="
            idx = line.index(head)
            prefix, cmd = line[:idx + len(head)], line[idx + len(head):]
            new_cmd = _set_flag_token(cmd, flag, enabled)
            if new_cmd != cmd:
                changed = True
                line = prefix + new_cmd
        out_lines.append(line)
    if not changed:
        return unit_text, False
    return "\n".join(out_lines) + ("\n" if unit_text.endswith("\n") else ""), True


def _engine_unit_text(service: str, target_dir: Path, config_path: Path | None = None, lazy: bool = False) -> str:
    return (
        "[Unit]\n"
        "Description=Basalt System Service\n"
        "After=network.target\n"
        "\n"
        "[Service]\n"
        "Type=simple\n"
        f"ExecStart={_engine_launch_command(target_dir, config_path, lazy=lazy)}\n"
        "Restart=on-failure\n"
        "RestartSec=5\n"
        "\n"
        "[Install]\n"
        "WantedBy=multi-user.target\n"
    )


def _pack_is_moe(path: Path) -> bool:
    try:
        return int(gguf_summary(read_basalt_pack_meta(path)).get("experts") or 0) > 0
    except Exception:
        return False


def _has_moe_models(models_dir: Path | None) -> bool:
    """Are there MoE packs in the directory (by the expert count in meta). Background thread; broken packs — false."""
    if models_dir is None:
        return False
    try:
        for f in sorted(Path(models_dir).glob("*.basalt")):
            if _pack_is_moe(f):
                return True
    except OSError:
        return False
    return False


def _engine_tuning_block(hardware: dict | None, has_moe: bool) -> dict:
    """engine block for the seed config: only what depends on the machine (per the engine docs
        the defaults are adequate; these values are for weak hardware and tight RAM)."""
    profile = _hardware_profile(hardware or {})
    avail = int((hardware or {}).get("ram_avail") or 0)
    block: dict = {}
    if profile["ram_total"] and profile["ram_total"] < 32 * 1024**3:
        block["prompt-cache"] = 4
    if profile["low_vram"]:
        block["vram-reserve-mib"] = 1024
    if profile["ram_total"] >= 32 * 1024**3:
        block["ram-reserve-mib"] = 1024
    if has_moe and avail > 12 * 1024**3:
        block["resident-experts"] = True
        block["resident-budget-gib"] = 8
    return block


def suggest_engine_tuning(hardware: dict | None) -> dict:
    hw = hardware or {}
    vram_total_mib = sum(int(g.get("vram") or 0) for g in (hw.get("gpus") or [])) // (1024 * 1024)
    if vram_total_mib > 0:
        vram_reserve = max(512, int(round(vram_total_mib * 0.05 / 100.0)) * 100)
    else:
        vram_reserve = 1024
    ram_total_gib = int(hw.get("ram_total") or 0) / (1024 ** 3)
    ram_avail_gib = int(hw.get("ram_avail") or 0) / (1024 ** 3)
    ram_reserve = min(4096, max(1024, int(ram_total_gib * 1024 * 0.01)))
    prompt_cache = min(16, max(4, 4 + int(ram_avail_gib) // 32))
    budget = min(round(ram_total_gib / 8), max(2, int(ram_avail_gib) // 2))
    budget = min(16, max(4, budget))
    return {
        "resident-experts": True,
        "resident-budget-gib": int(budget),
        "prompt-cache": int(prompt_cache),
        "vram-reserve-mib": vram_reserve,
        "ram-reserve-mib": int(ram_reserve),
    }


def _tuning_int(value, default: int) -> int:
    try:
        return int(value)
    except (TypeError, ValueError):
        return default


def _engine_seed_config_text(port: int, hardware: dict | None = None, has_moe: bool = False, tuning: dict | None = None) -> str:
    cfg: dict = {"version": 2, "server": {"port": int(port)}, "models": []}
    block = tuning if isinstance(tuning, dict) and tuning else _engine_tuning_block(hardware, has_moe)
    if block:
        cfg["engine"] = block
    return json.dumps(cfg, indent=2) + "\n"


ENGINE_DEFAULT_PORT = 8080
ENGINE_DEFAULT_DIR = Path("/opt/basalt")
LEGACY_ENGINE_DIRS: tuple[Path, ...] = (Path("/opt/Basalt"),)


class EngineInstallWorker(CancellableWorker):
    """Download and install the engine outside the UI thread: archive stream to disk, progress, modes
        replace / fresh_unit / fresh_command. done(ok, detail, mode): detail — the error or a
        warning (files installed but the service did not come up)."""

    progress = pyqtSignal(int)
    done = pyqtSignal(bool, str, str)

    def __init__(
        self,
        download_url: str,
        version: str,
        service: str,
        mode: str,
        target_dir: Path,
        sudo_fn,
        exec_path: Path | None = None,
        port: int = 0,
        unit_path: Path | None = None,
        restart_backend: bool = True,
        config_path: Path | None = None,
        models_dir: Path | None = None,
        tuning: dict | None = None,
        lazy: bool = False,
    ):
        super().__init__()
        self.download_url = download_url
        self.version = version
        self.service = service
        self.mode = mode
        self.target_dir = Path(target_dir)
        self.sudo_fn = sudo_fn
        self.exec_path = exec_path
        self.port = port
        self.unit_path = unit_path or Path(f"/etc/systemd/system/{service}.service")
        self.restart_backend = restart_backend
        self.config_path = Path(config_path) if config_path is not None else _engine_config_path(self.target_dir)
        self.models_dir = Path(models_dir) if models_dir is not None else None
        self.tuning = tuning if isinstance(tuning, dict) and tuning else None
        self.lazy = lazy

    def run(self):
        tmp_archive = Path(f"/tmp/basalt-engine-{os.getuid()}.pkg")
        try:
            self._download(tmp_archive)
            if self._cancelled:
                raise RuntimeError("cancelled")
            self._apply(tmp_archive)
            warn = ""
            if self.models_dir is not None:
                warn = self._ensure_models_dir()
            if self.mode in ("fresh_unit", "fresh_command"):
                self._ensure_seed_config()
            if self.mode == "fresh_unit":
                unit_warn = self._write_unit_and_enable()
                warn = f"{warn}\n{unit_warn}".strip() if warn else unit_warn
            elif self.mode == "replace" and self.restart_backend:
                res = self.sudo_fn(["systemctl", "restart", self.service])
                if res.returncode != 0:
                    restart_warn = tr("Engine files are installed, but the service failed to restart: {err}").format(
                        err=res.stderr.strip() or "systemctl restart"
                    )
                    warn = f"{warn}\n{restart_warn}".strip() if warn else restart_warn
            self.progress.emit(100)
            self.done.emit(True, warn, self.mode)
        except Exception as exc:
            self.done.emit(False, str(exc), self.mode)
        finally:
            try:
                tmp_archive.unlink(missing_ok=True)
            except Exception:
                pass

    def _ensure_models_dir(self) -> str:
        if self.models_dir is None or self.models_dir.is_dir():
            return ""
        try:
            self.models_dir.mkdir(parents=True, exist_ok=True)
            return ""
        except OSError:
            pass
        if self.sudo_fn(["mkdir", "-p", str(self.models_dir)]).returncode == 0:
            return ""
        return tr("The models directory {dir} could not be created — set it in Settings.").format(dir=self.models_dir)

    def _copy_preserve(self, src: Path, dst: Path) -> bool:
        try:
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)
            return True
        except OSError:
            pass
        if self.sudo_fn(["mkdir", "-p", str(dst.parent)]).returncode != 0:
            return False
        return self.sudo_fn(["cp", "-a", str(src), str(dst)]).returncode == 0

    def _download(self, tmp_archive: Path) -> None:
        written = 0
        with _http_open(self.download_url, 30) as resp:
            try:
                total = int(resp.headers.get("Content-Length") or 0)
            except ValueError:
                total = 0
            last_pct = -1
            with tmp_archive.open("wb") as fh:
                while True:
                    if self._cancelled:
                        raise RuntimeError("cancelled")
                    chunk = resp.read(256 * 1024)
                    if not chunk:
                        break
                    fh.write(chunk)
                    written += len(chunk)
                    if total > 0:
                        pct = min(85, written * 85 // total)
                        if pct != last_pct:
                            last_pct = pct
                            self.progress.emit(pct)
        if written == 0:
            raise RuntimeError("Empty downloaded archive")

    def _apply(self, tmp_archive: Path) -> None:
        target_dir = self.target_dir
        tmp_config = Path(f"/tmp/basalt-engine-config-{os.getuid()}.bak")
        tmp_config_file = Path(f"/tmp/basalt-engine-configfile-{os.getuid()}.bak")
        if self._cancelled:
            raise RuntimeError("cancelled")

        if self.sudo_fn(["rm", "-rf", str(tmp_config), str(tmp_config_file)]).returncode != 0:
            raise RuntimeError("rm config backup failed")

        cfg_target = target_dir / "config"
        has_saved_config = False
        if cfg_target.exists():
            if self.sudo_fn(["cp", "-a", str(cfg_target), str(tmp_config)]).returncode != 0:
                raise RuntimeError("backup config failed")
            has_saved_config = True

        has_saved_config_file = False
        if self.config_path.is_file():
            if not self._copy_preserve(self.config_path, tmp_config_file):
                raise RuntimeError("backup engine config file failed")
            has_saved_config_file = True

        if self.sudo_fn(["mkdir", "-p", str(target_dir)]).returncode != 0:
            raise RuntimeError("mkdir failed")

        # .venv is kept: the release archive does not ship one (it is built from pyproject.toml + uv.lock
        # by `uv sync`), so deleting it would leave the new engine without a Python environment.
        # The sync below reconciles it with the new uv.lock, so a preserved venv is not trusted as-is.
        purge_cmd = (
            f'cd {shlex.quote(str(target_dir))} && '
            'find . -mindepth 1 -maxdepth 1 ! -name "." ! -name "config" ! -name ".venv" -exec rm -rf -- {} +'
        )
        if self.sudo_fn(["sh", "-c", purge_cmd]).returncode != 0:
            raise RuntimeError("purge target dir failed")

        if self.sudo_fn(["tar", "-xf", str(tmp_archive), "-C", str(target_dir), "--strip-components=1"]).returncode != 0:
            res_raw = self.sudo_fn(["tar", "-xf", str(tmp_archive), "-C", str(target_dir)])
            if res_raw.returncode != 0:
                raise RuntimeError(res_raw.stderr.strip() or "tar extract failed")

        # Create .venv on first install, or re-sync a preserved one against the new uv.lock.
        # --locked refuses to re-resolve; --inexact keeps packages added to .venv by hand (as in a source build).
        uv_bin = shutil.which("uv") or "uv"
        sync_cmd = (
            f'cd {shlex.quote(str(target_dir))} && '
            f'{shlex.quote(uv_bin)} sync --locked --inexact'
        )
        if self.sudo_fn(["sh", "-c", sync_cmd]).returncode != 0:
            raise RuntimeError("uv sync failed: install uv and run `uv sync` in the engine folder")

        if has_saved_config and tmp_config.exists():
            if self.sudo_fn(["rm", "-rf", str(cfg_target)]).returncode != 0:
                raise RuntimeError("remove unpacked config failed")
            if self.sudo_fn(["cp", "-a", str(tmp_config), str(cfg_target)]).returncode != 0:
                raise RuntimeError("restore config failed")

        if has_saved_config_file and tmp_config_file.exists():
            if not self._copy_preserve(tmp_config_file, self.config_path):
                raise RuntimeError("restore engine config file failed")

        exec_candidate = self.exec_path if self.exec_path is not None else _engine_bin_path(target_dir)
        if exec_candidate.is_file():
            _verify_elf_matches_host(exec_candidate)
            self.sudo_fn(["chmod", "+x", str(exec_candidate)])

    def _ensure_seed_config(self) -> None:
        cfg_path = self.config_path
        if cfg_path.exists():
            return
        hardware: dict = {}
        try:
            hardware = warm_hardware()
        except Exception:
            hardware = {}
        text = _engine_seed_config_text(self.port, hardware, _has_moe_models(self.models_dir), self.tuning)
        try:
            cfg_path.parent.mkdir(parents=True, exist_ok=True)
            cfg_path.write_text(text, encoding="utf-8")
            return
        except OSError:
            pass
        if self.sudo_fn(["mkdir", "-p", str(cfg_path.parent)]).returncode != 0:
            raise RuntimeError("config dir mkdir failed")
        if self.sudo_fn(["tee", str(cfg_path)], body=text).returncode != 0:
            raise RuntimeError("seed config write failed")

    def _write_unit_and_enable(self) -> str:
        unit = _engine_unit_text(self.service, self.target_dir, self.config_path, lazy=self.lazy)
        if self.sudo_fn(["mkdir", "-p", str(self.unit_path.parent)]).returncode != 0:
            raise RuntimeError("unit dir mkdir failed")
        if self.sudo_fn(["tee", str(self.unit_path)], body=unit).returncode != 0:
            raise RuntimeError("unit write failed")
        if self.sudo_fn(["systemctl", "daemon-reload"]).returncode != 0:
            raise RuntimeError("systemctl daemon-reload failed")
        res = self.sudo_fn(["systemctl", "enable", self.service])
        if res.returncode != 0:
            return tr("Engine files are installed, but enabling the service failed: {err}").format(
                err=res.stderr.strip() or "systemctl enable"
            )
        return ""


def theme_icon(names: list[str], fallback_emoji: str) -> QIcon:
    for name in names:
        ic = QIcon.fromTheme(name)
        if not ic.isNull():
            return ic
    return QIcon(fallback_emoji)


def make_dot_icon(hex_color: str, size: int = 24) -> QIcon:
    pm = QPixmap(size, size)
    pm.fill(Qt.GlobalColor.transparent)
    painter = QPainter(pm)
    painter.setRenderHint(QPainter.RenderHint.Antialiasing)
    painter.setPen(Qt.PenStyle.NoPen)
    painter.setBrush(QColor(hex_color))
    painter.drawEllipse(QPointF(pm.rect().center()), size * 0.34, size * 0.34)
    painter.end()
    return QIcon(pm)


def make_question_icon(size: int = 64) -> QIcon:
    """Window icon for questions: without it Wayland substitutes the default application icon."""
    for name in ("dialog-question", "dialog-ask", "help-contents", "help-faq"):
        icon = QIcon.fromTheme(name)
        if not icon.isNull():
            return icon
    app = QApplication.instance()
    if app is not None:
        icon = app.style().standardIcon(QStyle.StandardPixmap.SP_MessageBoxQuestion)
        if not icon.isNull():
            return icon
    pm = QPixmap(size, size)
    pm.fill(Qt.GlobalColor.transparent)
    painter = QPainter(pm)
    painter.setRenderHint(QPainter.RenderHint.Antialiasing)
    painter.setPen(Qt.PenStyle.NoPen)
    painter.setBrush(QColor("#3B82F6"))
    margin = size * 0.06
    painter.drawRoundedRect(
        QRectF(margin, margin, size - 2 * margin, size - 2 * margin), size * 0.2, size * 0.2
    )
    font = QFont()
    font.setPixelSize(int(size * 0.66))
    font.setBold(True)
    painter.setFont(font)
    painter.setPen(QPen(QColor("#FFFFFF")))
    painter.drawText(QRectF(pm.rect()), Qt.AlignmentFlag.AlignCenter, "?")
    painter.end()
    return QIcon(pm)


def _exec_message_box(box: QMessageBox) -> int:
    """Show the message box above every other window and run it modally: without the raise and the
        keep-on-top flag a message box can end up behind the application's own windows on Wayland.
        The modality goes first on purpose — setWindowModality() resets the window flags."""
    box.setWindowModality(Qt.WindowModality.ApplicationModal)
    box.setWindowFlag(Qt.WindowType.WindowStaysOnTopHint, True)
    box.show()
    box.raise_()
    box.activateWindow()
    app = QApplication.instance()
    if isinstance(box, QWidget) and app is not None:
        app.setActiveWindow(box)
    return box.exec()


def ask_question(parent, title: str, text: str, default_yes: bool = True) -> bool:
    """
        Question with the question icon in the title: otherwise Wayland draws the default application icon.
        A non-widget parent (e.g. the tray controller) — the window is shown without a parent."""
    box = QMessageBox(parent if isinstance(parent, QWidget) else None)
    box.setIcon(QMessageBox.Icon.Question)
    box.setWindowIcon(make_question_icon())
    box.setWindowTitle(title)
    box.setText(text)
    yes_btn = box.addButton(QMessageBox.StandardButton.Yes)
    no_btn = box.addButton(QMessageBox.StandardButton.No)
    box.setDefaultButton(yes_btn if default_yes else no_btn)
    return _exec_message_box(box) == QMessageBox.StandardButton.Yes


def warn_box(parent, title: str, text: str) -> None:
    box = QMessageBox(parent if isinstance(parent, QWidget) else None)
    box.setIcon(QMessageBox.Icon.Warning)
    box.setWindowTitle(title)
    box.setText(text)
    _exec_message_box(box)


def info_box(parent, title: str, text: str) -> None:
    box = QMessageBox(parent if isinstance(parent, QWidget) else None)
    box.setIcon(QMessageBox.Icon.Information)
    box.setWindowTitle(title)
    box.setText(text)
    _exec_message_box(box)


def crit_box(parent, title: str, text: str) -> None:
    box = QMessageBox(parent if isinstance(parent, QWidget) else None)
    box.setIcon(QMessageBox.Icon.Critical)
    box.setWindowTitle(title)
    box.setText(text)
    _exec_message_box(box)


def _mono_menu_color() -> QColor:
    app = QApplication.instance()
    if app is not None:
        win_color = app.palette().color(QPalette.ColorRole.Window)
        if win_color.isValid():
            return QColor("#0F172A") if win_color.lightness() >= 128 else QColor("#F1F5F9")
    return QColor("#F1F5F9")


def make_mono_menu_icon(kind: str, size: int = 20) -> QIcon:
    pm = QPixmap(size, size)
    pm.fill(Qt.GlobalColor.transparent)
    color = _mono_menu_color()

    painter = QPainter(pm)
    painter.setRenderHint(QPainter.RenderHint.Antialiasing)
    lw = max(1.4, size * 0.08)
    pen = QPen(color, lw)
    pen.setCapStyle(Qt.PenCapStyle.RoundCap)
    pen.setJoinStyle(Qt.PenJoinStyle.RoundJoin)
    painter.setPen(pen)
    painter.setBrush(Qt.BrushStyle.NoBrush)

    m = size * 0.18
    box = QRectF(m, m, size - 2 * m, size - 2 * m)

    if kind == "stop":
        painter.drawEllipse(box)
        sq = size * 0.24
        painter.fillRect(QRectF((size - sq) / 2.0, (size - sq) / 2.0, sq, sq), color)
    elif kind == "start":
        tri = QPainterPath()
        x1 = size * 0.34
        x2 = size * 0.74
        yc = size * 0.50
        tri.moveTo(x1, size * 0.26)
        tri.lineTo(x2, yc)
        tri.lineTo(x1, size * 0.74)
        tri.closeSubpath()
        painter.fillPath(tri, color)
    elif kind == "logs":
        doc = QRectF(size * 0.24, size * 0.16, size * 0.52, size * 0.68)
        painter.drawRoundedRect(doc, 2.0, 2.0)
        for y_frac in (0.38, 0.54, 0.70):
            y = size * y_frac
            painter.drawLine(QPointF(size * 0.34, y), QPointF(size * 0.66, y))
    elif kind == "monitor":
        painter.drawRoundedRect(box, 2.0, 2.0)
        pulse = QPainterPath()
        pulse.moveTo(size * 0.24, size * 0.54)
        pulse.lineTo(size * 0.38, size * 0.54)
        pulse.lineTo(size * 0.46, size * 0.34)
        pulse.lineTo(size * 0.56, size * 0.68)
        pulse.lineTo(size * 0.64, size * 0.50)
        pulse.lineTo(size * 0.76, size * 0.50)
        painter.drawPath(pulse)
    elif kind == "models":
        for dy, dx in ((-size * 0.11, 0.0), (size * 0.11, 0.0)):
            c = box.center() + QPointF(dx, dy)
            w = size * 0.58
            h = size * 0.24
            rh = QRectF(c.x() - w / 2.0, c.y() - h / 2.0, w, h)
            painter.drawRoundedRect(rh, 2.0, 2.0)
    elif kind == "engine":
        painter.drawRoundedRect(QRectF(size * 0.14, size * 0.22, size * 0.72, size * 0.56), 2.5, 2.5)
        prompt = QPainterPath()
        prompt.moveTo(size * 0.28, size * 0.40)
        prompt.lineTo(size * 0.40, size * 0.50)
        prompt.lineTo(size * 0.28, size * 0.60)
        painter.drawPath(prompt)
        painter.drawLine(QPointF(size * 0.48, size * 0.60), QPointF(size * 0.66, size * 0.60))
    elif kind == "settings":
        c = box.center()
        r_outer = size * 0.26
        r_inner = size * 0.10
        painter.drawEllipse(c, r_outer, r_outer)
        painter.drawEllipse(c, r_inner, r_inner)
        for deg in range(0, 360, 60):
            rad = math.radians(deg)
            p1 = c + QPointF(r_outer * math.cos(rad), r_outer * math.sin(rad))
            p2 = c + QPointF((r_outer + size * 0.09) * math.cos(rad), (r_outer + size * 0.09) * math.sin(rad))
            painter.drawLine(p1, p2)
    elif kind == "about":
        painter.drawEllipse(box)
        painter.fillRect(QRectF(size * 0.46, size * 0.30, size * 0.08, size * 0.08), color)
        painter.drawLine(QPointF(size * 0.50, size * 0.45), QPointF(size * 0.50, size * 0.70))
    elif kind == "bolt":
        bolt = QPainterPath()
        bolt.moveTo(size * 0.55, size * 0.12)
        bolt.lineTo(size * 0.28, size * 0.56)
        bolt.lineTo(size * 0.46, size * 0.56)
        bolt.lineTo(size * 0.40, size * 0.88)
        bolt.lineTo(size * 0.72, size * 0.44)
        bolt.lineTo(size * 0.54, size * 0.44)
        bolt.closeSubpath()
        painter.fillPath(bolt, color)
    elif kind == "wand":
        painter.drawLine(QPointF(size * 0.24, size * 0.78), QPointF(size * 0.60, size * 0.40))
        sc = QPointF(size * 0.70, size * 0.28)
        r = size * 0.12
        for deg in (0, 45, 90, 135):
            rad = math.radians(deg)
            painter.drawLine(sc - QPointF(r * math.cos(rad), r * math.sin(rad)),
                             sc + QPointF(r * math.cos(rad), r * math.sin(rad)))
    elif kind == "quit":
        door = QRectF(size * 0.22, size * 0.20, size * 0.42, size * 0.60)
        painter.drawRoundedRect(door, 2.0, 2.0)
        y_mid = size * 0.50
        painter.drawLine(QPointF(size * 0.46, y_mid), QPointF(size * 0.80, y_mid))
        painter.drawLine(QPointF(size * 0.68, size * 0.38), QPointF(size * 0.80, y_mid))
        painter.drawLine(QPointF(size * 0.68, size * 0.62), QPointF(size * 0.80, y_mid))
    else:
        painter.drawEllipse(box)

    painter.end()
    return QIcon(pm)


def make_tray_badge_icon(
    active: bool,
    icon_theme: str = "color",
    spinning: bool = False,
    spin_step: int = 0,
    progress_pct: int = 0,
    size: int = 64,
) -> QIcon:
    pm = QPixmap(size, size)
    pm.fill(Qt.GlobalColor.transparent)
    svg_str = build_svg_icon(
        icon_theme,
        active=active,
        spinning=spinning,
        spin_step=spin_step,
        progress_pct=progress_pct,
    )
    pm.loadFromData(QByteArray(svg_str.encode("utf-8")))
    return QIcon(pm)


def _process_group_pids(pgid: int) -> list[int]:
    if pgid <= 0:
        return []

    my_pid = os.getpid()
    pids: list[int] = []
    try:
        proc_entries = list(Path("/proc").iterdir())
    except OSError:
        return []

    for entry in proc_entries:
        pid_str = entry.name
        if not pid_str.isdigit():
            continue
        pid = int(pid_str)
        if pid == my_pid:
            continue
        try:
            if os.getpgid(pid) == pgid:
                pids.append(pid)
        except (ProcessLookupError, PermissionError, OSError):
            continue

    return sorted(pids)


def _pid_is_alive(pid: int) -> bool:
    if pid <= 0:
        return False
    try:
        stat = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8", errors="ignore")
        state = stat.rsplit(") ", 1)[1].split()[0]
        if state == "Z":
            return False
    except OSError:
        pass
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    except OSError:
        return False
    return True


def _command_argument_tokens(argv: list[str]) -> tuple[set[str], set[str]]:
    flags: set[str] = set()
    values: set[str] = set()
    for arg in argv[1:]:
        if arg.startswith("--") and "=" in arg:
            flag, value = arg.split("=", 1)
            flags.add(flag)
            if value:
                values.add(os.path.basename(value.rstrip("/")))
        elif arg.startswith("-") and len(arg) > 1:
            flags.add(arg)
        else:
            values.add(os.path.basename(arg.rstrip("/")))
    return flags, values


def _command_args_compatible(target_argv: list[str], proc_argv: list[str]) -> bool:
    if len(target_argv) <= 1:
        return True

    target_flags, target_values = _command_argument_tokens(target_argv)
    proc_flags, proc_values = _command_argument_tokens(proc_argv)
    return target_flags <= proc_flags and target_values <= proc_values


_ABSOLUTE_PATH_RE = re.compile(r"/[^\s'\"`]+")
_GENERIC_EXE_NAMES = {
    "bash", "dash", "env", "fish", "nohup", "pkexec", "python", "python3",
    "setsid", "sh", "sudo", "zsh",
}


def _command_path_values(argv: list[str], embedded: bool = True) -> set[str]:
    values: set[str] = set()
    for arg in argv:
        raw = arg.split("=", 1)[1] if arg.startswith("-") and "=" in arg else arg
        if not raw or raw.startswith("-"):
            continue
        if "://" in raw:
            continue
        if "/" in raw:
            values.add(raw)
        if embedded:
            values.update(match.rstrip(",;:") for match in _ABSOLUTE_PATH_RE.findall(raw))
    return {value for value in values if value}


def _identity_path(value: str, base: str) -> str:
    value = (value or "").strip().rstrip(",;:")
    if not value:
        return ""
    if not os.path.isabs(value):
        value = os.path.join(base, value)
    try:
        return os.path.realpath(value)
    except OSError:
        return os.path.abspath(value)


def _is_server_command(argv: list[str]) -> bool:
    joined = " ".join(argv).lower()
    if "serve.server" in joined or "--serve" in joined:
        return True
    if re.search(r"(?:^|[\s/])serve(?:$|[\s])", joined):
        return True
    return ("--config" in joined or "--model" in joined) and "basalt" in joined


def _command_identity(command: str) -> dict | None:
    command = (command or "").strip()
    if not command:
        return None
    try:
        target_argv = shlex.split(command)
    except ValueError:
        target_argv = command.split()
    if not target_argv:
        return None

    exe = target_argv[0]
    if os.path.isabs(exe) or "/" in exe:
        exe_path = _identity_path(exe, os.getcwd())
    else:
        found = shutil.which(exe)
        exe_path = _identity_path(found, os.getcwd()) if found else exe

    resolved_paths: set[str] = set()
    relative_names: set[str] = set()
    for value in _command_path_values(target_argv):
        resolved = _identity_path(value, os.getcwd())
        if resolved:
            resolved_paths.add(resolved)
        if value and not os.path.isabs(value):
            name = os.path.basename(value.rstrip("/"))
            if name and name not in _GENERIC_EXE_NAMES:
                relative_names.add(name)
    if exe_path and os.path.isabs(exe_path):
        resolved_paths.add(exe_path)

    key_paths = set(resolved_paths)
    if exe_path in key_paths and len(key_paths) > 1:
        key_paths.discard(exe_path)
    has_distinctive_paths = bool(resolved_paths - {exe_path}) if exe_path else bool(resolved_paths)

    install_root = ""
    bin_dir = os.path.dirname(exe_path) if exe_path and os.path.isabs(exe_path) else ""
    if os.path.basename(bin_dir) == "bin":
        candidate = os.path.dirname(bin_dir)
        if candidate and os.path.isdir(candidate):
            install_root = os.path.realpath(candidate)

    return {
        "command": command,
        "argv": target_argv,
        "norm": shlex.join(target_argv),
        "exe_path": exe_path,
        "base": os.path.basename(exe_path.rstrip("/")) if exe_path else "",
        "paths": key_paths,
        "relative_names": relative_names,
        "has_distinctive_paths": has_distinctive_paths,
        "install_root": install_root,
        "server_like": _is_server_command(target_argv),
        "allow_root": any(
            os.path.basename(tok) in {"sudo", "doas", "pkexec"}
            for tok in target_argv[:2]
        ),
    }


def _pid_uid(entry: Path) -> int | None:
    try:
        status = (entry / "status").read_text(encoding="utf-8", errors="ignore")
    except OSError:
        return None
    for line in status.splitlines():
        if line.startswith("Uid:"):
            parts = line.split()
            if len(parts) > 1:
                try:
                    return int(parts[1])
                except ValueError:
                    return None
    return None


def _process_paths(entry: Path, argv: list[str]) -> tuple[set[str], str, str]:
    try:
        cwd = os.readlink(entry / "cwd")
    except OSError:
        cwd = ""
    base = cwd or os.getcwd()
    paths: set[str] = set()
    for value in _command_path_values(argv, embedded=False):
        resolved = _identity_path(value, base)
        if resolved:
            paths.add(resolved)
    try:
        exe_path = os.readlink(entry / "exe")
    except OSError:
        exe_path = ""
    if exe_path:
        paths.add(exe_path)
    return paths, exe_path, cwd


def _command_process_pids(command: str) -> list[int]:
    identity = _command_identity(command)
    if identity is None:
        return []

    my_pid = os.getpid()
    my_uid = os.geteuid()
    pids: set[int] = set()
    try:
        proc_entries = list(Path("/proc").iterdir())
    except OSError:
        return []

    for entry in proc_entries:
        pid_str = entry.name
        if not pid_str.isdigit():
            continue

        pid = int(pid_str)
        if pid == my_pid:
            continue

        uid = _pid_uid(entry)
        if my_uid != 0 and not identity["allow_root"] and uid is not None and uid != my_uid:
            continue

        try:
            raw_cmdline = (entry / "cmdline").read_bytes()
        except OSError:
            continue

        argv = [
            chunk.decode("utf-8", errors="ignore")
            for chunk in raw_cmdline.split(b"\x00")
            if chunk
        ]
        if not argv:
            continue

        proc_raw = " ".join(argv)
        if shlex.join(argv) == identity["norm"] or identity["command"] == proc_raw:
            pids.add(pid)
            continue

        proc_server = _is_server_command(argv)
        proc_paths, exe_path, cwd = _process_paths(entry, argv)
        proc_names = {
            os.path.basename(path.rstrip("/"))
            for path in proc_paths
            if os.path.basename(path.rstrip("/")) not in _GENERIC_EXE_NAMES
        }

        path_match = bool(identity["paths"] & proc_paths)
        name_match = bool(identity["relative_names"] & proc_names)
        root_match = bool(
            identity["install_root"]
            and cwd
            and os.path.realpath(cwd) == identity["install_root"]
        )

        if identity["server_like"] and proc_server:
            if path_match or name_match:
                pids.add(pid)
                continue
            if root_match and not identity["has_distinctive_paths"]:
                pids.add(pid)
                continue
            if not identity["paths"] and identity["base"]:
                if identity["base"] in proc_names or identity["base"] == os.path.basename(exe_path):
                    pids.add(pid)
                    continue

        if identity["exe_path"] and exe_path and exe_path == identity["exe_path"]:
            if identity["server_like"]:
                if proc_server and (not identity["paths"] or path_match):
                    pids.add(pid)
                    continue
            elif _command_args_compatible(identity["argv"], argv):
                pids.add(pid)
                continue

    pids.discard(my_pid)
    return sorted(pids)


def _process_tree_pids(root_pids: set[int]) -> list[int]:
    if not root_pids:
        return []

    my_pid = os.getpid()
    parents: dict[int, int] = {}
    try:
        proc_entries = list(Path("/proc").iterdir())
    except OSError:
        return sorted(root_pids)

    for entry in proc_entries:
        pid_str = entry.name
        if not pid_str.isdigit():
            continue
        pid = int(pid_str)
        try:
            stat = (entry / "stat").read_text(encoding="utf-8", errors="ignore")
            ppid = int(stat.rsplit(") ", 1)[1].split()[1])
        except (OSError, ValueError, IndexError):
            continue
        parents[pid] = ppid

    result = {pid for pid in root_pids if pid != my_pid}
    changed = True
    while changed:
        changed = False
        for pid, ppid in parents.items():
            if ppid in result and pid not in result and pid != my_pid:
                result.add(pid)
                changed = True
    return sorted(result)


def _log_component(name: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9_.-]+", "_", name).strip("._-")
    return cleaned or "command"


def command_log_path(cfg: dict) -> Path:
    service = _log_component(str(cfg.get("service") or DEFAULT_SERVICE))
    command = str(cfg.get("launch_command") or "").strip()
    digest = hashlib.sha256(command.encode("utf-8", errors="ignore")).hexdigest()[:12] if command else "default"
    return Path(f"/tmp/basalt-manager-command-{os.getuid()}-{service}-{digest}.log")


def _rotate_command_log(path: Path, max_bytes: int = 5 * 1024 * 1024, keep_bytes: int = 2 * 1024 * 1024) -> None:
    try:
        if not path.is_file():
            path.touch()
            return
        size = path.stat().st_size
        if size <= max_bytes:
            return
        with open(path, "rb") as src:
            src.seek(max(0, size - keep_bytes))
            tail = src.read()
        path.write_bytes(tail)
    except OSError:
        pass


def _launch_command_api_key(cfg: dict) -> str:
    command = str(cfg.get("launch_command") or "").strip()
    if not command:
        return ""
    try:
        argv = shlex.split(command)
    except ValueError:
        argv = command.split()

    for index, arg in enumerate(argv):
        if arg == "--api-key" and index + 1 < len(argv):
            return argv[index + 1]
        if arg.startswith("--api-key="):
            return arg.split("=", 1)[1]

        key_file = ""
        if arg == "--api-key-file" and index + 1 < len(argv):
            key_file = argv[index + 1]
        elif arg.startswith("--api-key-file="):
            key_file = arg.split("=", 1)[1]
        if key_file:
            try:
                lines = Path(os.path.expanduser(key_file)).read_text(encoding="utf-8", errors="ignore").splitlines()
            except OSError:
                return ""
            return next((line.strip() for line in lines if line.strip()), "")
    return ""


def _argv_option(argv: list[str], name: str) -> str:
    for index, arg in enumerate(argv):
        if arg == name and index + 1 < len(argv):
            return argv[index + 1]
        prefix = f"{name}="
        if arg.startswith(prefix):
            return arg[len(prefix):]
    return ""


def _parse_execstart_argv(text: str) -> list[str]:
    entries: list[str] = []
    current = ""
    for line in text.splitlines():
        stripped = line.strip()
        if current:
            current = f"{current} {stripped}".strip()
        elif stripped.startswith("ExecStart="):
            current = stripped[len("ExecStart="):].strip()
        else:
            continue
        if current.endswith("\\"):
            current = current[:-1].rstrip()
            continue
        if current:
            entries.append(current)
            current = ""
    if not entries:
        return []
    raw = entries[0]
    while raw and raw[0] in "-@+!":
        raw = raw[1:].lstrip()
    try:
        return shlex.split(raw)
    except ValueError:
        return raw.split()


def _systemd_service_argv(service: str, sudo_fn=None) -> tuple[list[str], Path | None]:
    res = _query_systemd(sudo_fn, ["cat", service])
    argv = _parse_execstart_argv(res.stdout) if res is not None and res.returncode == 0 else []

    work_dir: Path | None = None
    try:
        shown = _query_systemd(sudo_fn, ["show", service, "-p", "WorkingDirectory", "--value"])
        if shown is not None and shown.returncode == 0:
            raw_dir = (shown.stdout or "").strip()
            if raw_dir and raw_dir != "[not set]":
                work_dir = Path(os.path.expanduser(raw_dir))
    except Exception:
        pass
    return argv, work_dir


def _service_argv_and_dir(cfg: dict, sudo_fn=None) -> tuple[list[str], Path | None]:
    if str(cfg.get("launch_mode", "daemon")) == "command":
        command = str(cfg.get("launch_command") or "").strip()
        try:
            argv = shlex.split(command)
        except ValueError:
            argv = command.split()
        work_dir = Path.cwd()
        if argv:
            exe = Path(os.path.expanduser(argv[0]))
            if exe.is_absolute() and exe.parent.name == "bin" and exe.parent.parent.is_dir():
                work_dir = exe.parent.parent
        return argv, work_dir
    return _systemd_service_argv(str(cfg.get("service") or DEFAULT_SERVICE), sudo_fn)


def _find_basalt_config_path(cfg: dict, argv: list[str], work_dir: Path | None) -> Path | None:
    service = str(cfg.get("service") or DEFAULT_SERVICE)
    configured = str(cfg.get("basalt_config") or "").strip()
    if configured:
        explicit = Path(os.path.expanduser(configured))
        if explicit.is_file():
            return explicit
    raw_config = _argv_option(argv, "--config")
    candidates: list[Path] = []

    if raw_config:
        expanded = Path(os.path.expanduser(raw_config))
        if expanded.is_absolute():
            candidates.append(expanded)
        else:
            bases: list[Path] = []
            if work_dir is not None:
                bases.append(work_dir)
            bases.append(Path.cwd())
            if argv:
                exe = Path(os.path.expanduser(argv[0]))
                if exe.is_absolute():
                    bases.extend([exe.parent, exe.parent.parent])
            candidates.extend(base / expanded for base in bases)
    else:
        roots: list[Path] = []
        if work_dir is not None:
            roots.append(work_dir)
        if argv:
            exe = Path(os.path.expanduser(argv[0]))
            if exe.is_absolute():
                roots.extend([exe.parent.parent, exe.parent])
        roots.extend([
            ENGINE_HOME_DIR,
            Path(f"/opt/{service}"),
            *LEGACY_ENGINE_DIRS,
            ENGINE_DEFAULT_DIR,
            Path.home() / ".config" / service,
            Path.home() / ".config" / "basalt",
        ])
        for root in roots:
            candidates.extend([
                root / "config" / "basalt_config.json",
                root / "basalt_config.json",
                root / "config.json",
            ])

    seen: set[str] = set()
    for candidate in candidates:
        try:
            key = str(candidate)
            if key in seen:
                continue
            seen.add(key)
            if candidate.is_file():
                return candidate
        except OSError:
            continue
    return None


def _read_basalt_config_file(path: Path | None) -> dict:
    if path is None:
        return {}
    try:
        data = json.loads(path.read_text(encoding="utf-8", errors="ignore"))
    except (OSError, ValueError):
        return {}
    return data if isinstance(data, dict) else {}


def _resolve_basalt_config(cfg: dict, sudo_fn=None) -> tuple[dict, Path | None]:
    argv, work_dir = _service_argv_and_dir(cfg, sudo_fn)
    path = _find_basalt_config_path(cfg, argv, work_dir)
    return _read_basalt_config_file(path), path


def resolve_monitor_url(cfg: dict, sudo_fn=None) -> str:
    fallback = str(cfg.get("monitor_url") or DEFAULT_MONITOR_URL).strip() or DEFAULT_MONITOR_URL
    argv, work_dir = _service_argv_and_dir(cfg, sudo_fn)
    path = _find_basalt_config_path(cfg, argv, work_dir)
    data = _read_basalt_config_file(path)
    server = data.get("server") if isinstance(data.get("server"), dict) else {}

    raw_port = _argv_option(argv, "--port") or str(server.get("port") or data.get("port") or "").strip()
    raw_host = _argv_option(argv, "--host") or str(server.get("host") or data.get("host") or "").strip()
    try:
        port = int(str(raw_port).strip())
    except (TypeError, ValueError):
        return fallback
    if not 0 < port < 65536:
        return fallback

    host = raw_host
    if not host or host in ("0.0.0.0", "*", "::", "[::]"):
        host = "127.0.0.1"
    if ":" in host and not host.startswith("["):
        host = f"[{host}]"
    return f"http://{host}:{port}"


def resolve_api_key(cfg: dict, sudo_fn=None) -> str:
    key = _launch_command_api_key(cfg)
    if key:
        return key

    argv, work_dir = _service_argv_and_dir(cfg, sudo_fn)
    key = _argv_option(argv, "--api-key")
    if key:
        return key
    key_file = _argv_option(argv, "--api-key-file")
    if not key_file:
        return ""

    path = Path(os.path.expanduser(key_file))
    if not path.is_absolute() and work_dir is not None:
        path = work_dir / path
    try:
        lines = path.read_text(encoding="utf-8", errors="ignore").splitlines()
    except OSError:
        return ""
    return next((line.strip() for line in lines if line.strip()), "")


def _basalt_config_model_ids(cfg: dict, sudo_fn=None) -> dict[str, str]:
    data, _ = _resolve_basalt_config(cfg, sudo_fn)
    mapping: dict[str, str] = {}
    models = data.get("models")
    if not isinstance(models, list):
        return mapping
    for entry in models:
        if not isinstance(entry, dict):
            continue
        model_path = str(entry.get("model") or "").strip()
        if not model_path:
            continue
        name = os.path.basename(model_path.replace("\\", "/").rstrip("/"))
        if name:
            mapping[name] = str(entry.get("alias") or name)
    return mapping


def _command_output_log_path(cfg: dict) -> Path | None:
    preferred = command_log_path(cfg)
    candidates: list[Path] = []
    if preferred.is_file():
        candidates.append(preferred)

    command = str(cfg.get("launch_command") or "").strip()
    if command:
        seen = set(candidates)
        for pid in _command_process_pids(command):
            for fd in ("1", "2"):
                try:
                    target = os.readlink(f"/proc/{pid}/fd/{fd}")
                except OSError:
                    continue
                if not target.startswith("/") or target.startswith("/dev/"):
                    continue
                path = Path(target)
                if path in seen:
                    continue
                try:
                    if not path.is_file():
                        continue
                except OSError:
                    continue
                seen.add(path)
                candidates.append(path)

    if not candidates:
        return None

    def sort_key(path: Path) -> tuple[int, int]:
        try:
            stat = path.stat()
            return int(stat.st_mtime), int(stat.st_size)
        except OSError:
            return 0, 0

    return sorted(
        candidates,
        key=lambda path: (sort_key(path), path == preferred),
        reverse=True,
    )[0]


BENCH_HISTORY_LIMIT = 50
BENCH_PRESET_IDS = ("quick", "full", "community", "probe", "hardware")
_BENCH_SUBMITTER_RE = re.compile(r"\S{1,40}")


def _shlex_args(text: str) -> list[str]:
    """Parse a user parameter string into argv (quotes/spaces as in a shell)."""
    try:
        return shlex.split(text)
    except ValueError:
        return text.split()


def _bench_bin_dir(cfg: dict, sudo_fn=None) -> Path | None:
    """Directory next to the engine binary: basalt-bench and basalt-probe live there too."""
    if str(cfg.get("launch_mode", "daemon")) == "command":
        command = str(cfg.get("launch_command") or "").strip()
        if command:
            try:
                argv = shlex.split(command)
            except ValueError:
                argv = command.split()
            if argv:
                p = Path(argv[0]).expanduser()
                if p.parent != Path(""):
                    return p.parent
    exec_path, _work = _resolve_engine_target(str(cfg.get("service") or DEFAULT_SERVICE), sudo_fn)
    if exec_path is not None:
        return exec_path.parent
    return None


def resolve_engine_bin(cfg: dict) -> Path | None:
    """Path to the engine binary (`basalt`) for the keys help: install directory, launch command argv, standard locations."""
    dirs: list[Path] = []
    eng_dir = str(cfg.get("engine_dir") or "").strip()
    if eng_dir:
        dirs.append(Path(eng_dir).expanduser() / "bin")
    command = str(cfg.get("launch_command") or "").strip()
    if command:
        try:
            argv = shlex.split(command)
        except ValueError:
            argv = command.split()
        if argv:
            p = Path(argv[0]).expanduser()
            if p.parent != Path(""):
                dirs.append(p.parent)
    dirs.append(ENGINE_DEFAULT_DIR / "bin")
    dirs.append(Path("/opt/Basalt/bin"))
    dirs.append(ENGINE_HOME_DIR / "bin")
    dirs.append(Path(f"/opt/{cfg.get('service') or DEFAULT_SERVICE}/bin"))
    for cand in dirs:
        target = cand / "basalt"
        if target.is_file() and os.access(target, os.X_OK):
            return target
    return None


def resolve_bench_tools(cfg: dict, sudo_fn=None) -> dict:
    """Where the engine utilities live and whether the fixtures are intact. Fixtures are searched in data/bench of the install directory."""
    dirs: list[Path] = []
    d = _bench_bin_dir(cfg, sudo_fn)
    if d is not None:
        dirs.append(d)
    dirs.append(Path("/opt/basalt/bin"))
    dirs.append(Path("/opt/Basalt/bin"))
    dirs.append(ENGINE_HOME_DIR / "bin")
    dirs.append(Path(f"/opt/{cfg.get('service') or DEFAULT_SERVICE}") / "bin")
    bench: Path | None = None
    probe: Path | None = None
    for cand in dirs:
        if bench is None:
            c = cand / "basalt-bench"
            if c.is_file() and os.access(c, os.X_OK):
                bench = c
        if probe is None:
            c = cand / "basalt-probe"
            if c.is_file() and os.access(c, os.X_OK):
                probe = c
        if bench is not None and probe is not None:
            break
    fixture_names = ("conv.ids", "struct.ids", "prose.ids")
    fixture_dirs = [Path("/opt/basalt/data/bench"), Path("/opt/Basalt/data/bench"), ENGINE_HOME_DIR / "data" / "bench"]
    fixtures = next(
        (d for d in fixture_dirs if all((d / n).is_file() for n in fixture_names)),
        fixture_dirs[0],
    )
    return {
        "bench": bench,
        "probe": probe,
        "fixtures": fixtures,
        "fixtures_ok": all((fixtures / n).is_file() for n in fixture_names),
    }


def bench_presets(tools: dict, t: dict) -> list[dict]:
    """Five run modes: label, description, typical duration, utility availability."""
    defs = (
        ("quick", "bench", ["-p", "16384", "-t", "conv,struct,prose", "-o", "json"], (3, 10), True, True),
        ("full", "bench", ["-p", "16384,32768,65536", "-t", "conv,struct,prose", "-o", "json", "-r", "2"], (10, 25), True, True),
        ("community", "bench", ["--community"], (5, 20), True, True),
        ("probe", "probe", [], (3, 8), True, True),
        ("hardware", "bench", ["--hardware"], (1, 2), False, False),
    )
    out: list[dict] = []
    for pid, binary, extra, mins, needs_engine, needs_model in defs:
        out.append(
            {
                "id": pid,
                "binary": binary,
                "args": list(extra),
                "mins": mins,
                "needs_engine": needs_engine,
                "needs_model": needs_model,
                "label": tr(_BENCH_PRESET_EN[pid][0]),
                "desc": tr(_BENCH_PRESET_EN[pid][1]),
                "available": tools.get(binary) is not None,
            }
        )
    return out


def build_bench_command(
    preset: dict,
    tools: dict,
    model_path: Path | None,
    submitter: str = "",
    community_dir: Path | None = None,
    logs_dir: Path | None = None,
    manual_args: list[str] | None = None,
) -> tuple[list[str] | None, str]:
    """Run argv and the pre-check error key (empty when everything is fine).
        
        manual_args — arguments from the user's editable field; when given, they replace the preset's
        standard arguments (except community, where the utility allows only --community/--submitter/--community-dir)."""
    binary = preset.get("binary") or "bench"
    bin_path = tools.get(binary)
    if bin_path is None:
        return None, "bench_no_tool"
    if preset.get("needs_model") and (model_path is None or not Path(model_path).is_file()):
        return None, "bench_no_model"
    if preset.get("needs_engine") and not tools.get("fixtures_ok"):
        return None, "bench_no_fixtures"

    argv: list[str] = [str(bin_path)]
    if preset["id"] == "community":
        name = submitter.strip()
        if not _BENCH_SUBMITTER_RE.fullmatch(name):
            return None, "bench_submitter_bad"
        argv += ["--community", "--submitter", name]
        if community_dir is not None:
            argv += ["--community-dir", str(community_dir)]
    elif manual_args is not None:
        argv += list(manual_args)
    else:
        argv += list(preset.get("args") or [])

    if preset.get("needs_model"):
        argv += ["--model", str(model_path)]
    if preset.get("needs_engine"):
        if community_dir is not None and preset["id"] != "community" and tools.get("fixtures"):
            argv += ["--fixtures", str(tools["fixtures"])]
        if logs_dir is not None:
            argv += ["--logs", str(logs_dir)]
    return argv, ""


def parse_bench_result(pid: str, text: str) -> dict:
    """Tolerant: take the first JSON from the output; --hardware/probe return text as is."""
    data = _first_json(text)
    return {"preset": pid, "json": data, "text": text or ""}


def _first_json(text: str):
    start = text.find("{")
    if start < 0:
        return None
    try:
        obj, _end = json.JSONDecoder().raw_decode(text[start:])
        return obj
    except ValueError:
        return None


def bench_headline(t: dict, data) -> list[tuple[str, str]]:
    """Readable numbers from the JSON: any fields with 'tps/tokens/accept/draft' (the utility schema may change)."""
    found: list[tuple[str, str]] = []

    def walk(node) -> None:
        if isinstance(node, dict):
            for k, v in node.items():
                if isinstance(v, bool):
                    continue
                key = str(k).lower()
                if isinstance(v, (int, float)) and any(
                    w in key for w in ("tps", "tokens_per", "accept", "draft_len", "draft")
                ):
                    found.append((str(k), _bench_num(v)))
                elif isinstance(v, (dict, list)):
                    walk(v)
        elif isinstance(node, list):
            for it in node[:30]:
                walk(it)

    walk(data)
    seen: set[str] = set()
    uniq: list[tuple[str, str]] = []
    for k, v in found:
        if k in seen:
            continue
        seen.add(k)
        uniq.append((k, v))
    return uniq[:8]


def _bench_num(v) -> str:
    try:
        f = float(v)
    except (TypeError, ValueError):
        return str(v)
    if abs(f) >= 1000 or f != int(f):
        return f"{f:,.2f}".replace(",", " ")
    return str(int(f))


def format_bench_elapsed(seconds: int) -> str:
    m, s = divmod(max(0, int(seconds)), 60)
    if m >= 60:
        h, m = divmod(m, 60)
        return f"{h}:{m:02d}:{s:02d}"
    return f"{m}:{s:02d}"


def load_bench_history() -> dict:
    try:
        raw = json.loads(BENCH_HISTORY_PATH.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    return raw if isinstance(raw, dict) else {}


def record_bench_run(model_name: str, rec: dict) -> None:
    name = str(model_name or "")
    if not name:
        return
    hist = load_bench_history()
    rows = hist.get(name) if isinstance(hist.get(name), list) else []
    rows.insert(0, rec)
    hist[name] = rows[:BENCH_HISTORY_LIMIT]
    try:
        BENCH_HISTORY_PATH.parent.mkdir(parents=True, exist_ok=True)
        BENCH_HISTORY_PATH.write_text(json.dumps(hist, ensure_ascii=False, indent=2), encoding="utf-8")
    except OSError:
        pass


def bench_last_estimate(model_name: str, preset_id: str) -> int | None:
    """Actual duration of the last successful run of this preset (seconds) — for an honest estimate."""
    for rec in load_bench_history().get(str(model_name), []) or []:
        if rec.get("preset") == preset_id and rec.get("ok"):
            dur = rec.get("dur")
            if isinstance(dur, (int, float)) and dur > 0:
                return int(dur)
    return None


def delete_bench_run(model_name: str, run_dir: str) -> None:
    """Remove the record from the history and delete the run folder (only inside CONFIG_DIR/bench — otherwise do not touch)."""
    name = str(model_name or "")
    run_dir_s = str(run_dir or "")
    hist = load_bench_history()
    rows = hist.get(name) if isinstance(hist.get(name), list) else []
    if run_dir_s:
        rows = [r for r in rows if str(r.get("run_dir") or "") != run_dir_s]
    if rows:
        hist[name] = rows
    else:
        hist.pop(name, None)
    try:
        BENCH_HISTORY_PATH.parent.mkdir(parents=True, exist_ok=True)
        BENCH_HISTORY_PATH.write_text(json.dumps(hist, ensure_ascii=False, indent=2), encoding="utf-8")
    except OSError:
        pass
    if run_dir_s:
        try:
            target = Path(run_dir_s).resolve()
            bench_root = (CONFIG_DIR / "bench").resolve()
            if target.is_dir() and bench_root in target.parents:
                shutil.rmtree(target, ignore_errors=True)
        except OSError:
            pass


class BenchWorker(CancellableWorker):
    """One engine utility run outside the UI thread: live log from stderr, result to a file, cancel kills the whole group."""

    line = pyqtSignal(str)
    done = pyqtSignal(dict)

    def __init__(self, argv: list[str], run_dir: Path):
        super().__init__()
        self.argv = argv
        self.run_dir = run_dir
        self._proc: subprocess.Popen | None = None

    def cancel(self) -> None:
        self._cancelled = True
        proc = self._proc
        if proc is not None and proc.poll() is None:
            try:
                os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
            except OSError:
                pass

    def _kill_hard(self, proc: subprocess.Popen) -> None:
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
            except OSError:
                pass

    def run(self) -> None:
        out_path = self.run_dir / "result.txt"
        code = -1
        try:
            with open(out_path, "wb") as fout:
                try:
                    proc = subprocess.Popen(
                        self.argv, stdout=fout, stderr=subprocess.PIPE,
                        cwd=str(self.run_dir), start_new_session=True,
                    )
                except (OSError, ValueError) as exc:
                    self.done.emit(
                        {"ok": False, "err": str(exc), "cancelled": False, "code": -1,
                         "text": "", "run_dir": str(self.run_dir)}
                    )
                    return
                self._proc = proc
                assert proc.stderr is not None
                while True:
                    raw = proc.stderr.readline()
                    if not raw:
                        break
                    line = raw.decode("utf-8", errors="replace").rstrip()
                    if line:
                        self.line.emit(line)
                    if self._cancelled:
                        self._kill_hard(proc)
                        break
                self._kill_hard(proc)
                try:
                    proc.stderr.close()
                except OSError:
                    pass
                try:
                    code = proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    code = -9
        except OSError as exc:
            self.done.emit(
                {"ok": False, "err": str(exc), "cancelled": self._cancelled, "code": -1,
                 "text": "", "run_dir": str(self.run_dir)}
            )
            return
        try:
            text = out_path.read_text(encoding="utf-8", errors="replace") if out_path.is_file() else ""
        except OSError:
            text = ""
        self.done.emit(
            {
                "ok": (code == 0) and not self._cancelled,
                "cancelled": self._cancelled,
                "code": code,
                "text": text,
                "run_dir": str(self.run_dir),
            }
        )


class BenchDialog(Retranslatable, QDialog):
    """Benchmark window: mode choice, live log, parsed result, per-model run history."""

    def __init__(self, cfg: dict, t: dict, icon: QIcon, controller, model_row: dict | None, parent=None):
        super().__init__(parent)
        self._init_tr_registry()
        self.cfg = cfg
        self.t = t
        self.controller = controller
        self.row = model_row or {}
        self.model_name = str(self.row.get("name") or "")
        self.model_path = self.row.get("path") if isinstance(self.row.get("path"), Path) else None
        self._reg_title(self, "Benchmark · {model}", model=self.model_name or "—")
        self.setWindowIcon(icon)
        self.setMinimumSize(760, 560)

        self.tools = resolve_bench_tools(cfg, getattr(controller, "_sudo_noninteractive", None))
        self.presets = bench_presets(self.tools, t)
        self._running = False

        root = QVBoxLayout(self)

        head = QLabel(self)
        self._reg_text(head, "Model: {model}", model=self.model_name or "—")
        head.setStyleSheet("font-weight: bold;")
        root.addWidget(head)

        mode_box = QGroupBox("", self)
        self._reg_text(mode_box, "Run mode")
        mode_lay = QVBoxLayout(mode_box)
        self._mode_buttons: dict[str, QRadioButton] = {}
        self._mode_group = QButtonGroup(self)
        default_preset: QRadioButton | None = None
        for preset in self.presets:
            rb = QRadioButton(f"{preset['label']}  ·  {t_est(self.t, preset['mins'])}", mode_box)
            rb.setToolTip(preset["desc"])
            if not preset["available"]:
                rb.setEnabled(False)
                rb.setToolTip(preset["desc"] + "\n" + tr("basalt-bench / basalt-probe not found next to the engine binary."))
            self._mode_group.addButton(rb)
            self._mode_buttons[preset["id"]] = rb
            mode_lay.addWidget(rb)
            if default_preset is None and preset["available"]:
                default_preset = rb
        if default_preset is not None:
            default_preset.setChecked(True)
        self.bench_desc_lbl = QLabel("", self)
        self.bench_desc_lbl.setWordWrap(True)
        self.bench_desc_lbl.setStyleSheet("font-style: italic;")
        mode_lay.addWidget(self.bench_desc_lbl)
        self._mode_group.buttonToggled.connect(self._on_mode_toggled)
        root.addWidget(mode_box)

        self.community_row = QWidget(self)
        crow = QHBoxLayout(self.community_row)
        crow.setContentsMargins(0, 0, 0, 0)
        submitter_lbl = QLabel(self.community_row)
        self._reg_text(submitter_lbl, "Submitter")
        crow.addWidget(submitter_lbl)
        self.submit_edit = QLineEdit(self.community_row)
        self._reg_ph(self.submit_edit, "Your name for the community table")
        self._reg_tip(self.submit_edit, "One word, up to 40 characters. Shown in the public benchmark table.")
        self.submit_edit.textChanged.connect(self._refresh_cmd)
        crow.addWidget(self.submit_edit, 1)
        self.community_row.setVisible(False)
        root.addWidget(self.community_row)

        args_lbl = QLabel(self)
        self._reg_text(args_lbl, "Arguments (editable)")
        root.addWidget(args_lbl)
        self.args_edit = QLineEdit(self)
        self.args_edit.textChanged.connect(self._refresh_cmd)
        root.addWidget(self.args_edit)
        self.cmd_lbl = QLabel("", self)
        self.cmd_lbl.setWordWrap(True)
        self.cmd_lbl.setTextInteractionFlags(Qt.TextInteractionFlag.TextSelectableByMouse)
        self.cmd_lbl.setStyleSheet("font-family: monospace;")
        root.addWidget(self.cmd_lbl)

        self.tabs = QTabWidget(self)
        root.addWidget(self.tabs, 1)

        self.result_view = QTextBrowser(self.tabs)
        self.result_view.setOpenExternalLinks(True)
        self._reg_ph(self.result_view, "The result will appear here after a run.")
        self.tab_results = self.tabs.addTab(self.result_view, tr("Results"))

        hist_widget = QWidget(self.tabs)
        hist_lay = QVBoxLayout(hist_widget)
        hist_lay.setContentsMargins(0, 0, 0, 0)
        self.history_table = QTableWidget(0, 5, hist_widget)
        self.history_table.setHorizontalHeaderLabels(
            [tr("Mode"), tr("Model"), tr("When"), tr("Duration"), tr("Folder")]
        )
        self.history_table.verticalHeader().hide()
        self.history_table.setEditTriggers(QAbstractItemView.EditTrigger.NoEditTriggers)
        self.history_table.setSelectionBehavior(QAbstractItemView.SelectionBehavior.SelectRows)
        self.history_table.setSelectionMode(QAbstractItemView.SelectionMode.SingleSelection)
        self.history_table.setContextMenuPolicy(Qt.ContextMenuPolicy.CustomContextMenu)
        self.history_table.customContextMenuRequested.connect(self._show_history_menu)
        hh = self.history_table.horizontalHeader()
        hh.setSectionResizeMode(QHeaderView.ResizeMode.ResizeToContents)
        hh.setSectionResizeMode(4, QHeaderView.ResizeMode.Stretch)
        install_header_autosize(hh, self.history_table)
        self.history_table.itemSelectionChanged.connect(self._on_history_pick)
        hist_lay.addWidget(self.history_table, 1)
        hist_btn_row = QHBoxLayout()
        self.hist_delete_btn = QPushButton(theme_icon(["edit-delete", "list-remove"], "🗑"), "", hist_widget)
        self._reg_text(self.hist_delete_btn, "Delete")
        self.hist_delete_btn.clicked.connect(self._on_delete_history)
        self.hist_delete_btn.setEnabled(False)
        hist_btn_row.addWidget(self.hist_delete_btn)
        self.hist_export_btn = QPushButton(theme_icon(["document-save", "document-save-as"], "💾"), "", hist_widget)
        self._reg_text(self.hist_export_btn, "Export")
        self.hist_export_btn.clicked.connect(self._on_export_history)
        self.hist_export_btn.setEnabled(False)
        hist_btn_row.addWidget(self.hist_export_btn)
        hist_btn_row.addStretch()
        hist_lay.addLayout(hist_btn_row)
        self.tab_history = self.tabs.addTab(hist_widget, tr("History"))

        self.log_view = QPlainTextEdit(self.tabs)
        self.log_view.setReadOnly(True)
        self.log_view.setMaximumBlockCount(6000)
        mono = QFont("monospace")
        mono.setStyleHint(QFont.StyleHint.Monospace)
        self.log_view.setFont(mono)
        self.tab_log = self.tabs.addTab(self.log_view, tr("Log"))

        action_row = QHBoxLayout()
        self._run_icon = theme_icon(["system-run", "media-playback-start"], "▶")
        self._stop_icon = theme_icon(["process-stop", "dialog-cancel"], "⏹")
        self.run_btn = QPushButton(self._run_icon, "", self)
        self._reg_text(self.run_btn, "Run")
        self.run_btn.clicked.connect(self._on_run_stop)
        action_row.addWidget(self.run_btn)
        self.elapsed_lbl = QLabel("", self)
        action_row.addWidget(self.elapsed_lbl)
        action_row.addStretch()
        self.export_btn = QPushButton(theme_icon(["document-save", "document-save-as"], "💾"), "", self)
        self._reg_text(self.export_btn, "Export")
        self.export_btn.clicked.connect(self._on_export)
        self.export_btn.setEnabled(False)
        action_row.addWidget(self.export_btn)
        root.addLayout(action_row)
        self._elapsed_timer = QTimer(self)
        self._elapsed_timer.setInterval(1000)
        self._elapsed_timer.timeout.connect(self._tick)

        self._last_result: dict | None = None
        self._prefill_args()
        self._refresh_desc()
        self._load_history()
        if not any(p["available"] for p in self.presets):
            self.run_btn.setEnabled(False)
            self.run_btn.setToolTip(tr("basalt-bench / basalt-probe not found next to the engine binary."))
        live = self.controller.active_bench() if hasattr(self.controller, "active_bench") else None
        if live is not None and live.get("model_name") == self.model_name:
            self._adopt_live(live)

    def _current_preset(self) -> dict | None:
        for pid, rb in self._mode_buttons.items():
            if rb.isChecked():
                for p in self.presets:
                    if p["id"] == pid:
                        return p
        return None

    def _on_mode_toggled(self, *_a) -> None:
        self._prefill_args()
        self._refresh_desc()

    def _prefill_args(self) -> None:
        """The parameters field is prefilled with the preset's standard arguments; for community it is inactive."""
        preset = self._current_preset()
        if preset is None:
            return
        self.args_edit.blockSignals(True)
        self.args_edit.setText(" ".join(preset.get("args") or []))
        self.args_edit.setEnabled(preset["id"] != "community" and not self._running)
        self.args_edit.blockSignals(False)

    def _refresh_desc(self) -> None:
        preset = self._current_preset()
        if preset is None:
            self.community_row.setVisible(False)
            self.cmd_lbl.setText("")
            return
        est = bench_last_estimate(self.model_name, preset["id"])
        base = preset["desc"] + " " + t_est(self.t, preset["mins"])
        if est:
            base += " " + tr("Last run of this mode took {dur}.").format(dur=format_bench_elapsed(est))
        self.bench_desc_lbl.setText(base)
        is_community = preset["id"] == "community"
        self.community_row.setVisible(is_community)
        if not self._running:
            self.args_edit.setEnabled(not is_community)
        self._refresh_cmd()

    def _manual_args(self, preset: dict) -> list[str] | None:
        """Arguments from the user's field; for community they are not applied (the utility is strict about flags)."""
        if preset["id"] == "community":
            return None
        return _shlex_args(self.args_edit.text())

    def _refresh_cmd(self) -> None:
        preset = self._current_preset()
        if preset is None:
            self.cmd_lbl.setText("")
            return
        argv, err = build_bench_command(
            preset, self.tools, self.model_path,
            submitter=self.submit_edit.text(), community_dir=_bench_community_dir(self.cfg),
            manual_args=self._manual_args(preset),
        )
        if err:
            self.cmd_lbl.setText(tr(_BENCH_ERR_EN.get(err, err or "")))
        else:
            self.cmd_lbl.setText(tr("Command:") + " " + " ".join(argv or []))

    def _on_run_stop(self) -> None:
        if self._running:
            if hasattr(self.controller, "cancel_bench"):
                self.controller.cancel_bench()
            return
        self._on_run()

    def _on_run(self) -> None:
        if self._running:
            return
        preset = self._current_preset()
        if preset is None:
            return
        ok = self.controller.run_bench(preset, self, self.row, self.submit_edit.text(), self._manual_args(preset))
        if ok:
            self._set_running(True)

    def _set_running(self, running: bool) -> None:
        self._running = running
        if running:
            self.run_btn.setIcon(self._stop_icon)
            self.run_btn.setText(tr("Stop"))
            self.args_edit.setEnabled(False)
            for rb in self._mode_buttons.values():
                rb.setEnabled(False)
            self.export_btn.setEnabled(False)
            self._start_ts = time.time()
            self._elapsed_timer.start()
            self._tick()
            self.tabs.setCurrentWidget(self.log_view)
        else:
            self.run_btn.setIcon(self._run_icon)
            self.run_btn.setText(tr("Run"))
            for pid, rb in self._mode_buttons.items():
                preset = next((p for p in self.presets if p["id"] == pid), None)
                rb.setEnabled(bool(preset and preset["available"]))
            self._elapsed_timer.stop()
            self._refresh_desc()

    def _sync_run_btn(self) -> None:
        self.run_btn.setText(tr("Stop") if self._running else tr("Run"))

    def _reload_presets(self) -> None:
        self.presets = bench_presets(self.tools, self.t)
        for preset in self.presets:
            rb = self._mode_buttons.get(preset["id"])
            if rb is None:
                continue
            rb.setText(f"{preset['label']}  ·  {t_est(self.t, preset['mins'])}")
            tip = preset["desc"]
            if not preset["available"]:
                tip += "\n" + tr("basalt-bench / basalt-probe not found next to the engine binary.")
            rb.setToolTip(tip)
            if not self._running:
                rb.setEnabled(bool(preset["available"]))

    def retranslate(self) -> None:
        self.t = tr_dict(current_lang())
        self._apply_tr_registry()
        self._reload_presets()
        self._refresh_desc()
        self._sync_run_btn()
        self.tabs.setTabText(self.tab_results, tr("Results"))
        self.tabs.setTabText(self.tab_history, tr("History"))
        self.tabs.setTabText(self.tab_log, tr("Log"))
        self.history_table.setHorizontalHeaderLabels(
            [tr("Mode"), tr("Model"), tr("When"), tr("Duration"), tr("Folder")]
        )
        self._load_history()
        self._refresh_cmd()

    def _tick(self) -> None:
        secs = int(time.time() - getattr(self, "_start_ts", time.time()))
        self.elapsed_lbl.setText(tr("Elapsed: {dur}").format(dur=format_bench_elapsed(secs)))

    def _adopt_live(self, live: dict) -> None:
        self._set_running(True)
        self._start_ts = live.get("started_ts", time.time())
        for line in live.get("log_tail", [])[-500:]:
            self.log_view.appendPlainText(line)

    def append_log(self, line: str) -> None:
        self.log_view.appendPlainText(line)

    def on_finished(self, result: dict) -> None:
        self._set_running(False)
        self._last_result = result
        text = result.get("text") or ""
        pid = result.get("preset") or ""
        parsed = parse_bench_result(pid, text)
        self._render_result(result, parsed)
        self.export_btn.setEnabled(bool(text.strip()))
        self._load_history()

    def _render_result(self, result: dict, parsed: dict) -> None:
        t = self.t
        esc = html_mod.escape
        if result.get("err"):
            self.result_view.setHtml(
                "<p style='color:#b3261e'><b>" + esc(result.get("err_title") or tr("Error")) + "</b></p><pre>"
                + esc(str(result["err"])) + "</pre>"
            )
            return
        parts: list[str] = []
        if result.get("cancelled"):
            parts.append("<p><b>" + esc(tr("The benchmark was stopped.")) + "</b></p>")
        elif result.get("ok"):
            parts.append("<p><b>" + esc(tr("Benchmark finished in {dur}.").format(dur=format_bench_elapsed(int(result.get("dur") or 0)))) + "</b></p>")
        else:
            parts.append("<p style='color:#b3261e'><b>" + esc(tr("The benchmark failed (exit code {code}).").format(code=result.get("code"))) + "</b></p>")

        head = bench_headline(t, parsed["json"])
        if head:
            rows = "".join(f"<tr><td>{esc(k)}</td><td>&nbsp;{esc(v)}</td></tr>" for k, v in head)
            parts.append("<table cellspacing='0' cellpadding='1'>" + rows + "</table>")
        if parsed["json"] is None and parsed["text"].strip():
            parts.append("<pre>" + esc(parsed["text"][-8000:]) + "</pre>")
        elif parsed["json"] is not None and result.get("run_dir"):
            parts.append("<p>" + esc(tr("Logs are kept in {dir}.").format(dir=result["run_dir"])) + "</p>")
        self.result_view.setHtml("<div>" + "".join(parts) + "</div>")
        self.tabs.setCurrentWidget(self.result_view)

    def _load_history(self) -> None:
        rows = load_bench_history().get(self.model_name, []) or []
        self._history_rows = rows
        self.history_table.setRowCount(len(rows))
        for i, rec in enumerate(rows):
            pid = str(rec.get("preset") or "")
            label = next((p["label"] for p in self.presets if p["id"] == pid), pid)
            model = str(rec.get("model") or self.model_name or "—")
            state = tr("Done") if rec.get("ok") else (tr("Stopped") if rec.get("cancelled") else tr("Failed"))
            cells = [
                label,
                model,
                str(rec.get("when") or ""),
                format_bench_elapsed(int(rec.get("dur") or 0)),
                str(rec.get("run_dir") or ""),
            ]
            for c, val in enumerate(cells):
                it = QTableWidgetItem(val)
                it.setToolTip(val if c == 4 else state)
                if not rec.get("ok"):
                    it.setForeground(QColor("#b3261e") if not rec.get("cancelled") else QColor(150, 150, 150))
                self.history_table.setItem(i, c, it)
        self._sync_history_buttons()

    def _history_rec(self) -> dict | None:
        rows = getattr(self, "_history_rows", [])
        sel = self.history_table.currentRow()
        if sel < 0 or sel >= len(rows):
            return None
        return rows[sel]

    def _sync_history_buttons(self) -> None:
        has = self._history_rec() is not None
        self.hist_delete_btn.setEnabled(has)
        self.hist_export_btn.setEnabled(has)

    def _on_history_pick(self) -> None:
        self._sync_history_buttons()
        rec = self._history_rec()
        if rec is None:
            return
        run_dir = rec.get("run_dir")
        result_view_text = None
        if run_dir:
            out = Path(run_dir) / "result.txt"
            try:
                if out.is_file():
                    result_view_text = out.read_text(encoding="utf-8", errors="replace")
            except OSError:
                result_view_text = None
        pid = str(rec.get("preset") or "")
        parsed = parse_bench_result(pid, result_view_text or "")
        self._render_result(
            {"ok": bool(rec.get("ok")), "cancelled": bool(rec.get("cancelled")), "code": rec.get("code", -1),
             "text": result_view_text or "", "run_dir": run_dir, "dur": rec.get("dur", 0)},
            parsed,
        )
        self.tabs.setCurrentWidget(self.result_view)

    def _show_history_menu(self, pos) -> None:
        item = self.history_table.itemAt(pos)
        if item is not None:
            self.history_table.selectRow(item.row())
        rec = self._history_rec()
        menu = QMenu(self.history_table)
        export_act = menu.addAction(tr("Export"))
        del_act = menu.addAction(theme_icon(["edit-delete", "list-remove"], "🗑"), tr("Delete"))
        export_act.setEnabled(rec is not None)
        del_act.setEnabled(rec is not None)
        export_act.triggered.connect(self._on_export_history)
        del_act.triggered.connect(self._on_delete_history)
        menu.exec(self.history_table.viewport().mapToGlobal(pos))

    def _on_delete_history(self) -> None:
        rec = self._history_rec()
        if rec is None:
            return
        pid = str(rec.get("preset") or "")
        label = next((p["label"] for p in self.presets if p["id"] == pid), pid)
        if not ask_question(
            self, tr("Delete"),
            tr("Delete the {preset} run from {when} together with its result folder?").format(preset=label, when=str(rec.get("when") or "")),
            default_yes=False,
        ):
            return
        delete_bench_run(self.model_name, str(rec.get("run_dir") or ""))
        self._load_history()

    def _on_export_history(self) -> None:
        rec = self._history_rec()
        if rec is None:
            return
        run_dir = rec.get("run_dir")
        text = ""
        if run_dir:
            out = Path(run_dir) / "result.txt"
            try:
                if out.is_file():
                    text = out.read_text(encoding="utf-8", errors="replace")
            except OSError:
                text = ""
        if not text.strip():
            return
        default = Path(run_dir or ".") / f"{self.model_name or 'bench'}.json"
        path, _ = QFileDialog.getSaveFileName(self, t_save_title(self.t), str(default), "JSON (*.json);;*.txt (*.txt)")
        if not path:
            return
        try:
            Path(path).write_text(text, encoding="utf-8")
            info_box(self, t_save_title(self.t), tr("Saved to {path}").format(path=path))
        except OSError as exc:
            crit_box(self, tr("Error"), str(exc))

    def _on_export(self) -> None:
        result = self._last_result
        if result is None:
            return
        text = result.get("text") or ""
        if not text.strip():
            return
        default = Path(result.get("run_dir") or "") / f"{self.model_name or 'bench'}.json"
        path, _ = QFileDialog.getSaveFileName(self, t_save_title(self.t), str(default), "JSON (*.json);;*.txt (*.txt)")
        if not path:
            return
        try:
            Path(path).write_text(text, encoding="utf-8")
            info_box(self, t_save_title(self.t), tr("Saved to {path}").format(path=path))
        except OSError as exc:
            crit_box(self, tr("Error"), str(exc))


def _bench_community_dir(cfg: dict) -> Path:
    return CONFIG_DIR / "community"


def t_est(t: dict, mins: tuple[int, int]) -> str:
    return tr("about {min}–{max} min").format(min=mins[0], max=mins[1])


def t_save_title(t: dict) -> str:
    return tr("Export")


class SetupWizardDialog(QDialog):
    """First setup: engine directory, launch mode, port, engine config and models directory —
        all before downloading. If the engine is already found, the download can be skipped; the result is self.choice."""

    def __init__(self, cfg: dict, detected: dict, icon: QIcon | None = None, parent=None):
        super().__init__(parent)
        self._cfg = cfg if isinstance(cfg, dict) else {}
        self._detected = detected if isinstance(detected, dict) else {}
        self.choice: dict | None = None
        self._snapping = False
        self._fixed_wh = (0, 0)
        self._size_guard = None
        self._apply_tuning_visible = False
        self.setWindowTitle(tr("Basalt Manager Setup"))
        if icon is not None and not icon.isNull():
            self.setWindowIcon(icon)

        root = QVBoxLayout(self)

        self._head_lbl = QLabel(
            tr("Choose where the engine, its config file and the models live — "
               "nothing will be downloaded until you confirm."),
            self,
        )
        self._head_lbl.setWordWrap(True)
        root.addWidget(self._head_lbl)

        form = QGridLayout()
        form.setColumnStretch(1, 1)
        root.addLayout(form)
        row_idx = [0]

        def add_row(en_label: str, field):
            r = row_idx[0]
            row_idx[0] += 1
            lbl = None
            if en_label:
                lbl = QLabel(tr(en_label), self)
                form.addWidget(lbl, r, 0, Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
            if isinstance(field, QHBoxLayout):
                form.addLayout(field, r, 1)
            else:
                form.addWidget(field, r, 1)
            return lbl

        def browse_row(edit: QLineEdit, slot) -> QHBoxLayout:
            row = QHBoxLayout()
            row.addWidget(edit, 1)
            btn = QPushButton("…", self)
            btn.setFixedWidth(34)
            btn.clicked.connect(slot)
            row.addWidget(btn)
            return row

        self.dir_edit = QLineEdit(str(self._detected.get("install_dir") or ENGINE_DEFAULT_DIR), self)
        add_row("Engine installation directory:", browse_row(self.dir_edit, self._browse_dir))
        self.mode_combo = QComboBox(self)
        self.mode_combo.addItem(tr("System service (systemd)"), "daemon")
        self.mode_combo.addItem(tr("Launch command (run by the app)"), "command")
        idx = self.mode_combo.findData("command" if self._cfg.get("launch_mode") == "command" else "daemon")
        if idx >= 0:
            self.mode_combo.setCurrentIndex(idx)
        add_row("Launch mode:", self.mode_combo)

        self.port_spin = QSpinBox(self)
        self.port_spin.setRange(1, 65535)
        self.port_spin.setValue(int(self._detected.get("port") or ENGINE_DEFAULT_PORT))
        _compact_spin(self.port_spin)
        add_row("Engine port:", self.port_spin)

        self.config_edit = QLineEdit(str(self._detected.get("config_path") or ENGINE_DEFAULT_CONFIG), self)
        add_row("Engine config file:", browse_row(self.config_edit, self._browse_config))

        self.move_cb = QCheckBox(self)
        self.move_cb.setChecked(True)
        self.move_lbl = QLabel("", self)
        self.move_lbl.setVisible(False)
        form.addWidget(self.move_lbl, row_idx[0], 0, Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
        form.addWidget(self.move_cb, row_idx[0], 1)
        row_idx[0] += 1

        self.apply_tuning_cb = QCheckBox(self)
        self.apply_tuning_cb.setChecked(True)
        self.apply_tuning_cb.setVisible(False)
        self.apply_tuning_lbl = add_row("Append engine parameters to the config:", self.apply_tuning_cb)
        self.apply_tuning_lbl.setVisible(False)

        self.models_edit = QLineEdit(str(self._detected.get("models_dir") or DEFAULT_MODELS_DIR), self)
        add_row("Models directory:", browse_row(self.models_edit, self._browse_models))

        tuning_base = self._cfg.get("engine_tuning")
        if not isinstance(tuning_base, dict) or not tuning_base:
            tuning_base = suggest_engine_tuning(get_hardware())
        tuning_title = QLabel(tr("Engine parameters (global for all models)"), self)
        _title_font = tuning_title.font()
        _title_font.setBold(True)
        tuning_title.setFont(_title_font)
        form.addWidget(tuning_title, row_idx[0], 0, 1, 2)
        row_idx[0] += 1
        tuning_intro = QLabel(tr("Suggested from this computer's hardware — adjust if needed."), self)
        tuning_intro.setWordWrap(True)
        form.addWidget(tuning_intro, row_idx[0], 0, 1, 2)
        row_idx[0] += 1

        def add_tuning_row(en_label: str, field, tip_en: str):
            field.setToolTip(tr(tip_en))
            if not en_label:
                add_row("", field)
                return
            lbl = QLabel(tr(en_label), self)
            lbl.setToolTip(tr(tip_en))
            form.addWidget(lbl, row_idx[0], 0, Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
            form.addWidget(field, row_idx[0], 1)
            row_idx[0] += 1

        self.tuning_experts_cb = QCheckBox(self)
        self.tuning_experts_cb.setChecked(bool(tuning_base.get("resident-experts", True)))
        add_tuning_row("Keep experts in RAM:", self.tuning_experts_cb,
                       "MoE experts stay resident in system RAM instead of being read from disk on every request.")
        self.tuning_budget_spin = QSpinBox(self)
        self.tuning_budget_spin.setRange(0, 4096)
        self.tuning_budget_spin.setValue(_tuning_int(tuning_base.get("resident-budget-gib"), 8))
        self.tuning_budget_spin.setEnabled(self.tuning_experts_cb.isChecked())
        self.tuning_experts_cb.toggled.connect(lambda *_: self._apply_tuning_state())
        _compact_spin(self.tuning_budget_spin)
        add_tuning_row("Expert budget (GiB):", self.tuning_budget_spin,
                       "How much system RAM the engine may keep for experts; suggested from the machine's memory (up to 1/8 of it).")
        self.tuning_cache_spin = QSpinBox(self)
        self.tuning_cache_spin.setRange(0, 4096)
        self.tuning_cache_spin.setValue(_tuning_int(tuning_base.get("prompt-cache"), 4))
        _compact_spin(self.tuning_cache_spin)
        add_tuning_row("Prompt cache (prompts):", self.tuning_cache_spin,
                       "How many recent prompts the engine keeps cached for prefix reuse; suggested from the free RAM (one more per 32 GiB).")
        self.tuning_vram_spin = QSpinBox(self)
        self.tuning_vram_spin.setRange(0, 1048576)
        self.tuning_vram_spin.setValue(_tuning_int(tuning_base.get("vram-reserve-mib"), 1024))
        _compact_spin(self.tuning_vram_spin)
        add_tuning_row("VRAM reserve (MiB):", self.tuning_vram_spin,
                       "Video memory reserved for the engine; suggested as 5% of the total VRAM.")
        self.tuning_ram_spin = QSpinBox(self)
        self.tuning_ram_spin.setRange(0, 1048576)
        self.tuning_ram_spin.setValue(_tuning_int(tuning_base.get("ram-reserve-mib"), 1024))
        _compact_spin(self.tuning_ram_spin)
        add_tuning_row("RAM reserve (MiB):", self.tuning_ram_spin,
                       "System memory reserved for the engine; suggested as ~1% of the total memory (1-4 GiB).")

        self.skip_cb = QCheckBox(tr("Basalt already installed — don't download"), self)
        self.skip_cb.setEnabled(bool(self._detected.get("engine_found")))
        self.skip_cb.setChecked(bool(self._detected.get("engine_found")))

        self.summary_lbl = QLabel(self)
        self.summary_lbl.setWordWrap(True)
        self.summary_lbl.setTextFormat(Qt.TextFormat.RichText)
        root.addWidget(self.summary_lbl)

        buttons = QHBoxLayout()
        buttons.addWidget(self.skip_cb)
        buttons.addStretch(1)
        self.ok_btn = QPushButton(tr("Install the engine"), self)
        self.ok_btn.setDefault(True)
        self.ok_btn.clicked.connect(self._on_accept)
        self.cancel_btn = QPushButton(tr("Cancel"), self)
        self.cancel_btn.clicked.connect(self.reject)
        buttons.addWidget(self.ok_btn)
        buttons.addWidget(self.cancel_btn)
        root.addLayout(buttons)

        self.dir_edit.textChanged.connect(self._sync)
        self.config_edit.textChanged.connect(self._sync)
        self.models_edit.textChanged.connect(self._sync)
        self.port_spin.valueChanged.connect(self._sync)
        self.mode_combo.currentIndexChanged.connect(self._sync)
        self.skip_cb.toggled.connect(self._sync)
        self.move_cb.toggled.connect(self._sync)
        self.move_cb.toggled.connect(self._on_move_toggled)
        self.apply_tuning_cb.toggled.connect(self._sync)
        self._sync()

    def _service_name(self) -> str:
        return str(self._cfg.get("service") or DEFAULT_SERVICE)

    def _target_dir(self) -> Path | None:
        raw = str(self.dir_edit.text() or "").strip()
        return Path(os.path.expanduser(raw)) if raw else None

    def _models_dir_field(self) -> Path | None:
        raw = str(self.models_edit.text() or "").strip()
        return Path(os.path.expanduser(raw)) if raw else None

    def _config_file(self) -> Path | None:
        raw = str(self.config_edit.text() or "").strip()
        return Path(os.path.expanduser(raw)) if raw else None

    def _config_source(self) -> Path | None:
        typed = self._config_file()
        if typed is not None and typed.is_file():
            return typed
        raw = str(self._detected.get("config_found") or "").strip()
        if raw:
            found = Path(os.path.expanduser(raw))
            if found.is_file():
                return found
        return None

    def _engine_found(self) -> bool:
        raw = str(self.dir_edit.text() or "").strip()
        if not raw:
            return False
        target = Path(os.path.expanduser(raw))
        return _engine_bin_path(target).is_file() or (target / "VERSION").is_file()

    def _on_move_toggled(self, checked: bool) -> None:
        src = self._config_source()
        if src is None:
            return
        current = self._config_file()
        if checked and current == src:
            self.config_edit.setText(str(ENGINE_DEFAULT_CONFIG))
        elif not checked and current == ENGINE_DEFAULT_CONFIG:
            self.config_edit.setText(str(src))

    def _sync(self) -> None:
        found = self._engine_found()
        if self.skip_cb.isEnabled() != found:
            self.skip_cb.setEnabled(found)
            if found:
                self.skip_cb.setChecked(True)
        if not found and self.skip_cb.isChecked():
            self.skip_cb.setChecked(False)
        skip = self.skip_cb.isChecked()
        self.ok_btn.setText(tr("Save settings") if skip else tr("Install the engine"))

        target = self._target_dir()
        dest_cfg = self._config_file()
        src_cfg = self._config_source()
        moving = src_cfg is not None and dest_cfg is not None and src_cfg != dest_cfg
        self.move_cb.setVisible(moving)
        self.move_lbl.setVisible(moving)
        self.move_lbl.setText(tr("Move the engine config to {path}:").format(path=dest_cfg or ENGINE_DEFAULT_CONFIG))
        _apply_vis = dest_cfg is not None and dest_cfg.is_file()
        self.apply_tuning_cb.setVisible(_apply_vis)
        self.apply_tuning_lbl.setVisible(_apply_vis)
        self._apply_tuning_visible = _apply_vis
        self._apply_tuning_state()
        lines: list[str] = []
        if moving and self.move_cb.isChecked():
            lines.append(tr("Engine config: a copy will be moved to the new path, the original file stays untouched"))
        elif dest_cfg is not None:
            if dest_cfg.is_file():
                if self.apply_tuning_cb.isChecked():
                    lines.append(tr("Engine config already exists, engine parameters will be merged into it"))
                else:
                    lines.append(tr("Engine config already exists, it will not be overwritten"))
            else:
                lines.append(tr("Engine config will be created (port {port})").format(port=self.port_spin.value()))
        self.summary_lbl.setText(
            "<ul>" + "".join(f"<li>{html_mod.escape(s)}</li>" for s in lines) + "</ul>" if lines else ""
        )
        self._refit()

    def _apply_tuning_state(self) -> None:
        _en = (not self._apply_tuning_visible) or self.apply_tuning_cb.isChecked()
        self.tuning_experts_cb.setEnabled(_en)
        self.tuning_budget_spin.setEnabled(_en and self.tuning_experts_cb.isChecked())
        for _w in (self.tuning_cache_spin, self.tuning_vram_spin, self.tuning_ram_spin):
            _w.setEnabled(_en)

    def _refit(self) -> None:
        w, h = _clamp_size_to_screen(self.sizeHint().width(), self.sizeHint().height())
        if (w, h) == self._fixed_wh:
            return
        self._fixed_wh = (w, h)
        self._snapping = True
        self.setFixedSize(w, h)
        self._snapping = False

    def showEvent(self, ev):
        super().showEvent(ev)
        if self._size_guard is None:
            self._size_guard = _SettingsSizeGuard(self, lambda: self._fixed_wh)
        self.installEventFilter(self._size_guard)
        self._refit()

    def hideEvent(self, ev):
        if self._size_guard is not None:
            self.removeEventFilter(self._size_guard)
        super().hideEvent(ev)

    def _browse_dir(self) -> None:
        chosen = QFileDialog.getExistingDirectory(self, tr("Engine installation directory:"), str(self._target_dir()))
        if chosen:
            self.dir_edit.setText(chosen)

    def _browse_config(self) -> None:
        cfg_file = self._config_file()
        chosen, _selected = QFileDialog.getOpenFileName(
            self, tr("Engine config file:"), str(cfg_file) if cfg_file is not None else str(Path.home())
        )
        if chosen:
            self.config_edit.setText(chosen)

    def _browse_models(self) -> None:
        start = str(self.models_edit.text() or "").strip() or str(Path.home())
        chosen = QFileDialog.getExistingDirectory(self, tr("Models directory:"), start)
        if chosen:
            self.models_edit.setText(chosen)

    def _warn(self, text: str) -> None:
        box = QMessageBox(self)
        box.setIcon(QMessageBox.Icon.Warning)
        box.setWindowTitle(tr("Basalt Manager Setup"))
        box.setText(text)
        _exec_message_box(box)

    def _on_accept(self) -> None:
        raw_dir = str(self.dir_edit.text() or "").strip()
        if not raw_dir:
            self._warn(tr("Enter the engine installation directory."))
            return
        target = self._target_dir()
        if target is None or not target.is_absolute():
            self._warn(tr("The engine installation directory must be an absolute path."))
            return
        config_path = self._config_file()
        if config_path is None:
            self._warn(tr("Enter the engine config file."))
            return
        if not config_path.is_absolute():
            self._warn(tr("The engine config file must be an absolute path."))
            return
        src_cfg = self._config_source()
        move = bool(self.move_cb.isChecked() and src_cfg is not None and src_cfg != config_path)
        raw_models = str(self.models_edit.text() or "").strip()
        if not raw_models:
            self._warn(tr("Enter the models directory."))
            return
        expanded_models = os.path.expanduser(raw_models)
        if not Path(expanded_models).is_absolute():
            self._warn(tr("The models directory must be an absolute path."))
            return
        models_dir = expanded_models
        launch_mode = str(self.mode_combo.currentData() or "daemon")
        self.choice = {
            "install_dir": str(target),
            "config_path": str(config_path),
            "config_source": str(src_cfg) if move else "",
            "models_dir": models_dir,
            "port": int(self.port_spin.value()),
            "launch_mode": launch_mode,
            "mode": "fresh_command" if launch_mode == "command" else "fresh_unit",
            "skip_download": self.skip_cb.isChecked(),
            "engine_tuning": {
                "resident-experts": bool(self.tuning_experts_cb.isChecked()),
                "resident-budget-gib": int(self.tuning_budget_spin.value()),
                "prompt-cache": int(self.tuning_cache_spin.value()),
                "vram-reserve-mib": int(self.tuning_vram_spin.value()),
                "ram-reserve-mib": int(self.tuning_ram_spin.value()),
            },
            "apply_tuning_existing": bool(self.apply_tuning_cb.isChecked()),
        }
        self.accept()


class ServiceTrayController:
    def __init__(self, app: QApplication, password: str, cfg: dict):
        self.app = app
        self.password = password or ""
        self._gui_thread = QThread.currentThread()
        self._pass_denied_until = 0.0
        self._pass_prompt_open = False
        self.cfg = cfg
        set_language(self.cfg.get("lang", "auto"), self.cfg)
        self.t = tr_dict(self.cfg.get("lang", "auto"))
        self.log_window: LogWindow | None = None
        self.monitor_window: MonitorWindow | None = None
        self.models_window: ModelsManagerDialog | None = None
        self._partial_prompted_for: "ModelsManagerDialog | None" = None
        self.about_window: AboutDialog | None = None
        self.settings_window: SettingsDialog | None = None
        self._engine_ver_window: EngineVersionDialog | None = None
        self._engine_ver = ""
        self._engine_releases_thread: QThread | None = None
        self._engine_releases_worker: EngineReleasesWorker | None = None
        self._local_ver_thread: QThread | None = None
        self._local_ver_worker: EngineLocalVersionWorker | None = None

        self._cmd_proc: subprocess.Popen | None = None
        self._cmd_group_id: int | None = None

        self._transfers: dict[str, dict] = {}
        self._transfer_quitting = False
        self._bench: dict | None = None
        self._bench_window: BenchDialog | None = None
        self._stopped_parts: list[Path] = []
        self._cancel_notice = False
        self._spin_step = 0
        self._service_active_cache = False
        self._update_check_thread: QThread | None = None
        self._update_check_worker: EngineUpdateCheckWorker | None = None
        self._update_prompted_version = ""
        self._update_check_pending = False
        self._update_pending_offer: tuple[str, str, str] | None = None
        self._engine_install_thread: QThread | None = None
        self._engine_install_worker: EngineInstallWorker | None = None
        self._engine_install_ctx: dict | None = None
        self._engine_install_pct = 0
        self._engine_starting = False
        self._engine_starting_until = 0.0
        self._model_spin: list[tuple[str, str]] = []
        self._setup_wizard: SetupWizardDialog | None = None
        self._hw_warm_thread: QThread | None = None
        self._hw_warm_worker: HardwareWarmWorker | None = None
        self._setup_fetch_thread: QThread | None = None
        self._setup_fetch_worker: EngineUpdateCheckWorker | None = None
        self._setup_pending_values: dict | None = None
        self._config_dialog: EngineConfigDialog | None = None
        self._params_form: ModelParamsForm | None = None
        self._models_cache: dict | None = None
        self._restart_offer_open = False

        self._rebuild_tray_icons()

        self.ic_active = make_dot_icon("#22C55E", 24)
        self.ic_inactive = make_dot_icon("#71717A", 24)
        self._rebuild_menu_icons()

        self.tray = QSystemTrayIcon(self.tray_icon_inactive, parent=app)
        self.tray.activated.connect(self.on_tray_activated)
        self.tray.setVisible(True)

        self.menu = QMenu()
        self.menu.setToolTipsVisible(True)

        self.status_action = QAction(self.ic_inactive, tr("Status: checking..."), self.menu)
        self.status_action.setIconVisibleInMenu(True)
        self.status_action.triggered.connect(lambda: None)
        self.menu.addAction(self.status_action)

        self.menu.addSeparator()

        self.toggle_action = QAction("", self.menu)
        self.toggle_action.triggered.connect(self.toggle_service)
        self.menu.addAction(self.toggle_action)

        self.log_action = QAction(tr("View Logs"), self.menu)
        self.log_action.triggered.connect(self.open_log)
        self.menu.addAction(self.log_action)

        self.monitor_action = QAction(tr("Monitoring"), self.menu)
        self.monitor_action.triggered.connect(self.open_monitor)
        self.menu.addAction(self.monitor_action)

        self.models_action = QAction(tr("Models Manager"), self.menu)
        self.models_action.triggered.connect(self.open_models_manager)
        self.menu.addAction(self.models_action)

        self.update_action = QAction(self._engine_menu_text(), self.menu)
        self.update_action.triggered.connect(self.open_engine_versions)
        self.menu.addAction(self.update_action)

        self.settings_action = QAction(tr("Settings"), self.menu)
        self.settings_action.triggered.connect(self.open_settings)
        self.menu.addAction(self.settings_action)

        self.about_action = QAction(tr("About"), self.menu)
        self.about_action.triggered.connect(self.open_about)
        self.menu.addAction(self.about_action)

        self.menu.addSeparator()

        self.quit_action = QAction(tr("Quit"), self.menu)
        self.quit_action.triggered.connect(self.quit_app)
        self.menu.addAction(self.quit_action)

        self._apply_menu_icons_visibility()
        self.tray.setContextMenu(self.menu)

        self.spin_timer = QTimer(app)
        self.spin_timer.setInterval(120)
        self.spin_timer.timeout.connect(self._on_spin_tick)

        self._engine_nam = QNetworkAccessManager(app)
        self._engine_models_reply: QNetworkReply | None = None
        self._loaded_models: list[str] = []
        self._monitor_cache: tuple[float, str, str] = (0.0, "", "")
        self._autostart_model_load = False
        self._autostart_model_deadline = 0.0
        self._autostart_load_reply: QNetworkReply | None = None

        if self.cfg.get("autostart_on_launch", True) and not self.is_active():
            if self._engine_config_has_models() is False:
                self.notify(self.service, tr("The engine was not started: add a model in the models manager first."))
            else:
                ok, err = self._start_backend()
                if ok:
                    for _ in range(10):
                        if self.is_active():
                            break
                        QThread.msleep(200)
                    if self.is_active():
                        self.notify(self.service, tr("Service {service} was inactive and started on launch").format(service=self.service))
                        if str(self.cfg.get("autostart_model") or "") != "none":
                            self._autostart_model_load = True
                            self._autostart_model_deadline = time.monotonic() + 90.0
                    else:
                        self.notify(
                            self.service,
                            tr("Failed to start {service}: {err}").format(service=self.service, err="service did not become active"),
                            QSystemTrayIcon.MessageIcon.Critical,
                        )
                else:
                    self.notify(
                        self.service,
                        tr("Failed to start {service}: {err}").format(service=self.service, err=err),
                        QSystemTrayIcon.MessageIcon.Critical,
                    )

        self.timer = QTimer(app)
        self.timer.timeout.connect(self.refresh_status)
        self.timer.setInterval(self._effective_poll_ms())
        self.timer.start()
        self.refresh_status()

        self._update_timer = QTimer(app)
        self._update_timer.timeout.connect(self._run_update_check)
        if self._setup_needed():
            QTimer.singleShot(300, self._open_setup_wizard)
        else:
            self._start_update_checks()
        QTimer.singleShot(1200, self._warm_engine_version)

    def _current_tray_icon(self) -> QIcon:
        if self._transfers or self._engine_install_thread is not None or self._engine_starting or self._model_spin:
            icon_theme = str(self.cfg.get("icon_theme", "color"))
            pcts = [int(job.get("pct") or 0) for job in self._transfers.values()]
            pct = int(sum(pcts) / len(pcts)) if pcts else int(self._engine_install_pct)
            return make_tray_badge_icon(
                active=self._service_active_cache,
                icon_theme=icon_theme,
                spinning=True,
                spin_step=self._spin_step,
                progress_pct=pct,
                size=64,
            )
        return self.tray_icon_active if self._service_active_cache else self.tray_icon_inactive

    def _transfer_progress_text(self) -> str:
        """Tooltip caption: each concurrent download on its own line; above 5 — the first 5 and '... +N'."""
        jobs = list(self._transfers.values())
        if not jobs:
            return ""

        def fmt(job: dict) -> str:
            text = str(job.get("detail") or "") or (
                f"{int(job.get('pct') or 0)}%" if int(job.get("pct") or 0) > 0 else ""
            )
            name = str(job.get("name") or "")
            return f"{name} — {text}" if text else name

        max_lines = 5
        lines = [fmt(job) for job in jobs[:max_lines]]
        if len(jobs) > max_lines:
            lines.append(f"… +{len(jobs) - max_lines}")
        return "\n".join(lines)

    def transfer_busy(self) -> bool:
        return bool(self._transfers)

    def transfer_active_count(self) -> int:
        return len(self._transfers)

    def _cached_monitor_access(self) -> tuple[str, str]:
        now = time.monotonic()
        ts, url, key = self._monitor_cache
        if now - ts > 60.0:
            url = self.resolved_monitor_url()
            key = self.resolved_api_key()
            self._monitor_cache = (now, url, key)
        return url, key

    def _refresh_loaded_models(self):
        if not self._service_active_cache or self._engine_models_reply is not None:
            return
        url, key = self._cached_monitor_access()
        if not url:
            return
        request = QNetworkRequest(QUrl(url.rstrip("/") + "/v1/models"))
        request.setTransferTimeout(2500)
        if key:
            request.setRawHeader(b"Authorization", f"Bearer {key}".encode("utf-8"))
        reply = self._engine_nam.get(request)
        self._engine_models_reply = reply
        reply.finished.connect(self._on_loaded_models)

    def _on_loaded_models(self):
        reply = self._engine_models_reply
        self._engine_models_reply = None
        if reply is None:
            return
        status = reply.attribute(QNetworkRequest.Attribute.HttpStatusCodeAttribute)
        raw = bytes(reply.readAll())
        reply.deleteLater()

        loaded: list[str] = []
        states: dict[str, str] = {}
        if status == 200:
            try:
                payload = json.loads(raw.decode("utf-8", errors="replace"))
            except (TypeError, ValueError):
                payload = {}
            rows = payload.get("data") if isinstance(payload, dict) else None
            if not isinstance(rows, list) and isinstance(payload, dict):
                rows = payload.get("models")
            for row in rows if isinstance(rows, list) else []:
                if not isinstance(row, dict):
                    continue
                state = row.get("status")
                value = str(state.get("value") or "") if isinstance(state, dict) else str(state or "")
                model_id = str(row.get("id") or "")
                if model_id:
                    states[model_id] = value
                    if _norm_server_state(value) in ENGINE_LOADED_STATES:
                        loaded.append(model_id)
        busy: list[tuple[str, str]] = []
        for mid, value in states.items():
            norm = _norm_server_state(value)
            if norm in ("loading", "unloading"):
                busy.append((mid, norm))
        prev_loaded = self._loaded_models
        prev_busy = self._model_spin
        self._loaded_models = loaded
        self._model_spin = busy
        if busy and not self.spin_timer.isActive():
            self.spin_timer.start()
        if loaded != prev_loaded or busy != prev_busy:
            self._sync_tray_visuals()
        if self.models_window is not None:
            self.models_window.apply_server_states(states)
        if self._config_dialog is not None:
            self._config_dialog.apply_loaded_models(loaded)
        if status == 200 and getattr(self, "_autostart_model_load", False):
            model_id = _pick_autostart_model_id(self.cfg, self.basalt_model_ids())
            if not model_id or _norm_server_state(states.get(model_id, "")) in ENGINE_LOADED_STATES:
                self._autostart_model_load = False
            elif not busy:
                self._autostart_load_model(model_id)

    def _autostart_load_model(self, model_id: str = ""):
        if self._autostart_load_reply is not None:
            return
        if not model_id:
            model_id = _pick_autostart_model_id(self.cfg, self.basalt_model_ids())
        if not model_id:
            self._autostart_model_load = False
            return
        url, key = self._cached_monitor_access()
        if not url:
            return
        self._autostart_model_load = False
        request = QNetworkRequest(QUrl(url.rstrip("/") + "/v1/load"))
        request.setHeader(QNetworkRequest.KnownHeaders.ContentTypeHeader, "application/json")
        request.setTransferTimeout(30000)
        if key:
            request.setRawHeader(b"Authorization", f"Bearer {key}".encode("utf-8"))
        payload = QByteArray(json.dumps({"model": model_id}).encode("utf-8"))
        reply = self._engine_nam.post(request, payload)
        self._autostart_load_reply = reply
        reply.finished.connect(lambda: self._on_autostart_load_done())

    def _on_autostart_load_done(self):
        reply = self._autostart_load_reply
        self._autostart_load_reply = None
        if reply is None:
            return
        status = reply.attribute(QNetworkRequest.Attribute.HttpStatusCodeAttribute)
        reply.deleteLater()
        if status is None or not (200 <= int(status) < 300):
            err = f"HTTP {int(status)}" if status is not None else reply.errorString()
            self.notify(
                self.service,
                tr("The engine is running, but the model could not be loaded automatically: {err}").format(err=err),
                QSystemTrayIcon.MessageIcon.Warning,
            )

    def _engine_models_tooltip(self) -> str:
        lines: list[str] = []
        for model_id, state in self._model_spin:
            if state == "unloading":
                lines.append(tr("Unloading model: {name}").format(name=model_id))
            else:
                lines.append(tr("Loading model: {name}").format(name=model_id))
        if self._loaded_models:
            lines.append(tr("Loaded model: {models}").format(models=self._loaded_models[0]))
        return "\n".join(lines)

    def _sync_tray_visuals(self):
        svc = self.service
        icon = self._current_tray_icon()
        self.tray.setIcon(icon)
        if self.models_window is not None and self.models_window.isVisible():
            self.models_window.setWindowIcon(icon)
        if self.log_window is not None and self.log_window.isVisible():
            self.log_window.setWindowIcon(icon)
        if self.monitor_window is not None and self.monitor_window.isVisible():
            self.monitor_window.setWindowIcon(icon)
        if self.about_window is not None and self.about_window.isVisible():
            self.about_window.setWindowIcon(icon)

        if self._transfers:
            detail = self._transfer_progress_text()
            tooltip = tr("{service}: downloading ({detail})").format(service=svc, detail=detail or "...")
        elif self._engine_install_thread is not None:
            tooltip = tr("{service}: installing engine ({pct}%)").format(service=svc, pct=self._engine_install_pct)
        elif self._engine_starting:
            tooltip = tr("{service}: starting engine").format(service=svc)
        elif self._service_active_cache:
            tooltip = tr("{service}: active").format(service=svc)
        else:
            tooltip = tr("{service}: inactive").format(service=svc)
        engine_line = self._engine_models_tooltip()
        if engine_line:
            tooltip = f"{tooltip}\n{engine_line}"
        self.tray.setToolTip(tooltip)

    def _on_spin_tick(self):
        if not self._transfers and self._engine_install_thread is None and not self._engine_starting and not self._model_spin:
            self.spin_timer.stop()
            return
        self._spin_step = (self._spin_step + 1) % 6
        self._sync_tray_visuals()

    def attach_models_dialog(self, dlg: ModelsManagerDialog):
        self._sync_transfers_view(dlg)

    def detach_models_dialog(self, dlg: ModelsManagerDialog):
        if self.models_window is dlg:
            self.models_window = None

    def _sync_transfers_view(self, dlg: "ModelsManagerDialog | None" = None):
        """Pass the concurrent-download set to the window (or None — to the open one)."""
        if dlg is None:
            dlg = self.models_window
        if dlg is None:
            return
        dlg.set_busy_state(bool(self._transfers))
        if self._transfers:
            dlg.set_active_transfers(
                {name: (int(job.get("pct") or 0), str(job.get("detail") or "")) for name, job in self._transfers.items()}
            )

    LOW_SPACE_FRACTION = 0.10

    def _check_disk_space(self, dest_path: Path, expected_size: int, resume: bool = True, extra_downloaded: int = 0) -> bool:
        """Space on the models directory volume: not enough — we advise against; after the download <=10% remains — we ask.
            extra_downloaded — bytes already on disk for the other files of the same batch."""
        usage_dir = dest_path.parent if dest_path.parent.is_dir() else Path.cwd()
        try:
            total, _used, free = shutil.disk_usage(usage_dir)
        except OSError:
            return True
        need = max(0, expected_size)
        if resume:
            try:
                need = max(0, need - (dest_path.parent / f".{dest_path.name}.part").stat().st_size)
            except OSError:
                pass
            need = max(0, need - int(extra_downloaded or 0))
        if total <= 0 or need <= 0:
            return True
        parent = self.models_window
        if need > free:
            crit_box(
                parent,
                tr("Error"),
                tr(
                    "Not enough free space on the volume \"{dir}\": {needed} required, only {free} free."
                ).format(dir=str(usage_dir), needed=format_bytes(need, self.t), free=format_bytes(free, self.t)),
            )
            return False
        remaining = free - need
        if remaining <= total * self.LOW_SPACE_FRACTION:
            return ask_question(
                parent,
                tr("Low Disk Space"),
                tr(
                    "After this download only {free} of {total} ({pct}%) will remain free on \"{dir}\".\nDownload anyway?"
                ).format(
                    free=format_bytes(remaining, self.t),
                    total=format_bytes(total, self.t),
                    pct=f"{remaining * 100.0 / total:.1f}",
                    dir=str(usage_dir),
                ),
            )
        return True

    def start_model_download(
        self,
        url: str,
        dest_path: Path,
        models_dir: Path,
        expected_oid: str,
        done_msg_template: str,
        resume: bool = True,
        expected_size: int | None = None,
    ):
        if not url:
            parent = self.models_window
            crit_box(parent, tr("Error"), tr("Download URL for model was not found"))
            return
        if self._transfer_quitting:
            return
        name = dest_path.name
        if name in self._transfers:
            return
        if not self._check_disk_space(dest_path, int(expected_size or 0), resume=resume):
            return
        register_partial_source(dest_path.parent / f".{name}.part", url, expected_oid, expected_size)
        self._transfers[name] = {
            "url": url,
            "dest_path": dest_path,
            "models_dir": models_dir,
            "expected_oid": expected_oid,
            "done_msg_template": done_msg_template,
            "resume": resume,
            "name": name,
            "pct": 0,
            "detail": "",
            "expected_size": int(expected_size or 0) if expected_size else 0,
            "prev_path": "",
            "cancelling": False,
            "worker": None,
            "thread": None,
            "multi": bool(self._transfers),
        }
        self._start_transfer(name)

    def start_model_download_batch(self, items: list[dict], models_dir: Path, done_msg_template: str) -> None:
        """Several files of one pack at once: one space check for the total, then every transfer starts
            in parallel. The pack is registered in the config only when its last part lands on disk."""
        if not items or self._transfer_quitting:
            return
        pre_existing = bool(self._transfers)
        total_need = 0
        existing_part = 0
        for item in items:
            total_need += int(item.get("size") or 0)
            try:
                existing_part += (item["dest"].parent / f".{item['dest'].name}.part").stat().st_size
            except OSError:
                pass
        first_dest: Path = items[0]["dest"]
        try:
            first_part = (first_dest.parent / f".{first_dest.name}.part").stat().st_size
        except OSError:
            first_part = 0
        if not self._check_disk_space(
            first_dest, total_need, resume=True, extra_downloaded=max(0, existing_part - first_part)
        ):
            return
        for item in items:
            name = item["dest"].name
            if name in self._transfers or not item.get("url"):
                continue
            register_partial_source(item["dest"].parent / f".{name}.part", item["url"], item.get("oid", ""), item.get("size"))
            self._transfers[name] = {
                "url": item["url"],
                "dest_path": item["dest"],
                "models_dir": models_dir,
                "expected_oid": str(item.get("oid") or ""),
                "done_msg_template": done_msg_template,
                "resume": True,
                "name": name,
                "pct": 0,
                "detail": "",
                "expected_size": int(item.get("size") or 0),
                "prev_path": "",
                "cancelling": False,
                "worker": None,
                "thread": None,
                "multi": pre_existing,
            }
            self._start_transfer(name)

    def _start_transfer(self, name: str):
        job = self._transfers.get(name)
        if job is None:
            return
        if not self.spin_timer.isActive():
            self.spin_timer.start()
        self._sync_tray_visuals()

        worker = ModelTransferWorker(
            job["url"],
            job["dest_path"],
            expected_oid=job["expected_oid"],
            resume=job["resume"],
            t=self.t,
            expected_size=job.get("expected_size") or 0,
            keep_prev=int(self.cfg.get("keep_prev_versions", 0) or 0),
        )
        thread = start_worker(
            worker,
            self.app,
            {
                "progress": lambda pct, detail, n=name: self._on_transfer_progress(n, pct, detail),
                "finished": lambda ok, cancelled, info, kind, n=name: self._on_transfer_finished(
                    n, ok, cancelled, info, kind
                ),
                "prev_kept": lambda path, n=name: self._on_prev_kept(n, path),
            },
            quit_on="finished",
            start=False,
        )
        job["worker"] = worker
        job["thread"] = thread
        thread.start()
        self._sync_transfers_view()

    def cancel_transfers(self, names: list[str]) -> None:
        """Stop the downloads of the selected files; the unfinished .part files stay on disk."""
        changed = False
        for name in names:
            job = self._transfers.get(name)
            if job is None or job.get("cancelling"):
                continue
            job["cancelling"] = True
            job["detail"] = tr("Download stopped")
            if job["worker"] is not None:
                job["worker"].cancel()
            changed = True
        if not changed:
            return
        self._sync_tray_visuals()
        self._sync_transfers_view()

    def transfer_cancelling(self, names: list[str]) -> bool:
        """All selected downloads are already stopping — a repeated press is not needed."""
        jobs = [job for job in (self._transfers.get(name) for name in names) if job is not None]
        return bool(jobs) and all(bool(job.get("cancelling")) for job in jobs)

    def _on_transfer_progress(self, name: str, pct: float, detail: str):
        job = self._transfers.get(name)
        if job is None:
            return
        job["pct"] = float(pct)
        job["detail"] = detail
        self._sync_tray_visuals()
        dlg = self.models_window
        if dlg is not None:
            dlg.apply_progress(name, float(pct), detail)

    def _on_prev_kept(self, name: str, prev_path: str) -> None:
        """The worker kept the previous version of the replaced file — mark it in the job for the final report."""
        job = self._transfers.get(name)
        if job is not None:
            job["prev_path"] = prev_path

    def _on_transfer_finished(self, name: str, ok: bool, cancelled: bool, info: str, kind: str):
        job = self._transfers.pop(name, None)
        if job is None:
            return
        if not self._transfers:
            self.spin_timer.stop()
        self._sync_tray_visuals()
        self._sync_transfers_view()
        if self._transfer_quitting:
            return

        dlg = self.models_window
        dest_path: Path = job["dest_path"]
        models_dir: Path = job["models_dir"]
        broadcast = bool(job.get("multi")) or bool(self._transfers)

        try:
            if cancelled:
                self._cancel_notice = True
            elif ok:
                try:
                    remove_partial_source(dest_path.parent / f".{name}.part")
                    pack_complete = _pack_complete_on_disk(dest_path)
                    cfg_path = ""
                    skip_note = ""
                    if pack_complete:
                        try:
                            cfg_path = self._register_downloaded_model(dest_path, models_dir)
                        except OSError as exc:
                            cfg_path = ""
                            skip_note = tr("Cannot save {path}: {err}").format(
                                path=str(resolve_basalt_config_path(self.cfg, None) or models_dir), err=exc
                            )
                        if not cfg_path and not skip_note:
                            skip_note = tr("The model was not added to the engine config")
                    if pack_complete:
                        msg = job["done_msg_template"].format(cfg=cfg_path or tr("Engine config file was not found"))
                        if job.get("prev_path"):
                            msg = f"{msg}\n\n" + tr("Previous version kept at {path}").format(path=job["prev_path"])
                        if skip_note:
                            msg = f"{msg}\n\n{skip_note}"
                        if broadcast:
                            self.notify(self.service, msg)
                        elif dlg is not None:
                            info_box(dlg, tr("Models Manager"), msg)
                            if cfg_path:
                                self._offer_engine_restart(dlg)
                        else:
                            self.notify(self.service, msg)
                except Exception as exc:
                    self.notify(
                        self.service,
                        tr("Failed to check models: {err}").format(err=f"{type(exc).__name__}: {exc}"),
                        QSystemTrayIcon.MessageIcon.Warning,
                    )
                if dlg is not None:
                    dlg.reload_models()
            else:
                text = net_error_text(kind, self.t)
                if kind in RESUMABLE_KINDS and not broadcast and dlg is not None:
                    if ask_question(
                        dlg, tr("Models Manager"), tr("{err}\n\nResume the download from where it stopped?").format(err=text), default_yes=True
                    ):
                        job["resume"] = True
                        job["cancelling"] = False
                        job["pct"] = 0
                        job["detail"] = ""
                        self._transfers[name] = job
                        self._start_transfer(name)
                        self._sync_transfers_view()
                        return
                if broadcast or dlg is None:
                    self.notify(self.service, text, QSystemTrayIcon.MessageIcon.Critical)
                else:
                    box = QMessageBox(dlg)
                    box.setIcon(QMessageBox.Icon.Critical)
                    box.setWindowTitle(tr("Error"))
                    box.setText(text)
                    if info:
                        box.setInformativeText(info)
                    box.setStandardButtons(QMessageBox.StandardButton.Ok)
                    _exec_message_box(box)
        finally:
            if not self._transfers:
                self._transfers_settled()

    def _transfers_settled(self):
        """All concurrent downloads have finished: clear busy. Unfinished .part files stay on disk."""
        dlg = self.models_window
        if self._cancel_notice:
            self.notify(self.service, tr("Download stopped"))
        self._cancel_notice = False

        if dlg is not None:
            dlg.set_busy_state(False)
        self._flush_pending_update_checks()

    def _offer_engine_restart(self, parent=None) -> None:
        """The engine reads the config only at start — after a config change offer to restart it.
            One question at a time (parallel transfers must not stack them)."""
        if self._restart_offer_open or not self.is_active():
            return
        self._restart_offer_open = True
        try:
            if ask_question(
                parent,
                tr("Restart Engine"),
                tr("Restart the engine to apply the configuration changes?"),
            ):
                self._stop_backend()
                self._start_backend()
        finally:
            self._restart_offer_open = False

    def _register_downloaded_model(self, dest_path: Path, models_dir: Path) -> str:
        """Ask the alias and write the downloaded model into the engine config. An empty string — the user refused.
            A multi-part pack is registered through its part 1 (the engine finds the sibling files itself)."""
        dest_path = _pack_part1_path(dest_path)
        cfg_file = resolve_basalt_config_path(self.cfg, self._run_sudo)
        data, _ = _resolve_basalt_config(self.cfg, self._run_sudo)
        raw_models = data.get("models")
        entries = [entry for entry in raw_models if isinstance(entry, dict)] if isinstance(raw_models, list) else []
        suggested = suggest_model_alias(dest_path, [str(entry.get("alias") or "") for entry in entries])

        summary: dict = {}
        try:
            summary = gguf_summary(read_basalt_pack_meta(dest_path))
        except Exception:
            summary = {}
        arch = str(summary.get("arch") or "")
        hardware = get_hardware()
        if not hardware.get("gpus"):
            try:
                hardware = warm_hardware()
            except Exception:
                hardware = {}
        profile = _hardware_profile(hardware)
        if hardware.get("gpus") and not profile["blackwell"]:
            if not ask_question(self.models_window, tr("Models Manager"), tr("This machine has no Blackwell GPU (sm_120), so the engine cannot run this model on the GPU. Add it to the config anyway?"), default_yes=False):
                return ""

        alias, ok = QInputDialog.getText(
            self.models_window,
            tr("Add model to engine config"),
            tr("Model: {name}\nConfig: {path}\n\nAlias:").format(
                name=dest_path.name,
                path=str(cfg_file) if cfg_file is not None else tr("Engine config file was not found"),
            ),
            text=suggested,
        )
        if not ok:
            return ""
        final_alias = alias.strip() or suggested

        form = ModelParamsForm(
            self.models_window,
            self.t,
            final_alias,
            arch,
            summary,
            hardware,
            suggest_model_entry(arch, summary, hardware, pack_size=_pack_total_size(dest_path)),
            icon=self.tray_icon_inactive,
        )
        self._params_form = form
        try:
            if form.exec() != QDialog.DialogCode.Accepted:
                return ""
        finally:
            if self._params_form is form:
                self._params_form = None

        cfg_path, _final_alias = register_model_in_config(
            dest_path,
            models_dir,
            self.service,
            cfg=self.cfg,
            alias=final_alias,
            sudo_fn=self._run_sudo,
            entry_defaults=form.values(),
        )
        return cfg_path

    def _rebuild_tray_icons(self):
        icon_theme = str(self.cfg.get("icon_theme", "color"))
        self.tray_icon_active = make_tray_badge_icon(active=True, icon_theme=icon_theme, size=64)
        self.tray_icon_inactive = make_tray_badge_icon(active=False, icon_theme=icon_theme, size=64)

    def _rebuild_menu_icons(self):
        self.ic_start = make_mono_menu_icon("start", 20)
        self.ic_stop = make_mono_menu_icon("stop", 20)
        self.ic_logs = make_mono_menu_icon("logs", 20)
        self.ic_monitor = make_mono_menu_icon("monitor", 20)
        self.ic_models = make_mono_menu_icon("models", 20)
        self.ic_engine = make_mono_menu_icon("bolt", 20)
        self.ic_settings = make_mono_menu_icon("settings", 20)
        self.ic_about = make_mono_menu_icon("about", 20)
        self.ic_quit = make_mono_menu_icon("quit", 20)

    def _apply_menu_icons_visibility(self):
        show_icons = bool(self.cfg.get("show_menu_icons", True))
        self.menu.setIcon(QIcon())
        self.status_action.setIconVisibleInMenu(True)
        for action in (
            self.toggle_action,
            self.log_action,
            self.monitor_action,
            self.models_action,
            self.update_action,
            self.settings_action,
            self.about_action,
            self.quit_action,
        ):
            action.setIconVisibleInMenu(show_icons)

    TRAY_ACTIONS = ("monitor", "log", "toggle", "models", "settings")

    def _tray_click_action(self, key: str, default: str) -> str:
        action = str(self.cfg.get(key) or default).strip().lower()
        return action if action in self.TRAY_ACTIONS else default

    def _run_tray_action(self, action: str) -> None:
        if action == "log":
            self.toggle_log()
        elif action == "toggle":
            self.toggle_service()
        elif action == "models":
            self.open_models_manager()
        elif action == "settings":
            self.open_settings()
        else:
            self.toggle_monitor()

    def _set_wizard_menu_lock(self, locked: bool) -> None:
        for name in ("log_action", "monitor_action", "models_action", "update_action",
                     "settings_action", "about_action"):
            act = getattr(self, name, None)
            if act is not None:
                act.setEnabled(not locked)

    def on_tray_activated(self, reason: QSystemTrayIcon.ActivationReason):
        if self._setup_wizard is not None and reason in (
            QSystemTrayIcon.ActivationReason.Trigger,
            QSystemTrayIcon.ActivationReason.MiddleClick,
        ):
            return
        if reason == QSystemTrayIcon.ActivationReason.Trigger:
            self.refresh_status()
            self._run_tray_action(self._tray_click_action("click_left", "monitor"))
        elif reason == QSystemTrayIcon.ActivationReason.MiddleClick:
            self.refresh_status()
            self._run_tray_action(self._tray_click_action("click_middle", "log"))
        elif reason in (
            QSystemTrayIcon.ActivationReason.Context,
            QSystemTrayIcon.ActivationReason.DoubleClick,
        ):
            self.refresh_status()

    @property
    def service(self) -> str:
        return str(self.cfg.get("service", DEFAULT_SERVICE))

    @property
    def launch_mode(self) -> str:
        mode = str(self.cfg.get("launch_mode", "daemon"))
        return mode if mode in ("daemon", "command") else "daemon"

    def sudo_password_stored(self) -> bool:
        return bool(str(self.cfg.get("sudo_pass_hash") or "") and str(self.cfg.get("sudo_pass_salt") or ""))

    def forget_sudo_password(self) -> None:
        self.cfg.pop("sudo_pass_hash", None)
        self.cfg.pop("sudo_pass_salt", None)
        self.password = ""
        self._pass_denied_until = 0.0
        save_config(self.cfg)

    def prompt_sudo_password(self, parent=None) -> bool:
        """Ask the password, compare with the stored hash, verify via sudo and remember the hash."""
        if self._pass_prompt_open:
            return False
        self._pass_prompt_open = True
        try:
            stored_hash = str(self.cfg.get("sudo_pass_hash") or "")
            stored_salt = str(self.cfg.get("sudo_pass_salt") or "")
            for _ in range(3):
                prompt = tr("Enter the sudo password (the saved one):") if self.sudo_password_stored() else tr("Enter root password:")
                password, ok = QInputDialog.getText(
                    parent,
                    tr("Authentication"),
                    prompt,
                    QLineEdit.EchoMode.Password,
                )
                if not ok or not password:
                    self._pass_denied_until = time.monotonic() + 60
                    return False
                if stored_hash and stored_salt and not hmac.compare_digest(
                    sudo_password_hash(password, stored_salt), stored_hash
                ):
                    warn_box(parent, tr("Error"), tr("Incorrect password! Exiting."))
                    continue
                if not verify_password(password):
                    warn_box(parent, tr("Error"), tr("Incorrect password! Exiting."))
                    if self.sudo_password_stored():
                        self.cfg.pop("sudo_pass_hash", None)
                        self.cfg.pop("sudo_pass_salt", None)
                        stored_hash = stored_salt = ""
                        save_config(self.cfg)
                    continue
                self.password = password
                self._pass_denied_until = 0.0
                if not self.sudo_password_stored():
                    salt = make_sudo_password_salt()
                    self.cfg["sudo_pass_salt"] = salt
                    self.cfg["sudo_pass_hash"] = sudo_password_hash(password, salt)
                    save_config(self.cfg)
                return True
            self._pass_denied_until = time.monotonic() + 60
            return False
        finally:
            self._pass_prompt_open = False

    def ensure_sudo_password(self, interactive: bool = True, force: bool = False) -> bool:
        if self.password:
            return True
        if force:
            self._pass_denied_until = 0.0
        if not interactive or QThread.currentThread() is not self._gui_thread:
            return False
        if time.monotonic() < self._pass_denied_until:
            return False
        return self.prompt_sudo_password()

    def set_sudo_password_interactively(self, parent=None) -> bool:
        """The 'Set...' button in settings: the password is typed and verified at once, kept in memory until exit."""
        current = self.password
        self.password = ""
        if not self.prompt_sudo_password(parent):
            self.password = current
            return False
        return True

    def _run_sudo(self, args: list[str], body: str | None = None) -> subprocess.CompletedProcess:
        if not self.ensure_sudo_password():
            return subprocess.CompletedProcess(["sudo", *args], 1, "", tr("sudo password was not provided"))
        stdin = self.password + "\n"
        if body is not None:
            stdin += body
        return subprocess.run(
            ["sudo", "-S", *args],
            input=stdin,
            text=True,
            capture_output=True,
        )

    def resolved_monitor_url(self) -> str:
        return resolve_monitor_url(self.cfg, self._run_sudo)

    def resolved_api_key(self) -> str:
        return resolve_api_key(self.cfg, self._run_sudo)

    def basalt_model_ids(self) -> dict[str, str]:
        return _basalt_config_model_ids(self.cfg, self._run_sudo)

    def unregister_model_in_config(self, model_path: Path) -> str:
        """Remove the deleted model's entry from the engine config. '' on success, error text otherwise."""
        try:
            cfg_file = resolve_basalt_config_path(self.cfg, self._sudo_noninteractive)
            if cfg_file is None or not cfg_file.is_file():
                return ""
            remove_model_from_config(cfg_file, model_path, self._run_sudo)
        except Exception as exc:
            return str(exc)
        return ""

    def is_active(self) -> bool:
        if self.launch_mode == "command":
            proc = self._cmd_proc
            if proc is not None:
                if proc.poll() is None:
                    return True
                self._cmd_proc = None
            cmd = str(self.cfg.get("launch_command") or "").strip()
            if _command_process_pids(cmd):
                return True
            if self._cmd_group_id is not None:
                if _process_group_pids(self._cmd_group_id):
                    return True
                self._cmd_group_id = None
            return False
        try:
            plain = subprocess.run(
                ["systemctl", "is-active", "--quiet", self.service], text=True, capture_output=True
            )
            if plain.returncode in (0, 1, 3, 4):
                return plain.returncode == 0
        except Exception:
            pass
        res = self._run_sudo(["systemctl", "is-active", "--quiet", self.service])
        return res.returncode == 0

    def _engine_config_has_models(self) -> bool | None:
        """None — could not check; otherwise — whether the engine config has at least one model."""
        try:
            cfg_file = resolve_basalt_config_path(self.cfg, self._sudo_noninteractive)
            if cfg_file is None or not cfg_file.is_file():
                return None
            raw, err = read_text_file_privileged(cfg_file, self._sudo_noninteractive)
            if err and not raw.strip():
                return None
            data = json.loads(raw)
        except Exception:
            return None
        if not isinstance(data, dict):
            return None
        models = data.get("models")
        if isinstance(models, list):
            for item in models:
                value = str(item.get("model") or "") if isinstance(item, dict) else str(item)
                if value.strip():
                    return True
            return False
        if isinstance(models, str) and models.strip():
            return True
        value = data.get("model")
        if isinstance(value, str) and value.strip():
            return True
        return False

    def _begin_engine_spin(self) -> None:
        self._engine_starting = True
        self._engine_starting_until = time.monotonic() + 60.0
        if not self.spin_timer.isActive():
            self.spin_timer.start()
        self._sync_tray_visuals()

    def _update_engine_spin(self) -> None:
        if self._engine_starting and (self._service_active_cache or time.monotonic() > self._engine_starting_until):
            self._engine_starting = False

    def _start_backend(self) -> tuple[bool, str]:
        candidate = self._engine_config_candidate()
        if candidate is not None:
            seed_err = self._ensure_engine_config_seed(candidate, self._resolved_port())
            if seed_err:
                self.notify(
                    self.service,
                    tr("The engine config file could not be created: {err}").format(err=seed_err),
                    QSystemTrayIcon.MessageIcon.Warning,
                )
                return False, seed_err
        if self._engine_config_has_models() is False:
            return False, tr("the engine config has no models yet — add a model in the models manager first")
        if self.launch_mode == "command":
            if self.is_active():
                return True, ""
            cmd = str(self.cfg.get("launch_command") or "").strip()
            if not cmd:
                return False, "launch command is empty"
            env = os.environ.copy()
            cmd_log = command_log_path(self.cfg)
            try:
                cmd_log.parent.mkdir(parents=True, exist_ok=True)
                _rotate_command_log(cmd_log)
                log_fh = cmd_log.open("ab")
            except Exception as exc:
                return False, str(exc)

            try:
                try:
                    argv = shlex.split(cmd)
                except ValueError:
                    argv = ["bash", "-lc", cmd]
                self._cmd_proc = subprocess.Popen(
                    argv,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=log_fh,
                    stderr=log_fh,
                    start_new_session=True,
                    close_fds=True,
                )
                self._cmd_group_id = os.getpgid(self._cmd_proc.pid)
                self._begin_engine_spin()
                return True, ""
            except Exception as exc:
                self._cmd_proc = None
                return False, str(exc)
            finally:
                try:
                    log_fh.close()
                except Exception:
                    pass

        res = self._run_sudo(["systemctl", "start", self.service])
        ok = res.returncode == 0
        if ok:
            self._begin_engine_spin()
        return ok, res.stderr.strip()

    def _stop_command_backend(self, command: str) -> tuple[bool, str]:
        child = self._cmd_proc
        child_group_id = self._cmd_group_id
        self._cmd_proc = None
        self._cmd_group_id = None
        matching_pids = set(_command_process_pids(command))

        if child is not None and child.poll() is None:
            matching_pids.add(child.pid)

        if child_group_id is not None:
            matching_pids.update(_process_group_pids(child_group_id))

        if matching_pids:
            matching_pids.update(_process_tree_pids(matching_pids))

        if not matching_pids:
            return True, ""

        child_stopped = True
        if child is not None and child.pid in matching_pids and child.poll() is None:
            try:
                os.killpg(os.getpgid(child.pid), signal.SIGTERM)
            except ProcessLookupError:
                pass
            except Exception:
                try:
                    child.terminate()
                except Exception:
                    pass

            try:
                child.wait(timeout=4)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(os.getpgid(child.pid), signal.SIGKILL)
                except ProcessLookupError:
                    pass
                except Exception:
                    try:
                        child.kill()
                    except Exception:
                        pass
                try:
                    child.wait(timeout=2)
                except Exception:
                    pass

            if child.poll() is None:
                child_stopped = False

        external_pids = [pid for pid in matching_pids if child is None or pid != child.pid]
        failed: list[str] = []
        for pid in external_pids:
            if not _pid_is_alive(pid):
                continue
            try:
                os.kill(pid, signal.SIGTERM)
            except ProcessLookupError:
                continue
            except Exception as exc:
                failed.append(str(exc))

        for _ in range(10):
            if all(not _pid_is_alive(pid) for pid in external_pids):
                break
            QThread.msleep(200)

        for pid in external_pids:
            if not _pid_is_alive(pid):
                continue
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                continue
            except Exception as exc:
                failed.append(str(exc))

        QThread.msleep(200)
        remaining = [pid for pid in external_pids if _pid_is_alive(pid)]
        if remaining or not child_stopped:
            details = [f"pid {pid}" for pid in remaining]
            details.extend(failed)
            return False, ", ".join(details) or "command process did not stop"

        return True, ""

    def _stop_backend(self) -> tuple[bool, str]:
        self._engine_starting = False
        self._model_spin = []
        if self.launch_mode == "command":
            cmd = str(self.cfg.get("launch_command") or "").strip()
            return self._stop_command_backend(cmd)

        res = self._run_sudo(["systemctl", "stop", self.service])
        return (res.returncode == 0), res.stderr.strip()

    def _any_window_open(self) -> bool:
        return any(
            w is not None and w.isVisible()
            for w in (self.settings_window, self.about_window, self.log_window,
                      self.monitor_window, self.models_window, self._bench_window)
        )

    def _effective_poll_ms(self) -> int:
        base = max(int(self.cfg.get("poll_ms", 5000)), 500)
        return min(base, 2000) if self._any_window_open() else base

    def _apply_poll_interval(self) -> None:
        interval = self._effective_poll_ms()
        if interval != self.timer.interval():
            self.timer.setInterval(interval)

    @staticmethod
    def _set_action_text(action, text: str) -> None:
        if action.text() != text:
            action.setText(text)

    def refresh_status(self):
        svc = self.service
        show_icons = bool(self.cfg.get("show_menu_icons", True))
        self._service_active_cache = self.is_active()
        self._update_engine_spin()
        if not self._service_active_cache:
            self._autostart_model_load = False
            if self._loaded_models:
                self._loaded_models = []
            if self._model_spin:
                self._model_spin = []
            if self.models_window is not None:
                self.models_window.apply_server_states({})
            if self._config_dialog is not None:
                self._config_dialog.apply_loaded_models([])
        self.status_action.setIcon(self.ic_active if self._service_active_cache else self.ic_inactive)
        self.status_action.setIconVisibleInMenu(True)
        if self._service_active_cache:
            self._set_action_text(self.status_action, tr("Service status: active"))
            self.toggle_action.setIcon(self.ic_stop if show_icons else QIcon())
            self._set_action_text(self.toggle_action, tr("Stop {service}").format(service=svc))
        else:
            self._set_action_text(self.status_action, tr("Service status: inactive"))
            self.toggle_action.setIcon(self.ic_start if show_icons else QIcon())
            self._set_action_text(self.toggle_action, tr("Start {service}").format(service=svc))

        self._sync_tray_visuals()
        self._refresh_loaded_models()
        if self._autostart_model_load and time.monotonic() > self._autostart_model_deadline:
            self._autostart_model_load = False
            self.notify(
                self.service,
                tr("The engine is running, but the server did not respond in time to load the model automatically"),
                QSystemTrayIcon.MessageIcon.Warning,
            )

        self.log_action.setIcon(self.ic_logs if show_icons else QIcon())
        self._set_action_text(self.log_action, tr("View Logs"))
        self.monitor_action.setIcon(self.ic_monitor if show_icons else QIcon())
        self._set_action_text(self.monitor_action, tr("Monitoring"))
        self.models_action.setIcon(self.ic_models if show_icons else QIcon())
        self._set_action_text(self.models_action, tr("Models Manager"))
        self.update_action.setIcon(self.ic_engine if show_icons else QIcon())
        self._set_action_text(self.update_action, self._engine_menu_text())
        self.settings_action.setIcon(self.ic_settings if show_icons else QIcon())
        self._set_action_text(self.settings_action, tr("Settings"))
        self.about_action.setIcon(self.ic_about if show_icons else QIcon())
        self._set_action_text(self.about_action, tr("About"))
        self.quit_action.setIcon(self.ic_quit if show_icons else QIcon())
        self._set_action_text(self.quit_action, tr("Quit"))
        self._apply_poll_interval()

    def notify(self, title: str, message: str, icon_type=QSystemTrayIcon.MessageIcon.Information):
        self.tray.showMessage(title, message, icon_type, 4000)

    def toggle_monitor(self):
        if self.monitor_window is not None and self.monitor_window.isVisible():
            self.monitor_window.close()
            return
        self.open_monitor()

    def open_monitor(self):
        url = self.resolved_monitor_url()
        win = self.monitor_window
        if win is not None and win.isVisible():
            if win.url != url:
                win.set_url(url)
            win.show()
            win.raise_()
            win.activateWindow()
            return
        win = MonitorWindow(
            url=url,
            service=self.service,
            t=self.t,
            icon=self._current_tray_icon(),
            cfg=self.cfg,
        )
        self.monitor_window = win
        win.destroyed.connect(lambda *_a, d=win: self._monitor_window_closed(d))
        win.show()
        win.raise_()
        win.activateWindow()

    def _monitor_window_closed(self, win) -> None:
        if self.monitor_window is win:
            self.monitor_window = None

    def _resolve_partial_download_meta(self, part_item: dict, owner: str, catalog: dict | None = None) -> tuple[str, str]:
        url = str(part_item.get("url") or "").strip()
        oid = str(part_item.get("oid") or "").strip().lower()
        fname = str(part_item.get("name") or "").strip()
        if url and oid:
            return url, oid
        try:
            trees = catalog if catalog is not None else fetch_hf_models_catalog(owner=owner)[1]
            for repo, tree in trees.items():
                entry = tree.get(fname)
                if entry:
                    if not url:
                        url = f"https://huggingface.co/{repo}/resolve/main/{fname}"
                    if not oid:
                        lfs = entry.get("lfs") or {}
                        oid = str(lfs.get("oid") or "").strip().lower()
                    break
        except Exception:
            pass
        return url, oid

    def _handle_partial_downloads_on_open(self, models_dir: Path, owner: str, catalog: dict | None = None) -> bool:
        if self.transfer_busy():
            return True
        partials = [pitem for pitem in find_partial_downloads(models_dir) if pitem["part_path"].is_file()]
        if not partials:
            return True

        parent = self.models_window if (self.models_window is not None and self.models_window.isVisible()) else None
        total_part = 0
        for pitem in partials:
            try:
                total_part += int(pitem.get("size") or 0)
            except (TypeError, ValueError):
                pass

        box = QMessageBox(parent)
        box.setIcon(QMessageBox.Icon.Question)
        box.setWindowIcon(make_question_icon())
        box.setWindowTitle(tr("Partial Download Found"))
        box.setText(
            tr("Found {count} unfinished downloads ({size} on disk). Resume them all?").format(
                count=len(partials), size=format_bytes(total_part, self.t)
            )
        )
        resume_btn = box.addButton(tr("Resume all"), QMessageBox.ButtonRole.AcceptRole)
        box.addButton(tr("Not now"), QMessageBox.ButtonRole.RejectRole)
        box.setDefaultButton(resume_btn)
        _exec_message_box(box)
        clicked = box.clickedButton()

        if clicked == resume_btn:
            missing_url = 0
            for pitem in partials:
                url, oid = self._resolve_partial_download_meta(pitem, owner=owner, catalog=catalog)
                if not url:
                    missing_url += 1
                    continue
                self.start_model_download(
                    url=url,
                    dest_path=pitem["dest_path"],
                    models_dir=models_dir,
                    expected_oid=oid,
                    done_msg_template=tr("Downloaded {name} to {dir}\nConfig: {cfg}").format(
                        name=pitem["name"],
                        dir=str(models_dir),
                        cfg="{cfg}",
                    ),
                    resume=True,
                    expected_size=(pitem.get("src") or {}).get("size"),
                )
            if missing_url:
                self.notify(
                    self.service,
                    tr("Download URL for model was not found"),
                    QSystemTrayIcon.MessageIcon.Warning,
                )
            return True
        return False

    def open_models_manager(self):
        owner = str(self.cfg.get("hf_owner") or DEFAULT_HF_OWNER)
        self.open_models_manager_window(None, owner)

    def open_models_manager_window(self, models_dir: Path | None, owner: str):
        current_icon = self._current_tray_icon()
        if self.models_window is not None and self.models_window.isVisible():
            self.models_window.raise_()
            self.models_window.activateWindow()
            return
        self.models_window = ModelsManagerDialog(models_dir, owner, self.service, self.t, current_icon, self, self.cfg)
        self._partial_prompted_for = None
        self.models_window.data_ready.connect(self._on_models_data_ready)
        self.models_window.show()
        self.models_window.raise_()
        self.models_window.activateWindow()
        cache = self._models_cache
        if cache is not None:
            try:
                resolved = models_dir if models_dir is not None \
                    else resolve_models_dir(self.cfg, self._sudo_noninteractive)
            except OSError:
                resolved = None
            if resolved is not None and str(resolved) == str(cache.get("models_dir")) \
                    and cache.get("owner") == owner \
                    and cache.get("fingerprint") is not None \
                    and cache.get("fingerprint") == _models_dir_fingerprint(resolved) \
                    and cache.get("payload"):
                self.models_window.start_cached_load(cache["payload"])
                return
        self.models_window.start_initial_load()

    def _on_models_data_ready(self, models_dir: str):
        """The first data load in a new window is done: questions about resume can be asked."""
        if self.models_window is None or self._partial_prompted_for is self.models_window:
            return
        self._partial_prompted_for = self.models_window
        owner = str(self.cfg.get("hf_owner") or DEFAULT_HF_OWNER)
        self._handle_partial_downloads_on_open(Path(models_dir), owner, self.models_window._catalog)

    def _sudo_noninteractive(self, args: list[str], body: str | None = None) -> subprocess.CompletedProcess:
        """sudo without the ability to ask for a password (for background checks): either a ticket/cache exists, or an error."""
        stdin = ""
        if body is not None:
            stdin = body
        return subprocess.run(["sudo", "-n", *args], input=stdin, text=True, capture_output=True)

    def _update_check_interval_h(self) -> int:
        try:
            return int(self.cfg.get("update_check_interval_h", 24))
        except (TypeError, ValueError):
            return 24

    def _apply_update_timer(self):
        hours = self._update_check_interval_h()
        if hours > 0:
            self._update_timer.setInterval(hours * 3600 * 1000)
            if not self._update_timer.isActive():
                self._update_timer.start()
        else:
            self._update_timer.stop()

    def _start_update_checks(self):
        self._apply_update_timer()
        if self._update_check_interval_h() > 0:
            QTimer.singleShot(4000, self._run_update_check)

    def _run_update_check(self):
        if getattr(self, "_setup_wizard", None) is not None:
            self._update_check_pending = True
            return
        if self.transfer_busy():
            self._update_check_pending = True
            return
        if self._update_check_thread is not None:
            return
        worker = EngineUpdateCheckWorker(self.service, self._sudo_noninteractive)
        thread = start_worker(worker, self.app, {"done": self._on_update_check_done})
        self._update_check_thread = thread
        self._update_check_worker = worker

    def _on_update_check_done(self, ok: bool, local: str, remote: str, url: str, err: str):
        self._update_check_thread = None
        self._update_check_worker = None
        if ok and local and local != self._engine_ver:
            self._engine_ver = local
            self.update_action.setText(self._engine_menu_text())
        if not ok or not _is_newer_version(remote, local):
            return
        if remote == self._update_prompted_version:
            return
        self._update_prompted_version = remote
        if self.transfer_busy():
            self._update_pending_offer = (remote, url, local)
            return
        self._offer_update(remote, url, local)

    def _offer_update(self, remote: str, url: str, local: str):
        if self.transfer_busy():
            self._update_pending_offer = (remote, url, local)
            return
        if not local:
            self._start_engine_install(remote, url)
            return
        prompt = tr("New engine version available: {remote} (current: {local}). Update now?").format(remote=remote, local=local)
        if ask_question(None, tr("Update Engine"), prompt):
            self._start_engine_install(remote, url)

    def _flush_pending_update_checks(self):
        """After a resume finishes: catch up the deferred check and the deferred offer."""
        if self._update_pending_offer is not None:
            remote, url, local = self._update_pending_offer
            self._update_pending_offer = None
            QTimer.singleShot(1500, lambda: self._offer_update(remote, url, local))
        if self._update_check_pending:
            self._update_check_pending = False
            QTimer.singleShot(1500, self._run_update_check)

    def _engine_menu_text(self) -> str:
        if self._engine_install_thread is not None:
            return tr("Installing engine… {pct}%").format(pct=self._engine_install_pct)
        if self._engine_ver:
            return tr("Engine ({version})…").format(version=self._engine_ver)
        return tr("Engine…")

    def _warm_engine_version(self):
        """Background read of the local engine version — noninteractive sudo only, no popup passwords."""
        if self._local_ver_thread is not None:
            return
        worker = EngineLocalVersionWorker(self.service, self._sudo_noninteractive)
        thread = start_worker(worker, self.app, {"done": self._on_local_engine_ver})
        self._local_ver_thread = thread
        self._local_ver_worker = worker

    def _on_local_engine_ver(self, ver: str):
        self._local_ver_thread = None
        self._local_ver_worker = None
        if ver and ver != self._engine_ver:
            self._engine_ver = ver
            self.update_action.setText(self._engine_menu_text())

    def open_engine_versions(self):
        if self._engine_releases_thread is not None:
            return
        dlg = EngineVersionDialog(self._engine_ver, self._current_tray_icon(), self.cfg)
        self._engine_ver_window = dlg
        worker = EngineReleasesWorker(self.service, self._sudo_noninteractive, self._engine_ver)
        thread = start_worker(worker, self.app, {"done": self._on_engine_releases})
        self._engine_releases_thread = thread
        self._engine_releases_worker = worker
        try:
            accepted = dlg.exec() == QDialog.DialogCode.Accepted
        finally:
            self._engine_ver_window = None
        if not accepted or not dlg.picked:
            return
        rel = dlg.picked
        latest = str(dlg.releases[0].get("tag") or "") if dlg.releases else ""
        self._install_engine_version(str(rel.get("tag") or ""), str(rel.get("url") or ""), self._engine_ver, latest)

    def _on_engine_releases(self, ok: bool, releases: list, local: str, err: str):
        self._engine_releases_thread = None
        self._engine_releases_worker = None
        if local and local != self._engine_ver:
            self._engine_ver = local
            self.update_action.setText(self._engine_menu_text())
        dlg = self._engine_ver_window
        if dlg is None:
            return
        if local:
            dlg.set_current(local)
        if not ok:
            dlg.set_error("Failed to load engine releases: {err}", err=err or "error")
            return
        if not releases:
            dlg.set_error("No engine releases found in the repository.")
            return
        dlg.set_releases(releases)

    def _engine_checks_disabled(self) -> bool:
        return self._update_check_interval_h() <= 0

    def _set_engine_update_checks(self, enabled: bool):
        if enabled:
            if self._update_check_interval_h() <= 0:
                self.cfg["update_check_interval_h"] = 24
        else:
            self.cfg["update_check_interval_h"] = 0
        save_config(self.cfg)
        self._apply_update_timer()

    def _install_engine_version(self, tag: str, url: str, local: str, latest: str):
        if not tag or not url:
            return
        downgrade = bool(local) and _is_newer_version(local, tag)
        title = tr("Engine Version")
        if downgrade:
            if not ask_question(
                self,
                title,
                tr(
                    "Version {version} is lower than the installed {current}. After installing it, "
                    "automatic engine update checks will be disabled (otherwise the app will immediately "
                    "offer to update back to {latest}). Install anyway?"
                ).format(version=tag, current=local, latest=latest or tag),
            ):
                return
        elif local and not _is_newer_version(tag, local):
            if not ask_question(self, title, tr("Version {version} is already installed. Reinstall anyway?").format(version=tag)):
                return
        else:
            if not ask_question(
                self,
                title,
                tr("Install engine version {version}? The currently installed version is {current}.").format(
                    version=tag, current=local or "unknown"
                ),
            ):
                return
        checks_were_off = self._engine_checks_disabled()
        self._start_engine_install(tag, url, downgrade=downgrade, latest=latest, checks_were_off=checks_were_off)

    def _engine_dir_path(self) -> Path | None:
        raw = str(self.cfg.get("engine_dir") or "").strip()
        if not raw:
            return None
        target = Path(raw)
        return target if str(target) not in ("", "/") else None

    def _engine_config_candidate(self) -> Path | None:
        try:
            return resolve_basalt_config_path(self.cfg, self._sudo_noninteractive)
        except Exception:
            return None

    def _resolved_port(self) -> int:
        try:
            port = urlsplit(self.resolved_monitor_url()).port
        except ValueError:
            return ENGINE_DEFAULT_PORT
        return int(port) if port else ENGINE_DEFAULT_PORT

    def _setup_needed(self) -> bool:
        if not bool(self.cfg.get("setup_done")):
            return True
        target = self._engine_dir_path()
        if target is not None and not _engine_bin_path(target).is_file():
            return True
        if self._engine_config_candidate() is None:
            return True
        try:
            models = resolve_models_dir(self.cfg, self._sudo_noninteractive)
        except Exception:
            models = None
        return models is None or not models.is_dir()

    def _detect_engine_setup(self) -> dict:
        target = str(self.cfg.get("engine_dir") or "").strip() or str(ENGINE_DEFAULT_DIR)
        config_raw = str(self.cfg.get("basalt_config") or "").strip()
        if config_raw:
            config_path = os.path.expanduser(config_raw)
        else:
            in_target = _engine_config_path(Path(target))
            config_path = str(in_target) if in_target.is_file() else str(ENGINE_DEFAULT_CONFIG)
        try:
            detected_cfg = resolve_basalt_config_path(self.cfg, self._sudo_noninteractive)
        except Exception:
            detected_cfg = None
        config_found = ""
        if detected_cfg is not None and detected_cfg.is_file():
            if os.path.realpath(str(detected_cfg)) != os.path.realpath(config_path):
                config_found = str(detected_cfg)
        models = str(self.cfg.get("models_dir") or "").strip() or str(DEFAULT_MODELS_DIR)
        try:
            port = self._resolved_port()
        except Exception:
            port = ENGINE_DEFAULT_PORT
        try:
            target_path = Path(target)
            found = _engine_bin_path(target_path).is_file() or (target_path / "VERSION").is_file()
        except OSError:
            found = False
        return {
            "install_dir": target,
            "config_path": config_path,
            "config_found": config_found,
            "models_dir": models,
            "port": port,
            "engine_found": found,
        }

    def _engine_setup_plan(self) -> dict | None:
        target = self._engine_dir_path()
        if target is None:
            return None
        launch_mode = str(self.cfg.get("launch_mode") or "daemon")
        config_raw = str(self.cfg.get("basalt_config") or "").strip()
        config_path = Path(config_raw) if config_raw else _engine_config_path(target)
        return {
            "install_dir": str(target),
            "config_path": str(config_path),
            "models_dir": str(self.cfg.get("models_dir") or "").strip(),
            "port": self._resolved_port(),
            "launch_mode": launch_mode,
            "mode": "fresh_command" if launch_mode == "command" else "fresh_unit",
            "skip_download": False,
        }

    def _open_setup_wizard(self):
        if self._setup_wizard is not None:
            return
        if not get_hardware() and self._hw_warm_thread is None:
            worker = HardwareWarmWorker()
            thread = start_worker(worker, self.app, {"done": self._on_hw_warm})
            self._hw_warm_thread = thread
            self._hw_warm_worker = worker
            return
        try:
            detected = self._detect_engine_setup()
        except Exception:
            detected = {}
        self._setup_wizard = SetupWizardDialog(self.cfg, detected, self._current_tray_icon())
        self._set_wizard_menu_lock(True)
        self._setup_wizard.exec()
        self._on_setup_wizard_closed(self._setup_wizard)

    def _on_hw_warm(self):
        self._hw_warm_thread = None
        self._hw_warm_worker = None
        self._open_setup_wizard()

    def _on_setup_wizard_closed(self, dlg: SetupWizardDialog):
        self._setup_wizard = None
        self._set_wizard_menu_lock(False)
        choice = dlg.choice if isinstance(dlg.choice, dict) else None
        if choice is not None:
            self._apply_setup_settings(choice)
            self.refresh_status()
            if choice.get("skip_download"):
                self.notify(self.service, tr("Setup settings saved. Download a model to start the engine."))
                self._auto_register_models()
                QTimer.singleShot(400, self.open_models_manager)
            else:
                self._fetch_latest_for_setup(choice)
        if self._update_check_pending:
            self._update_check_pending = False
            QTimer.singleShot(1500, self._run_update_check)
        else:
            self._start_update_checks()

    def _auto_register_models(self) -> None:
        """After the first setup: *.basalt files from the models directory missing from the engine
            config are offered for registration with a single question (parameters — machine suggestion)."""
        try:
            cfg_file = resolve_basalt_config_path(self.cfg, self._sudo_noninteractive)
            if cfg_file is None or not cfg_file.is_file():
                return
            models_raw = str(self.cfg.get("models_dir") or "").strip()
            models_dir = Path(os.path.expanduser(models_raw)) if models_raw else None
            if models_dir is None or not models_dir.is_dir():
                return
            files = sorted(models_dir.glob("*.basalt"))
            if not files:
                return
            raw, err = read_text_file_privileged(cfg_file, self._sudo_noninteractive)
            if err and not raw.strip():
                return
            try:
                data = json.loads(raw)
            except ValueError:
                return
            if not isinstance(data, dict):
                return
            models_list = data.get("models")
            if not isinstance(models_list, list):
                models_list = []
                data["models"] = models_list
            listed: set[str] = set()
            aliases: list[str] = []
            for item in models_list:
                value = ""
                if isinstance(item, dict):
                    value = str(item.get("model") or "").strip()
                    aliases.append(str(item.get("alias") or ""))
                elif isinstance(item, str):
                    value = item.strip()
                if value:
                    listed.add(os.path.realpath(value))
                    listed.add(os.path.basename(value))
            missing = [f for f in files if os.path.realpath(str(f)) not in listed and f.name not in listed]
            bare = [
                item for item in models_list
                if isinstance(item, dict)
                and str(item.get("model") or "").strip()
                and not any(k in item for k in ("kv", "max-context", "gpu"))
            ]
            if bare and not get_hardware():
                warm_hardware()
                if not get_hardware():
                    bare = []
            if not missing and not bare:
                return
            if missing and bare:
                text = tr("Found {count} model files in {dir} that are not in the engine config, and {bare} entries without hardware-tuned parameters. Add and configure them?").format(
                    count=len(missing), bare=len(bare), dir=models_dir
                )
            elif missing:
                text = tr("Found {count} model files in {dir} that are not in the engine config. Add them to the config?").format(
                    count=len(missing), dir=models_dir
                )
            else:
                text = tr("{bare} model entries in the engine config have no parameters tuned for this machine. Configure them for this hardware?").format(
                    bare=len(bare)
                )
            if not ask_question(self, tr("Missing Models"), text):
                return
            self.app.setOverrideCursor(Qt.CursorShape.WaitCursor)
            try:
                hardware = warm_hardware()
                entries = [item for item in models_list if isinstance(item, dict)]
                added = 0
                tuned = 0
                for f in missing:
                    alias = suggest_model_alias(f, aliases)
                    summary: dict = {}
                    try:
                        summary = gguf_summary(read_basalt_pack_meta(f))
                    except Exception:
                        summary = {}
                    arch = str(summary.get("arch") or "")
                    entry: dict = {"alias": alias, "model": str(f)}
                    if arch and hardware:
                        for key, value in suggest_model_entry(arch, summary, hardware).items():
                            entry.setdefault(key, value)
                    else:
                        for key, value in _model_entry_defaults(entries, alias).items():
                            entry.setdefault(key, value)
                    models_list.append(entry)
                    entries.append(entry)
                    aliases.append(alias)
                    added += 1
                for item in bare:
                    path = Path(os.path.expanduser(str(item.get("model") or "")))
                    if not path.is_file():
                        continue
                    summary = {}
                    try:
                        summary = gguf_summary(read_basalt_pack_meta(path))
                    except Exception:
                        summary = {}
                    arch = str(summary.get("arch") or "")
                    if not arch or not hardware:
                        continue
                    for key, value in suggest_model_entry(arch, summary, hardware).items():
                        item.setdefault(key, value)
                    tuned += 1
                if added == 0 and tuned == 0:
                    return
                werr = write_text_file_privileged(
                    cfg_file, json.dumps(data, ensure_ascii=False, indent=2) + "\n", self._run_sudo
                )
            finally:
                self.app.restoreOverrideCursor()
            if werr:
                self.notify(
                    self.service,
                    tr("Models could not be added to the engine config: {err}").format(err=werr),
                    QSystemTrayIcon.MessageIcon.Critical,
                )
                return
            self._monitor_cache = (0.0, "", "")
            self.notify(
                self.service,
                tr("Added {count} models to the engine config.").format(count=added)
                + (tr(" Configured {count} entries for this hardware.").format(count=tuned) if tuned else ""),
            )
        except Exception:
            pass

    def _migrate_engine_config(self, source: Path, dest: Path) -> str:
        """Copy the engine config into home (model paths -> absolute). '' on success, error text otherwise."""
        text, err = read_text_file_privileged(source, self._run_sudo)
        if err and not text.strip():
            return err
        try:
            data = json.loads(text)
        except Exception:
            return tr("the file {path} is not valid JSON").format(path=source)
        if not isinstance(data, dict):
            return tr("the engine config in {path} is not an object").format(path=source)
        models = data.get("models")
        if isinstance(models, list):
            base = source.parent
            for entry in models:
                if not isinstance(entry, dict):
                    continue
                raw = entry.get("model")
                if not isinstance(raw, str) or not raw.strip():
                    continue
                expanded = os.path.expanduser(raw.strip())
                if not os.path.isabs(expanded):
                    entry["model"] = str((base / expanded).resolve())
        new_text = json.dumps(data, ensure_ascii=False, indent=2) + "\n"
        return _write_text_file(dest, new_text, self._run_sudo)

    def _rewrite_unit_config(self, target: Path, config_path: Path, lazy: bool = False) -> str:
        """Rewrite the systemd unit with the new --config (and --lazy per the autostart flag). '' on success, warning text otherwise."""
        if not self.ensure_sudo_password():
            return tr("The systemd unit still points to the old engine config: the administrator password was not provided.")
        err = write_text_file_privileged(Path(f"/etc/systemd/system/{self.service}.service"),
                                         _engine_unit_text(self.service, target, config_path, lazy=lazy), self._run_sudo)
        if err:
            return tr("The systemd unit could not be updated: {err}").format(err=err)
        res = self._run_sudo(["systemctl", "daemon-reload"])
        if getattr(res, "returncode", 1) != 0:
            return tr("The systemd unit was updated, but daemon-reload failed: {err}").format(
                err=str(getattr(res, "stderr", "") or "").strip() or "systemctl daemon-reload"
            )
        return ""

    def _unit_exists(self) -> bool:
        return Path(f"/etc/systemd/system/{self.service}.service").is_file()

    def _sync_autostart_lazy(self) -> tuple[bool, bool, bool]:
        """
            Bring the --lazy token in the launch command and in the systemd unit in line with the
            'Load the engine on app start' checkbox: with autostart on the engine must not preload the first
            model (--lazy), otherwise the model chosen in the app is pulled by swap only after the first
            has fully loaded. The unit is edited surgically (only the ExecStart line, the rest as is).
            Returns (command changed, unit changed, all ok)."""
        lazy = bool(self.cfg.get("autostart_on_launch", True))
        cmd_changed = False
        unit_changed = False
        ok = True
        cmd = str(self.cfg.get("launch_command") or "").strip()
        if cmd:
            new_cmd = _set_flag_token(cmd, "--lazy", lazy)
            if new_cmd != cmd:
                self.cfg["launch_command"] = new_cmd
                cmd_changed = True
                if self.launch_mode != "daemon":
                    self.notify(self.service, tr("The launch command was updated to match the engine autostart setting."))
        if self._unit_exists():
            unit_path = Path(f"/etc/systemd/system/{self.service}.service")
            try:
                text = unit_path.read_text(encoding="utf-8")
            except OSError:
                text = ""
            new_text, unit_delta = _set_unit_exec_flag(text, "--lazy", lazy)
            if unit_delta:
                if not self.ensure_sudo_password():
                    self.notify(self.service, tr("The systemd unit still points to the old engine config: the administrator password was not provided."), QSystemTrayIcon.MessageIcon.Warning)
                    ok = False
                else:
                    err = write_text_file_privileged(unit_path, new_text, self._run_sudo)
                    if err:
                        self.notify(self.service, tr("The systemd unit could not be updated: {err}").format(err=err), QSystemTrayIcon.MessageIcon.Warning)
                        ok = False
                    else:
                        res = self._run_sudo(["systemctl", "daemon-reload"])
                        if getattr(res, "returncode", 1) != 0:
                            self.notify(self.service, tr("The systemd unit was updated, but daemon-reload failed: {err}").format(err=str(getattr(res, "stderr", "") or "").strip() or "systemctl daemon-reload"), QSystemTrayIcon.MessageIcon.Warning)
                            ok = False
                        else:
                            unit_changed = True
                            self.notify(self.service, tr("The systemd unit was updated to match the engine autostart setting."))
        if cmd_changed or unit_changed:
            save_config(self.cfg)
        return cmd_changed, unit_changed, ok

    def _ensure_engine_config_seed(self, cfg_path: Path, port: int, tuning: dict | None = None) -> str:
        """
            Guarantee a minimal engine config seed (port + engine block: the parameters chosen in
            the wizard, else the hardware auto-heuristic). '' on success or when the file already exists;
            otherwise the error text."""
        try:
            if cfg_path.exists():
                return ""
        except OSError:
            pass
        if tuning is None:
            tuning = self.cfg.get("engine_tuning")
            if not isinstance(tuning, dict) or not tuning:
                tuning = None
        hardware: dict = {}
        try:
            hardware = get_hardware()
        except Exception:
            hardware = {}
        has_moe = False
        try:
            has_moe = _has_moe_models(resolve_models_dir(self.cfg, self._sudo_noninteractive))
        except Exception:
            has_moe = False
        text = _engine_seed_config_text(port, hardware, has_moe, tuning)
        try:
            cfg_path.parent.mkdir(parents=True, exist_ok=True)
            cfg_path.write_text(text, encoding="utf-8")
            return ""
        except OSError as exc:
            direct_err = str(exc)
        if not self.ensure_sudo_password():
            return direct_err
        if self._run_sudo(["mkdir", "-p", str(cfg_path.parent)]).returncode != 0:
            return direct_err
        return write_text_file_privileged(cfg_path, text, self._run_sudo)

    def _apply_engine_tuning_to_config(self, cfg_path: Path, tuning: dict) -> str:
        """
            Append/update the engine block in an EXISTING engine config: the parameter keys
            are overwritten, the other keys of the section and of the whole file are kept; the write with a backup.
            '' on success or the error text (broken JSON is not overwritten)."""
        text, err = read_text_file_privileged(cfg_path, self._run_sudo)
        if err:
            return err
        try:
            data = json.loads(text)
        except ValueError as exc:
            return str(exc) or "invalid JSON"
        if not isinstance(data, dict):
            return "The engine config is not a JSON object"
        engine = data.get("engine")
        if not isinstance(engine, dict):
            engine = {}
        engine.update(tuning)
        data["engine"] = engine
        return write_text_file_privileged(cfg_path, json.dumps(data, indent=2) + "\n", self._run_sudo)

    def _rebuild_engine_paths(self, prev_basalt_config: str) -> tuple[bool, bool]:
        """
            If Settings changed the engine config path — rebuild BOTH launch paths for it:
            the --config token in the launch command (user flags kept) and the systemd unit (if it exists),
            independently of the chosen mode. Returns (path changed, all ok)."""
        cur_raw = str(self.cfg.get("basalt_config") or "").strip()
        if not cur_raw:
            return False, True
        cur = Path(os.path.expanduser(cur_raw))
        normalized = str(cur) != cur_raw
        if normalized:
            self.cfg["basalt_config"] = str(cur)
        if not prev_basalt_config or str(cur) == prev_basalt_config:
            if normalized:
                save_config(self.cfg)
            return False, True
        ok = True
        cmd = str(self.cfg.get("launch_command") or "").strip()
        if cmd:
            new_cmd = _replace_config_token(cmd, cur)
            if new_cmd != cmd:
                self.cfg["launch_command"] = new_cmd
                self.notify(self.service, tr("The launch command was updated to use the new engine config file."))
        if self._unit_exists():
            warn = self._rewrite_unit_config(self._engine_dir_path() or ENGINE_DEFAULT_DIR, cur,
                                             lazy=bool(self.cfg.get("autostart_on_launch", True)))
            if warn:
                self.notify(self.service, warn, QSystemTrayIcon.MessageIcon.Warning)
                ok = False
            else:
                self.notify(self.service, tr("The systemd unit was updated to use the new engine config file."))
        save_config(self.cfg)
        return True, ok

    def _apply_setup_settings(self, choice: dict):
        target = Path(str(choice.get("install_dir") or ENGINE_DEFAULT_DIR))
        config_path = Path(str(choice.get("config_path") or ENGINE_DEFAULT_CONFIG))
        launch_mode = "command" if str(choice.get("launch_mode")) == "command" else "daemon"
        source_raw = str(choice.get("config_source") or "").strip()
        moved = False
        if source_raw and source_raw != str(config_path):
            err = self._migrate_engine_config(Path(source_raw), config_path)
            if err:
                self.notify(
                    self.service,
                    tr("The engine config could not be moved: {err}. "
                       "Nothing was saved — the setup wizard will ask again.").format(err=err),
                    QSystemTrayIcon.MessageIcon.Critical,
                )
                return
            moved = True
        tuning = choice.get("engine_tuning")
        if isinstance(tuning, dict) and tuning:
            self.cfg["engine_tuning"] = dict(tuning)
        was_active = self.is_active()
        self.cfg["engine_dir"] = str(target)
        self.cfg["launch_mode"] = launch_mode
        self.cfg["launch_command"] = _engine_launch_command(
            target, config_path, lazy=bool(self.cfg.get("autostart_on_launch", True))
        )
        self.cfg["basalt_config"] = str(config_path)
        self.cfg["models_dir"] = str(choice.get("models_dir") or "")
        self.cfg["setup_done"] = True
        save_config(self.cfg)
        try:
            cfg_exists = config_path.exists()
        except OSError:
            cfg_exists = False
        cfg_changed = False
        if cfg_exists:
            if tuning and choice.get("apply_tuning_existing"):
                merge_err = self._apply_engine_tuning_to_config(config_path, tuning)
                if merge_err:
                    self.notify(
                        self.service,
                        tr("The engine parameters could not be written to the config: {err}").format(err=merge_err),
                        QSystemTrayIcon.MessageIcon.Warning,
                    )
                else:
                    cfg_changed = True
        else:
            seed_err = self._ensure_engine_config_seed(
                config_path, int(choice.get("port") or ENGINE_DEFAULT_PORT), tuning=tuning
            )
            if seed_err:
                self.notify(
                    self.service,
                    tr("The engine config file could not be created: {err}").format(err=seed_err),
                    QSystemTrayIcon.MessageIcon.Warning,
                )
            else:
                cfg_changed = True
        self._monitor_cache = (0.0, "", "")
        if moved:
            self.notify(
                self.service,
                tr("The engine config was moved to {path}; the original file was left untouched.").format(path=config_path),
            )
        restart_needed = bool(was_active) and (moved or cfg_changed)
        if moved and launch_mode == "daemon" and self._unit_exists():
            warn = self._rewrite_unit_config(target, config_path,
                                             lazy=bool(self.cfg.get("autostart_on_launch", True)))
            if warn:
                self.notify(self.service, warn, QSystemTrayIcon.MessageIcon.Warning)
                restart_needed = False
            elif was_active:
                self._stop_backend()
                self._start_backend()
                restart_needed = False
            elif self._engine_config_has_models() is True:
                self._start_backend()
        if restart_needed:
            self._stop_backend()
            self._start_backend()
        if launch_mode == "command":
            self._offer_disable_system_service()

    def _offer_disable_system_service(self) -> None:
        """In command mode a leftover systemd service of the same name holds the port and misleads."""
        unit = f"{self.service}.service"
        active = _query_systemd(self._sudo_noninteractive, ["is-active", "--quiet", unit])
        enabled = _query_systemd(self._sudo_noninteractive, ["is-enabled", "--quiet", unit])
        unit_exists = Path(f"/etc/systemd/system/{unit}").is_file()
        is_active = getattr(active, "returncode", 1) == 0
        is_enabled = getattr(enabled, "returncode", 1) == 0
        if not unit_exists and not is_active and not is_enabled:
            return
        if not ask_question(
            self,
            tr("Engine Service"),
            tr(
                "The systemd service «{service}» is still installed on this system. Stop and disable it so "
                "the app can run the engine with its own launch command?"
            ).format(service=self.service),
        ):
            return
        if not self.ensure_sudo_password():
            self.notify(
                self.service,
                tr("The systemd service was left enabled: the administrator password was not provided."),
                QSystemTrayIcon.MessageIcon.Warning,
            )
            return
        errors: list[str] = []
        if is_active:
            res = self._run_sudo(["systemctl", "stop", unit])
            if getattr(res, "returncode", 1) != 0:
                errors.append(str(getattr(res, "stderr", "") or "").strip() or "systemctl stop")
        if is_enabled:
            res = self._run_sudo(["systemctl", "disable", unit])
            if getattr(res, "returncode", 1) != 0:
                errors.append(str(getattr(res, "stderr", "") or "").strip() or "systemctl disable")
        if errors:
            self.notify(
                self.service,
                tr("The systemd service could not be disabled: {err}").format(err="; ".join(errors)),
                QSystemTrayIcon.MessageIcon.Warning,
            )
        else:
            self.notify(self.service, tr("The systemd service «{service}» was stopped and disabled.").format(service=self.service))

    def _fetch_latest_for_setup(self, choice: dict):
        if self._setup_fetch_thread is not None:
            return
        self._setup_pending_values = choice
        worker = EngineUpdateCheckWorker(self.service, self._sudo_noninteractive)
        thread = start_worker(worker, self.app, {"done": self._on_setup_latest})
        self._setup_fetch_thread = thread
        self._setup_fetch_worker = worker

    def _on_setup_latest(self, ok: bool, local: str, remote: str, url: str, err: str):
        self._setup_fetch_thread = None
        self._setup_fetch_worker = None
        choice = self._setup_pending_values
        self._setup_pending_values = None
        if choice is None:
            return
        if not ok or not remote or not url:
            self.notify(
                self.service,
                tr("The latest engine release could not be fetched: {err}").format(err=err or "?"),
                QSystemTrayIcon.MessageIcon.Critical,
            )
            return
        self._start_engine_install(remote, url, setup=choice)

    def _perform_engine_update(self, remote_ver: str, download_url: str) -> bool:
        return self._start_engine_install(remote_ver, download_url)

    def _start_engine_install(
        self,
        tag: str,
        download_url: str,
        *,
        downgrade: bool = False,
        latest: str = "",
        checks_were_off: bool = False,
        setup: dict | None = None,
    ) -> bool:
        if self._engine_install_thread is not None:
            return False
        if not tag or not download_url:
            self._engine_install_error(tag, "No download URL found in release/repository")
            return False
        exec_path: Path | None = None
        work_dir: Path | None = None
        target_dir: Path | None = None
        config_path: Path | None = None
        models_dir: Path | None = None
        mode = "replace"
        port = 0
        plan: dict | None = setup if isinstance(setup, dict) and setup else self._engine_setup_plan()
        if plan is not None:
            mode = str(plan.get("mode") or "fresh_unit")
            target_dir = Path(str(plan.get("install_dir") or ENGINE_DEFAULT_DIR))
            port = int(plan.get("port") or ENGINE_DEFAULT_PORT)
            config_raw = str(plan.get("config_path") or "").strip()
            config_path = Path(config_raw) if config_raw else _engine_config_path(target_dir)
            models_raw = str(plan.get("models_dir") or "").strip()
            models_dir = Path(models_raw) if models_raw else None
            if _engine_bin_path(target_dir).is_file():
                exec_path = _engine_bin_path(target_dir)
                mode = "replace"
        if plan is None:
            exec_path, work_dir = _resolve_engine_target(self.service, self._sudo_noninteractive)
            target_dir = work_dir or (
                exec_path.parent.parent
                if exec_path and exec_path.parent.name == "bin"
                else (exec_path.parent if exec_path else None)
            )
            config_path = self._engine_config_candidate()
            if target_dir is None or str(target_dir) in ("", "/"):
                mode = self._ask_engine_install_mode(tag)
                if mode is None:
                    return False
                port = self._ask_engine_port()
                if port is None:
                    return False
                target_dir = ENGINE_DEFAULT_DIR
        if not self.ensure_sudo_password(force=True):
            self.notify(self.service, tr("Engine installation was cancelled."), QSystemTrayIcon.MessageIcon.Warning)
            return False
        was_active = self.is_active()
        self._engine_install_ctx = {
            "tag": tag,
            "mode": mode,
            "target": str(target_dir),
            "config": str(config_path) if config_path else "",
            "port": port,
            "downgrade": downgrade,
            "latest": latest,
            "checks_were_off": checks_were_off,
            "restart_command": mode == "replace" and self.launch_mode == "command" and was_active,
        }
        worker = EngineInstallWorker(
            download_url,
            tag,
            self.service,
            mode,
            target_dir,
            self._run_sudo,
            exec_path=exec_path,
            port=port,
            config_path=config_path,
            models_dir=models_dir,
            restart_backend=(mode != "fresh_command" and self.launch_mode == "daemon"),
            tuning=self.cfg.get("engine_tuning") if isinstance(self.cfg.get("engine_tuning"), dict) else None,
            lazy=bool(self.cfg.get("autostart_on_launch", True)),
        )
        thread = start_worker(
            worker,
            self.app,
            {"progress": self._on_engine_install_progress, "done": self._on_engine_install_done},
            start=False,
        )
        self._engine_install_thread = thread
        self._engine_install_worker = worker
        self._engine_install_pct = 0
        if not self.spin_timer.isActive():
            self.spin_timer.start()
        self.update_action.setEnabled(False)
        self.update_action.setText(self._engine_menu_text())
        self._sync_tray_visuals()
        self.notify(self.service, tr("Installing engine {version}…").format(version=tag))
        thread.start()
        return True

    def _ask_engine_install_mode(self, tag: str) -> str | None:
        box = QMessageBox(None)
        box.setIcon(QMessageBox.Icon.Question)
        box.setWindowIcon(make_question_icon())
        box.setWindowTitle(tr("Install Engine"))
        box.setText(tr("The engine is not installed. Install version {version}?").format(version=tag))
        unit_btn = box.addButton(tr("System service (systemd)"), QMessageBox.ButtonRole.AcceptRole)
        cmd_btn = box.addButton(tr("Launch command (run by the app)"), QMessageBox.ButtonRole.AcceptRole)
        box.addButton(tr("Cancel"), QMessageBox.ButtonRole.RejectRole)
        box.setDefaultButton(unit_btn)
        _exec_message_box(box)
        clicked = box.clickedButton()
        if clicked is unit_btn:
            return "fresh_unit"
        if clicked is cmd_btn:
            return "fresh_command"
        return None

    def _ask_engine_port(self) -> int | None:
        port, ok = QInputDialog.getInt(None, tr("Install Engine"), tr("Engine port:"), ENGINE_DEFAULT_PORT, 1, 65535)
        return port if ok else None

    def _engine_install_error(self, tag: str, err: str) -> None:
        text = tr("Failed to install engine version {version}: {err}").format(version=tag, err=err)
        box = QMessageBox(None)
        box.setIcon(QMessageBox.Icon.Critical)
        box.setWindowTitle(tr("Error"))
        box.setText(text)
        _exec_message_box(box)
        self.notify(self.service, text, QSystemTrayIcon.MessageIcon.Critical)

    def _engine_install_warn(self, detail: str) -> None:
        box = QMessageBox(None)
        box.setIcon(QMessageBox.Icon.Warning)
        box.setWindowTitle(tr("Engine Version"))
        box.setText(detail)
        _exec_message_box(box)
        self.notify(self.service, detail, QSystemTrayIcon.MessageIcon.Warning)

    def _on_engine_install_progress(self, pct: int) -> None:
        pct = max(0, min(100, int(pct)))
        if pct == self._engine_install_pct:
            return
        self._engine_install_pct = pct
        self._set_action_text(self.update_action, self._engine_menu_text())
        self._sync_tray_visuals()

    def _on_engine_install_done(self, ok: bool, detail: str, mode: str) -> None:
        self._engine_install_thread = None
        self._engine_install_worker = None
        self._engine_install_pct = 0
        self.update_action.setEnabled(True)
        ctx = self._engine_install_ctx or {}
        self._engine_install_ctx = None
        tag = str(ctx.get("tag") or "")
        if not ok:
            self._engine_install_error(tag, detail)
            return
        if mode == "fresh_command":
            target = Path(str(ctx.get("target") or ENGINE_DEFAULT_DIR))
            config_raw = str(ctx.get("config") or "").strip()
            self.cfg["launch_mode"] = "command"
            self.cfg["launch_command"] = _engine_launch_command(
                target, Path(config_raw) if config_raw else None,
                lazy=bool(self.cfg.get("autostart_on_launch", True)),
            )
            save_config(self.cfg)
        if ctx.get("downgrade"):
            self._set_engine_update_checks(False)
            self.notify(
                self.service,
                tr("Automatic engine update checks were disabled after downgrading. Turn them back on in Settings when needed."),
            )
        elif ctx.get("checks_were_off") and ctx.get("latest") and not _is_newer_version(str(ctx["latest"]), tag):
            self._set_engine_update_checks(True)
            self.notify(self.service, tr("Engine is now at {version}; automatic update checks were turned back on.").format(version=tag))
        self._engine_ver = tag
        self.update_action.setText(self._engine_menu_text())
        self.refresh_status()
        self.notify(self.service, tr("Engine version {version} installed.").format(version=tag))
        if detail:
            self._engine_install_warn(detail)
        if mode in ("fresh_unit", "fresh_command"):
            self.notify(self.service, tr("Engine files are installed. Download a model to start it."))
        elif ctx.get("restart_command"):
            self._stop_backend()
            self._start_backend()
        if mode in ("fresh_unit", "fresh_command"):
            self._auto_register_models()
            self.open_models_manager()

    def toggle_service(self):
        svc = self.service
        if self.launch_mode == "daemon":
            self.ensure_sudo_password(force=True)
        if self.is_active():
            ok, err = self._stop_backend()
            if ok:
                self.notify(svc, tr("Service {service} stopped").format(service=svc))
            else:
                self.notify(
                    svc,
                    tr("Failed to stop {service}: {err}").format(service=svc, err=err),
                    QSystemTrayIcon.MessageIcon.Critical,
                )
        else:
            ok, err = self._start_backend()
            if ok:
                self.notify(svc, tr("Service {service} started").format(service=svc))
            else:
                self.notify(
                    svc,
                    tr("Failed to start {service}: {err}").format(service=svc, err=err),
                    QSystemTrayIcon.MessageIcon.Critical,
                )
        self.refresh_status()

    def toggle_log(self):
        if self.log_window is not None and self.log_window.isVisible():
            self.log_window.close()
            return
        self.open_log()

    def open_log(self):
        if self.log_window is not None and self.log_window.isVisible():
            self.log_window.close()
        current_icon = self._current_tray_icon()
        self.log_window = LogWindow(
            self.service,
            self.password,
            int(self.cfg.get("log_lines", 150)),
            self.t,
            current_icon,
            self.cfg,
            monitor_url=self.resolved_monitor_url(),
            api_key=self.resolved_api_key(),
        )
        self.log_window.show()
        self.log_window.raise_()
        self.log_window.activateWindow()

    def set_app_language(self, code: str, persist: bool = True):
        """Live language switch: enable it, rebuild the tray menu/tooltip/icons and redraw the open windows."""
        self.cfg["lang"] = code
        set_language(code, self.cfg)
        self.t = tr_dict(code)
        for job in self._transfers.values():
            if job["worker"] is not None:
                job["worker"].set_translations(self.t)
        self.refresh_status()
        self._rebuild_tray_icons()
        self._rebuild_menu_icons()
        for w in (self.settings_window, self.about_window, self.log_window,
                  self.monitor_window, self.models_window, self._bench_window,
                  self._config_dialog, self._engine_ver_window, self._params_form):
            if w is not None and w.isVisible():
                fn = getattr(w, "retranslate", None)
                if callable(fn):
                    try:
                        fn()
                    except Exception:
                        pass
        if persist:
            save_config(self.cfg)

    def open_settings(self):
        if self.settings_window is not None and self.settings_window.isVisible():
            self.settings_window.raise_()
            self.settings_window.activateWindow()
            return
        prev_mode = self.launch_mode
        prev_command = str(self.cfg.get("launch_command") or "").strip()
        prev_lang = self.cfg.get("lang", "auto")
        prev_config = os.path.expanduser(str(self.cfg.get("basalt_config") or "").strip())
        was_active = self.is_active()
        current_icon = self._current_tray_icon()
        dlg = SettingsDialog(self.cfg, self.t, current_icon, self)
        self.settings_window = dlg
        guard = _SettingsSizeGuard(dlg)
        dlg.installEventFilter(guard)

        def finish(accepted: bool):
            dlg.removeEventFilter(guard)
            self.settings_window = None
            if not accepted:
                if self.cfg.get("lang", "auto") != prev_lang:
                    self.set_app_language(prev_lang, persist=False)
                return
            updated = dlg.get_values()
            self.cfg.update(updated)
            save_config(self.cfg)
            set_language(self.cfg.get("lang", "auto"), self.cfg)
            self.t = tr_dict(self.cfg.get("lang", "auto"))
            for job in self._transfers.values():
                if job["worker"] is not None:
                    job["worker"].set_translations(self.t)
            self._apply_update_timer()
            paths_changed, rebuild_ok = self._rebuild_engine_paths(prev_config)
            cmd_lazy_changed, unit_lazy_changed, lazy_ok = self._sync_autostart_lazy()

            new_mode = self.launch_mode
            new_command = str(self.cfg.get("launch_command") or "").strip()
            if prev_mode == "command" and prev_command:
                if new_mode != "command" or prev_command != new_command:
                    ok, err = self._stop_command_backend(prev_command)
                    if not ok:
                        self.notify(
                            self.service,
                            tr("Failed to stop {service}: {err}").format(service=self.service, err=err),
                            QSystemTrayIcon.MessageIcon.Critical,
                        )

            self._rebuild_tray_icons()
            self._rebuild_menu_icons()
            self._apply_menu_icons_visibility()
            self.timer.setInterval(self._effective_poll_ms())
            self.refresh_status()
            if was_active and (
                (paths_changed and rebuild_ok)
                or (new_mode == prev_mode
                    and ((new_mode == "command" and cmd_lazy_changed)
                         or (new_mode == "daemon" and unit_lazy_changed and lazy_ok)))
            ):
                self._stop_backend()
                self._start_backend()
            self._apply_settings_changes()
            if getattr(dlg, "open_wizard_after", False):
                QTimer.singleShot(0, self._open_setup_wizard)

        dlg.accepted.connect(lambda: finish(True))
        dlg.rejected.connect(lambda: finish(False))
        dlg.show()
        dlg.raise_()
        dlg.activateWindow()

        def _harden_size():
            if dlg.windowState() & (Qt.WindowState.WindowMaximized | Qt.WindowState.WindowFullScreen):
                dlg.setWindowState(Qt.WindowState.WindowNoState)
            h = dlg.sizeHint().height()
            dlg.setFixedSize(520, h)
            scr = dlg.screen().availableGeometry()
            dlg.move(scr.x() + (scr.width() - 520) // 2, scr.y() + (scr.height() - h) // 2)

        for _ms in (0, 60, 150, 400):
            QTimer.singleShot(_ms, _harden_size)

    def _apply_settings_changes(self) -> None:
        """
            Settings saved — apply immediately, without restarting the app: engine config seed
            (if the file was deleted), URL/API key recomputed from the new basalt_config/command,
            the open models window reloads silently (new directory, aliases, server address)."""
        cur_raw = str(self.cfg.get("basalt_config") or "").strip()
        if cur_raw:
            seed_err = self._ensure_engine_config_seed(
                Path(os.path.expanduser(cur_raw)), self._resolved_port()
            )
            if seed_err:
                self.notify(
                    self.service,
                    tr("The engine config file could not be created: {err}").format(err=seed_err),
                    QSystemTrayIcon.MessageIcon.Warning,
                )
        self._monitor_cache = (0.0, "", "")
        dlg = self.models_window
        if dlg is not None and dlg.isVisible():
            dlg.models_dir = None
            dlg.reload_models(silent=True)

    def open_about(self):
        if self.about_window is not None and self.about_window.isVisible():
            self.about_window.raise_()
            self.about_window.activateWindow()
            return
        self.about_window = AboutDialog(
            icon=self._current_tray_icon(),
        )
        self.about_window.finished.connect(
            lambda _res: setattr(self, "about_window", None)
        )
        self.about_window.show()
        self.about_window.raise_()
        self.about_window.activateWindow()

    def active_bench(self):
        """The current run (or None): the window picks up the live state when reopened."""
        return self._bench

    def open_bench(self, model_row: dict | None):
        if self._transfer_quitting:
            return
        row = model_row or self._bench_source_row()
        if row is None or not row.get("installed"):
            if self.models_window is not None:
                info_box(self.models_window, tr("Benchmark"), tr("Select an installed model to benchmark it."))
            return
        dlg = BenchDialog(self.cfg, self.t, self._current_tray_icon(), self, row, self.models_window)
        dlg.setAttribute(Qt.WidgetAttribute.WA_DeleteOnClose, True)
        self._bench_window = dlg
        dlg.finished.connect(lambda *_a, d=dlg: self._bench_dialog_closed(d))
        dlg.show()
        dlg.raise_()
        dlg.activateWindow()

    def _bench_dialog_closed(self, dlg) -> None:
        if self._bench_window is dlg:
            self._bench_window = None

    def _bench_source_row(self) -> dict | None:
        dlg = self.models_window
        if dlg is None or not hasattr(dlg, "_selected_row"):
            return None
        return dlg._selected_row()

    def run_bench(self, preset: dict, dlg, row: dict, submitter: str, manual_args: list[str] | None = None) -> bool:
        """Start one engine utility run. True — the process started (the dialog enables the running state)."""
        if self._bench is not None:
            info_box(dlg, tr("Benchmark"), tr("A benchmark is already running. Wait for it to finish or stop it."))
            return False
        if self.transfer_active_count() > 0:
            info_box(dlg, tr("Benchmark"), tr("Model downloads are running — the benchmark competes for RAM and disk. Finish them first."))
            return False

        model_path = row.get("path") if isinstance(row.get("path"), Path) else None
        tools = resolve_bench_tools(self.cfg, self._sudo_noninteractive)
        community_dir = _bench_community_dir(self.cfg)
        if preset["id"] == "community":
            try:
                community_dir.mkdir(parents=True, exist_ok=True)
            except OSError:
                pass
        argv, err = build_bench_command(
            preset, tools, model_path, submitter=submitter, community_dir=community_dir, manual_args=manual_args
        )
        if err or argv is None:
            info_box(dlg, tr("Benchmark"), tr(_BENCH_ERR_EN.get(err, err or "")))
            return False

        stopped_engine = False
        if preset.get("needs_engine") and self.is_active():
            if not ask_question(dlg, tr("Benchmark"), tr("The benchmark needs the GPU to itself, but the engine is running. Stop the engine?"), default_yes=True):
                return False
            ok, stop_err = self._stop_backend()
            if not ok:
                crit_box(dlg, tr("Benchmark"), tr("Could not stop the engine: {err}").format(err=stop_err))
                self.refresh_status()
                return False
            stopped_engine = True
            self.refresh_status()

        ts = datetime.now().strftime("%Y%m%d-%H%M%S")
        run_dir = CONFIG_DIR / "bench" / ts
        try:
            run_dir.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            crit_box(dlg, tr("Benchmark"), str(exc))
            self._maybe_restart_engine_after_bench(stopped_engine)
            return False

        worker = BenchWorker(argv, run_dir)
        thread = start_worker(
            worker,
            self.app,
            {
                "line": lambda s, j_id=ts: self._on_bench_line(s, j_id),
                "done": lambda res, j_id=ts: self._on_bench_done(res, j_id),
            },
            start=False,
        )

        self._bench = {
            "id": ts,
            "model_name": str(row.get("name") or ""),
            "preset": preset,
            "worker": worker,
            "thread": thread,
            "run_dir": run_dir,
            "started_ts": time.time(),
            "log_tail": [],
            "stopped_engine": stopped_engine,
        }
        thread.start()
        dlg.log_view.appendPlainText("$ " + " ".join(argv))
        self.notify(tr("Benchmark"), tr("Benchmark started: {preset}").format(preset=preset["label"]))
        return True

    def _bench_job(self, job_id: str):
        job = self._bench
        if job is not None and job.get("id") == job_id:
            return job
        return None

    def _on_bench_line(self, line: str, job_id: str) -> None:
        job = self._bench_job(job_id)
        if job is None:
            return
        tail = job["log_tail"]
        tail.append(line)
        if len(tail) > 4000:
            del tail[: len(tail) - 4000]
        dlg = self._bench_window
        if dlg is not None:
            try:
                dlg.append_log(line)
            except RuntimeError:
                pass

    def cancel_bench(self) -> None:
        job = self._bench
        if job is not None:
            try:
                job["worker"].cancel()
            except RuntimeError:
                pass

    def _on_bench_done(self, result: dict, job_id: str) -> None:
        job = self._bench_job(job_id)
        if job is None:
            return
        preset = job["preset"]
        dur = int(time.time() - job["started_ts"])
        result = dict(result)
        result["preset"] = preset["id"]
        result["dur"] = dur
        result.setdefault("run_dir", str(job["run_dir"]))

        rec = {
            "preset": preset["id"],
            "preset_label": preset["label"],
            "model": job["model_name"],
            "when": datetime.now().strftime("%Y-%m-%d %H:%M"),
            "dur": dur,
            "ok": bool(result.get("ok")),
            "cancelled": bool(result.get("cancelled")),
            "code": result.get("code", -1),
            "run_dir": result.get("run_dir"),
        }
        record_bench_run(job["model_name"], rec)

        dlg = self._bench_window
        if dlg is not None:
            try:
                dlg.on_finished(result)
            except RuntimeError:
                dlg = None
        self._bench = None

        if result.get("cancelled"):
            self.notify(tr("Benchmark"), tr("The benchmark was stopped."), QSystemTrayIcon.MessageIcon.Warning)
        elif result.get("ok"):
            self.notify(
                tr("Benchmark"),
                tr("Benchmark finished in {dur}.").format(dur=format_bench_elapsed(dur)),
            )
        else:
            self.notify(
                tr("Benchmark"),
                tr("The benchmark failed (exit code {code}).").format(code=result.get("code")),
                QSystemTrayIcon.MessageIcon.Critical,
            )

        mw = self.models_window
        if mw is not None:
            try:
                mw.refresh_bench_line()
            except (RuntimeError, AttributeError):
                pass

        self._maybe_restart_engine_after_bench(job["stopped_engine"])

    def _maybe_restart_engine_after_bench(self, stopped_engine: bool) -> None:
        if not stopped_engine:
            return
        if ask_question(None, tr("Benchmark"), tr("The benchmark finished. Start the engine again?"), default_yes=True):
            ok, err = self._start_backend()
            if not ok:
                self.notify(
                    self.service,
                    tr("Failed to start {service}: {err}").format(service=self.service, err=err),
                    QSystemTrayIcon.MessageIcon.Critical,
                )
        self.refresh_status()

    def quit_cancel_bench(self) -> None:
        """On exit silently kill the live run (the whole process group)."""
        job = self._bench
        if job is not None:
            try:
                job["worker"].cancel()
                thread = job["thread"]
                if thread is not None and thread.isRunning():
                    thread.quit()
                    thread.wait(5000)
            except RuntimeError:
                pass
            self._bench = None

    def quit_app(self):
        question = (
            tr("Quitting will stop the \"{service}\" engine. Quit?").format(service=self.service)
            if self.is_active()
            else tr("Quit the application?")
        )
        if not ask_question(None, tr("Quit"), question, default_yes=True):
            return

        active_jobs = list(self._transfers.values())
        self._transfer_quitting = True
        self.spin_timer.stop()
        self.timer.stop()
        self._update_timer.stop()
        if self._engine_install_worker is not None:
            self._engine_install_worker.cancel()

        self.quit_cancel_bench()

        for job in active_jobs:
            if job["worker"] is not None:
                job["worker"].cancel()
        for job in active_jobs:
            thread = job["thread"]
            try:
                if thread is not None and thread.isRunning():
                    thread.quit()
                    thread.wait(5000)
            except RuntimeError:
                pass

        svc = self.service
        if self.is_active():
            ok, err = self._stop_backend()
            if not ok:
                self.notify(
                    svc,
                    tr("Failed to stop {service}: {err}").format(service=svc, err=err),
                    QSystemTrayIcon.MessageIcon.Critical,
                )
        if self.log_window is not None:
            self.log_window.close()
        if self.monitor_window is not None:
            self.monitor_window.close()
        if self.models_window is not None:
            self.models_window.close()
        if self.about_window is not None:
            self.about_window.close()
        self.tray.hide()
        self.app.quit()


_APP_LOCK_PATH = f"/tmp/basalt-manager-{os.getuid()}.lock"
_LEGACY_LOCK_PATH = f"/tmp/basalt-manage-{os.getuid()}.lock"


def acquire_single_instance_lock():
    handles = []
    for path_str in (_APP_LOCK_PATH, _LEGACY_LOCK_PATH):
        try:
            lock_file = open(path_str, "w", encoding="utf-8")
        except OSError:
            continue
        try:
            fcntl.flock(lock_file.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            for held in handles:
                try:
                    held.close()
                except OSError:
                    pass
            lock_file.close()
            return None
        lock_file.seek(0)
        lock_file.write(str(os.getpid()))
        lock_file.truncate()
        lock_file.flush()
        handles.append(lock_file)
    return handles or None


def _running_instance_script() -> str | None:
    """
        Path to the script of the already-running instance (the lock owner writes the pid, but old
        copies did not, so we also search by cmdline via /proc). Needed so that starting a
        NOT-that copy does not exit silently but shows which file currently lives in the tray."""
    my_uid = os.geteuid()
    holder = _lock_holder_pid()
    try:
        entries = list(Path("/proc").iterdir())
    except OSError:
        return None
    fallback: str | None = None
    for entry in entries:
        if not entry.name.isdigit():
            continue
        pid = int(entry.name)
        if pid == os.getpid() or _pid_uid(entry) != my_uid:
            continue
        try:
            argv = [
                chunk.decode("utf-8", errors="ignore")
                for chunk in (entry / "cmdline").read_bytes().split(b"\x00")
                if chunk
            ]
        except OSError:
            continue
        if not argv:
            continue
        first = os.path.basename(argv[0])
        if not (first.startswith("python") or first.startswith("basalt-manage")):
            continue
        if _is_frozen():
            return argv[0] if pid == holder else (fallback or argv[0])
        for arg in argv:
            base = os.path.basename(arg)
            if base.startswith("basalt-manage") and (base.endswith(".sh") or base.endswith(".py")):
                if pid == holder:
                    return arg
                if fallback is None:
                    fallback = arg
                break
    return fallback


def _lock_holder_pid() -> int | None:
    for path_str in (_APP_LOCK_PATH, _LEGACY_LOCK_PATH):
        try:
            pid = int(Path(path_str).read_text().strip())
        except (OSError, ValueError):
            continue
        if Path(f"/proc/{pid}").is_dir():
            return pid
    return None


def _is_frozen() -> bool:
    """True for a bundled executable (PyInstaller etc.)."""
    return bool(getattr(sys, "frozen", False))


def _own_program_path() -> str:
    """
        Path of 'this application': for a bundled file — the executable itself (__file__ there is
        a temporary unpack directory that disappears after the process exits), for a script — the script itself."""
    raw = sys.executable if _is_frozen() else (sys.argv[0] if sys.argv and sys.argv[0] else "")
    return os.path.realpath(os.path.abspath(raw)) if raw else ""


def _mtime_str(path: str) -> str:
    try:
        return time.strftime("%Y-%m-%d %H:%M", time.localtime(os.path.getmtime(path)))
    except OSError:
        return "?"


def _notify_other_copy_running() -> None:
    """
        The lock is taken. We exit silently only if it is the very same file; if another copy sits
        in the tray (e.g. an old one from /opt/scripts) — we show both paths and mtimes,
        otherwise a swapped copy looks like 'the application does not start'."""
    mine = _own_program_path()
    theirs = _running_instance_script()
    if not theirs:
        return
    if os.path.realpath(os.path.abspath(theirs)) == mine:
        return
    try:
        app = QApplication(sys.argv)
        t = tr_dict(load_config().get("lang", "auto"))
        box = QMessageBox(None)
        box.setIcon(QMessageBox.Icon.Warning)
        box.setWindowTitle(tr("Another copy is already running"))
        box.setText(
            tr("A basalt-manager instance is already running from a different file:\n{path} (modified {mtime_theirs})\n\nThis copy — {mine} (modified {mtime_mine}) — did not start. Quit the running instance (tray icon → Quit) and launch the copy you need.").format(
                path=theirs,
                mtime_theirs=_mtime_str(theirs),
                mine=mine or "?",
                mtime_mine=_mtime_str(mine) if mine else "?",
            )
        )
        _exec_message_box(box)
    except Exception:
        pass


def verify_password(password: str) -> bool:
    res = subprocess.run(
        ["sudo", "-S", "true"],
        input=password + "\n",
        text=True,
        capture_output=True,
    )
    return res.returncode == 0


def _self_test() -> None:
    """
        Diagnostics of the bundled file: start without the tray, network and config writes. Shows that
        the bundle was built whole (Qt, WebEngine, paths) — convenient for checking the executable."""
    from PyQt6 import QtCore

    try:
        from PyQt6 import QtWebEngineWidgets

        webengine = "yes"
    except Exception as exc:
        webengine = f"no: {type(exc).__name__}: {exc}"
    print(f"app={APP_NAME}/{APP_VERSION}")
    print(f"frozen={_is_frozen()} program={_own_program_path()}")
    print(f"python={sys.version.split()[0]} executable={sys.executable}")
    print(f"qt={QtCore.QT_VERSION_STR} pyqt={QtCore.PYQT_VERSION_STR} webengine={webengine}")
    print(f"config={CONFIG_PATH}")
    print(f"partial_registry={PARTIAL_SOURCES_PATH}")
    print(f"lock={_APP_LOCK_PATH}")
    cfg = load_config()
    n_ext = load_languages(cfg)
    set_language(cfg.get("lang", "auto"), cfg)
    codes = [c for c, _ in available_languages()]
    print(
        f"locales: langs={len(codes)} ({','.join(codes)}) "
        f"dir={_locale_dirs(cfg)[0] if _locale_dirs(cfg) else ''}"
    )
    if len(codes) < 2:
        raise SystemExit("translation catalog is empty — only 'en' was found")


def main():
    if "--self-test" in sys.argv[1:]:
        _self_test()
        return
    lock_handle = acquire_single_instance_lock()
    if lock_handle is None:
        _notify_other_copy_running()
        sys.exit(0)

    app = QApplication(sys.argv)
    app.setQuitOnLastWindowClosed(False)
    app.setApplicationName(APP_NAME)
    app.setApplicationVersion(APP_VERSION)
    app.setOrganizationName(AUTHOR_NAME)

    cfg = load_config()

    app.setWindowIcon(make_tray_badge_icon(active=False, icon_theme=str(cfg.get("icon_theme", "color")), size=64))

    user = os.environ.get("USER")
    if user:
        subprocess.run(["faillock", "--user", user, "--reset"], capture_output=True)

    password = sys.argv[1] if len(sys.argv) > 1 and sys.argv[1] else ""

    _controller = ServiceTrayController(app, password, cfg)
    sys.exit(app.exec())


if __name__ == "__main__":
    main()
