"""Two paired devices of the candidate before (`RVB_OLD`), with a memory from the
web that waits, are updated one after another to this one (`RVB_BIN`)."""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

import pytest

from bettermemory import outside_input

from . import test_rv_b_devices as devices
from .test_rv_b_devices import Dev, Many, made, reach, env_of

__all__ = ["made"]
OLD, NEW = os.environ.get("RVB_OLD", ""), os.environ.get("RVB_BIN", "")
pytestmark = pytest.mark.skipif(not (OLD and NEW), reason="two programs are needed")


def sync(home: Path, a: Path, b: Path, ours: str, theirs: str) -> tuple[int, str]:
    home.mkdir(exist_ok=True)
    ssh = home / "ssh"
    ssh.write_text(f"#!/bin/sh\nBETTERMEMORY_DIR='{b}' BETTERMEMORY_KEYS_DIR='{b}/keys' "
                   f"exec '{theirs}' sync answer\n")
    ssh.chmod(0o755)
    done = subprocess.run([ours, "sync", "now", "hub"], env=env_of(a, home),
                          capture_output=True, text=True, stdin=subprocess.DEVNULL)
    return done.returncode, done.stdout + done.stderr


def rows(dev: Dev, sql: str) -> list[tuple]:
    return [tuple(r) for r in dev.store.conn.execute(sql).fetchall()]


@pytest.mark.parametrize("first", ["both", "writer", "reader"])
@pytest.mark.parametrize("was_out", [True, False])
async def test_a_waiting_memory_over_an_update(made, monkeypatch, tmp_path, first, was_out) -> None:
    base, places = made
    home = tmp_path / "home2"
    root = base / "base"
    devs = [Dev(root / f"d{i}", places, monkeypatch) for i in range(2)]
    run = Many(devs, home, "up")
    run.sit(0)
    await run.do(dict(op="write", i=0, home="demo", client="c", waits=False, links=[]))
    if was_out:
        await run.do(dict(op="write", i=1, home="demo", client="c", waits=False, links=[0]))
        await run.do(dict(op="remove", i=1))
    await run.do(dict(op="write", i=2, home="demo", client="c", waits=True, links=[0]))
    print(sync(home, devs[0].root, devs[1].root, OLD, OLD))
    if first != "both":
        # One is updated and the other not yet.
        ours, theirs = (NEW, OLD) if first == "writer" else (OLD, NEW)
        for n in range(2):
            print(first, sync(home, devs[0].root, devs[1].root, ours, theirs))
    for n in range(2):
        code, said = sync(home, devs[0].root, devs[1].root, NEW, NEW)
        print("new", code, said)
    for i, dev in enumerate(devs):
        run.sit(i)
        print(i, run.state(), len(dev.store.load_all()),
              rows(dev, "SELECT kind, payload FROM log WHERE kind LIKE 'outside%'"),
              dev.store.list_conflicts())
    assert code == 0
    n0, n1 = (len(d.store.load_all()) for d in devs)
    assert n0 == n1 == 6 + 2, (n0, n1)  # Six seeds.
    want = {0: not was_out, 2: False}
    for i in range(2):
        run.sit(i)
        assert run.state()["demo"] == want, i
    run.sit(1)
    # Refused on the other device: it replaced nothing.
    await run.do(dict(op="remove", i=2))
    sync(home, devs[0].root, devs[1].root, NEW, NEW)
    for i in range(2):
        run.sit(i)
        assert run.state()["demo"] == {0: not was_out}, i
