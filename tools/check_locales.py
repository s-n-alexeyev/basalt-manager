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
5) Покрытие: все ключи, которые приложение запрашивает у каталога (литералы tr("…"), подписи
   add_row("…"), values динамических словарей _NET_ERR_EN/_BENCH_ERR_EN/_BENCH_PRESET_EN) — должны
   быть переведены на каждый язык (промах = ошибка). Плюс печатает список кодов — шпаргалка переводчику.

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
SRC = ROOT / "basalt-manager.py"

PLACEHOLDER = re.compile(r"\{([a-zA-Z_][a-zA-Z0-9_]*)[^}]*\}")
CODE_RE = re.compile(r"^[a-z]{2,3}(?:-[A-Za-z0-9]{2,4})*(?:-[A-Za-z0-9]{2,8})*$")


def ph(text: str) -> set[str]:
    return set(PLACEHOLDER.findall(text or ""))


def app_required_keys() -> set[str]:
    """Все ключи, которые приложение может запросить у каталога:
    - литералы tr("...");
    - литералы подписей add_row("...") (SettingsDialog; tr вызывается уже переменной);
    - values динамических словарей _NET_ERR_EN/_BENCH_ERR_EN/_BENCH_PRESET_EN
      (их ключи — коды, в каталог уходит английский текст из value)."""
    tree = ast.parse(SRC.read_text(encoding="utf-8"))
    out: set[str] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Call):
            fn = node.func
            name = fn.id if isinstance(fn, ast.Name) else getattr(fn, "attr", None)
            if name in ("tr", "add_row") and node.args and isinstance(node.args[0], ast.Constant):
                v = node.args[0].value
                if isinstance(v, str) and v:
                    out.add(v)
        if isinstance(node, ast.Assign) and node.targets and isinstance(node.targets[0], ast.Name):
            tid = node.targets[0].id
            if tid in ("_NET_ERR_EN", "_BENCH_ERR_EN"):
                try:
                    out.update(str(v) for v in ast.literal_eval(node.value).values())
                except (ValueError, TypeError):
                    pass
            elif tid == "_BENCH_PRESET_EN":
                try:
                    for a, b in ast.literal_eval(node.value).values():
                        out.add(str(a)); out.add(str(b))
                except (ValueError, TypeError):
                    pass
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

    app_en = app_required_keys()
    print(f"запрашиваемых приложением ключей (tr + add_row + динамические): {len(app_en)}")
    print(f"языков в каталоге: {len(langs)} | коды: {', '.join(sorted(langs))}")
    for code, meta in sorted(langs.items()):
        s = meta["strings"]
        miss = sorted(k for k in app_en if k not in s)
        hit = len(app_en) - len(miss)
        line = f"  {code:>3}  {meta['name']:<16} строк={len(s):>4}  покрытие: {hit}/{len(app_en)}"
        if miss:
            line += "  | нет: " + "; ".join(repr(m)[:48] for m in miss[:5]) + ("" if len(miss) <= 5 else f" … +{len(miss) - 5}")
            errors.append(f"{code}: {len(miss)} ключей приложения без перевода")
        print(line)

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
