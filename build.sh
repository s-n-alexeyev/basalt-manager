#!/bin/sh
set -eu

VENV=${VENV:-/tmp/opencode/pack-venv}
SRC=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/basalt-manager.py
OUT=${OUT:-$(pwd)/dist}

[ -x "$VENV/bin/pyinstaller" ] || { echo "PyInstaller not found in $VENV: python3 -m venv $VENV && $VENV/bin/pip install pyinstaller PyQt6 PyQt6-WebEngine" >&2; exit 1; }
[ -f "$SRC" ] || { echo "source not found: $SRC" >&2; exit 1; }

"$VENV/bin/python" "$SRC" --self-test

export BASALT_BUILD_SRC=/tmp/basalt-manager-build/src
"$VENV/bin/pyinstaller" --clean --noconfirm --distpath "$OUT" --workpath /tmp/basalt-manager-build \
    "$(dirname "$0")/basalt-manager.spec"

echo "done: $OUT/basalt-manager"
"$OUT/basalt-manager" --self-test