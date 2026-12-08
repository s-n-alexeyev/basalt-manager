#!/usr/bin/env python3
"""Проверка gettext-каталога locales/*.json.

1) Схема файла: code==имени файла, name/english_name — непустые строки, dir∈{ltr,rtl},
   order — int, strings — словарь str→str.
2) Паритет плейсхолдеров: перевод не должен использовать полей ({name}), которых нет в
   английском-ключе (это KeyError в .format → PyQt абортит процесс). Меньше полей — предупреждение.
3) Дубликаты ключей в JSON (молча схлопываются — теряется перевод).
4) Покрытие: сколько английских строк приложения (литералы tr("…")) переведено на каждый язык.

Запуск: python3 tools/check_locales.py    (код возврата 0 — чисто)
"""
from __future__ import annotations

import ast
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LOCALES = ROOT / "locales"
SRC = ROOT / "basalt-manager"

PLACEHOLDER = re.compile(r"\{([a-zA-Z_][a-zA-Z0-9_]*)[^}]*\}")


def ph(text: str) -> set[str]:
    return set(PLACEHOLDER.findall(text or ""))


def app_english_literals() -> set[str]:
    """Все английские литералы, переданные в tr(...) из первого аргумента (статические)."""
    tree = ast.parse(SRC.read_text(encoding="utf-8"))
    out: set[str] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Call):
            fn = node.func
            name = fn.id if isinstance(fn, ast.Name) else getattr(fn, "attr", None)
            if name == "tr" and node.args and isinstance(node.args[0], ast.Constant):
                v = node.args[0].value
                if isinstance(v, str):
                    out.add(v)
    return out


def main() -> int:
    errors: list[str] = []
    warnings: list[str] = []
    langs: dict[str, dict] = {}

    for p in sorted(LOCALES.glob("*.json")):
        try:
            raw = p.read_text(encoding="utf-8")
            data = json.loads(raw)
        except (OSError, ValueError) as e:
            errors.append(f"{p.name}: не читается как JSON — {e}")
            continue
        # дубликаты ключей в strings (JSON схлопывает тихо)
        strings_node = None
        try:
            tree = ast.parse(raw)
            for node in ast.walk(tree):
                if isinstance(node, ast.Dict):
                    for k, v in zip(node.keys, node.values):
                        if isinstance(k, ast.Constant) and k.value == "strings" and isinstance(v, ast.Dict):
                            strings_node = v
                            break
        except SyntaxError:
            pass
        if strings_node is not None:
            seen: set[str] = set()
            for k in strings_node.keys:
                if isinstance(k, ast.Constant) and isinstance(k.value, str):
                    if k.value in seen:
                        errors.append(f"{p.name}: дубликат ключа {k.value!r} — часть перевода теряется")
                    seen.add(k.value)

        if not isinstance(data, dict):
            errors.append(f"{p.name}: корень должен быть объектом")
            continue
        code = data.get("code")
        if code != p.stem:
            errors.append(f"{p.name}: code={code!r} != имени файла {p.stem!r}")
        for f in ("name", "english_name"):
            if not isinstance(data.get(f), str) or not str(data.get(f)).strip():
                errors.append(f"{p.name}: поле {f} должно быть непустой строкой")
        if str(data.get("dir")) not in ("ltr", "rtl"):
            errors.append(f"{p.name}: dir должен быть ltr или rtl, получено {data.get('dir')!r}")
        if not isinstance(data.get("order"), int):
            errors.append(f"{p.name}: order должен быть целым числом")
        strings = data.get("strings")
        if not isinstance(strings, dict):
            errors.append(f"{p.name}: strings должен быть объектом")
            continue
        langs[p.stem] = {"strings": strings, "name": data.get("name")}
        for en, trv in strings.items():
            if not isinstance(en, str) or not isinstance(trv, str):
                errors.append(f"{p.name}: ключ/значение должны быть строками")
                continue
            extra = ph(trv) - ph(en)
            if extra:
                errors.append(f"{p.name}: перевод «{en[:40]}…» содержит лишние поля {sorted(extra)} — краш при .format")
            missing = ph(en) - ph(trv)
            if missing:
                warnings.append(f"{p.name}: перевод «{en[:40]}…» потерял поля {sorted(missing)}")

    app_en = app_english_literals()
    print(f"английских литералов tr() в коде: {len(app_en)}")
    print(f"языков в каталоге: {len(langs)} ({', '.join(sorted(langs))})")
    for code, meta in sorted(langs.items()):
        s = meta["strings"]
        # покрытие только статических литералов; динамические (net/bench/state) всегда переведены файлом
        hit = sum(1 for e in app_en if e in s)
        print(f"  {code:>3}  {meta['name']:<16} строк={len(s):>4}  покрытие tr()-литералов: {hit}/{len(app_en)}")

    if warnings:
        print(f"\nПРЕДУПРЕЖДЕНИЯ ({len(warnings)}):")
        for w in warnings:
            print("  ", w)
    if errors:
        print(f"\nОШИБКИ ({len(errors)}):")
        for e in errors:
            print("  ", e)
        return 1
    print("\nOK: каталог валиден, плейсхолдеры согласованы.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
