"""One owner's two or three devices: each act is made through the Python tools of
the device the owner sits at, and the native program carries them over, called by
either side. What every device then shows has to be what one device alone shows
that never saw what was taken back (`test_rv_b_same_without`).

Needs `RVB_BIN`, a built `bettermemory`, and for clocks apart
`LD_PRELOAD=RVB_CLOCK` (a shim that adds an offset to the clock).
"""

from __future__ import annotations

import ctypes
import os
import pty
import random
import select
import shutil
import subprocess
import time
from pathlib import Path
from typing import Any

import pytest

from bettermemory import native_program
from bettermemory.config import KEYS_DIR_ENV

from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_everywhere import Desk
from .test_membership_security import checkout, neutral_git
from .test_rv_b_same_without import ALL, PLACES, Op, Run, Script

BIN = os.environ.get("RVB_BIN", "")
CLOCK = os.environ.get("RVB_CLOCK", "")
COUNT = int(os.environ.get("RVB_N", "4"))
FROM = int(os.environ.get("RVB_FROM", "0"))
ONE = os.environ.get("RVB_ONE")
KINDS = os.environ.get("RVB_KINDS", "undo waits noise").split()
MODES = os.environ.get("RVB_MODES", "turn apart").split()

pytestmark = pytest.mark.skipif(not BIN, reason="RVB_BIN names no program")
_shim = ctypes.CDLL(CLOCK) if CLOCK and CLOCK in os.environ.get("LD_PRELOAD", "") else None


class Dev(Desk):
    def __init__(self, root: Path, places: dict[str, Path], mp: pytest.MonkeyPatch,
                 offset: int = 0) -> None:
        self.keys, self.offset = root / "keys", offset
        self.places = places
        self.on()
        mp.setenv(KEYS_DIR_ENV, str(self.keys))
        Harness.__init__(self, root, mp)
        import itertools

        self.sessions = itertools.count()

    def on(self) -> None:
        """The clock of this device."""
        if _shim is not None:
            _shim.rv_set_offset(ctypes.c_long(self.offset))
        # The native program that a forget starts has it too.
        os.environ["RV_OFFSET"] = str(self.offset)


def env_of(root: Path, home: Path, offset: int = 0) -> dict[str, str]:
    env = {**os.environ, "BETTERMEMORY_DIR": str(root), KEYS_DIR_ENV: str(root / "keys"),
           "HOME": str(home), "XDG_CONFIG_HOME": str(home),
           "BETTERMEMORY_STATE_DIR": str(home / "state"),
           "PATH": f"{home}:{os.environ['PATH']}", "RV_OFFSET": str(offset)}
    return env


def reach(home: Path, other: Path, offset: int = 0) -> None:
    home.mkdir(exist_ok=True)
    ssh = home / "ssh"
    ssh.write_text(
        f"#!/bin/sh\nRV_OFFSET={offset} BETTERMEMORY_DIR='{other}' "
        f"{KEYS_DIR_ENV}='{other}/keys' exec '{BIN}' sync answer\n")
    ssh.chmod(0o755)


def sync(home: Path, a: Path, b: Path, off: tuple[int, int] = (0, 0)) -> str:
    reach(home, b, off[1])
    done = subprocess.run([BIN, "sync", "now", "hub"], env=env_of(a, home, off[0]),
                          capture_output=True, text=True, stdin=subprocess.DEVNULL)
    assert done.returncode == 0, (done.stdout, done.stderr)
    return done.stdout


def _pty(args: list[str], env: dict[str, str]) -> tuple[int, int]:
    pid, fd = pty.fork()
    if pid == 0:
        os.execve(args[0], args, env)
    return pid, fd


def _answer(fd: int, pid: int) -> str:
    said = b""
    while True:
        if not select.select([fd], [], [], 30)[0]:
            raise AssertionError(said)
        try:
            read = os.read(fd, 4096)
        except OSError:
            break
        if not read:
            break
        said += read
        if said.endswith(b"Type yes: "):
            os.write(fd, b"yes\n")
    os.waitpid(pid, 0)
    return said.decode()


def pair(home: Path, a: Path, b: Path, name: str) -> None:
    reach(home, b)
    pid, fd = _pty([BIN, "device", "join"], env_of(b, home))
    for _ in range(200):
        time.sleep(0.05)
        if any(f.suffix == ".join" and f.stat().st_size for f in (b / "keys").iterdir()):
            break
    time.sleep(0.2)
    p2, f2 = _pty([BIN, "device", "add", name, "hub", "--as", "mac"], env_of(a, home))
    import threading

    out: list[str] = []
    t = threading.Thread(target=lambda: out.append(_answer(fd, pid)))
    t.start()
    out.append(_answer(f2, p2))
    t.join()


@pytest.fixture
def made(tmp_path: Path, monkeypatch: pytest.MonkeyPatch,
         tmp_path_factory: pytest.TempPathFactory) -> tuple[Path, dict[str, Path]]:
    """Three paired stores, and one that is not, that know both folders."""
    neutral_git(tmp_path, monkeypatch)
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    set_tau(monkeypatch)
    monkeypatch.setattr(native_program, "PROGRAM", Path(BIN))
    places = {n: checkout(tmp_path / n, remote=f"https://h.invalid/o/{n}.git") for n in PLACES}
    (tmp_path / "plain").mkdir()
    places["plain"] = tmp_path / "plain"
    base = tmp_path / "base"
    base.mkdir()
    for n in range(4):
        monkeypatch.chdir(places["demo"])
        dev = Dev(base / f"d{n}", places, monkeypatch)
        for place in PLACES:
            dev.caller(place)
            dev.store.write(content=f"Seed of d{n} in {place}.", scopes=["seed"],
                            home=dev.caller(place).home())
        dev.store.close()
    home = tmp_path / "home"
    pair(home, base / "d0", base / "d1", "one")
    pair(home, base / "d0", base / "d2", "two")
    for a, b in ((0, 1), (0, 2), (1, 2), (0, 1)):
        sync(home, base / f"d{a}", base / f"d{b}")
    return tmp_path, places


