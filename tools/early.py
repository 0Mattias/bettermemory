"""Only while the two users are worked on: what their shells do to a stream."""

import os
import shutil
import subprocess
import sys
import threading
import time
import traceback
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


def trial(name: str, line: "str | None", waits: bool, first: bytes = b"") -> None:
    args = t.ssh(t.ONE, "-T") + ([line] if line else [])
    p = subprocess.Popen(
        args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE
    )
    out, err = bytearray(), bytearray()

    def read(of, to):
        while b := os.read(of.fileno(), 4096):
            to.extend(b)

    readers = [
        threading.Thread(target=read, args=a, daemon=True)
        for a in ((p.stdout, out), (p.stderr, err))
    ]
    for one in readers:
        one.start()
    started = time.monotonic()
    try:
        p.stdin.write(first)
        p.stdin.flush()
        while waits and b"READY" not in out and time.monotonic() < started + 15:
            time.sleep(0.05)
        p.stdin.write(WANT)
        p.stdin.flush()
        p.wait(20)
    except Exception as e:
        print("  !!", repr(e))
        p.kill()
    for one in readers:
        one.join(2)
    at = out.find(b"GOT")
    end = out.find(b"\n", at)
    whole = bytes(range(256)) * 64 + b"DONE" in out
    print(
        f"* {name}: code {p.returncode}, {time.monotonic() - started:.1f}s, before {bytes(out[: max(at, 0)][:300])!r}"
    )
    print(
        f"    {bytes(out[at:end])!r}; back {'whole' if whole else 'NOT whole'}, {len(out)}"
    )
    print(f"    err {bytes(err[:900])!r}", flush=True)


def probe() -> None:
    echo = t.SHARED / "echo.py"
    echo.write_text(ECHO)
    line = f"{sys.executable} {echo}"
    for shown in ("echo %PATH%", "where sh", "whoami", "set"):
        try:
            t.run(t.ONE, shown)
        except SystemExit as e:
            print(e)
    shells = {
        "cmd": None,
        "powershell 5": r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
        "pwsh": r"C:\Program Files\PowerShell\7\pwsh.exe",
    }
    for name, shell in shells.items():
        if shell:
            if not Path(shell).is_file():
                print("no", shell)
                continue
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
        print("=====", name, flush=True)
        trial(f"{name}, at once", line, False)
        trial(f"{name}, waits for it", line, True)
        trial(f"{name}, no command", None, True, line.encode() + b"\r\n")
        trial(f"{name}, no command, exit", None, True, line.encode() + b"; exit\r\n")
        trial(f"{name}, input", f"$input | {line}", True)
        trial(
            f"{name}, sh",
            "sh -c 'PATH=\"$PATH:$HOME/.local/bin\"; export PATH; exec bettermemory sync answer'",
            False,
        )
        trial(f"{name}, none", "bettermemory sync answer", False)
        trial(f"{name}, start", f"cmd /c {line}", False)


if __name__ == "__main__":
    os.environ["PATH"] = (
        r"C:\Windows\System32\OpenSSH;" + os.environ["PATH"]
        if t.WINDOWS
        else os.environ["PATH"]
    )
    Path("empty").mkdir()
    try:
        t.set_up(Path("empty"), Path(shutil.which("uv")).resolve())
    except BaseException:
        if t.WINDOWS:
            log = t.SSHD / "logs" / "sshd.log"
            print(
                log.read_text("utf-8", "replace")[-9000:] if log.is_file() else "no log"
            )
            print(
                t.sh("icacls", str(t.KEYS), "/t", ok=False),
                t.sh("icacls", str(t.SSHD), ok=False),
            )
        raise
    if t.WINDOWS:
        try:
            probe()
        except BaseException:
            traceback.print_exc()
    uv = t.SHARED / f"uv{t.EXE}"
    t.run(t.ONE, f"{uv} python install 3.13")
    t.run(t.ONE, f"{uv} tool install --no-cache --python 3.13 ruff")
    if t.WINDOWS:
        t.run(t.ONE, f"{uv} tool update-shell")
        t.run(t.ONE, "ruff --version")
        t.run(t.ONE, "reg query HKCU\\Environment")
    else:
        t.run(t.ONE, "~/.local/bin/ruff --version")
