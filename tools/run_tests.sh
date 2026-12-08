#!/bin/sh
# Полный оффскрин-прогон тестового набора tests/t*.py (репозиторий — единственный источник).
#   ./tools/run_tests.sh [номер...]   — все или выбранные (например, ./tools/run_tests.sh 15 23)
set -eu
cd "$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/.."

if [ "$#" -gt 0 ]; then
  TESTS=""
  for n in "$@"; do TESTS="$TESTS tests/t${n}_test.py"; done
else
  TESTS=$(ls tests/t*_test.py | sort -V)
fi

fails=0
for t in $TESTS; do
  if QT_QPA_PLATFORM=offscreen timeout 240 python3 -u "$t" > "/tmp/basalt-mgr-test.out" 2>&1; then
    echo "PASS $t"
  else
    echo "FAIL $t (вывод: /tmp/basalt-mgr-test.out)"
    tail -20 /tmp/basalt-mgr-test.out
    fails=$((fails + 1))
  fi
done

if [ "$fails" -gt 0 ]; then
  echo "ИТОГ: провалено $fails"
  exit 1
fi
echo "ИТОГ: все тесты зелёные"
