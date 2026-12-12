#!/bin/sh
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
VENV=${VENV:-$ROOT/.venv}
SRC=$ROOT/basalt-manager.py
OUT=${OUT:-$ROOT/dist}
BUILD=${BUILD:-$ROOT/.build}

[ -x "$VENV/bin/pyinstaller" ] || { echo "PyInstaller not found in $VENV: python3 -m venv $VENV && $VENV/bin/pip install pyinstaller PyQt6 PyQt6-WebEngine" >&2; exit 1; }
[ -f "$SRC" ] || { echo "source not found: $SRC" >&2; exit 1; }

"$VENV/bin/python" "$SRC" --self-test

export BASALT_BUILD_SRC=$BUILD/src
"$VENV/bin/pyinstaller" --clean --noconfirm --distpath "$OUT" --workpath "$BUILD" \
    "$ROOT/basalt-manager.spec"

echo "done: $OUT/basalt-manager"
"$OUT/basalt-manager" --self-test