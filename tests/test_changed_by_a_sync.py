"""A sync brings a memory another text while a session knows the one before.

No session here wrote it, so the log has no ``update`` of it: an edit and a
removal ask the log's rows of the memory itself."""

from __future__ import annotations

import json
import subprocess
from datetime import timedelta
from pathlib import Path
from typing import Any

import pytest

from bettermemory import native_program, scratch
from bettermemory.handlers.write_settle import BESIDE_NOTE
from bettermemory.models import LinkType, MemoryLink
from bettermemory.store import RecordHome, Store

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_native_program import LISTED

GREEN = "The deploy key is in the green safe."
RED = "The deploy key is in the red safe, and the code is with Dana."
FORGET: dict[str, Any] = {"cleared": True, "rows": 1, "unlinked": [], "failed": None}


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    harness = Harness(tmp_path / "store", monkeypatch)
    harness.store.put_membership("device_list", LISTED)
    return harness


async def _known(h: Harness) -> str:
    """A memory this session wrote and was shown."""
    written = await h.write(GREEN, scopes=["ops"])
    memory_id = str(written["id"])
    await call_tool(h.server, "memory_show", {"id": memory_id})
    return memory_id


def _arrives(store: Store, memory_id: str, body: str, **dates: Any) -> None:
    """What native `store::received` writes for a newer version, with the
    `dates` that the other device gave it."""
    memory = store.load_one(memory_id)
    newer = {"body": body, "updated": memory.updated + timedelta(seconds=9), **dates}
    store.put_memory(memory.model_copy(update=newer), session="sync:hub")


async def test_a_text_that_a_sync_brought_is_not_removed_unseen(h: Harness) -> None:
    known = await _known(h)
    _arrives(h.store, known, RED)
    for how in ({"restorable": True, "reason": "x"}, {}):
        said = await call_tool(h.server, "memory_remove", {"id": known, **how})
        assert said["status"] == "stale" and RED in said["body"]
        assert h.store.load_one(known).body.strip() == RED
        # It was shown by that reply. What came after it is new again.
        _arrives(h.store, known, RED + " Again.")
        _arrives(h.store, known, RED)


async def test_a_text_that_a_sync_brought_is_not_written_over(h: Harness) -> None:
    known = await _known(h)
    _arrives(h.store, known, RED)
    edit = {"id": known, "content": GREEN + " Top shelf."}
    said = await call_tool(h.server, "memory_update", edit)
    assert said["status"] == "stale"
    assert h.store.load_one(known).body.strip() == RED
    # Sent again it goes through: the reply showed the text.
    await call_tool(h.server, "memory_update", {**edit, "standing": 0.1})
    assert h.store.load_one(known).body.strip() == edit["content"]


async def test_a_text_that_came_with_its_removal_is_new(h: Harness) -> None:
    known = await _known(h)
    h.store.tombstone(known, "stale", session="sync:hub")
    # Native writes the record as it ended there: removed, with its new text.
    last = "SELECT payload FROM log WHERE kind = 'tombstone_put'"
    payload = json.loads(h.store.conn.execute(last).fetchone()[0])
    later = {"body": RED, "updated": "2030-01-02T03:04:05+00:00"}
    payload["tombstone"] |= later
    with h.store._transaction() as tx:
        h.store._mutate(tx, "tombstone_put", payload, session="sync:hub")
    h.store.restore(known)
    said = await call_tool(h.server, "memory_remove", {"id": known})
    assert said["status"] == "stale" and RED in said["body"]


@pytest.mark.parametrize("index", ["log_by_session", "log_by_kind", None])
async def test_what_a_forget_or_damage_took_hides_no_text(
    h: Harness, index: str | None
) -> None:
    """The forget of a conflict's copy erases the rows before the one the
    memory stands on, and a sync's row of its version is what is left."""
    known = await _known(h)
    if index is None:
        h.store.record_event("noise", id=known)
        h.store.conn.execute(
            "UPDATE log SET kind = 'memory_put', payload = payload || 'x' "
            "WHERE kind = 'noise'"
        )
        _arrives(h.store, known, RED)
        version = {"memory_id": known, "id": "1" * 64, "salt": None}
        h.store.conn.execute(
            "UPDATE log SET payload = '{\"erased\":true}' WHERE kind = 'memory_put' "
            "AND json_valid(payload)"
        )
        h.store.record_event("noise", version=version, session="sync:hub")
        h.store.conn.execute(
            "UPDATE log SET kind = 'version_put', session = 'sync:hub' "
            "WHERE kind = 'noise'"
        )
        # Put again unchanged, as a check or a scope does, once or more.
        for _ in range(2):
            h.store.put_memory(h.store.load_one(known), session="other")
    else:
        _arrives(h.store, known, RED)
        h.store.conn.execute(f"DROP INDEX {index}")
    said = await call_tool(h.server, "memory_remove", {"id": known})
    assert said["status"] == "stale" and RED in said["body"]
    assert h.store.texts_arrived(known)


