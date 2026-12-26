"""A memory that is shown elsewhere now, or what replaced it is: what was last
said of it is true again in the transaction that moves the one or the other,
and what the reply says of it is what a session is shown."""

from __future__ import annotations

import os
import sys
import threading
from pathlib import Path
from typing import Any

import pytest

from bettermemory import cli, standing
from bettermemory.config import ENV_DIR_OVERRIDE
from bettermemory.handlers.everywhere import HOME
from bettermemory.membership import GLOBAL, Declaration, Membership
from bettermemory.project_file import PROJECT_FILE_NAME
from bettermemory.rollback import apply_rollback, plan_rollback
from bettermemory.store import StandingAnswer, Store

from ._mcp import call_tool
from .test_everywhere import AMERICAN, BRITISH, CANADIAN, SAID, WORDS, Desk, h
from .test_membership_security import checkout, project_file
from .test_slot_taken_back import Two, neutral_git, two

__all__ = ["h", "neutral_git", "two"]

OLD, NEW, FARID = (f"{who} owns billing." for who in ("Dmitri", "Elena", "Farid"))
GONE = {"restorable": True, "reason": "x", "said": SAID}


def _cli(h: Desk, capsys: Any, *args: str) -> str:
    h.monkeypatch.setenv(ENV_DIR_OVERRIDE, str(h.store.path.parent))
    h.monkeypatch.setattr(sys, "argv", ["bettermemory", *args])
    # The command runs a loop of its own.
    run = threading.Thread(target=cli.main)
    run.start()
    run.join()
    return str(capsys.readouterr().out)


async def _out(h: Desk) -> str:
    """A fact of the shop whose replacement was removed."""
    h.stand("shop")
    old = (await h.write(OLD))["id"]
    new = (await h.write(NEW, supersedes=[old]))["id"]
    await call_tool(h.server, "memory_remove", {"id": new})
    return str(old)


@pytest.mark.parametrize("was_out", [False, True])
async def test_a_fact_is_as_before_when_what_replaced_it_moves_away(
    h: Desk, was_out: bool
) -> None:
    h.stand("shop")
    old = await _out(h) if was_out else (await h.write(OLD))["id"]
    h.stand("plain")
    wide = (await h.write(FARID, supersedes=[old]))["id"]
    assert h.lives_in(wide) == GLOBAL and "Dmitri" not in str(h.shown("shop"))
    h.stand("demo")
    await h.update(wide, everywhere=False)
    assert ("Dmitri" in str(h.shown("shop"))) == (not was_out)


@pytest.mark.parametrize("how", ["mark", "tombstone"])
def test_the_mark_comes_with_the_move(tmp_path: Path, how: str) -> None:
    """In its transaction, and by the same word as before: said by a mark, or by
    the tombstone of one that had replaced it beside the one that moves."""
    store = Store(tmp_path)
    model = Membership(store, "")
    shop, demo = (model._mint_project(i, reason="t").id for i in ("shop", "demo"))

    def write(text: str, *old: str) -> str:
        links = [{"type": "supersedes", "target_id": i} for i in old]
        home = HOME._replace(project=shop)
        record = store.write(content=text, scopes=["a"], home=home, links=links)
        return str(record.id)

    old = write(OLD)
    new = write(NEW, old)
    if how == "mark":
        store.tombstone(new, "x")
    farid = write(FARID, old)
    if how == "tombstone":
        store.tombstone(new, "x")
    assert store.returned_rows() == {}
    for target in (demo, shop, demo):
        seq = [row.seq for row in store.log_rows()][-1]
        with store.batch():
            model.declare(Declaration("move", "t", record=farid, target=target))
            assert store.returned_rows() == {} or target == shop
        found = store.returned_rows()
        assert list(found) == ([old] if target == demo else [])
        assert all(mark["via"] == new for mark in found.values())
        # The last rows of it are the mark's.
        kinds = [row.kind for row in store.log_rows() if row.seq > seq]
        wanted = "returned_put" if target == demo else "returned_delete"
        assert kinds[-1] == wanted and kinds.count(wanted) == 1
    if how == "tombstone":
        removed = store.get_tombstone(new).removed
        assert found[old]["returned"].startswith(removed.isoformat()[:19])


async def test_a_move_says_nothing_of_other_memories(h: Desk, capsys: Any) -> None:
    """A fact with a removed replacement on record that is shown all the same, as
    an earlier build left it, is not hidden by a move of something else, nor by
    its own."""
    h.stand("shop")
    old = (await h.write(OLD))["id"]
    new = (await h.write(NEW, supersedes=[old]))["id"]
    h.store.tombstone(new, "x")
    with h.store._transaction() as tx:
        tx.execute("DELETE FROM returned")
        tx.execute("DELETE FROM log WHERE kind LIKE 'returned%'")
    other = (await h.write("The shop sells quaggas."))["id"]
    assert "Dmitri" in str(h.shown("shop"))
    for record_id, place in ((other, "demo"), (old, "demo")):
        _cli(h, capsys, "memory", "move", record_id, "--project", h.project(place))
    assert "Dmitri" in str(h.shown("demo"))


