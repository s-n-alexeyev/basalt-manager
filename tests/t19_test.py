import os
import sys
import tempfile
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
import pathlib as _p, importlib.util as _ilu
ROOT = _p.Path(__file__).resolve().parent.parent
_spec = _ilu.spec_from_file_location("basalt_manage_test", ROOT / "basalt-manager.py")
m = _ilu.module_from_spec(_spec)
sys.modules["basalt_manage_test"] = m
_spec.loader.exec_module(m)


# Не трогаем реальные настройки/файлы.
m.save_config = lambda cfg: None
m._save_window_size = lambda *a: None
_TMP = Path(tempfile.mkdtemp())
m.PARTIAL_SOURCES_PATH = _TMP / "partial_sources.json"
m.BENCH_HISTORY_PATH = _TMP / "bench_history.json"
m.CONFIG_DIR = _TMP / "cfg"

t = m.tr_dict("en")

# --- профили железа ---
def hw(gpus, ram=64 << 30):
    return {"gpus": gpus, "ram_total": ram, "ram_avail": ram, "cpus": 16}


HW_5070 = hw([{"name": "RTX 5070 Ti", "vram": 17 << 30, "cc": "12.0"}])          # 1 Blackwell, средняя VRAM
HW_LOW = hw([{"name": "RTX 5060", "vram": 8 << 30, "cc": "12.0"}], 32 << 30)       # 1 Blackwell, МАЛО VRAM (<12GiB)
HW_MULTI = hw([{"name": "5080", "vram": 16 << 30, "cc": "12.0"}, {"name": "5080b", "vram": 16 << 30, "cc": "12.0"}])
HW_NONBKW = hw([{"name": "GTX 1080", "vram": 11 << 30, "cc": "6.1"}])             # не Blackwell
HW_NONE = hw([])                                                                  # GPU вообще нет

fails = []


def check(cond, msg):
    if not cond:
        fails.append(msg)
        print("FAIL:", msg)
    else:
        print("ok:", msg)


def S(arch, h, summary=None):
    return m.suggest_model_entry(arch, summary or {}, h)


print("== suggest_model_entry: kv всегда ∈ допустимому для arch ==")
# DeepSeek: НЕ должно быть int8 (у него только fp8/fp16). Это ровно тот баг, что лечим.
d = S("deepseek41", HW_5070)
check(d.get("kv") == "fp8", "deepseek kv=fp8 (не int8)")
check(d.get("max-context") == 262144, "deepseek ctx 262144 (норм VRAM)")
check(d.get("vision") == "dynamic", "deepseek vision dynamic")
check(d.get("gpu") == "0", "deepseek gpu 0")
check("gpu-mode" not in d, "deepseek нет gpu-mode при 1 карте")

check(S("qwen4exp", HW_5070).get("kv") == "int8", "qwen4exp kv=int8 (рекоменд.)")
check(S("qwen4exp", HW_5070).get("max-context") == 262144, "qwen4exp ctx 262144")
check(S("glm5next", HW_5070).get("kv") == "fp16", "glm kv=fp16 (только fp16)")
check("vision" not in S("glm5next", HW_5070), "glm без vision (не портировано)")
check(S("ernie55", HW_5070).get("kv") == "fp8", "ernie kv=fp8")
check("vision" not in S("ernie55", HW_5070), "ernie без vision (только текст)")
check(S("gemma4", HW_5070).get("kv") == "fp8", "gemma4 kv=fp8")

print("== мало VRAM ==")
lo = S("qwen4exp", HW_LOW)
check(lo.get("max-context") == 65536, "мало VRAM → ctx 65536")
check(lo.get("vram-reserve-mib") == 1024, "мало VRAM → резерв 1024")
check(lo.get("kv") == "q4_0", "мало VRAM → kv q4_0 (наименьший принятый)")

print("== много карт ==")
mu = S("qwen4exp", HW_MULTI)
check(mu.get("gpu") == "0,1" and mu.get("gpu-mode") == "peer", "2 карты + peer для qwen4exp")
check(S("gemma4", HW_MULTI).get("gpu") == "0" and "gpu-mode" not in S("gemma4", HW_MULTI), "gemma4 refuses peer → gpu 0")

print("== неизвестная arch → только гарантированно валидное ==")
unk = S("", HW_5070, {"context": 131072})
check(unk.get("max-context") == 131072, "unknown → контекст из пака")
check("kv" not in unk and "gpu-mode" not in unk and "vision" not in unk, "unknown → без kv/gpu-mode/vision")
check(S("", HW_5070, {}).get("max-context") == 8192, "unknown без контекста пака → 8192")