class Many(Run):
    """`Run`, on several devices one after another or side by side."""

    def __init__(self, devs: list[Dev], home: Path, name: str) -> None:
        self.devs, self.home = devs, home
        super().__init__(devs[0], name, [])

    def sit(self, n: int) -> None:
        self.h, self.store = self.devs[n], self.devs[n].store
        self.devs[n].on()
        self.homes.update({p: self.h.caller(p).home() for p in PLACES})

    def meet(self, a: int, b: int) -> None:
        one, two = self.devs[a], self.devs[b]
        sync(self.home, one.root, two.root, (one.offset, two.offset))


def shown_all(run: Many, n: int) -> dict[str, dict[int, bool]]:
    run.sit(n)
    return run.state()


@pytest.mark.parametrize("mode", MODES)
async def test_what_the_devices_show(
    made: tuple[Path, dict[str, Path]], monkeypatch: pytest.MonkeyPatch, mode: str
) -> None:
    base, places = made
    failed, ran = [], 0
    numbers = [int(ONE)] if ONE else range(FROM, FROM + COUNT)
    for seed in numbers:
        for kind in KINDS:
            r = random.Random(f"{mode}{kind}{seed}")
            name = f"{mode}{kind}{seed}"
            here = base / name
            shutil.copytree(base / "base", here)
            for bound in here.glob("d*/keys/*.path"):
                said = bound.read_text().replace(str(base / "base"), str(here))
                bound.write_text(said)
            n = 2 + (seed % 2)
            off = [0, 0, 0] if _shim is None or seed % 4 < 2 else r.sample([0, 18000, -7200], 3)
            devs = [Dev(here / f"d{i}", places, monkeypatch, off[i]) for i in range(n)]
            alone = Dev(here / "d3", places, monkeypatch)
            try:
                if mode == "turn":
                    pair_ = Script(seed, kind).pair()
                    if pair_ is None:
                        continue
                    lanes = [pair_]
                else:
                    lanes = []
                    at = seed * 7
                    while len(lanes) < n:
                        got = Script(at, kind).pair()
                        at += 1
                        if got:
                            lanes.append(got)
                ran += 1
                got_, want = await play(devs, alone, lanes, r, base / "home", name, mode)
                for i, one in enumerate(got_):
                    for lane, (has, should) in enumerate(zip(one, want, strict=True)):
                        out = lanes[lane][2]
                        for p in PLACES:
                            cut = {k: v for k, v in has[p].items() if k not in out}
                            assert cut == should[p], (f"device {i}", lane, p, cut, should[p])
            except AssertionError as exc:
                if ONE:
                    raise
                failed.append(f"{name}: {str(exc)[:1500]}\n{lanes}")
            finally:
                for d in (*devs, alone):
                    d.on()
                    assert d.store.log_verify()["status"] == "ok"
                    d.store.close()
                if not ONE:
                    shutil.rmtree(here)
                if _shim is not None:
                    _shim.rv_set_offset(0)
    print("ran", mode, ran, "failed", len(failed), [f.split(":")[0] for f in failed])
    if failed:
        pytest.fail(f"{len(failed)}\n" + min(failed, key=len))


async def play(devs: list[Dev], alone: Dev, lanes: list[Any], r: random.Random,
               home: Path, name: str, mode: str) -> tuple[list[Any], list[Any]]:
    runs = [Many(devs, home, f"{name}L{k}") for k in range(len(lanes))]
    if mode == "turn":
        run, at = runs[0], 0
        run.sit(0)
        for op in lanes[0][0]:
            if r.random() < 0.4:
                to = r.randrange(len(devs))
                if to != at:
                    run.meet(*r.sample([at, to], 2))
                    if ONE:
                        print("--", at, "to", to)
                    at = to
                    run.sit(at)
            await run.do(op)
            if ONE:
                print(at, op, run.state(), run.store.returned_rows())
    else:
        left = [list(lane[0]) for lane in lanes]
        while any(left):
            k = r.choice([i for i, ops in enumerate(left) if ops])
            runs[k].sit(k)
            await runs[k].do(left[k].pop(0))
            if ONE:
                print(k, runs[k].log[-1], runs[k].state())
            if r.random() < 0.15:
                runs[0].meet(*r.sample(range(len(devs)), 2))
    for _ in range(2):
        for a in range(len(devs)):
            for b in range(len(devs)):
                if a < b:
                    runs[0].meet(*r.sample([a, b], 2))
    got = [[shown_all(run, n) for run in runs] for n in range(len(devs))]
    # Nothing more to say, whoever calls.
    assert "0 " in "0 " + sync(home, devs[0].root, devs[1].root, (devs[0].offset, devs[1].offset))
    want = []
    for lane in lanes:
        only = Many([alone], home, f"{name}X{len(want)}")
        only.sit(0)
        for op in lane[1]:
            await only.do(op)
        want.append(only.state())
    return got, want
