"""Only while the two users are worked on: what their shells do to a stream."""

import os
import shutil
import subprocess
import time
from pathlib import Path

import two_computers as t


def lingers(name: str, env: dict[str, str]) -> None:
    """Does `ssh` end once the command has, with a pipe left open to it?"""
    stays = []
    for _ in range(8):
        p = subprocess.Popen(
            [*t.ssh(t.TWO, "-T"), "exit 3"],
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            env={**os.environ, **env},
        )
        began = time.monotonic()
        try:
            p.wait(5)
        except subprocess.TimeoutExpired:
            p.kill()
        stays.append((round(time.monotonic() - began, 2), p.returncode))
    print(name, stays, flush=True)


if __name__ == "__main__":
    if t.WINDOWS:
        os.environ["PATH"] = r"C:\Windows\System32\OpenSSH;" + os.environ["PATH"]
    Path("empty").mkdir()
    t.set_up(Path("empty"), Path(shutil.which("uv")).resolve())
    if t.WINDOWS:
        state = "c28fc6f98a2c44abbbd89d6a3037d0d9_POSIX_FD_STATE"
        lingers("as it is", {})
        lingers("told of another's files", {state: "AAAAAAICAgA="})
