"""A backup of one device is put back after the other heard of more."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

import pytest

from . import test_rv_b_devices as D
from .test_rv_b_clash import seen
from .test_rv_b_devices import BIN, Dev, Many, env_of, made, sync

__all__ = ["made"]
pytestmark = pytest.mark.skipif(not BIN, reason="RVB_BIN names no program")


def W(i, links=(), waits=False, client="c"):
    return dict(op="write", i=i, home="demo", client=client, waits=waits, links=list(links))


def cli(root: Path, home: Path, *args: str) -> str:
    done = subprocess.run([sys.executable, "-m", "bettermemory", *args],
                          env={**env_of(root, home), "PYTHONPATH": ":".join(sys.path)},
                          capture_output=True, text=True, stdin=subprocess.DEVNULL)
    assert done.returncode == 0, (args, done.stdout, done.stderr)
    return done.stdout


CASES = {
    # What is done after the backup, and what is current at the end.
    "removed": ([W(0), W(1, [0])], [dict(op="remove", i=1)], {"0": False}),
    "forgotten": ([W(0), W(1, [0])], [dict(op="forget", i=1)], {"0": False}),
    "refused": ([W(0), W(1, [0], True)], [dict(op="remove", i=1)], {"0": True}),
    "confirmed": ([W(0), W(1, [0], True)], [dict(op="confirm", i=1)], {"0": False, "1": True}),
    "confirmed, gone": ([W(0), W(1, [0], True)], [dict(op="confirm", i=1), dict(op="forget", i=1)],
                        {"0": False}),
    "said to hold": ([W(0), W(1, [0]), dict(op="forget", i=1)], [dict(op="say", i=0)], {"0": True}),
    "undone": ([W(0), W(1, [0], False, "a")], [dict(op="undo", client="a")], {"0": True}),
}


@pytest.mark.parametrize("name", CASES)
@pytest.mark.parametrize("by", [0, 1])
async def test_a_backup_put_back(made, monkeypatch, tmp_path, name: str, by: int) -> None:
    base, places = made
    first, then, want = CASES[name]
    devs = [Dev(base / "base" / f"d{i}", places, monkeypatch) for i in range(2)]
    run = Many(devs, base / "home", "b")
    run.check_reply = lambda *a: None  # type: ignore[method-assign]
    run.sit(0)
    for op in first:
        await run.do(op)
    run.meet(0, 1)
    home = tmp_path / "home3"
    home.mkdir()
    copy = tmp_path / "bundle"
    cli(devs[0].root, home, "backup", "create", "--out", str(copy))
    (copy,) = copy.iterdir()
    run.sit(by)
    for op in then:
        await run.do(op)
    run.meet(0, 1)
    assert seen(run, 0)["demo"] == want == seen(run, 1)["demo"]
    devs[0].store.close()
    print(cli(devs[0].root, home, "backup", "restore", str(copy), "--yes")[-300:])
    devs[0] = Dev(devs[0].root, places, monkeypatch)
    print("put back", seen(run, 0)["demo"])
    print(sync(run.home, devs[by].root, devs[1 - by].root))
    print("met", seen(run, 0)["demo"], seen(run, 1)["demo"])
    assert seen(run, 0)["demo"] == want == seen(run, 1)["demo"]
