"""The program is stopped after each transaction of an act. A memory that is shown
the same way before the act and after it is never shown the other way between
them, and the act made again (where it can be) leaves what it would have left."""

from __future__ import annotations

import os
import random
import shutil
from pathlib import Path
from typing import Any

import pytest

from bettermemory.config import KEYS_DIR_ENV
from bettermemory.store import Store

from ._review_rows import fix_origin_and_identity, set_tau
from .test_membership_security import checkout, neutral_git
from .test_rv_b_devices import Dev
from .test_rv_b_same_without import PLACES, Op, Run, Script

COUNT = int(os.environ.get("RVB_N", "10"))
FROM = int(os.environ.get("RVB_FROM", "0"))
ONE = os.environ.get("RVB_ONE")
WHAT = os.environ.get("RVB_ACTS", "remove forget let_go undo restore say confirm move").split()


class Killed(BaseException):
    pass


def clone(src: Path, dst: Path) -> None:
    shutil.copytree(src, dst)
    for bound in dst.glob("keys/*.path"):
        bound.write_text(bound.read_text().replace(str(src), str(dst)))


@pytest.fixture
def places(tmp_path: Path, monkeypatch: pytest.MonkeyPatch,
           tmp_path_factory: pytest.TempPathFactory) -> dict[str, Path]:
    neutral_git(tmp_path, monkeypatch)
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    set_tau(monkeypatch)
    found = {n: checkout(tmp_path / n) for n in PLACES}
    (tmp_path / "plain").mkdir()
    return {**found, "plain": tmp_path / "plain"}


def like(run: Run, dev: Dev) -> Run:
    other = Run(dev, run.name, [])
    other.ids, other.where, other.said = dict(run.ids), dict(run.where), run.said
    other.check_reply = lambda *a: None  # type: ignore[method-assign]
    return other


async def test_an_act_that_is_stopped(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, places: dict[str, Path]
) -> None:
    real, count, kill = Store._move_head, [0], [0]

    def moved(self: Store) -> Any:
        done = real(self)
        count[0] += 1
        if kill[0] and count[0] == kill[0]:
            raise Killed
        return done

    monkeypatch.setattr(Store, "_move_head", moved)
    failed: dict[str, list[str]] = {}
    ran: dict[str, list[int]] = {}
    for seed in [int(ONE)] if ONE else range(FROM, FROM + COUNT):
        r = random.Random(seed)
        script = Script(seed, "kill")
        dev = Dev(tmp_path / f"s{seed}", places, monkeypatch)
        run = Run(dev, f"k{seed}", [])
        picks = [i for i, op in enumerate(script.ops) if op["op"] in WHAT]
        picks = set(r.sample(picks, min(3, len(picks))))
        ops = [*script.ops]
        if any(m["client"] == "a" and m["state"] == "active" for m in script.mem) and "undo" in WHAT:
            ops.append(dict(op="undo", client="a"))
            picks.add(len(ops) - 1)
        for at, op in enumerate(ops):
            if at not in picks:
                await run.do(op)
                continue
            before = run.state()
            src = tmp_path / f"s{seed}"
            whole = tmp_path / f"s{seed}-whole"
            clone(src, whole)
            one = Dev(whole, places, monkeypatch)
            done = like(run, one)
            count[0] = 0
            await done.do(op)
            total, after = count[0], done.state()
            one.store.close()
            shutil.rmtree(whole)
            for k in range(1, total):
                part = tmp_path / f"s{seed}-{k}"
                clone(src, part)
                one = Dev(part, places, monkeypatch)
                again = like(run, one)
                count[0], kill[0] = 0, k
                try:
                    await again.do(op)
                except (Killed, BaseExceptionGroup):
                    pass
                finally:
                    kill[0] = 0
                mid = again.state()
                key = op["op"]
                ran.setdefault(key, []).append(seed)
                for p in PLACES:
                    for i, now in mid[p].items():
                        if before[p].get(i, now) != now != after[p].get(i, now):
                            what = "outdated shown" if now else "holding hidden"
                            failed.setdefault(f"{key} {what}", []).append(
                                f"{seed} {p} {i} after {k}/{total} of {op}\n" + "\n".join(run.log))
                # The act once more.
                try:
                    active = "i" not in op or again.active(op["i"])
                    if op["op"] == "restore":
                        active = not active
                    if active:
                        await again.do(op)
                        last = again.state()
                        if last != after:
                            failed.setdefault(f"{key} again", []).append(
                                f"{seed} after {k}/{total} of {op}: {last} for {after}\n"
                                + "\n".join(run.log))
                    elif mid != after:
                        failed.setdefault(f"{key} cannot be made again", []).append(
                            f"{seed} after {k}/{total} of {op}: {mid} for {after}\n"
                            + "\n".join(run.log))
                except AssertionError as exc:
                    failed.setdefault(f"{key} error", []).append(str(exc)[:300])
                one.store.close()
                shutil.rmtree(part)
            await run.do(op)
        dev.store.close()
        shutil.rmtree(tmp_path / f"s{seed}")
    print("ran", {k: len(v) for k, v in ran.items()})
    print("failed", {k: len(v) for k, v in failed.items()})
    if failed:
        pytest.fail("\n\n".join(f"== {k}: {min(v, key=len)}" for k, v in failed.items()))
