"""A user who takes something back expects the store to be as if it had never
been. So each random history is run twice, and nothing here says which fact is
outdated: the two stores have to say the same of every memory that both hold.

- `undo`: a client's writes and their undo, beside the same history in which that
  client never wrote (what was written over one of its memories is written over
  what that one had replaced).
- `waits`: memories from the web that nobody confirms, beside the history without.
- `noise`: a memory in force set aside and restored at once, or moved away and
  back, or restored after an unrelated write, beside the history without.
- `caller`: the same calls made from other folders.
"""

from __future__ import annotations

import copy
import os
import random
import re
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import outside_input
from bettermemory.admission import Admission
from bettermemory.brief_select import _live
from bettermemory.handlers.everywhere import HOME
from bettermemory.identity import Actor
from bettermemory.membership import REVIEW_STRATA, Declaration
from bettermemory.rollback import apply_rollback, plan_rollback, store_slots
from bettermemory.rules import RuleView

from ._mcp import call_tool
from .test_everywhere import Desk, h

__all__ = ["h"]

COUNT = int(os.environ.get("RVB_N", "8"))
FROM = int(os.environ.get("RVB_FROM", "0"))
ONE = os.environ.get("RVB_ONE")
KINDS = os.environ.get("RVB_KINDS", "undo waits noise caller").split()
STEPS = int(os.environ.get("RVB_STEPS", "18"))
#: More links, and to the memories written last: longer rows of them.
DENSE = bool(os.environ.get("RVB_DENSE"))
PLACES = ("demo", "shop")
#: A home that is written later does not travel (native/README.md), so the tests
#: of devices go without.
MOVES = not os.environ.get("RVB_BIN")
ALL = "everywhere"

Op = dict[str, Any]


