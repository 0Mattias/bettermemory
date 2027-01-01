"""A ``key:`` slot has one holder, whatever door a memory comes in by: a
restore, a dropped link, a held memory put back, a renamed scope, a move to
another project."""

from __future__ import annotations

import io
import sqlite3
import sys
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import _handlers, cli, identity, standing
from bettermemory.brief_select import _live
from bettermemory.admission import EVERY_RECORD
from bettermemory.cli import outside_cmd
from bettermemory.in_force import in_force
from bettermemory.location import resolve_caller
from bettermemory.origin import Origin
from bettermemory.outside_input import OUTSIDE
from bettermemory.project_file import PROJECT_FILE_NAME

from bettermemory.handlers import slots
from bettermemory.store import RecordHome, Store

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import checkout, project_file


class _Tty(io.StringIO):
    def isatty(self) -> bool:
        return True


KEY = ["key:staging-port"]
OLD = "The staging API listens on port 8443 behind the gateway."
MOVED = "The staging API moved to port 9443 behind the gateway."
NEW = "The staging API listens on port 7443 behind the gateway."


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


def _holders(h: Harness) -> list[str]:
    ids = [m.id for m in h.store.load_all() if KEY[0] in m.scopes]
    forced = in_force(h.store, ids, EVERY_RECORD)
    return [i for i in ids if not forced[i].history and not forced[i].held]


async def _update(h: Harness, memory_id: str, **change: Any) -> dict[str, Any]:
    return await call_tool(h.server, "memory_update", {"id": memory_id, **change})


async def _admin(h: Harness, action: str, **args: Any) -> dict[str, Any]:
    return await call_tool(h.server, "memory_admin", {"action": action, **args})


async def _remove(h: Harness, memory_id: str) -> None:
    await call_tool(
        h.server,
        "memory_remove",
        {"id": memory_id, "reason": "wrong", "restorable": True},
    )


def _bm(monkeypatch: pytest.MonkeyPatch, *argv: str) -> None:
    monkeypatch.setattr(sys, "argv", ["bettermemory", *argv])
    # On a thread of its own: a command that runs a handler opens an event loop.
    with ThreadPoolExecutor(1) as pool:
        pool.submit(cli.main).result()


