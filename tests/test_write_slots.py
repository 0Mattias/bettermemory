"""A ``key:`` slot has one holder, whatever door a memory comes in by: a
restore, a dropped link, a held memory put back, a renamed scope, a move to
another project."""

from __future__ import annotations

import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import _handlers, cli
from bettermemory.admission import EVERY_RECORD
from bettermemory.in_force import in_force
from bettermemory.location import resolve_caller
from bettermemory.origin import Origin
from bettermemory.project_file import PROJECT_FILE_NAME

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import checkout, project_file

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
    cli.main()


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