class Script:
    """Abstract steps. It knows only which memories exist, never which hold."""

    def __init__(self, seed: int, kind: str) -> None:
        self.r = random.Random(f"{kind}{seed}")
        self.kind, self.seed = kind, seed
        self.mem: list[dict[str, Any]] = []
        self.ops: list[Op] = []
        self.apart = self.r.random() < 0.5  # Several homes, and moves.
        for _ in range(STEPS):
            self.step()

    def live(self) -> list[int]:
        return [i for i, m in enumerate(self.mem) if m["state"] == "active"]

    def special(self, i: int) -> bool:
        """One that the other history will not have."""
        m = self.mem[i]
        if self.kind == "undo":
            return m["client"] == "a"
        return self.kind == "waits" and m["never"]

    def step(self) -> None:
        r, live = self.r, self.live()
        what = r.choice(
            ["write"] * 5
            + ["remove"] * 3
            + ["forget"] * 2
            + ["restore"] * 2
            + ["confirm", "confirm", "let_go", "say", "link"]
            + (["move"] * 2 if self.apart and MOVES else [])
            + (["undo_b"] if self.kind != "undo" else [])
        )
        if what == "write":
            if len(live) > (9 if DENSE else 6):
                return
            home = r.choice(["demo"] * 6 + ["shop"] + [ALL] * 2) if self.apart else "demo"
            old = [i for i in live if not (self.apart and self.special(i))]
            r.shuffle(old)
            waits = r.random() < 0.3
            never = waits and r.random() < 0.6
            client = r.choice("aabc")
            links = old[: r.choice([0, 1, 1, 1, 2])]
            if DENSE:
                old.sort(reverse=r.random() < 0.7)
                links = old[: r.choice([0, 1, 1, 1, 1, 1, 2, 3])]
            self.mem.append(
                dict(state="active", client=client, waits=waits, never=never,
                     links=set(links), home=home)
            )
            self.ops.append(dict(op="write", i=len(self.mem) - 1, home=home,
                                 client=client, waits=waits, links=links))
            return
        if what == "undo_b":
            gone = [i for i in live if self.mem[i]["client"] == "b"]
            if gone:
                self.ops.append(dict(op="undo", client="b"))
                for i in gone:
                    self.mem[i]["state"] = "removed"
                    self.mem[i]["undone"] = True
            return
        pool = {
            "restore": [i for i, m in enumerate(self.mem) if m["state"] == "removed"],
            "confirm": [i for i in live if self.mem[i]["waits"] and not self.mem[i]["never"]],
            "let_go": [i for i in live if self.mem[i]["links"] and not self.special(i)],
            "forget": [i for i, m in enumerate(self.mem) if m["state"] != "forgotten"],
            "link": [i for i in live if not self.special(i)],
        }.get(what, live)
        if not pool:
            return
        i = r.choice(pool)
        m, op = self.mem[i], dict(op=what, i=i)
        if what in ("remove", "forget"):
            m["state"] = "removed" if what == "remove" else "forgotten"
            if what == "forget":
                for o in self.mem:
                    o["links"].discard(i)
        elif what == "restore":
            m["state"] = "active"
        elif what == "confirm":
            m["waits"] = False
        elif what == "let_go":
            some = sorted(m["links"])
            op["drop"] = some if r.random() < 0.5 else [r.choice(some)]
            m["links"] -= set(op["drop"])
        elif what == "link":
            # Only to an older one: two that replace each other are refused.
            to = [j for j in live if j < i and j not in m["links"]
                  and not (self.apart and self.special(j))]
            if not to:
                return
            op["to"] = r.choice(to)
            m["links"].add(op["to"])
        elif what == "move":
            if self.special(i):
                return
            op["home"] = r.choice([p for p in (*PLACES, ALL) if p != m["home"]])
            m["home"] = op["home"]
        self.ops.append(op)

    def pair(self) -> tuple[list[Op], list[Op], set[int]] | None:
        """The two histories and the memories only the first has, or None where
        the change does not apply."""
        if self.kind == "caller":
            return (
                [{**o, "from": self.r.choice(["demo", "shop", "plain"])} for o in self.ops],
                [{**o, "from": self.r.choice(["demo", "shop", "plain"])} for o in self.ops],
                set(),
            )
        if self.kind == "noise":
            noisy: list[Op] = []
            alive: list[int] = []
            for op in self.ops:
                noisy.append(op)
                if op["op"] == "write":
                    alive.append(op["i"])
                if self.r.random() < 0.35 and alive:
                    noisy.append(dict(op="noise", i=self.r.choice(alive),
                                      how=self.r.choice(["aside", "aside+write", *["move"] * MOVES])))
            return noisy, self.ops, set()
        out = {
            i for i, m in enumerate(self.mem)
            if self.special(i) and (self.kind == "waits" or m["state"] == "active")
        }
        if self.kind == "undo":
            # One of the client's that was removed before stays a removal.
            if not out:
                return None
        elif not out:
            return None
        links = {o["i"]: list(o["links"]) for o in self.ops if o["op"] == "write"}

        def past(ids: list[int]) -> list[int]:
            found: list[int] = []
            for j in ids:
                found += past(links[j]) if j in out else [j]
            return list(dict.fromkeys(found))

        plain: list[Op] = []
        up: set[int] = set()
        for op in self.ops:
            what = op["op"]
            if what == "write":
                # What one of them had replaced is gone: nobody can link it.
                if set(op["links"]) & out and not set(past(op["links"])) <= up:
                    return None
                up.add(op["i"])
            elif what in ("remove", "forget"):
                up.discard(op["i"])
            elif what == "restore":
                up.add(op["i"])
            elif what == "undo":
                up -= {i for i in up if self.mem[i]["client"] == op["client"]}
        linked: set[int] = set()
        for op in self.ops:
            linked |= {*op.get("links", ()), op.get("to", -1)}
            # Who restores one that was replaced says that it holds: a word of
            # its own on what stood before, which the other history lacks.
            if op["op"] == "restore" and op["i"] in out & linked:
                return None
        for op in copy.deepcopy(self.ops):
            if op["op"] == "link" and op["to"] in out:
                return None
            if op["op"] == "let_go" and set(op["drop"]) & out:
                return None
            if op.get("i") in out:
                continue
            if op["op"] == "write":
                op["links"] = past(op["links"])
            plain.append(op)
        first = [*self.ops]
        if self.kind == "undo":
            first.append(dict(op="undo", client="a"))
            # Of the client's in the second history none is active.
        return first, plain, out