async def test_a_sync_that_leaves_the_text_holds_up_nothing(h: Harness) -> None:
    known = await _known(h)
    _arrives(h.store, known, h.store.load_one(known).body)
    assert h.store.texts_arrived(known) == []
    gone = {"id": known, "restorable": True, "reason": "x"}
    assert (await call_tool(h.server, "memory_remove", gone))["removed"] == known


async def test_a_text_that_came_while_the_old_one_was_shown_is_unseen(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    known = await _known(h)
    real = h.recorder.record

    def record(kind: str, **fields: Any) -> Any:
        # The sync commits after the text was read and before the row of it.
        if kind == "show" and not fields.get("overtaken"):
            monkeypatch.setattr(h.recorder, "record", real)
            _arrives(h.store, known, RED)
        return real(kind, **fields)

    monkeypatch.setattr(h.recorder, "record", record)
    await call_tool(h.server, "memory_show", {"id": known})
    said = await call_tool(h.server, "memory_remove", {"id": known})
    assert said["status"] == "stale" and RED in said["body"]


async def test_the_program_forgets_only_what_was_read(
    h: Harness, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A change that comes while the program waits for the lock."""
    known = await _known(h)
    program = tmp_path / "program"
    program.write_bytes(b"")
    monkeypatch.setattr(native_program, "PROGRAM", program)
    comes: list[str] = [RED, "", ""]
    asked: list[str] = []
    real = subprocess.run

    def run(args: list[str], **how: Any) -> Any:
        if args[0] != str(program):
            return real(args, **how)
        at = args[args.index("--read-at") + 1]
        asked.append(at)
        other = Store(h.store.path.parent)
        try:
            body = comes.pop(0)
            if body:
                _arrives(other, known, body)
            row = other.conn.execute(
                "SELECT log_mac FROM memories WHERE id = ?", (known,)
            ).fetchone()
        finally:
            other.close()
        said: dict[str, Any] = {**FORGET, "forgotten": [known]}
        if row[0] != at:
            said = {"refused": "ChangedError", "why": "the memory was changed"}
        return subprocess.CompletedProcess(args, 0, json.dumps(said).encode(), b"")

    monkeypatch.setattr(subprocess, "run", run)
    said = await call_tool(h.server, "memory_remove", {"id": known})
    assert said["status"] == "stale" and RED in said["body"]
    # One that says the same is only asked about again.
    comes[0] = RED
    asked.clear()
    said = await call_tool(h.server, "memory_remove", {"id": known})
    assert said["forgotten"] is True
    assert len(asked) == 2 and asked[0] != asked[1]


@pytest.mark.parametrize("ahead", [None, 3600])
@pytest.mark.parametrize("tool", ["memory_update", "memory_remove"])
async def test_a_text_never_edited_where_it_was_written(
    h: Harness, ahead: int | None, tool: str
) -> None:
    known = await _known(h)
    created = h.store.load_one(known).created
    if ahead is None:
        # Never edited on its own device: both dates are the same.
        _arrives(h.store, known, RED, created=created, updated=created)
    else:
        later = created + timedelta(seconds=ahead)
        _arrives(
            h.store, known, RED, created=later, updated=later + timedelta(seconds=5)
        )
    args: dict[str, Any] = {"id": known}
    if tool == "memory_update":
        args |= {"content": GREEN + " Top shelf.", "standing": 0.1}
    else:
        args |= {"restorable": True, "reason": "x"}
    said = await call_tool(h.server, tool, args)
    assert said.get("status") == "stale", said


async def test_an_edit_here_of_a_memory_from_a_clock_ahead(h: Harness) -> None:
    """The memory came from a device whose clock is an hour ahead. One session
    here reads it, another edits it, and the first writes over that."""
    known = await _known(h)
    memory = h.store.load_one(known)
    later = memory.created + timedelta(hours=1)
    _arrives(h.store, known, memory.body, created=later, updated=later)
    await call_tool(h.server, "memory_show", {"id": known})
    # The edit of another session here, and its row.
    now = h.store.load_one(known)
    h.store.put_memory(
        now.model_copy(update={"body": RED, "updated": later + timedelta(seconds=1)}),
        session="another",
    )
    h.store.record_event("update", id=known, fields=["content"], session="another")
    said = await call_tool(
        h.server,
        "memory_update",
        {"id": known, "content": GREEN + " Top shelf.", "standing": 0.1},
    )
    assert said.get("status") == "stale", said


@pytest.mark.parametrize("part", ["scopes", "links"])
async def test_a_scope_or_a_link_that_a_sync_brought_is_not_taken_away_unseen(
    h: Harness, part: str
) -> None:
    """An update replaces the whole list, and this session knows the one from
    before."""
    other = str((await h.write("The spare key is with Dana.", scopes=["ops"]))["id"])
    known = await _known(h)
    memory = h.store.load_one(known)
    link = MemoryLink(type=LinkType.SUPERSEDES, target_id=other)
    came = {"scopes": ["ops", "safes"]} if part == "scopes" else {"links": [link]}
    h.store.put_memory(memory.model_copy(update=came), session="sync:hub")
    edit = {"id": known, part: ["ops", "keys"] if part == "scopes" else []}
    said = await call_tool(h.server, "memory_update", edit)
    assert said["status"] == "stale", said
    assert getattr(h.store.load_one(known), part) == came[part]
    # It is no other text, so an edit of that alone goes through.
    text = {"id": known, "content": GREEN + " Top shelf.", "standing": 0.1}
    said = await call_tool(h.server, "memory_update", text)
    assert said["status"] == "committed", said


@pytest.mark.parametrize("ahead", [0, 3600])
async def test_what_replaced_a_memory_from_a_clock_ahead_is_asked_after(
    h: Harness, ahead: int
) -> None:
    """The memory came from a device whose clock is an hour ahead. Another
    session here replaced it, and this one, which knows it, replaces it too."""
    known = await _known(h)
    memory = h.store.load_one(known)
    later = memory.created + timedelta(seconds=ahead)
    _arrives(h.store, known, memory.body, created=later, updated=later)
    await call_tool(h.server, "memory_show", {"id": known})
    link = MemoryLink(type=LinkType.SUPERSEDES, target_id=known)
    new = h.store.write(
        content=RED, scopes=["ops"], home=h.home, session="another", links=[link]
    )
    h.store.record_event("write", id=new.id, status="committed", session="another")
    with pytest.raises(Exception, match="has not seen"):
        await h.write("Omar has the deploy key.", scopes=["ops"], supersedes=[known])


async def test_a_write_takes_the_later_value_and_not_its_own_from_before(
    h: Harness,
) -> None:
    """The other device wrote a later value of the key. Both devices edit that
    one from then on, or a sync would find two values and drop one unasked."""
    scopes = ["key:kettle"]
    own = await h.write("The kettle work waits at the lid.", scopes=scopes)
    (home,) = h.store.membership_rows("homes", where={"record_id": own["id"]})
    beside = MemoryLink(type=LinkType.SUPERSEDES, target_id=own["id"], note=BESIDE_NOTE)
    for links in ([beside], []):
        later = h.store.write(
            content="The kettle work waits at the spout.",
            scopes=scopes,
            home=RecordHome(home["project"], None, "import:commits"),
            session="sync:hub",
            links=links,
        )
        done = await h.write("The kettle work is at the handle.", scopes=scopes)
        assert done["id"] == later.id
        assert h.store.load_one(own["id"]).links == []


async def test_a_forget_takes_the_copies_that_stopped_commands_left(
    h: Harness, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    known = await _known(h)
    program = tmp_path / "program"
    program.write_bytes(b"")
    monkeypatch.setattr(native_program, "PROGRAM", program)
    said = {**FORGET, "forgotten": [known]}
    monkeypatch.setattr(native_program, "forget", lambda *_args, **_named: said)
    aside = h.store.path.parent / f"{scratch.restore_prefix(h.store.path)}x.tmp"
    for tool in (False, True):
        aside.write_text(GREEN)
        if tool:
            gone = await call_tool(h.server, "memory_remove", {"id": known})
            assert gone["forgotten"] is True
        else:
            h.store.forget([known])
        assert not aside.exists()
