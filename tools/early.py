"""Only while the two users are worked on: what their shells do to a stream."""

import os
import shutil
import subprocess
import sys
from pathlib import Path

import two_computers as t

ECHO = r"""
import os, sys, threading, time
if os.name == "nt":
    import msvcrt
    msvcrt.setmode(0, os.O_BINARY); msvcrt.setmode(1, os.O_BINARY)
os.write(1, b"READY\n")
got = bytearray()
def read():
    while b := os.read(0, 65536):
        got.extend(b)
        if got.endswith(b"END!"):
            break
one = threading.Thread(target=read, daemon=True); one.start(); one.join(8)
want = bytes(range(256)) * 64 + b"END!"
print("GOT", len(got), "whole" if bytes(got) == want else ("part at %d" % want.find(bytes(got[:300]))), bytes(got[:30]), flush=True)
os.write(1, bytes(range(256)) * 64 + b"DONE")
os._exit(7)
"""
WANT = bytes(range(256)) * 64 + b"END!"


LOOK = r"""
import os, sys
print(sys.version_info[:3], sys.base_prefix, os.path.realpath(sys.base_prefix), sys._base_executable)
print([str(p) for p in __import__("pathlib").Path(sys.base_prefix).parents if p.is_junction()], os.path.isjunction(sys.base_prefix))
"""


def tried(what, *args) -> None:
    try:
        what(*args)
    except SystemExit as e:
        print("  !!", str(e)[:1500], flush=True)


def many() -> None:
    """Is the stream whole each time?"""
    echo = t.SHARED / "echo.py"
    echo.write_text(ECHO)
    for shell in (
        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
        r"C:\Program Files\PowerShell\7\pwsh.exe",
    ):
        t.sh(
            "reg",
            "add",
            r"HKLM\SOFTWARE\OpenSSH",
            "/v",
            "DefaultShell",
            "/d",
            shell,
            "/f",
        )
        t.restart_sshd()
        whole = 0
        for _ in range(30):
            done = subprocess.run(
                [*t.ssh(t.ONE, "-T"), f"{sys.executable} {echo}"],
                input=WANT,
                capture_output=True,
                timeout=60,
            )
            whole += (
                b"GOT 16388 whole" in done.stdout
                and bytes(range(256)) * 64 + b"DONE" in done.stdout
            )
        print(shell, whole, "of 30 whole", flush=True)
    t.sh("reg", "delete", r"HKLM\SOFTWARE\OpenSSH", "/v", "DefaultShell", "/f")
    t.restart_sshd()


if __name__ == "__main__":
    if t.WINDOWS:
        os.environ["PATH"] = r"C:\Windows\System32\OpenSSH;" + os.environ["PATH"]
    Path("empty").mkdir()
    t.set_up(Path("empty"), Path(shutil.which("uv")).resolve())
    if not t.WINDOWS:
        sys.exit()
    uv = t.SHARED / f"uv{t.EXE}"
    look = t.SHARED / "look.py"
    look.write_text(LOOK)
    tried(t.sits, t.ONE, "set")
    tried(t.sits, t.ONE, f"{uv} python install 3.13")
    tried(t.sits, t.ONE, r"dir %APPDATA%\uv\python")
    for name, python in (("minor", "3.13"), ("patch", "3.13.14")):
        tried(t.sits, t.ONE, f"{uv} venv --python {python} %USERPROFILE%\\{name}")
        tried(t.sits, t.ONE, f"type %USERPROFILE%\\{name}\\pyvenv.cfg")
        tried(t.sits, t.ONE, f"%USERPROFILE%\\{name}\\Scripts\\python.exe {look}")
        tried(t.run, t.ONE, f"{name}\\Scripts\\python.exe {look}")
    tried(t.sits, t.ONE, f"{uv} python list")
    tried(t.run, t.ONE, "echo %PATH%")
    tried(t.run, t.ONE, "where sh")
    tried(t.run, t.ONE, "ssh -V")
    many()
