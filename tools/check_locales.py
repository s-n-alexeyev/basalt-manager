#!/usr/bin/env python3
"""Проверка gettext-каталога locales/*.json.

Формат файла языка: {"code": "...", "name": "...", "strings": {"<английский>": "<перевод>"}}.
Идентификатор языка — поле `code` (имя файла читаемое и приложением не используется).

Проверки:
1) Схема: code — непустая строка-тег, name — непустая строка, strings — словарь str→str.
2) Уникальность `code` (два файла с одним кодом — ошибка; приложение схлопнет их в один).
3) Паритет плейсхолдеров: перевод не должен использовать полей ({name}), которых нет в
   английском-ключе (лишнее = KeyError в .format → PyQt абортит процесс). Меньше полей — предупреждение.
4) Дубликаты ключей в JSON (схлопываются молча — теряется перевод).
5) Покрытие: сколько английских строк приложения (литералы tr("…")) переведено на каждый язык.
   Плюс печатает список кодов — шпаргалка для переводчика.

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
CODE_RE = re.compile(r"^[a-z]{2,3}(?:-[A-Za-z0-9]{2,4})*(?:-[A-Za-z0-9]{2,8})*$")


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
    langs: dict[str, dict] = {}   # code -> {file, name, strings}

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
                        errors.append(f"{p.name}: дубликат ключа в strings {k.value!r} — часть перевода теряется")
                    seen.add(k.value)

        if not isinstance(data, dict):
            errors.append(f"{p.name}: корень должен быть объектом")
            continue
        code = str(data.get("code") or "").strip().lower()
        if not code:
            errors.append(f"{p.name}: нет поля code — язык нельзя выбрать/сохранить")
            continue
        if not CODE_RE.match(code):
            warnings.append(f"{p.name}: code={code!r} не похож на тег языка (ISO 639-1, напр. ru, de, pt-BR); "
                            "язык виден в меню, но автоопределение по нему не сработает")
        if code in langs:
            errors.append(f"{p.name}: code={code!r} уже задан в {langs[code]['file']} — будут схлопнуты в один язык")
        name = data.get("name")
        if not isinstance(name, str) or not name.strip():
            errors.append(f"{p.name}: поле name должно быть непустой строкой")
        strings = data.get("strings")
        if not isinstance(strings, dict):
            errors.append(f"{p.name}: strings должен быть объектом")
            continue
        langs[code] = {"file": p.name, "name": name, "strings": strings}
        for en, trv in strings.items():
            if not isinstance(en, str) or not isinstance(trv, str):
                errors.append(f"{p.name}: ключ/значение в strings должны быть строками")
                continue
            extra = ph(trv) - ph(en)
            if extra:
                errors.append(f"{p.name}: перевод «{en[:40]}…» содержит лишние поля {sorted(extra)} — краш при .format")
            missing = ph(en) - ph(trv)
            if missing:
                warnings.append(f"{p.name}: перевод «{en[:40]}…» потерял поля {sorted(missing)}")

    app_en = app_english_literals()
    print(f"английских литералов tr() в коде: {len(app_en)}")
    print(f"языков в каталоге: {len(langs)} | коды: {', '.join(sorted(langs))}")
    for code, meta in sorted(langs.items()):
        s = meta["strings"]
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
