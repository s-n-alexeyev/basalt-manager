#!/bin/sh
# Сборка переносимого исполняемого файла basalt-manager (оригинальный скрипт остаётся как есть).
#
#   ./build.sh            → dist/basalt-manager (один файл, ~300 МБ: Qt + QtWebEngine внутри)
#
# Что нужно: python3 -m venv + pip install pyinstaller PyQt6 PyQt6-WebEngine.
# Сборка намеренно берёт PyQt6 ИЗ ВЕНА, а не из системы: только так в файл попадают
# собственные библиотеки Qt, QtWebEngineProcess, ресурсы и локали — т.е. переносимость.
# Системный (дистрибутивный) PyQt6 Qt наружу не отдаёт, и бинарник вышел бы нерабочим.
#
# Ограничение готового файла: manylinux-колёса Qt требуют glibc >= 2.34, поэтому файл
# запускается на современных дистрибутивах, но не на старых (собирается на glibc этой машины).
set -eu

VENV=${VENV:-/tmp/opencode/pack-venv}
SRC=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/basalt-manager.py
OUT=${OUT:-$(pwd)/dist}

[ -x "$VENV/bin/pyinstaller" ] || { echo "нет PyInstaller в $VENV: python3 -m venv $VENV && $VENV/bin/pip install pyinstaller PyQt6 PyQt6-WebEngine" >&2; exit 1; }
[ -f "$SRC" ] || { echo "не нашёл исходник: $SRC" >&2; exit 1; }

"$VENV/bin/python" "$SRC" --self-test   # пусть упадёт сразу, если окружение кривое

export BASALT_BUILD_SRC=/tmp/basalt-manager-build/src
"$VENV/bin/pyinstaller" --clean --noconfirm --distpath "$OUT" --workpath /tmp/basalt-manager-build \
    "$(dirname "$0")/basalt-manager.spec"

echo "готово: $OUT/basalt-manager"
"$OUT/basalt-manager" --self-test