print("== профиль: детект Blackwell ==")
check(m._hardware_profile(HW_NONE)["blackwell"] is False, "профиль: без GPU → не blackwell")
check(m._hardware_profile(HW_NONBKW)["blackwell"] is False, "профиль: GTX cc 6.1 → не blackwell")
check(m._hardware_profile(HW_5070)["blackwell"] is True, "профиль: cc 12.0 → blackwell")
check(m._hardware_profile(HW_NONE)["known"] is False, "профиль: GPU нет → known False")

print("== _model_entry_defaults: машинный подбор не копирует kv соседа ==")
entries = [{"alias": "Qwen3.8-iq3", "model": "/x/q.basalt", "max-context": 262144, "kv": "int8", "gpu": "0"}]
res = m._model_entry_defaults(entries, "DeepSeek-x", arch="deepseek41", summary={}, hardware=HW_5070)
check(res.get("kv") == "fp8", "новый DeepSeek получает fp8, а НЕ int8 от Qwen-соседа")
res_legacy = m._model_entry_defaults(entries, "DeepSeek-x")  # без arch/hardware — старое поведение
check(res_legacy.get("kv") == "int8", "legacy-путь (без arch) по-прежнему копирует соседа")

print("== register_model_in_config c entry_defaults ==")
cfgdir = _TMP / "engcfg"
cfgdir.mkdir(parents=True, exist_ok=True)
cfgpath = cfgdir / "basalt_config.json"
cfgpath.write_text('{"version": 2, "models": []}', encoding="utf-8")
mdir = _TMP / "models"
mdir.mkdir(parents=True, exist_ok=True)
mpath = mdir / "DeepSeek.basalt"
mpath.write_text("x", encoding="utf-8")
cfg = {"basalt_config": str(cfgpath)}
p, alias = m.register_model_in_config(
    mpath, mdir, "basalt", cfg=cfg, alias="DeepSeek-x", entry_defaults={"kv": "fp8", "max-context": 65536, "gpu": "0"}
)
import json
data = json.loads(cfgpath.read_text(encoding="utf-8"))
e = next(x for x in data["models"] if x["alias"] == "DeepSeek-x")
check(e.get("kv") == "fp8" and e.get("max-context") == 65536 and e.get("gpu") == "0", "entry_defaults записаны в новую запись")
# повторная регистрация НЕ затирает вручную подправленное значение (setdefault)
cfgpath.write_text(json.dumps({"version": 2, "models": [{"alias": "DeepSeek-x", "model": str(mpath), "kv": "fp16"}]}), encoding="utf-8")
m.register_model_in_config(mpath, mdir, "basalt", cfg=cfg, alias="DeepSeek-x", entry_defaults={"kv": "fp8"})
data = json.loads(cfgpath.read_text(encoding="utf-8"))
e = data["models"][0]
check(e.get("kv") == "fp16", "обновление существующей записи не трогает её kv (setdefault)")

print("== ModelParamsForm (оффскрин) ==")
from PyQt6.QtWidgets import QApplication  # noqa: E402

app = QApplication.instance() or QApplication(sys.argv)

form = m.ModelParamsForm(None, t, "X", "qwen4exp", {}, HW_5070, S("qwen4exp", HW_5070))
check(form.kv_combo.isEnabled() and form.kv_combo.count() > 0, "known arch: kv-combo активен и заполнен")
vals = form.values()
check(vals.get("kv") == "int8" and vals.get("max-context") == 262144, "form.values() отражает подбор")

form_u = m.ModelParamsForm(None, t, "X", "", {"context": 131072}, HW_5070, S("", HW_5070, {"context": 131072}))
check(not form_u.kv_combo.isEnabled(), "unknown arch: kv-combo выключен")
vu = form_u.values()
check("kv" not in vu and vu.get("max-context") == 131072, "unknown arch values(): без kv, ctx 131072")

form_lo = m.ModelParamsForm(None, t, "X", "qwen4exp", {}, HW_LOW, S("qwen4exp", HW_LOW))
check(form_lo.values().get("vram-reserve-mib") == 1024, "low vram form: резерв присутствует в values")

print()
if fails:
    print("T19 FAILED:", len(fails))
    os._exit(1)
print("T19 ALL OK")
os._exit(0)
