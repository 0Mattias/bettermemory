"""Random histories of one store: what a session opens with is what the user
would expect after them, by a plain model that knows nothing of marks.

A fact is outdated once a memory that counts wherever it is shown replaced it,
and stays so when that one is removed, until the user says that it holds: by its
text, by its restore, or by taking the link off. A write that was undone, and
one that still waits for the user, replaced nothing, unless another memory
replaced that one in turn.
"""

from __future__ import annotations

import os
import random
from collections.abc import Collection
from dataclasses import dataclass, field
from typing import Any

import pytest

from bettermemory import outside_input
from bettermemory.admission import Admission
from bettermemory.brief_select import _live
from bettermemory.handlers.everywhere import HOME
from bettermemory.identity import Actor
from bettermemory.membership import REVIEW_STRATA, Declaration
from bettermemory.rollback import apply_rollback, plan_rollback
from bettermemory.rules import RuleView

from ._mcp import call_tool
from .test_everywhere import Desk, h

__all__ = ["h"]

#: `BM_FACT_HISTORIES` runs so many, `BM_FACT_FROM` the first, and
#: `BM_FACT_HISTORY` runs one with its steps printed.
HISTORIES = int(os.environ.get("BM_FACT_HISTORIES", "0"))
FROM = int(os.environ.get("BM_FACT_FROM", "0"))
ONE = os.environ.get("BM_FACT_HISTORY")
#: Those that are always run: each of the latter found a fault.
KNOWN = (*range(3), 6191, 7346, 8239, 9388, 10179, 10672, 11542, 12286, 13244)
STEPS = 24
PLACES = ("demo", "shop")
EVERYWHERE = "everywhere"


@dataclass(eq=False)
class Fact:
    """A memory as the user knows it. `over` are the removed ones that had
    replaced it, since it was last said to hold, and `then` those as it went."""

    id: str
    client: str
    home: str
    waits: bool = False
    links: set[Fact] = field(default_factory=set)
    over: set[Fact] = field(default_factory=set)
    state: str = "active"
    undone: bool = False
    then: set[Fact] = field(default_factory=set)

    def is_in(self, place: str) -> bool:
        return self.home in (EVERYWHERE, place)

    def covers(self, other: Fact) -> bool:
        return self.is_in(other.home)


class Model:
    def __init__(self) -> None:
        self.facts: list[Fact] = []

    def active(self) -> list[Fact]:
        return [fact for fact in self.facts if fact.state == "active"]

    def outdated(self, fact: Fact, place: str) -> bool:
        """Whether a session in `place` is to be shown another in its stead."""
        return self.replaced(fact, place) or self.was_replaced(fact.over)

    def was_replaced(
        self, over: set[Fact], past: frozenset[Fact] = frozenset()
    ) -> bool:
        """Whether one of `over` that is gone put another out of force: one that
        was undone did where it was out itself as it went."""
        return any(
            not i.waits and (not i.undone or self.was_replaced(i.then, past | {i}))
            for i in over - past
        )

    def replaced(
        self, fact: Fact, place: str, past: frozenset[Fact] = frozenset()
    ) -> bool:
        """Whether one that is still there replaces it in `place`."""
        past |= {fact}
        by = {i for i in self.active() if fact in i.links and i.is_in(place)}
        return any(not i.waits or self.replaced(i, place, past) for i in by - past)

    def shown(self, place: str) -> set[str]:
        return {
            fact.id
            for fact in self.active()
            if fact.home == place and not fact.waits and not self.outdated(fact, place)
        }

    def reached(self, fact: Fact) -> set[Fact]:
        """What `fact` replaces, by itself or by a step that waits."""
        out: set[Fact] = set()
        left = [*fact.links]
        while left:
            old = left.pop()
            if old not in out:
                out.add(old)
                if old.waits and old.state == "active":
                    left += [i for i in old.links if old.covers(i)]
        return out - {fact}

    def gone(self, fact: Fact, state: str, undone: Collection[Fact] = ()) -> None:
        if fact.state == "active":
            # What replaced it in turn replaces what it had.
            for head in self.active():
                if fact in head.links and head not in undone:
                    head.links |= {
                        old
                        for old in fact.links
                        if head.home == fact.home
                        or (fact.covers(old) and (undone or head.covers(old)))
                    }
            for old in self.reached(fact):
                if fact.covers(old):
                    old.over.add(fact)
            fact.undone = bool(undone)
            fact.then = set(fact.over)
        fact.state = state
        if state == "forgotten":
            for other in self.facts:
                other.links.discard(fact)

    def carry(self, fact: Fact) -> None:
        """What a project replaced one of every project with is its own beside the
        changed `fact`, which did so for all (`everywhere.carry_exceptions`)."""
        wide = {old for old in fact.links if old.home == EVERYWHERE == fact.home}
        for own in self.active():
            if own.home != EVERYWHERE and own.links & wide and own not in fact.links:
                own.links.add(fact)

    def back(self, fact: Fact) -> None:
        fact.state, fact.undone = "active", False
        fact.over.clear()
        for other in self.facts:
            other.over.discard(fact)
            other.then.discard(fact)


