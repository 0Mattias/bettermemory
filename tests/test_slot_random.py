"""Random histories of the ``key:`` slots of two projects.

Saves, edits, removals, restores, merges, merges undone, renames, moves and
rollbacks in a fixed random order. After each step a session in either project
is asked what it opens with: a key never has two values, and a value that is
gone was named by the reply of the step that took it away."""

from __future__ import annotations

import json
import random
import sys
from collections import Counter
from collections.abc import Callable, Coroutine
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import _handlers, cli, lifetimes, rules
from bettermemory.admission import Admission
from bettermemory.brief_select import _live
from bettermemory.location import resolve_caller
from bettermemory.membership_records import SESSION_BRIEF
from bettermemory.models import Category, Memory
from bettermemory.origin import Origin
from bettermemory.rollback import (
    apply_rollback,
    plan_rollback,
    render_text,
    store_slots,
)

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import checkout

THINGS = {
    "key:search": "search rewrite",
    "key:docs": "handbook",
    "key:beta": "beta group",
}
STEPS = 45


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    monkeypatch.setenv("BETTERMEMORY_DIR", str(tmp_path / "store"))
    return Harness(tmp_path / "store", monkeypatch)


@dataclass
class World:
    """Two projects, and what each step of a random history does to them.
    A step returns what its reply said, "" for a refusal, which has to leave
    everything as it was."""

    h: Harness
    rng: random.Random
    patch: pytest.MonkeyPatch
    capsys: pytest.CaptureFixture[str]
    places: list[Path]
    projects: dict[Path, str] = field(default_factory=dict)
    written: int = 0
    merged: Path | None = None
    done: Counter[str] = field(default_factory=Counter)

    def caller(self, place: Path) -> Any:
        return resolve_caller(self.h.store, self.h.config, str(place))

    def stand(self) -> Path:
        place = self.rng.choice(self.places)
        origin = Origin(cwd=str(place))
        self.patch.setattr(_handlers, "capture_origin", lambda *_a, **_k: origin)
        self.patch.chdir(place)
        return place

    def values(self, place: Path) -> dict[str, Memory]:
        """The value a session in `place` has of each key: exactly one."""
        caller = self.caller(place)
        admission = Admission.of(SESSION_BRIEF, caller)
        here = caller.resolution.project
        keyed = [
            memory
            for memory in self.h.store.load_all()
            if lifetimes.key_of(memory.scopes) is not None
            and memory.category != Category.HUNCH
            and (home := admission.home(memory.id)) is not None
            and home.project == here
        ]
        view = rules.RuleView(admission, self.h.store)
        out: dict[str, Memory] = {}
        for memory in _live(self.h.store, keyed, view) or []:
            key = f"key:{lifetimes.key_of(memory.scopes)}"
            assert key not in out, f"{key} has {out[key].id} and {memory.id}"
            out[key] = memory
        return out

    async def tool(self, name: str, **args: Any) -> str:
        return json.dumps(await call_tool(self.h.server, name, args))

    def command(self, *argv: str) -> str:
        """What the command printed, on a thread of its own: some open an
        event loop."""
        self.capsys.readouterr()
        self.patch.setattr(sys, "argv", ["bettermemory", *argv])
        with ThreadPoolExecutor(1) as pool:
            pool.submit(cli.main).result()
        return self.capsys.readouterr().out

    def text(self, key: str) -> str:
        self.written += 1
        return f"The {THINGS.get(key, 'old thing')} is at step {self.written}."

    def pick(self) -> Memory | None:
        memories = sorted(self.h.store.load_all(), key=lambda m: m.id)
        return self.rng.choice(memories) if memories else None

    # ---- the steps ----------------------------------------------------------

    async def save(self) -> str:
        self.stand()
        self.h.as_host(self.rng.choice(["claude-code", "claude-code", "rogue"]))
        key = self.rng.choice(sorted(THINGS))
        reply = await self.h.write(self.text(key), scopes=[key], force=True)
        assert reply["status"] == "committed", reply
        return json.dumps(reply)

    async def replace(self) -> str:
        """A memory with no key that says it replaces one."""
        old = self.pick()
        if old is None:
            return ""
        self.stand()
        reply = await self.h.write(
            self.text(""), scopes=["notes"], supersedes=[old.id], force=True
        )
        return json.dumps(reply) if reply["status"] == "committed" else ""

    async def edit(self) -> str:
        memory = self.pick()
        if memory is None:
            return ""
        self.stand()
        scopes = [self.rng.choice([*sorted(THINGS), "notes"])]
        change: dict[str, Any] = self.rng.choice(
            [
                {"content": self.text(memory.scopes[0]), "standing": 0},
                {"scopes": scopes, "acknowledge_transient": True},
                {"links": []},
            ]
        )
        return memory.id + await self.tool("memory_update", id=memory.id, **change)

    async def remove(self) -> str:
        memory = self.pick()
        if memory is None:
            return ""
        args = {"reason": "wrong", "restorable": self.rng.random() < 0.7}
        return await self.tool("memory_remove", id=memory.id, **args)

    async def restore(self) -> str:
        gone = sorted(t.id for t in self.h.store.load_tombstones())
        if not gone:
            return ""
        args = {"action": "restore", "id": self.rng.choice(gone)}
        return await self.tool("memory_admin", **args)

    async def merge(self) -> str:
        if self.merged is not None:
            return ""
        other = self.places[1 - self.places.index(self.stand())]
        said = await self.tool(
            "memory_admin",
            action="join_project",
            id=self.projects[other],
            said="the two are one project",
        )
        self.merged = other
        return said

    async def unjoin(self) -> str:
        if self.merged is None:
            return ""
        self.stand()
        args = {"action": "unjoin_project", "id": self.projects[self.merged]}
        said = await self.tool("memory_admin", **args)
        self.merged = None
        return said

    async def rename(self) -> str:
        old, new = self.rng.sample([*sorted(THINGS), "notes"], 2)
        self.stand()
        args = {"action": "rename_scope", "old_scope": old, "new_scope": new}
        return await self.tool("memory_admin", **args)

    async def move(self) -> str:
        memory = self.pick()
        if memory is None:
            return ""
        target = self.projects[self.rng.choice(self.places)]
        return self.command("memory", "move", memory.id, "--project", target)

    async def rollback(self) -> str:
        report = plan_rollback(
            self.h.store.load_all(),
            client="rogue",
            since=datetime(2020, 1, 1, tzinfo=timezone.utc),
            slots=store_slots(self.h.store),
        )
        return render_text(apply_rollback(self.h.store, report))

    # ---- one step, and what holds after it ----------------------------------

    async def step(self) -> None:
        steps: list[tuple[int, Callable[[], Coroutine[Any, Any, str]]]] = [
            (6, self.save),
            (2, self.replace),
            (3, self.edit),
            (2, self.remove),
            (3, self.restore),
            (2, self.merge),
            (2, self.unjoin),
            (2, self.rename),
            (2, self.move),
            (1, self.rollback),
        ]
        weights, doors = zip(*steps, strict=True)
        door = self.rng.choices(doors, weights)[0]
        name = door.__name__
        before = {place: self.values(place) for place in self.places}
        try:
            said = await door()
        except (ToolError, ValueError, SystemExit) as refusal:
            assert refusal.args, name
            said = ""
        after = {place: self.values(place) for place in self.places}
        if not said:
            assert after == before, f"{name} was refused and changed something"
            return
        self.done[name] += 1
        shown = {memory.id for held in after.values() for memory in held.values()}
        for place, held in before.items():
            for key, memory in held.items():
                now = after[place].get(key)
                if now is not None and now.body == memory.body:
                    continue
                # A merge undone takes the other side's value home with it.
                home = name == "unjoin" and memory.id in shown
                told = memory.id in said or memory.body.strip() in said
                assert home or told, f"{name}: nothing said of {memory.id} in {said}"


@pytest.mark.parametrize("seed", [9, 26, 1225])
async def test_a_slot_has_one_value_and_none_goes_without_a_word(
    h: Harness,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    seed: int,
) -> None:
    places = [checkout(tmp_path / "mine"), checkout(tmp_path / "theirs")]
    world = World(h, random.Random(seed), monkeypatch, capsys, places)
    world.projects = {p: str(world.caller(p).home().project) for p in places}
    for _ in range(STEPS):
        await world.step()
    assert len(world.done) >= 8, world.done
