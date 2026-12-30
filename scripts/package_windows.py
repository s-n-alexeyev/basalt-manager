#!/usr/bin/env python3
"""Windows distribution packager: the app exe + the bundled uv binaries.

Builds `x86_64-pc-windows-gnu` release, then downloads the latest uv release
zip and copies `uv.exe`/`uvx.exe` next to the exe into `target/windows-dist`
(so the shipped app carries uv itself — no download offer at runtime unless
the bundled copy is missing). Usage: python3 scripts/package_windows.py
"""
import io
import pathlib
import subprocess
import sys
import urllib.request
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "target" / "windows-dist"
UV_URL = (
    "https://github.com/astral-sh/uv/releases/latest/download/"
    "uv-x86_64-pc-windows-msvc.zip"
)


def main() -> int:
    OUT.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["cargo", "build", "--release", "--target", "x86_64-pc-windows-gnu"],
        check=True,
        cwd=ROOT,
    )
    exe = ROOT / "target/x86_64-pc-windows-gnu/release/basalt-manager.exe"
    (OUT / "basalt-manager.exe").write_bytes(exe.read_bytes())
    with urllib.request.urlopen(UV_URL) as resp:
        blob = resp.read()
    with zipfile.ZipFile(io.BytesIO(blob)) as z:
        for name in ("uv.exe", "uvx.exe"):
            (OUT / name).write_bytes(z.read(name))
    print(f"dist ready: {OUT} (basalt-manager.exe + uv.exe + uvx.exe)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
