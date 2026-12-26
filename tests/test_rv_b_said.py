"""What the commands and the update tool say of a memory is what a session is then
shown, over the random histories of `test_rv_b_same_without`."""

from __future__ import annotations

import os
from typing import Any

import pytest

from bettermemory.cli.memory_move_cmd import _left_behind
from bettermemory.membership import Declaration

from . import test_rv_b_same_without as same
from .test_everywhere import Desk, h
from .test_rv_b_same_without import ALL, PLACES, Op, Script

__all__ = ["h"]
COUNT = int(os.environ.get("RVB_N", "20"))
FROM = int(os.environ.get("RVB_FROM", "0"))
ONE = os.environ.get("RVB_ONE")


class Run(same.Run):
    reply: dict[str, Any] = {}

    async def tool(self, name: str, **args: Any) -> dict[str, Any]:
        self.reply = await super().tool(name, **args)
        return self.reply

    def move(self, i: int, home: str) -> None:
        before = self.state()
        model = self.h.caller("demo").model
        was = model.home(self.ids[i])
        super().move(i, home)
        model = self.h.caller("demo").model
        lines = _left_behind(self.store, model, self.ids[i], was)
        after = self.state()
        for j, id_ in self.ids.items():
            if j == i or not self.active(j):
                continue
            said = any(line.startswith(id_) for line in lines)
            own = [p for p in PLACES if self.where[j] in (p, ALL)]
            now = [after[p][j] for p in own]
            back = [p for p in own if after[p][j] and before[p].get(j) is False]
            if said:
                assert any(now) or self.waiting(j), ("move: said to count", j, lines, self.log[-14:])
            # A fact of every project that counts again in the one left goes unsaid
            # (`test_the_command_names_a_fact_of_all`).
            direct = any(x.target_id == id_ for x in self.store.load_one(self.ids[i]).links)
            if back and self.where[j] != ALL and direct:
                assert said, ("move: back without a word", j, back, lines, self.log[-14:])

    async def do(self, op: Op) -> None:
        before = self.state()
        self.reply = {}
        await super().do(op)
        if op["op"] not in ("let_go", "link", "say"):
            return
        after, i = self.state(), op["i"]
        own = [p for p in PLACES if self.where[i] in (p, ALL)]
        now = [after[p][i] for p in own]
        hint = str(self.reply.get("hint", ""))
        if "is in force again" in hint:
            assert any(now) or self.waiting(i), ("update: said in force", op, self.reply, self.log[-14:])
        for row in self.reply.get("uncovered", ()):
            assert row["id"] != self.ids[i] or not any(now), ("update: said out", op, self.reply)


async def test_what_is_said_is_so(h: Desk) -> None:
    failed: list[str] = []
    ran = 0
    for seed in [int(ONE)] if ONE else range(FROM, FROM + COUNT):
        script = Script(seed, "said")
        if not script.apart:
            script = Script(seed + 10**6, "said")
        run = Run(h, f"said{seed}", [])
        ran += 1
        try:
            for op in script.ops:
                if ONE:
                    print(op, end=" ")
                await run.do(op)
                if ONE:
                    print(run.state())
        except AssertionError as exc:
            if ONE:
                raise
            failed.append(f"{seed}: {str(exc)[:900]}")
    print("ran", ran, "failed", len(failed), [f.split(":")[0] for f in failed])
    if failed:
        pytest.fail(f"{len(failed)}\n" + "\n".join(sorted(failed, key=len)[:4]))


async def test_the_command_names_a_fact_of_all(h: Desk) -> None:
    """Dmitri's fact is one of every project, Elena's of the demo replaced it
    there. Elena's moves to the shop: in the demo Dmitri's counts again."""
    run = Run(h, "all", [])
    await run.do(dict(op="write", i=0, home=ALL, client="c", waits=False, links=[]))
    await run.do(dict(op="write", i=1, home="demo", client="c", waits=False, links=[0]))
    model = h.caller("demo").model
    was = model.home(run.ids[1])
    same.Run.move(run, 1, "shop")
    assert run.state()["demo"][0]
    lines = _left_behind(h.store, h.caller("demo").model, run.ids[1], was)
    assert any(line.startswith(run.ids[0]) for line in lines)
