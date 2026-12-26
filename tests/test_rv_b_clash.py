"""Devices that change the same memories before they hear of each other: once each
has met each, all show the same, and so they do after every act that follows,
which the next device hears of at once."""

from __future__ import annotations

import os
import random
import shutil
from pathlib import Path
from typing import Any

import pytest

from . import test_rv_b_devices as devices
from .test_rv_b_devices import BIN, Dev, Many, made, sync
from .test_rv_b_same_without import ALL, PLACES, Op, Script

__all__ = ["made"]
COUNT = int(os.environ.get("RVB_N", "4"))
FROM = int(os.environ.get("RVB_FROM", "0"))
ONE = os.environ.get("RVB_ONE")
pytestmark = pytest.mark.skipif(not BIN, reason="RVB_BIN names no program")


class Clash(Script):
    def __init__(self, seed: int) -> None:
        super().__init__(seed, "clash")


def can(run: Many, op: Op) -> bool:
    what, store = op["op"], run.store
    if what in ("undo",):
        return True
    if what == "write":
        return all(j in run.ids and store.has_memory(run.ids[j]) for j in op["links"])
    i = op["i"]
    if i not in run.ids:
        return False
    here = store.has_memory(run.ids[i])
    gone = store.conn.execute("SELECT 1 FROM tombstones WHERE id = ?", (run.ids[i],)).fetchone()
    if what == "restore":
        return gone is not None
    if what == "forget":
        return here or gone is not None
    if what == "link":
        to = run.ids.get(op["to"])
        if not here or to is None or not store.has_memory(to):
            return False
        # Not one that replaces it already.
        return all(x.target_id != run.ids[i] for x in store.load_one(to).links)
    if what == "confirm":
        return here and run.ids[i] in (store.outside_withheld([run.ids[i]]) or ())
    return here


def seen(run: Many, n: int) -> dict[str, dict[str, bool]]:
    """Of every memory on the device `n`, the copies of a clash too, where it is
    shown and whether it is current."""
    from bettermemory.admission import Admission
    from bettermemory.brief_select import _live
    from bettermemory.membership import REVIEW_STRATA
    from bettermemory.rules import RuleView

    run.sit(n)
    names = {v: str(k) for k, v in run.ids.items()}
    out: dict[str, dict[str, bool]] = {}
    memories = [m for m in run.store.load_all() if "Seed" not in m.body]
    for place in PLACES:
        admission = Admission.of(REVIEW_STRATA, run.h.caller(place))
        admission.prime([m.id for m in memories])
        here = [m for m in memories if admission.admits_id(m.id)]
        live = {m.id for m in _live(run.store, here, RuleView(admission, run.store)) or ()}
        out[place] = {names.get(m.id, m.body.split(" ", 1)[1]): m.id in live for m in here}
    return out


async def test_devices_that_clash_agree(
    made: tuple[Path, dict[str, Path]], monkeypatch: pytest.MonkeyPatch
) -> None:
    base, places = made
    failed: list[str] = []
    ran = acts = 0
    for seed in [int(ONE)] if ONE else range(FROM, FROM + COUNT):
        r = random.Random(f"clash{seed}")
        name = f"clash{seed}"
        here = base / name
        shutil.copytree(base / "base", here)
        for bound in here.glob("d*/keys/*.path"):
            bound.write_text(bound.read_text().replace(str(base / "base"), str(here)))
        n = 2 + seed % 2
        off = [0, 0, 0] if devices._shim is None or seed % 4 < 2 else r.sample([0, 18000, -7200], 3)
        devs = [Dev(here / f"d{i}", places, monkeypatch, off[i]) for i in range(n)]
        run = Many(devs, base / "home", name)
        run.check_reply = lambda *a: None  # type: ignore[method-assign]
        ops = Clash(seed).ops
        half, log = r.randrange(1 + len(ops) // 3, 1 + len(ops)), []
        try:
            ran += 1
            for at, op in enumerate(ops):
                k = r.randrange(n)
                run.sit(k)
                if not can(run, op):
                    continue
                acts += 1
                await run.do(op)
                log.append(f"{k}: {op}")
                if ONE:
                    print(log[-1], seen(run, k))
                if at < half and r.random() < 0.12:
                    pair = r.sample(range(n), 2)
                    run.meet(*pair)
                    log.append(f"meet {pair}")
                if at >= half:
                    for a, b in [(0, 1), (0, 2), (1, 2), (0, 1), (0, 2)]:
                        if b < n:
                            run.meet(*r.sample([a, b], 2))
                    log.append("all meet")
                    shown = [seen(run, i) for i in range(n)]
                    if ONE:
                        print("  met", shown[0])
                    assert all(s == shown[0] for s in shown), shown
        except AssertionError as exc:
            if ONE:
                raise
            failed.append(f"{name}: {str(exc)[:1500]}\n" + "\n".join(log))
        finally:
            for d in devs:
                d.on()
                assert d.store.log_verify()["status"] == "ok"
                d.store.close()
            if not ONE:
                shutil.rmtree(here)
            if devices._shim is not None:
                devices._shim.rv_set_offset(0)
    print("ran", ran, "acts", acts, "failed", len(failed), [f.split(":")[0] for f in failed])
    if failed:
        pytest.fail(f"{len(failed)}\n" + min(failed, key=len))
