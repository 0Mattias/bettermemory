"""Only while the two users are worked on: what their shells do to a stream."""

import os
import shutil
import subprocess
import time
from pathlib import Path

import two_computers as t


def lingers(line: str) -> None:
    """How long `ssh` stays once the command has ended."""
    stays = []
    for _ in range(40):
        p = subprocess.Popen(
            [*t.ssh(t.TWO, "-T"), line],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        assert p.stdin and p.stdout
        try:
            p.stdin.write(b"bettermemory sync 1\n")
            p.stdin.flush()
        except OSError:
            pass
        began = time.monotonic()
        p.stdout.read()
        ended = time.monotonic()
        try:
            p.stdin.close()
        except OSError:
            pass
        try:
            p.wait(10)
        except subprocess.TimeoutExpired:
            p.kill()
        stays.append(
            (round(ended - began, 2), round(time.monotonic() - ended, 2), p.returncode)
        )
    print(line, sorted(stays, key=lambda one: -one[1])[:12], flush=True)


if __name__ == "__main__":
    if t.WINDOWS:
        os.environ["PATH"] = r"C:\Windows\System32\OpenSSH;" + os.environ["PATH"]
    Path("empty").mkdir()
    t.set_up(Path("empty"), Path(shutil.which("uv")).resolve())
    if t.WINDOWS:
        lingers("sh -c 'x'")
        lingers("exit 3")
        lingers("more")
