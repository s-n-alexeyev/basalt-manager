#!/bin/sh
# Build the portable basalt-manager executable (the original script is left untouched).
#
#   ./build.sh            → dist/basalt-manager (one file, ~300 MB: Qt + QtWebEngine inside)
#
# Requirements: python3 -m venv + pip install pyinstaller PyQt6 PyQt6-WebEngine.
# The build deliberately takes PyQt6 FROM THE VENV, not from the system: only that way do
# Qt's own libraries, QtWebEngineProcess, resources and locales end up inside the file —
# i.e. portability. System (distro) PyQt6 does not expose Qt itself, and the resulting
# binary would be broken.
#
# Limitation of the finished file: manylinux Qt wheels require glibc >= 2.34, so it runs
# on modern distros but not on old ones (it is built against this machine's glibc).
set -eu

VENV=${VENV:-/tmp/opencode/pack-venv}
SRC=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/basalt-manager.py
OUT=${OUT:-$(pwd)/dist}

[ -x "$VENV/bin/pyinstaller" ] || { echo "PyInstaller not found in $VENV: python3 -m venv $VENV && $VENV/bin/pip install pyinstaller PyQt6 PyQt6-WebEngine" >&2; exit 1; }
[ -f "$SRC" ] || { echo "source not found: $SRC" >&2; exit 1; }

"$VENV/bin/python" "$SRC" --self-test   # fail early if the environment is broken

export BASALT_BUILD_SRC=/tmp/basalt-manager-build/src
"$VENV/bin/pyinstaller" --clean --noconfirm --distpath "$OUT" --workpath /tmp/basalt-manager-build \
    "$(dirname "$0")/basalt-manager.spec"

echo "done: $OUT/basalt-manager"
"$OUT/basalt-manager" --self-test