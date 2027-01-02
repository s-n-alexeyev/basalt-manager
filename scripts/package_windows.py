#!/usr/bin/env python3
"""Windows distribution packager: the app exe only.

Builds the `x86_64-pc-windows-gnu` release and copies `basalt-manager.exe`
into `target/windows-dist`. The uv binaries are NOT shipped with the release
(user request 02.01.2027: «uv.exe и uvx.exe публиковать не надо») — at runtime
the app probes for uv in the known install locations and, when missing, offers
the automatic install (winget terminal / release zip); stale uv.exe/uvx.exe
left in the dist dir from older runs are removed so they never get published.

Usage: python3 scripts/package_windows.py
"""
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "target" / "windows-dist"


def main() -> int:
    OUT.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["cargo", "build", "--release", "--target", "x86_64-pc-windows-gnu"],
        check=True,
        cwd=ROOT,
    )
    exe = ROOT / "target/x86_64-pc-windows-gnu/release/basalt-manager.exe"
    (OUT / "basalt-manager.exe").write_bytes(exe.read_bytes())
    for stale in ("uv.exe", "uvx.exe"):
        (OUT / stale).unlink(missing_ok=True)
    print(f"dist ready: {OUT} (basalt-manager.exe only)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