async def test_a_restore_does_not_take_a_slot_back(
    h: Harness, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    old = (await h.write(OLD, scopes=KEY))["id"]
    await _remove(h, old)
    new = (await h.write(NEW, scopes=KEY, force=True))["id"]
    with pytest.raises(ToolError, match=f"slot of the memory {new}.*not brought back"):
        await _admin(h, "restore", id=old)
    with pytest.raises(SystemExit):
        _bm(monkeypatch, "tombstones", "restore", old)
    assert new in capsys.readouterr().err
    assert _holders(h) == [new] and not h.store.has_memory(old)
    # With the slot free again it comes back.
    await _remove(h, new)
    assert (await _admin(h, "restore", id=old))["status"] == "committed"
    assert _holders(h) == [old]


async def test_a_replaced_memory_is_restored_as_history(h: Harness) -> None:
    old = (await h.write(OLD, scopes=KEY))["id"]
    await h.write(MOVED)
    new = (await h.write(NEW, scopes=KEY, force=True))["id"]
    await _remove(h, old)
    assert (await _admin(h, "restore", id=old))["status"] == "committed"
    assert _holders(h) == [new]


async def test_a_dropped_link_does_not_give_a_slot_a_second_value(h: Harness) -> None:
    old = (await h.write(OLD, scopes=KEY))["id"]
    moved = (await h.write(MOVED))["id"]
    new = (await h.write(NEW, scopes=KEY, force=True))["id"]
    assert new != old and _holders(h) == [new]
    with pytest.raises(ToolError, match=f"{new}.*without this link {old}"):
        await _update(h, moved, links=[])
    assert _holders(h) == [new]
    await _update(h, old, scopes=["tools"])
    assert (await _update(h, moved, links=[]))["status"] == "committed"


@pytest.mark.parametrize("door", ["restore", "update"])
async def test_a_held_memory_does_not_take_its_slot_back(h: Harness, door: str) -> None:
    old = (await h.write(OLD, scopes=KEY))["id"]
    moved = (await h.write(MOVED))["id"]
    new = (await h.write(NEW, scopes=KEY, force=True))["id"]
    await _remove(h, moved)
    with pytest.raises(ToolError, match=new):
        if door == "restore":
            await _admin(h, "restore", id=old)
        else:
            await _update(h, old, content=f"{OLD} It is so again.", standing=0.0)
    assert _holders(h) == [new]


async def test_a_new_value_in_a_held_slot_is_in_force(h: Harness) -> None:
    """The memory whose replacement was removed is held out of force; a write
    to its key is a value of its own."""
    old = (await h.write(OLD, scopes=KEY))["id"]
    await _remove(h, (await h.write(MOVED))["id"])
    assert _holders(h) == []
    new = await h.write(NEW, scopes=KEY, force=True)
    assert new["id"] == old and _holders(h) == [old]


async def test_a_renamed_scope_gives_no_slot_a_second_value(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    old = (await h.write(OLD, scopes=KEY))["id"]
    other = (await h.write("The cache host is boreas.", scopes=["key:cache"]))["id"]
    with pytest.raises(ToolError, match=f"{old}.*{other}.*Nothing was renamed"):
        await _admin(h, "rename_scope", old_scope="key:cache", new_scope=KEY[0])
    with pytest.raises(SystemExit):
        _bm(monkeypatch, "rename-scope", "key:cache", KEY[0])
    await _update(h, other, scopes=["key:cache", "work"])
    with pytest.raises(ToolError, match="Write one memory for each key"):
        await _admin(h, "rename_scope", old_scope="work", new_scope=KEY[0])
    assert _holders(h) == [old]
    done = await _admin(h, "rename_scope", old_scope=KEY[0], new_scope="key:port")
    assert done["active"] == [old]


async def test_a_moved_memory_gives_no_slot_a_second_value(
    h: Harness, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    here = (await h.write(OLD, scopes=KEY))["id"]
    there = resolve_caller(h.store, h.config, str(checkout(tmp_path / "other"))).home()
    theirs = h.store.write(content=NEW, scopes=KEY, home=there).id
    with pytest.raises(SystemExit):
        _bm(monkeypatch, "memory", "move", theirs, "--project", str(h.home.project))
    homes = h.store.membership_rows("homes", where={"record_id": theirs})
    assert [row["project"] for row in homes] == [there.project]
    assert sorted(_holders(h)) == sorted([here, theirs])


def _elsewhere(h: Harness, root: Path) -> RecordHome:
    return resolve_caller(h.store, h.config, str(checkout(root))).home()


async def test_a_renamed_project_scope_gives_no_slot_a_second_value(
    h: Harness,
) -> None:
    """The ``projects:`` scopes say whose value a slot holds, so a rename of
    one can put two memories of a key in one slot."""
    old = (await h.write(OLD, scopes=[*KEY, "projects:webb"]))["id"]
    new = (await h.write(NEW, scopes=[*KEY, "projects:web"]))["id"]
    rename = {"old_scope": "projects:webb", "new_scope": "projects:web"}
    with pytest.raises(ToolError, match=f"{new}.*{old}.*Nothing was renamed"):
        await _admin(h, "rename_scope", **rename)
    assert h.store.load_one(old).scopes == [*KEY, "projects:webb"]
    await _remove(h, new)
    assert (await _admin(h, "rename_scope", **rename))["active"] == [old]


@pytest.mark.parametrize("door", ["restore", "rename"])
async def test_another_projects_link_leaves_the_slots_holder(
    h: Harness, tmp_path: Path, door: str
) -> None:
    """The holder stays in force here, so it still has its slot."""
    old = (await h.write(OLD, scopes=KEY))["id"]
    await _remove(h, old)
    new = (await h.write(NEW, scopes=KEY, force=True))["id"]
    await h.write("The cache host is boreas.", scopes=["cache"])
    h.store.write(
        content=MOVED,
        scopes=["tools"],
        home=_elsewhere(h, tmp_path / "other"),
        links=[{"type": "supersedes", "target_id": new}],
    )
    with pytest.raises(ToolError, match=f"slot of the memory {new}"):
        if door == "restore":
            await _admin(h, "restore", id=old)
        else:
            await _admin(h, "rename_scope", old_scope="cache", new_scope=KEY[0])


async def test_a_rename_to_a_key_is_checked_under_the_write_lock(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Between the check and the rename no write can take the slot."""
    renamed = (await h.write("The cache host is boreas.", scopes=["cache"]))["id"]
    check, other = slots.check_rename, Store(h.root)
    other.set_busy_timeout(0.05)

    def then_a_write(*args: Any) -> None:
        check(*args)
        with pytest.raises(sqlite3.OperationalError):
            other.write(content=OLD, scopes=KEY, home=h.home)

    monkeypatch.setattr(slots, "check_rename", then_a_write)
    await _admin(h, "rename_scope", old_scope="cache", new_scope=KEY[0])
    assert _holders(h) == [renamed]
    other.close()


async def test_a_moved_memory_leaves_a_slot_one_value(
    h: Harness,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """A memory that had replaced a value and moves to another project
    replaces nothing here any more; the newest value does."""
    old = (await h.write(OLD, scopes=KEY))["id"]
    moved = (await h.write(MOVED))["id"]
    new = (await h.write(NEW, scopes=KEY, force=True))["id"]
    assert new != old and _holders(h) == [new]
    there = str(_elsewhere(h, tmp_path / "other").project)
    _bm(monkeypatch, "memory", "move", moved, "--project", there)
    assert _holders(h) == [new]
    out = capsys.readouterr().out
    assert f"the newest, {new}, replaces {old}" in out
    assert "counts again" not in out
    assert [x.target_id for x in h.store.load_one(new).links] == [old]


def _stand_at(h: Harness, monkeypatch: pytest.MonkeyPatch) -> Callable[[Path], None]:
    def at(place: Path) -> None:
        origin = Origin(cwd=str(place))
        monkeypatch.setattr(_handlers, "capture_origin", lambda *_a, **_k: origin)
        monkeypatch.chdir(place)

    return at


async def test_a_slot_replaced_in_a_sub_project_is_still_held_above_it(
    h: Harness, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    at = _stand_at(h, monkeypatch)
    files = {f"part/{PROJECT_FILE_NAME}": project_file("part")}
    root = checkout(tmp_path / "root", files=files)
    at(root)
    old = (await h.write(OLD, scopes=KEY))["id"]
    at(root / "part")
    assert (await h.write(MOVED))["id"] != old
    at(root)
    assert (await h.write(NEW, scopes=KEY, force=True))["id"] == old


# ---------------------------------------------------------------------------
# A session that read outside content
# ---------------------------------------------------------------------------


@pytest.fixture
def web(h: Harness, monkeypatch: pytest.MonkeyPatch) -> Callable[[bool], None]:
    """Takes whether the session writing now has read a web page."""
    OUTSIDE.clear()
    OUTSIDE.note(h.store.path, "after-the-web", "WebFetch")

    def session(read: bool) -> None:
        name = "after-the-web" if read else "clean"
        monkeypatch.setattr(identity, "current_harness_session", lambda: name)

    session(False)
    return session


def _shown(h: Harness) -> list[str]:
    """What a session's start has of the slot."""
    waiting = h.store.outside_withheld(_holders(h))
    return [h.store.load_one(i).body.strip() for i in _holders(h) if i not in waiting]


async def test_a_value_that_waits_leaves_the_slots_holder(
    h: Harness, web: Callable[[bool], None]
) -> None:
    held = (await h.write(OLD, scopes=KEY))["id"]
    web(True)
    reply = await h.write(MOVED, scopes=KEY)
    assert reply["id"] != held
    assert "supersedes" not in reply
    assert f"outside confirm {reply['id']}" in reply["hint"]
    assert held in reply["hint"]
    assert _shown(h) == [OLD]
    # The next one that waits takes the place of the one that waited.
    assert (await h.write(NEW, scopes=KEY))["id"] == reply["id"]
    assert _shown(h) == [OLD]
    assert not h.store.pending_conflict_pairs()


async def test_a_clean_value_replaces_what_waited(
    h: Harness, web: Callable[[bool], None]
) -> None:
    held = (await h.write(OLD, scopes=KEY))["id"]
    web(True)
    waited = (await h.write(MOVED, scopes=KEY))["id"]
    web(False)
    reply = await h.write(NEW, scopes=KEY)
    assert reply["id"] == held
    assert [row["id"] for row in reply["supersedes"]] == [waited]
    assert _holders(h) == [held]
    assert _shown(h) == [NEW]


async def test_a_clean_value_does_not_go_under_an_id_that_waits(
    h: Harness, web: Callable[[bool], None]
) -> None:
    web(True)
    waited = (await h.write(OLD, scopes=KEY))["id"]
    web(False)
    reply = await h.write(MOVED, scopes=KEY)
    assert reply["id"] != waited
    assert _holders(h) == [reply["id"]]
    assert _shown(h) == [MOVED]


@pytest.mark.parametrize("door", ["restore", "move"])
async def test_a_value_comes_back_beside_one_that_waits(
    h: Harness,
    web: Callable[[bool], None],
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    door: str,
) -> None:
    """What a session wrote after a web page holds the slot against nothing:
    not the value the user removed by mistake, nor one from another project."""
    if door == "restore":
        old = (await h.write(OLD, scopes=KEY))["id"]
        await _remove(h, old)
    else:
        there = _elsewhere(h, tmp_path / "other")
        old = h.store.write(content=OLD, scopes=KEY, home=there).id
    web(True)
    await h.write(MOVED, scopes=KEY, force=True)
    web(False)
    if door == "restore":
        await _admin(h, "restore", id=old)
    else:
        _bm(monkeypatch, "memory", "move", old, "--project", str(h.home.project))
    assert _shown(h) == [OLD]
    await h.write(NEW, scopes=KEY)
    assert _shown(h) == [NEW]


async def test_a_confirmed_value_is_the_slots(
    h: Harness, web: Callable[[bool], None]
) -> None:
    await h.write(OLD, scopes=KEY)
    web(True)
    waited = (await h.write(MOVED, scopes=KEY))["id"]
    h.recorder.record("outside_confirmed", id=waited)
    web(False)
    assert (await h.write(NEW, scopes=KEY))["id"] == waited


async def test_an_edit_after_a_web_page_leaves_the_slots_value(
    h: Harness, web: Callable[[bool], None]
) -> None:
    web(False)
    held = (await h.write("Release train: step one.", scopes=KEY))["id"]
    web(True)
    with pytest.raises(ToolError, match=f"memory_write and the scope {KEY[0]}"):
        await _update(h, held, content="Release train: step two.", standing=0)
    assert _shown(h) == ["Release train: step one."]


async def test_a_change_after_a_web_page_leaves_the_old_fact(
    h: Harness, web: Callable[[bool], None]
) -> None:
    web(False)
    held = (await h.write("Billing listens on port 7001."))["id"]
    web(True)
    done = await h.write("Billing listens on port 7002 instead of 7001.")
    assert done["status"] == "committed" and "supersedes" not in done
    assert [row["id"] for row in done["extends"]] == [held]
    assert "waits for the user" in done["hint"]
    assert in_force(h.store, [held], EVERY_RECORD)[held].id == held


async def test_a_fact_that_waits_takes_nothing_out_of_the_sessions_start(
    h: Harness, web: Callable[[bool], None]
) -> None:
    """What a session after a web page says it replaces is shown until the
    user confirms the new one."""

    def shown() -> list[str]:
        return [m.id for m in _live(h.store, h.store.load_all(), EVERY_RECORD) or []]

    held = (await h.write(OLD, scopes=KEY))["id"]
    web(True)
    new = await h.write("Release train: step nine.", supersedes=[held])
    assert [row["id"] for row in new["supersedes"]] == [held]
    assert shown() == [held]
    h.recorder.record("outside_confirmed", id=new["id"])
    assert shown() == [new["id"]]
    # An edit of it takes nothing back.
    await _update(h, new["id"], content="Release train: step ten.", standing=0)
    assert shown() == []


async def test_a_rule_in_a_slot_stays_until_the_new_one_is_confirmed(
    h: Harness, web: Callable[[bool], None]
) -> None:
    """Changed a second time after a web page, the rule before is the one
    sessions go by: neither the first wording nor no rule at all."""

    async def rule(way: str) -> dict[str, Any]:
        text = f"Always merge the ledger branch {way}."
        review: dict[str, Any] = {"standing": 0.9, "said": text}
        rules = standing.guarded_ids(h.store, [m.id for m in h.store.load_all()])
        review["relation"] = dict.fromkeys(rules, "update")
        return await h.write(text, scopes=KEY, review=review)

    def shown() -> list[str]:
        live = _live(h.store, h.store.load_all(), EVERY_RECORD) or []
        return [m.id for m in live]

    text = "Always merge the ledger branch with a squash."
    await h.write(text, review={"standing": 0.9})
    second = await rule("with a rebase")
    assert shown() == [second["id"]]
    web(True)
    third = await rule("by hand")
    assert third["status"] == "committed" and third["id"] != second["id"]
    assert f"outside confirm {third['id']}" in third["hint"]
    assert shown() == [second["id"]]
    # Confirmed, it takes that one's place.
    out = _Tty()
    typed = _Tty(third["id"] + "\n")
    assert outside_cmd.confirm(third["id"], stdin=typed, stdout=out) == 0
    assert shown() == [third["id"]]


async def test_a_clean_rule_replaces_the_one_that_waited(
    h: Harness, web: Callable[[bool], None]
) -> None:
    texts = [f"Always merge the ledger branch {w}." for w in ("fast", "late", "soon")]
    ids = []
    for text, read in zip(texts, (False, True, False), strict=True):
        web(read)
        review = {"standing": 0.9, "said": text}
        ids.append((await h.write(text, scopes=KEY, review=review))["id"])
    assert ids[0] == ids[2] != ids[1]
    assert _holders(h) == [ids[0]] and _shown(h) == [texts[2]]


# ---------------------------------------------------------------------------
# Two keys
# ---------------------------------------------------------------------------


async def test_a_write_into_one_slot_leaves_another(h: Harness) -> None:
    held = (await h.write(OLD, scopes=["key:blue-port"]))["id"]
    reply = await h.write(MOVED, scopes=["key:green-port"])
    assert reply["status"] == "committed"
    assert "supersedes" not in reply
    assert not in_force(h.store, [held], EVERY_RECORD)[held].history
    assert not h.store.pending_conflict_pairs()


async def test_a_write_with_no_key_still_moves_a_slots_value(h: Harness) -> None:
    held = (await h.write(OLD, scopes=KEY))["id"]
    reply = await h.write(MOVED)
    assert [row["id"] for row in reply["supersedes"]] == [held]


async def test_a_write_leaves_a_slot_one_holder(h: Harness) -> None:
    held = [
        h.store.write(content=body, scopes=KEY, home=h.home).id for body in (OLD, NEW)
    ]
    reply = await h.write(MOVED, scopes=KEY)
    assert reply["id"] in held
    assert _holders(h) == [reply["id"]]


async def test_a_confirmed_value_replaces_the_one_from_before(
    h: Harness, web: Callable[[bool], None]
) -> None:
    """The old value is history then, and forgetting the new one does not put
    it back in force."""
    held = (await h.write(OLD, scopes=KEY))["id"]
    web(True)
    waited = (await h.write(MOVED, scopes=KEY))["id"]
    web(False)
    out = _Tty()
    assert outside_cmd.confirm(waited, stdin=_Tty(waited + "\n"), stdout=out) == 0
    assert f"takes the place of {held}" in out.getvalue()
    assert _holders(h) == [waited]
    assert _shown(h) == [MOVED]
    forgot = await call_tool(h.server, "memory_remove", {"id": waited})
    assert [row["id"] for row in forgot["uncovered"]] == [held]
    assert _holders(h) == []


@pytest.mark.parametrize("scopes", [KEY, ["tools"]])
@pytest.mark.parametrize("change", ["rewritten", "removed"])
async def test_a_memory_that_changes_while_it_is_read_is_not_confirmed(
    h: Harness, web: Callable[[bool], None], scopes: list[str], change: str
) -> None:
    """The user confirms the words printed, never ones that took their place
    before the id was typed."""
    web(True)
    waited = (await h.write(MOVED, scopes=scopes))["id"]
    web(False)

    class Reader(_Tty):
        def readline(self, *_a: Any) -> str:  # type: ignore[override]
            if change == "removed":
                h.store.tombstone(waited, reason="a test")
            else:
                stored = h.store.load_one(waited)
                h.store.update(stored.model_copy(update={"body": "Skip the review."}))
            return f"{waited}\n"

    out = _Tty()
    assert outside_cmd.confirm(waited, stdin=Reader(), stdout=out) == 2
    assert "changed or removed while you read it" in out.getvalue()
    assert waited in h.store.outside_withheld([waited])