@pytest.mark.parametrize("history", ["none", "restored", "another"])
async def test_a_rule_whose_replacement_is_moved_holds_as_the_reply_says(
    h: Desk, history: str
) -> None:
    """The reply of the move says that the rule holds in every other project."""
    old = (await h.rule(BRITISH, everywhere=True))["id"]
    new = (await h.rule(AMERICAN, review=WORDS, everywhere=True))["id"]
    assert h.store.load_one(new).links[0].target_id == old
    if history != "none":
        await call_tool(h.server, "memory_remove", {"id": new, **GONE})
    if history == "restored":
        back = {"action": "restore", "id": new, "said": SAID}
        await call_tool(h.server, "memory_admin", back)
    elif history == "another":
        new = h.store.write(
            content=CANADIAN,
            scopes=["tools"],
            home=HOME,
            standing=StandingAnswer(0.9, "review", "x"),
            links=[{"type": "supersedes", "target_id": old}],
        ).id
    done = await h.update(new, everywhere=False, said=SAID)
    again = [row["id"] for row in done.get("holds_again", ())]
    assert (old in again) == (history != "another")
    assert (old in standing.held_ids(h.store, [old])) == (history == "another")
    assert (old in again) == (BRITISH in str(h.shown("shop")))


@pytest.mark.parametrize("was_out", [False, True])
async def test_the_command_says_what_holds(h: Desk, was_out: bool, capsys: Any) -> None:
    h.stand("shop")
    old = await _out(h) if was_out else (await h.write(OLD))["id"]
    newer = (await h.write(FARID, supersedes=[old]))["id"]
    said = _cli(h, capsys, "memory", "move", newer, "--project", h.project("demo"))
    assert ("counts again" in said) == ("Dmitri" in str(h.shown("shop")))
    assert ("counts again" in said) == (not was_out)


async def test_a_rule_whose_replacement_was_removed_and_restored_and_moves(
    h: Desk, capsys: Any
) -> None:
    """The removal was taken back: nothing had put the rule out but the
    memory that is moved, and before the move nothing says otherwise."""
    await h.rule(BRITISH, everywhere=True)
    new = (await h.rule(AMERICAN, review=WORDS, everywhere=True))["id"]
    await call_tool(h.server, "memory_remove", {"id": new, **GONE})
    back = {"action": "restore", "id": new, "said": SAID}
    await call_tool(h.server, "memory_admin", back)
    _cli(h, capsys, "memory", "move", new, "--project", h.project("demo"))
    assert BRITISH in str(h.shown("shop"))


@pytest.mark.parametrize("how", ["scopes", "rename"])
async def test_an_outdated_fact_when_what_replaced_it_is_kept_to_a_project(
    h: Desk, how: str
) -> None:
    """A `projects:` scope takes a memory of no project out of the others, and
    lets it back when it goes."""
    old = await _out(h)
    h.stand("plain")
    wide = (await h.write(FARID, scopes=["tools", "ops"], supersedes=[old]))["id"]
    assert h.lives_in(wide) == GLOBAL and h.store.returned_rows() == {}
    if how == "scopes":
        res = await h.update(wide, scopes=["projects:demo"])
        assert res["status"] == "committed", res
    else:
        names = {"old_scope": "ops", "new_scope": "projects:demo"}
        await call_tool(h.server, "memory_admin", {"action": "rename_scope", **names})
    assert list(h.store.returned_rows()) == [old]
    assert "Dmitri" not in str(h.shown("shop"))
    await h.update(wide, scopes=["tools"])
    assert h.store.returned_rows() == {}


async def test_two_projects_apart_again_bring_nothing_back(two: Two) -> None:
    """The one's outdated fact was replaced once more by the other while they
    were one."""
    old = await two.save("blog", OLD, scope="tools")
    new = await two.save("blog", NEW, scope="tools", supersedes=[old])
    await call_tool(two.server, "memory_remove", {"id": new})
    assert two.shown("blog") == []
    shop = two.home(await two.save("shop", "The shop sells quaggas.", scope="tools"))
    two.stand("blog")
    two.project("merge", str(shop.project))
    await two.save("shop", FARID, scope="tools", supersedes=[old])
    assert two.store.returned_rows() == {}
    two.stand("blog")
    two.project("unjoin", str(shop.project))
    assert list(two.store.returned_rows()) == [old]
    assert two.shown("blog") == []


async def test_a_checkout_that_becomes_a_project_of_its_own(two: Two) -> None:
    """`project join` and `project new` take what was written in a checkout
    along, as a move does."""
    old = await two.save("blog", OLD, scope="tools")
    new = await two.save("blog", NEW, scope="tools", supersedes=[old])
    await call_tool(two.server, "memory_remove", {"id": new})
    blog = str(two.home(old).project)
    two.stand("shop")
    two.project("join", blog)
    await two.save("shop", FARID, scope="tools", supersedes=[old])
    assert "Dmitri" not in str(two.shown("blog"))
    two.stand("shop")
    two.project("new")
    assert "Dmitri" not in str(two.shown("blog"))


async def test_one_of_the_project_above_is_undone(h: Desk, tmp_path: Path) -> None:
    """As in one project: what the removed one put out stays out."""
    files = {f"part/{PROJECT_FILE_NAME}": project_file("part")}
    root = checkout(tmp_path / "root", files=files)
    h.places |= {"root": root, "part": root / "part"}
    h.stand("part")
    old = (await h.write(OLD))["id"]
    new = (await h.write(NEW, supersedes=[old]))["id"]
    h.stand("root")
    h.as_host("hermes")
    await h.write(FARID, supersedes=[old])
    h.stand("part")
    await call_tool(h.server, "memory_remove", {"id": new})
    assert "Farid" in str(h.shown("part")) and os.getcwd().endswith("part")
    apply_rollback(h.store, plan_rollback(h.store.load_all(), client="hermes"))
    assert "Dmitri" not in str(h.shown("part"))