class History:
    def __init__(self, h: Desk, number: int, say: bool) -> None:
        self.h, self.store = h, h.store
        self.any = random.Random(number)
        self.number, self.say, self.count = number, say, 0
        self.model = Model()
        self.homes = {place: h.caller(place).home() for place in PLACES}
        self.homes[EVERYWHERE] = HOME

    async def tool(self, name: str, **args: Any) -> dict[str, Any]:
        done: dict[str, Any] = await call_tool(self.h.server, name, args)
        if done.get("status") == "stale":
            done = await call_tool(self.h.server, name, args)
        assert done.get("status", "committed") == "committed", done
        return done

    def pick(self, of: list[Fact]) -> Fact | None:
        return self.any.choice(of) if of else None

    async def step(self) -> str:
        ways = [self.write] * 5 + [self.remove] * 4 + [self.restore] * 2
        ways += [self.confirm] * 2 + [self.let_go, self.say_so] + [self.move] * 2
        ways += [self.undo] * 2
        while not (said := await self.any.choice(ways)()):
            pass
        return said

    def name(self, *facts: Fact) -> str:
        return " ".join(str(self.model.facts.index(i)) for i in facts)

    async def write(self) -> str:
        if len(self.model.active()) > 5:
            return ""
        home = self.any.choice(["demo"] * 9 + ["shop", EVERYWHERE, EVERYWHERE])
        old = self.model.active()
        self.any.shuffle(old)
        old = old[: self.any.choice([0, 1, 1, 1, 1, 2])]
        self.count += 1
        client = self.any.choice("abc")  # Nobody undoes what c wrote.
        fact = Fact("", client, home, self.any.random() < 0.25, set(old))
        with self.store.batch():
            fact.id = self.store.write(
                content=f"History {self.number} says fact number {self.count}.",
                scopes=["tools"],
                home=self.homes[home],
                actor=Actor(client=f"{client}{self.number}"),
                links=[{"type": "supersedes", "target_id": i.id} for i in old],
            ).id
            if fact.waits:
                self.h.recorder.record(
                    "outside_input",
                    id=fact.id,
                    door="write",
                    tools=["WebFetch"],
                    owner_lines=[],
                )
        self.model.facts.append(fact)
        kind = "waits" if fact.waits else "stands"
        return f"{self.name(fact)} of {client} {kind} in {home} over {self.name(*old)}"

    async def remove(self) -> str:
        fact = self.pick([i for i in self.model.facts if i.state != "forgotten"])
        if fact is None:
            return ""
        how = self.any.choice(["removed", "forgotten"])
        if fact.state == "removed":
            how = "forgotten"
        kept = {"restorable": True, "reason": "asked to"}
        await self.tool(
            "memory_remove", id=fact.id, **(kept if how == "removed" else {})
        )
        self.model.gone(fact, how)
        return f"{self.name(fact)} is {how}"

    async def restore(self) -> str:
        fact = self.pick([i for i in self.model.facts if i.state == "removed"])
        if fact is None:
            return ""
        await self.tool("memory_admin", action="restore", id=fact.id)
        self.model.back(fact)
        return f"{self.name(fact)} is restored"

    async def confirm(self) -> str:
        fact = self.pick([i for i in self.model.active() if i.waits])
        if fact is None:
            return ""
        outside_input.confirm(self.h.recorder, fact.id)
        fact.waits = False
        return f"{self.name(fact)} is confirmed"

    async def let_go(self) -> str:
        fact = self.pick([i for i in self.model.active() if i.links])
        if fact is None:
            return ""
        await self.tool("memory_update", id=fact.id, links=[])
        for old in fact.links:
            if not fact.waits or self.model.replaced(fact, old.home):
                old.over.clear()
        fact.links = set()
        return f"{self.name(fact)} replaces nothing"

    async def say_so(self) -> str:
        fact = self.pick(self.model.active())
        if fact is None:
            return ""
        self.count += 1
        text = f"History {self.number} says fact number {self.count}."
        await self.tool("memory_update", id=fact.id, content=text, standing=0.0)
        fact.over.clear()
        self.model.carry(fact)
        return f"{self.name(fact)} is said anew"

    async def move(self) -> str:
        fact = self.pick(self.model.active())
        if fact is None:
            return ""
        fact.home = self.any.choice([i for i in self.homes if i != fact.home])
        target = self.homes[fact.home].project
        model = self.h.caller("demo").model
        model.declare(Declaration("move", "user", record=fact.id, target=target))
        return f"{self.name(fact)} moves to {fact.home}"

    async def undo(self) -> str:
        client = self.any.choice("ab")
        plan = plan_rollback(self.store.load_all(), client=f"{client}{self.number}")
        assert not apply_rollback(self.store, plan).failures
        gone = [i for i in self.model.active() if i.client == client]
        if not gone:
            return ""
        for fact in gone:
            self.model.gone(fact, "removed", gone)
        return f"{client} is undone: {self.name(*gone)}"

    def shown(self, place: str) -> set[str]:
        admission = Admission.of(REVIEW_STRATA, self.h.caller(place))
        ids = [i.id for i in self.model.active() if i.home == place]
        found = _live(
            self.store, self.store.get_many(ids), RuleView(admission, self.store)
        )
        return {memory.id for memory in found or ()}

    async def run(self) -> None:
        said = []
        for _ in range(STEPS):
            said.append(await self.step())
            if self.say:
                print(said[-1], [self.name(i) for i in self.model.active()])
            for place in PLACES:
                has, should = self.shown(place), self.model.shown(place)
                facts = {fact.id: fact for fact in self.model.facts}
                assert has == should, (
                    f"history {self.number} in {place}: "
                    f"outdated {self.name(*(facts[i] for i in has - should))}, "
                    f"hidden {self.name(*(facts[i] for i in should - has))}\n"
                    + "\n".join(said)
                )


async def test_what_is_shown_after_any_history(h: Desk) -> None:
    numbers = [int(ONE)] if ONE else range(FROM, FROM + HISTORIES) or KNOWN
    failed = []
    for number in numbers:
        try:
            await History(h, number, bool(ONE)).run()
        except AssertionError as exc:
            if ONE:
                raise
            failed.append(str(exc))
    if failed:
        shortest = min(failed, key=len)
        pytest.fail(f"{len(failed)} of {len(numbers)} histories.\n{shortest}")
    assert h.store.log_verify()["status"] == "ok"
