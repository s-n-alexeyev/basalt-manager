import os
import sys
import json
import tempfile
from pathlib import Path

import pathlib as _p, importlib.util as _ilu
ROOT = _p.Path(__file__).resolve().parent.parent
_spec = _ilu.spec_from_file_location("basalt_manage_test", ROOT / "basalt-manager.py")
m = _ilu.module_from_spec(_spec)
sys.modules["basalt_manage_test"] = m
_spec.loader.exec_module(m)
os.environ.pop("BASALT_LOCALES", None)  # чтобы env не мешал детерминизму

PROJ = str(ROOT / 'locales')
ok = 0
fail = 0


def check(cond, label):
    global ok, fail
    if cond:
        ok += 1
        print("ok:", label)
    else:
        fail += 1
        print("FAIL:", label)


# 1) Английский как ключ: без каталога tr() отдаёт сам литерал (самодостаточный фолбэк).
empty = tempfile.mkdtemp()
m.set_language("ru", {"locales_dir": empty})
check(m.tr("Settings — {service}").format(service="basalt") == "Settings — basalt",
      "пустой каталог → tr() = английский литерал (self-fallback)")
codes0 = dict(m.available_languages())
check(set(codes0.keys()) == {"en"}, "пустой каталог → только en (нет внешних языков)")
check(codes0.get("en") == "English", "en всегда доступен")

# 2) Реальный каталог (cfg locales_dir=PROJ): ru переводит, ar RTL.
m.set_language("ru", {"locales_dir": PROJ})
check(m.tr("Settings — {service}").format(service="basalt") != "Settings — basalt",
      "ru из каталога переводит")
codes = dict(m.available_languages())
check("ru" in codes and "ar" in codes and "en" in codes, "ru/ar/en доступны")
check(m._LANGS.get("ru", {}).get("name") == "Русский", "у ru нативное имя из файла")
check(set(m._LANGS.get("ru", {}).keys()) == {"name", "strings"}, "язык хранится как {name, strings}")
names = [n for _, n in m.available_languages()]
check(names == sorted(names, key=str.casefold), "список языков отсортирован по name")

# 3) Нет перевода → английский литерал (поключевой фолбэк).
check(m.tr("Totally absent string §∆") == "Totally absent string §∆",
      "нет перевода → английский литерал")

# 4) Слой оверлея: cfg locales_dir=PROJ (база), поверх $BASALT_LOCALES (одна строка + новый язык).
#    Переопределение ОДНОЙ строки не должно затирать остальные ключи ru — это merge по ключам.
tmp = Path(tempfile.mkdtemp())
ru_over = {"code": "ru", "name": "Русский", "english_name": "Russian", "dir": "ltr", "order": 1,
           "strings": {"Settings": "НАСТРОЙКИ-ТЕСТ"}}
(tmp / "ru.json").write_text(json.dumps(ru_over, ensure_ascii=False), encoding="utf-8")
xx = {"code": "xx", "name": "Testic", "english_name": "Test", "dir": "ltr", "order": 50,
      "strings": {"Settings": "SETTINGS-XX", "About": "PARA-XX"}}
(tmp / "xx.json").write_text(json.dumps(xx, ensure_ascii=False), encoding="utf-8")
(tmp / "yy.json").write_text("{ это не json", encoding="utf-8")

os.environ["BASALT_LOCALES"] = str(tmp)
m.set_language("ru", {"locales_dir": PROJ})
check(m.tr("Settings") == "НАСТРОЙКИ-ТЕСТ", "ru переопределён env-оверлеем (одна строка)")
about_base = None
m.set_language("en", {"locales_dir": PROJ})  # эталон English-ключа 'About'
m.set_language("ru", {"locales_dir": PROJ})
check(m.tr("About") != "About", "прочие ru-строки целы (база PROJ + merge, не замена)")
m.set_language("xx", {"locales_dir": PROJ})
check(m.tr("Settings") == "SETTINGS-XX", "новый язык xx доступен (из оверлея)")
check("yy" not in m._LANGS, "битый yy.json пропущен (языка нет)")
os.environ.pop("BASALT_LOCALES", None)

# 5) Live-смена: ru → en меняет tr(); auto резолвится.
m.set_language("ru", {"locales_dir": PROJ})
ru_about = m.tr("About")
m.set_language("en", {"locales_dir": PROJ})
check(m.tr("About") == "About", "set_language('en') → английский")
check(m.resolve_lang("auto") in m._LANGS, "auto резолвится в доступный код")

# 6) tr_dict возвращает English→перевод для активного языка.
m.set_language("ru", {"locales_dir": PROJ})
d = m.tr_dict("ru")
check(isinstance(d, dict) and len(d) > 100, "tr_dict(ru) — непустая карта English→перевод")
check(d.get("About") == ru_about, "tr_dict согласован с tr")

print(f"\nT20: ok={ok} fail={fail}")
os._exit(0 if fail == 0 else 1)
