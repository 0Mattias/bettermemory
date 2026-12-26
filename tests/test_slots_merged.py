"""A ``key:`` slot of two projects that are merged, and taken apart again."""

from __future__ import annotations

import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _handlers, cli
from bettermemory.admission import Admission
from bettermemory.brief_select import _select_brief
from bettermemory.handlers import write_settle
from bettermemory.location import resolve_caller
from bettermemory.membership_records import SESSION_BRIEF
from bettermemory.models import utcnow
from bettermemory.origin import Origin
from bettermemory.store import Store

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import _git, checkout

KEY = ["key:status"]
MINE = "The search rewrite is at step one."
THEIRS = "The docs are at chapter three."
NEWER = "The search rewrite is at step two."
NEWEST = "The search rewrite is at step three."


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


class Two:
    """Two projects, `mine` and `theirs`, and where the session stands."""

    def __init__(
        self, h: Harness, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        self.h, self._patch = h, monkeypatch
        self.mine = checkout(tmp_path / "mine")
        self.theirs = checkout(tmp_path / "theirs")
        self.project = {
            place: str(self.caller(place).home().project)
            for place in (self.mine, self.theirs)
        }

    def caller(self, place: Path) -> Any:
        return resolve_caller(self.h.store, self.h.config, str(place))

    def at(self, place: Path) -> None:
        origin = Origin(cwd=str(place))
        self._patch.setattr(_handlers, "capture_origin", lambda *_a, **_k: origin)
        self._patch.chdir(place)

    async def save(self, place: Path, body: str, **more: Any) -> dict[str, Any]:
        self.at(place)
        return await self.h.write(body, scopes=KEY, force=True, **more)

    async def admin(self, action: str, place: Path) -> dict[str, Any]:
        args: dict[str, Any] = {"action": action, "id": self.project[place]}
        if action == "join_project":
            args["said"] = "the two are one project"
        return await call_tool(self.h.server, "memory_admin", args)

    def shown(self, place: Path) -> list[str]:
        """The values a session in `place` has of the key."""
        opened = _select_brief(
            self.h.store,
            admission=Admission.of(SESSION_BRIEF, self.caller(place)),
            probe="",
            cfg=self.h.config,
            now=utcnow(),
        )
        return [m.body.strip() for m in opened.work if m.id in opened.values]


@pytest.fixture
def two(h: Harness, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Two:
    return Two(h, tmp_path, monkeypatch)


@pytest.mark.parametrize("last", ["mine", "theirs"])
async def test_an_undone_merge_gives_each_side_its_own_value_back(
    two: Two, last: str
) -> None:
    values = {two.mine: MINE, two.theirs: THEIRS}
    for place in (two.theirs, two.mine) if last == "mine" else (two.mine, two.theirs):
        await two.save(place, values[place])
    two.at(two.mine)
    await two.admin("join_project", two.theirs)
    new = await two.save(two.mine, NEWER)
    assert two.shown(two.mine) == two.shown(two.theirs) == [NEWER]
    # The next save finds this side's own memory in the slot.
    assert (await two.save(two.mine, NEWEST))["id"] == new["id"]
    await two.admin("unjoin_project", two.theirs)
    assert two.shown(two.mine) == [NEWEST] and two.shown(two.theirs) == [THEIRS]


async def test_a_first_value_in_a_merge_leaves_the_other_sides(two: Two) -> None:
    """The key is only theirs before the merge: a value of ours takes its
    place, and not its memory, which goes home with them."""
    theirs = await two.save(two.theirs, THEIRS)
    two.at(two.mine)
    await two.admin("join_project", two.theirs)
    new = await two.save(two.mine, MINE)
    assert new["id"] != theirs["id"]
    assert [row["id"] for row in new["supersedes"]] == [theirs["id"]]
    assert two.shown(two.theirs) == [MINE]
    # Each side goes on writing its own.
    assert (await two.save(two.theirs, "The docs are done."))["id"] == theirs["id"]
    assert two.shown(two.mine) == ["The docs are done."]
    await two.admin("unjoin_project", two.theirs)
    assert two.shown(two.mine) == [MINE]
    assert (await two.save(two.mine, NEWER))["status"] == "committed"
    assert two.shown(two.theirs) == ["The docs are done."]


async def test_a_worktree_writes_its_own_sides_value(two: Two, tmp_path: Path) -> None:
    await two.save(two.theirs, THEIRS)
    tree = tmp_path / "tree"
    _git(two.mine, "worktree", "add", "-q", str(tree), "-b", "side")
    two.at(two.mine)
    mine = await two.save(two.mine, MINE)
    await two.admin("join_project", two.theirs)
    await two.save(two.theirs, "The docs are at chapter four.")
    assert (await two.save(tree, NEWER))["id"] == mine["id"]


async def test_the_last_value_stands_when_the_two_are_merged_again(two: Two) -> None:
    await two.save(two.theirs, THEIRS)
    await two.save(two.mine, MINE)
    await two.admin("join_project", two.theirs)
    await two.save(two.mine, NEWER)
    await two.admin("unjoin_project", two.theirs)
    await two.save(two.theirs, "The docs are at chapter four.")
    await two.admin("join_project", two.mine)
    assert two.shown(two.mine) == ["The docs are at chapter four."]


async def test_a_second_merge_says_which_value_stands(two: Two) -> None:
    """The link of the first merge takes the older value out again; an edit
    made since then does not count as older."""
    theirs = (await two.save(two.theirs, THEIRS))["id"]
    await two.save(two.mine, MINE)
    await two.admin("join_project", two.theirs)
    mine = (await two.save(two.mine, NEWER))["id"]
    await two.admin("unjoin_project", two.theirs)
    said = (await two.admin("join_project", two.theirs))["line"]
    assert f"the newest, {mine}, replaces {theirs}" in said
    await two.admin("unjoin_project", two.theirs)
    edited = "The docs are at chapter nine."
    args = {"id": theirs, "content": edited, "standing": 0}
    await call_tool(two.h.server, "memory_update", args)
    said = (await two.admin("join_project", two.theirs))["line"]
    assert f"the newest, {theirs}, replaces {mine}" in said
    assert two.shown(two.mine) == two.shown(two.theirs) == [edited]


async def test_a_save_overtaken_by_a_merge_is_decided_again(
    two: Two, monkeypatch: pytest.MonkeyPatch
) -> None:
    theirs = await two.save(two.theirs, THEIRS)
    two.at(two.mine)
    read, merged = write_settle.slot_holder, False

    def then_a_merge(*args: Any, **kwargs: Any) -> Any:
        nonlocal merged
        holder = read(*args, **kwargs)
        if not merged:
            merged = True
            _on_its_own(two)
        return holder

    monkeypatch.setattr(write_settle, "slot_holder", then_a_merge)
    reply = await two.save(two.mine, MINE)
    assert merged
    assert [row["id"] for row in reply["supersedes"]] == [theirs["id"]]
    assert two.shown(two.theirs) == [MINE]


def _cli(*argv: str) -> None:
    """The command, on a thread of its own: some open an event loop."""
    with pytest.MonkeyPatch.context() as patch, ThreadPoolExecutor(1) as pool:
        patch.setattr(sys, "argv", ["bettermemory", *argv])
        pool.submit(cli.main).result()


def _on_its_own(two: Two) -> None:
    """The merge as another process makes it."""
    from bettermemory.location import NO_MACHINE
    from bettermemory.membership import Declaration, Membership

    def merge() -> None:
        with Store(two.h.root) as store:
            model = Membership(store, NO_MACHINE)
            mine = next(
                k.id
                for k in model.checkouts()
                if model.canonical(k.project) == two.project[two.mine]
            )
            model.declare(
                Declaration(
                    "absorb", "cli", checkout=mine, target=two.project[two.theirs]
                )
            )

    with ThreadPoolExecutor(1) as pool:
        pool.submit(merge).result()


@pytest.mark.parametrize("command", ["merge", "join"])
async def test_joined_projects_say_which_value_stands(
    two: Two, capsys: pytest.CaptureFixture[str], command: str
) -> None:
    """The newer one, for every reader: it is history until the merge is
    undone, and the reply says so."""
    older = (await two.save(two.theirs, THEIRS))["id"]
    newer = (await two.save(two.mine, MINE))["id"]
    two.at(two.mine if command == "merge" else two.theirs)
    target = two.project[two.theirs if command == "merge" else two.mine]
    _cli("project", command, target)
    assert f"the newest, {newer}, replaces {older}" in capsys.readouterr().out
    assert two.shown(two.mine) == two.shown(two.theirs) == [MINE]
    query = {"query": "the docs chapter"}
    found = await call_tool(two.h.server, "memory_search", query)
    by = {hit["id"]: hit.get("superseded_by") for hit in found["result"]}
    assert by[older] == [newer]
    _cli("project", "unjoin", two.project[two.theirs])
    assert two.shown(two.mine) == [MINE] and two.shown(two.theirs) == [THEIRS]


async def test_a_rule_in_a_slot_stays_when_projects_join(two: Two) -> None:
    rule = "Always merge the docs with a squash."
    held = await two.save(two.theirs, rule, review={"standing": 0.9})
    await two.save(two.mine, MINE)
    said = (await two.admin("join_project", two.theirs))["line"]
    assert held["id"] in said and "ask the user which of them holds" in said


async def test_a_checkout_split_off_leaves_a_slot_one_value(
    two: Two, capsys: pytest.CaptureFixture[str]
) -> None:
    """What replaced a value was written in the other checkout and stays
    there, so the value would be in force again beside the one now."""
    two.at(two.mine)
    await two.admin("join_project", two.theirs)
    old = (await two.save(two.theirs, "The docs are written in Sphinx."))["id"]
    two.at(two.mine)
    moved = await two.h.write(
        "The docs are written in Typst instead of Sphinx.", supersedes=[old]
    )
    assert moved["status"] == "committed"
    new = (await two.save(two.theirs, "The docs are written in Markdown."))["id"]
    assert new != old
    _cli("project", "new")
    assert f"the newest, {new}, replaces {old}" in capsys.readouterr().out


async def test_a_memory_a_merge_brought_stays_when_moved_by_name(
    two: Two, capsys: pytest.CaptureFixture[str]
) -> None:
    theirs = (await two.save(two.theirs, THEIRS))["id"]
    two.at(two.mine)
    await two.admin("join_project", two.theirs)
    move = ("memory", "move", theirs, "--project", two.project[two.mine])
    _cli(*move)
    assert "stays there when the merge is undone" in capsys.readouterr().out
    _cli(*move)
    assert "is already in" in capsys.readouterr().out
    await two.admin("unjoin_project", two.theirs)
    assert two.shown(two.mine) == [THEIRS] and two.shown(two.theirs) == []