class Run:
    def __init__(self, h: Desk, name: str, words: list[str]) -> None:
        self.h, self.store, self.name = h, h.store, name
        self.ids: dict[int, str] = {}
        self.words, self.said = words, 0
        self.homes = {p: h.caller(p).home() for p in PLACES}
        self.homes[ALL] = HOME
        self.where: dict[int, str] = {}
        self.log: list[str] = []

    async def tool(self, name: str, **args: Any) -> dict[str, Any]:
        for _ in range(8):
            try:
                done: dict[str, Any] = await call_tool(self.h.server, name, args)
                break
            except ToolError as exc:
                # It names what this session has not seen: read that.
                asked = re.search(r"memory_show\(id='(\w+)'\)", str(exc))
                if asked is None:
                    raise
                await call_tool(self.h.server, "memory_show", {"id": asked[1]})
        if done.get("status") == "stale":
            done = await call_tool(self.h.server, name, args)
        assert done.get("status", "committed") == "committed", (name, args, done)
        return done

    def active(self, i: int) -> bool:
        return self.store.has_memory(self.ids[i])

    async def do(self, op: Op) -> None:
        self.h.stand(op.get("from", "demo"))
        what, i = op["op"], op.get("i", -1)
        before = self.state()
        done: dict[str, Any] = {}
        self.said += 1
        if what == "write":
            with self.store.batch():
                self.ids[i] = self.store.write(
                    content=f"{self.name} fact {i} says {self.said} quaggas.",
                    scopes=["tools"],
                    home=self.homes[op["home"]],
                    actor=Actor(client=f"{op['client']}-{self.name}"),
                    links=[{"type": "supersedes", "target_id": self.ids[j]}
                           for j in op["links"]],
                ).id
                if op["waits"]:
                    self.h.recorder.record(
                        "outside_input", id=self.ids[i], door="write",
                        tools=["WebFetch"], owner_lines=[])
            self.where[i] = op["home"]
        elif what == "remove":
            done = await self.tool("memory_remove", id=self.ids[i], restorable=True,
                                   reason="asked to")
        elif what == "forget":
            done = await self.tool("memory_remove", id=self.ids[i])
        elif what == "restore":
            await self.tool("memory_admin", action="restore", id=self.ids[i])
        elif what == "confirm":
            outside_input.confirm(self.h.recorder, self.ids[i])
        elif what == "let_go":
            drop = {self.ids[j] for j in op["drop"]}
            kept = [{"type": x.type.value, "target_id": x.target_id}
                    for x in self.store.load_one(self.ids[i]).links
                    if x.target_id not in drop]
            await self.tool("memory_update", id=self.ids[i], links=kept)
        elif what == "link":
            kept = [{"type": x.type.value, "target_id": x.target_id}
                    for x in self.store.load_one(self.ids[i]).links]
            kept.append({"type": "supersedes", "target_id": self.ids[op["to"]]})
            await self.tool("memory_update", id=self.ids[i], links=kept)
        elif what == "say":
            text = f"{self.name} fact {i} says {self.said} quaggas."
            await self.tool("memory_update", id=self.ids[i], content=text, standing=0.0)
        elif what == "move":
            self.move(i, op["home"])
        elif what == "undo":
            plan = plan_rollback(self.store.load_all(), client=f"{op['client']}-{self.name}",
                                 slots=store_slots(self.store))
            assert not apply_rollback(self.store, plan).failures
        elif what == "noise":
            await self.noise(op)
        self.log.append(f"{op}")
        self.check_reply(what, i, before, done)

    def move(self, i: int, home: str) -> None:
        self.where[i] = home
        self.h.caller("demo").model.declare(
            Declaration("move", "user", record=self.ids[i], target=self.homes[home].project)
        )

    async def noise(self, op: Op) -> None:
        i = op["i"]
        if not self.active(i):
            return
        if op["how"] == "move":
            was = self.where[i]
            for home in (*PLACES, ALL):
                if home != was:
                    self.move(i, home)
            self.move(i, was)
            return
        # Restoring one that is outdated says that it holds.
        if not all(self.state()[p].get(i) for p in PLACES if self.where[i] in (p, ALL)):
            return
        await self.tool("memory_remove", id=self.ids[i], restorable=True, reason="slip")
        if op["how"] == "aside+write":
            self.store.write(content=f"{self.name} other {self.said}.", scopes=["x"],
                             home=self.homes[PLACES[0]])
        await self.tool("memory_admin", action="restore", id=self.ids[i])

    def state(self) -> dict[str, dict[int, bool]]:
        """In each place, each memory that is shown there: whether it is current."""
        out: dict[str, dict[int, bool]] = {}
        for place in PLACES:
            here = [i for i in self.ids if self.active(i) and self.where[i] in (place, ALL)]
            admission = Admission.of(REVIEW_STRATA, self.h.caller(place))
            found = _live(self.store, self.store.get_many([self.ids[i] for i in here]),
                          RuleView(admission, self.store))
            live = {m.id for m in found or ()}
            out[place] = {i: self.ids[i] in live for i in here}
        return out

    def check_reply(self, what: str, i: int, before: Any, done: dict[str, Any]) -> None:
        """What a removal's reply says of a memory is what sessions then see."""
        if what not in ("remove", "forget"):
            return
        after, back = self.state(), {v: k for k, v in self.ids.items()}
        rows = {back[row["id"]]: bool(row.get("in_force"))
                for row in done.get("uncovered", ()) if row["id"] in back}
        for j, holds in rows.items():
            home = self.where[j]
            seen = [after[p][j] for p in PLACES if j in after[p]]
            if holds:
                assert not seen or any(seen) or self.waiting(j), ("said to hold", j, self.log[-12:], done)
            else:
                assert not any(seen), ("said to be out", home, j, self.log[-12:], done)
        for p in PLACES:
            for j, now in after[p].items():
                was = before[p].get(j)
                # What came back through one that waits is known to go unsaid
                # (`test_rv_b_step_elsewhere`).
                steps = [i for i in self.ids if self.active(i) and self.waiting(i) and any(
                    x.target_id == self.ids[j] for x in self.store.load_one(self.ids[i]).links)]
                if now and was is False and not steps:
                    assert rows.get(j), ("back without a word", p, j, self.log[-12:], done)

    def waiting(self, i: int) -> bool:
        return self.ids[i] in (self.store.outside_withheld([self.ids[i]]) or ())


async def test_the_same_as_without(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, h: Desk
) -> None:
    failed: list[str] = []
    ran = {kind: 0 for kind in KINDS}
    numbers = [int(ONE)] if ONE else range(FROM, FROM + COUNT)
    for kind in KINDS:
        for seed in numbers:
            pair = Script(seed, kind).pair()
            if pair is None:
                continue
            ran[kind] += 1
            one, two, out = pair
            a, b = Run(h, f"{kind}{seed}A", []), Run(h, f"{kind}{seed}B", [])
            try:
                for op in one:
                    await a.do(op)
                    if ONE:
                        print("A", op, a.state())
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
                steps = "\n".join(str(o) for o in one)
                failed.append(f"{kind} {seed}: {exc}\n{steps}\n--\n{sorted(out)}")
    assert h.store.log_verify()["status"] == "ok"
    print("ran", ran, "failed", len(failed), [f.split(":")[0] for f in failed])
    if failed:
        pytest.fail(f"{len(failed)}\n" + min(failed, key=len))
