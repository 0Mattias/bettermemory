"""`test_rv_b_same_without` in a project and a part of it that is a project of its
own: what is said in the first is shown in the second too, and not the other way."""

from __future__ import annotations

import os
import random
from pathlib import Path
from typing import Any

import pytest

from bettermemory.admission import Admission
from bettermemory.brief_select import _live
from bettermemory.membership import REVIEW_STRATA
from bettermemory.project_file import PROJECT_FILE_NAME
from bettermemory.rules import RuleView

from . import test_rv_b_same_without as same
from .test_everywhere import Desk, h
from .test_membership_security import checkout, project_file

__all__ = ["h"]
COUNT = int(os.environ.get("RVB_N", "6"))
FROM = int(os.environ.get("RVB_FROM", "0"))
ONE = os.environ.get("RVB_ONE")
KINDS = os.environ.get("RVB_KINDS", "undo waits noise caller").split()
PLACES = ("root", "part")


class Run(same.Run):
    def state(self) -> dict[str, dict[int, bool]]:
        out: dict[str, dict[int, bool]] = {}
        for place in PLACES:
            admission = Admission.of(REVIEW_STRATA, self.h.caller(place))
            ids = [self.ids[i] for i in self.ids if self.active(i)]
            admission.prime(ids)
            here = [i for i in self.ids if self.active(i) and admission.admits_id(self.ids[i])]
            found = _live(self.store, self.store.get_many([self.ids[i] for i in here]),
                          RuleView(admission, self.store))
            live = {m.id for m in found or ()}
            out[place] = {i: self.ids[i] in live for i in here}
        return out


async def test_the_same_as_without_in_a_part(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, h: Desk
) -> None:
    files = {f"part/{PROJECT_FILE_NAME}": project_file("part")}
    root = checkout(tmp_path / "root", files=files)
    h.places |= {"root": root, "part": root / "part", "demo": root, "shop": root / "part"}
    monkeypatch.setattr(same, "PLACES", PLACES)
    failed: list[str] = []
    ran = {kind: 0 for kind in KINDS}
    for kind in KINDS:
        for seed in [int(ONE)] if ONE else range(FROM, FROM + COUNT):
            script = same.Script(seed, kind)
            # The homes as they are called here.
            r = random.Random(seed)
            names = {"demo": "part", "shop": "root"} if r.random() < 0.6 else {
                "demo": "root", "shop": "part"}
            for of in (script.ops, script.mem):
                for one in of:
                    if "home" in one:
                        one["home"] = names.get(one["home"], one["home"])
            script.r = random.Random(f"n{kind}{seed}")
            pair = script.pair()
            if pair is None:
                continue
            for ops in pair[:2]:
                for op in ops:
                    if "from" in op:
                        op["from"] = names.get(op["from"], op["from"])
            ran[kind] += 1
            one_, two, out = pair
            a, b = Run(h, f"{kind}{seed}A", []), Run(h, f"{kind}{seed}B", [])
            try:
                for op in one_:
                    await a.do(op)
                    if ONE:
                        print("A", op, a.state(), {k: v for k, v in h.store.returned_rows().items() if k in a.ids.values()})
                for op in two:
                    await b.do(op)
                    if ONE:
                        print("B", op, b.state())
                has, should = a.state(), b.state()
                for place in PLACES:
                    got = {i: v for i, v in has[place].items() if i not in out}
                    assert got == should[place], (place, got, should[place])
            except AssertionError as exc:
                if ONE:
                    raise
                steps = "\n".join(str(o) for o in one_)
                failed.append(f"{kind} {seed}: {str(exc)[:900]}\n{steps}\n--\n{sorted(out)}")
    print("ran", ran, "failed", len(failed), [f.split(":")[0] for f in failed])
    if failed:
        pytest.fail(f"{len(failed)}\n" + min(failed, key=len))
