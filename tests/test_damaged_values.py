"""One damaged value in a store or beside it. It is read as missing, the log
names it where it can be named, and everything else opens and reads: no
damage to one row, one mark or one small file closes a store.
"""

from __future__ import annotations

import json
import logging
import sqlite3
import sys
from collections.abc import Callable
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from bettermemory.history import record_history
from bettermemory.log import KeyRing, append_row
from bettermemory.models import (
    Confidence,
    LinkType,
    Memory,
    MemoryLink,
    Source,
    generate_ulid,
)
from bettermemory.store import STORE_FILENAME, Store
from bettermemory.store_index import REBUILT_FOR_REPAIR, rebuild_index
from bettermemory.store_schema import SCHEMA_REVISION

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau

#: Nested past where the JSON parser stops with a RecursionError.
DEEP = "[" * 200_000


def _memory(body: str, **fields: object) -> Memory:
    now = datetime.now(timezone.utc)
    return Memory(
        id=generate_ulid(),
        created=now,
        updated=now,
        scopes=["tools"],
        confidence=Confidence.MEDIUM,
        source=Source.EXPLICIT,
        body=body + "\n",
        **fields,
    )


@pytest.fixture
def store_file(tmp_path: Path, keys_dir: Path) -> Path:
    path = tmp_path / "store" / STORE_FILENAME
    with Store.create(path, keys_dir=keys_dir) as store:
        store.put_memory(_memory("the press runs at noon"))
    return path


def _edit(path: Path, *statements: tuple[str, tuple[object, ...]]) -> None:
    with sqlite3.connect(path) as conn:
        for sql, values in statements:
            conn.execute(sql, values)
    conn.close()


def _step_behind(path: Path, keys_dir: Path) -> None:
    behind = str(SCHEMA_REVISION - 1)
    _edit(
        path,
        *(
            ("UPDATE meta SET value = ? WHERE key = ?", (behind, name))
            for name in (
                "schema_revision",
                "min_reader_revision",
                "min_writer_revision",
            )
        ),
        ("INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_steps', ?)", (DEEP,)),
    )


def _digest_past_64_bits(path: Path, keys_dir: Path) -> None:
    _edit(
        path,
        ("UPDATE digest_state SET value = ? WHERE key = 'seq'", ("9" * 20,)),
    )


def _ring(path: Path, keys_dir: Path) -> KeyRing:
    with Store.open(path, keys_dir=keys_dir) as store:
        return KeyRing(keys_dir, store.store_id)


def _deep_binding(path: Path, keys_dir: Path) -> None:
    _ring(path, keys_dir).binding_path().write_text(DEEP, encoding="ascii")


def _deep_origin(path: Path, keys_dir: Path) -> None:
    _ring(path, keys_dir).origin_path().write_text('{"seq": ' + DEEP, encoding="ascii")


def _deep_head(path: Path, keys_dir: Path) -> None:
    _ring(path, keys_dir).head_path().write_text('{"seq": ' + DEEP, encoding="ascii")


def _rekey_row(path: Path, keys_dir: Path, column: str, value: str) -> None:
    with Store.open(path, keys_dir=keys_dir) as store:
        key = store._key
    assert key is not None
    conn = sqlite3.connect(path, isolation_level=None)
    conn.execute("BEGIN IMMEDIATE")
    names = {"old_fingerprint": "a" * 16, "new_fingerprint": "b" * 16}
    row = append_row(conn, key=key, kind="rekey", payload=names)
    for (name,) in conn.execute(
        "SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'log'"
    ).fetchall():
        conn.execute(f'DROP TRIGGER "{name}"')
    conn.execute(f"UPDATE log SET {column} = {value} WHERE seq = ?", (row.seq,))
    conn.execute("COMMIT")
    conn.close()


def _deep_rekey_row(path: Path, keys_dir: Path) -> None:
    _rekey_row(path, keys_dir, "payload", f"'{DEEP}'")


def _rekey_row_not_utf8(path: Path, keys_dir: Path) -> None:
    _rekey_row(path, keys_dir, "ts", "CAST(x'ff' AS TEXT)")


@pytest.mark.parametrize(
    "damage",
    [
        _step_behind,
        _digest_past_64_bits,
        _deep_binding,
        _deep_origin,
        _deep_head,
        _deep_rekey_row,
    ],
)
def test_a_store_with_one_damaged_value_opens_for_writing(
    store_file: Path, keys_dir: Path, damage: Callable[[Path, Path], None]
) -> None:
    damage(store_file, keys_dir)
    for body in ("the ink is changed on Monday", "the paper comes on Friday"):
        with Store.open(store_file, keys_dir=keys_dir, allow_rekey=True) as store:
            store.put_memory(_memory(body))
            assert body + "\n" in {m.body for m in store.iter_memories()}


def test_a_store_whose_rekey_row_is_no_text_opens_and_reads(
    store_file: Path, keys_dir: Path, caplog: pytest.LogCaptureFixture
) -> None:
    _rekey_row_not_utf8(store_file, keys_dir)
    with (
        caplog.at_level(logging.WARNING, logger="bettermemory.store"),
        Store.open(store_file, keys_dir=keys_dir, allow_rekey=True) as store,
    ):
        assert [m.body for m in store.iter_memories()] == ["the press runs at noon\n"]
    assert "last rekey row could not be read" in caplog.text


@pytest.mark.parametrize(
    "column",
    ['{"a": 1}', '"ab"', "7", "[7]", "[", DEEP],
    ids=["object", "text", "number", "list", "torn", "deep"],
)
def test_a_damaged_column_is_named_and_the_signed_record_is_read(
    store_file: Path,
    keys_dir: Path,
    caplog: pytest.LogCaptureFixture,
    column: str,
) -> None:
    with Store.open(store_file, keys_dir=keys_dir) as store:
        (first,) = store.iter_memories()
        link = MemoryLink(type=LinkType.EXTENDS, target_id=first.id)
        second = store.put_memory(_memory("its rollers are new", links=[link]))
    _edit(
        store_file,
        ("UPDATE memories SET links_json = ? WHERE id = ?", (column, second.id)),
    )
    with (
        caplog.at_level(logging.WARNING, logger="bettermemory.store"),
        Store.open(store_file, keys_dir=keys_dir) as store,
    ):
        read = {m.id: m.links for m in store.iter_memories()}
    assert read == {first.id: [], second.id: [link]}
    assert any(
        second.id in r.getMessage() and "cannot be read" in r.getMessage()
        for r in caplog.records
    )


@pytest.mark.parametrize(
    "column",
    [
        *("body", "scopes_json", "claims_json", "links_json", "origin_json"),
        *("actor_json", "verified_paths_json", "last_verified_at", "last_corroborated"),
        *("created", "updated", "confidence", "source", "category"),
        *("corroborations", "verified_head", "provenance", "log_mac"),
    ],
)
@pytest.mark.parametrize(
    "value", ["'{\"a\":'", "CAST(x'ff41' AS TEXT)"], ids=["torn", "not-utf8"]
)
async def test_one_damaged_column_keeps_no_tool_from_answering(
    workspace: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    column: str,
    value: str,
) -> None:
    """Whichever column it is: the search lists the others, and the memory is
    shown as the signed log has it, never as sound."""
    if column == "body" and value.startswith("'"):
        pytest.skip("any text is a body")
    fix_origin_and_identity(monkeypatch, tmp_path)
    set_tau(monkeypatch)
    h = Harness(tmp_path / "store", monkeypatch)
    sound = await h.write("The press runs at noon.", scopes=["tools"])
    hurt = await h.write("The press is oiled on Monday.", scopes=["tools"])
    _edit(
        h.store.path,
        (f"UPDATE memories SET {column} = {value} WHERE id = ?", (hurt["id"],)),
    )
    found = await call_tool(h.server, "memory_search", {"query": "press"})
    hits = {hit["id"]: hit["staleness_verdict"] for hit in found["result"]}
    assert hits[sound["id"]] == "fresh" and hits.get(hurt["id"]) != "fresh"
    shown = await call_tool(h.server, "memory_show", {"id": hurt["id"]})
    assert shown["body"].strip() == "The press is oiled on Monday."
    assert shown["scopes"] == ["tools"] and shown["staleness_verdict"] != "fresh"
    again = await h.write("The press is oiled on Monday.", scopes=["tools"])
    assert again["status"] in ("duplicate", "committed")
    assert (await h.write("The paper comes on Friday."))["status"] == "committed"
    assert hurt["id"] in {row["id"] for row in h.store.standing_rows()}
    rebuild_index(h.store, reason=REBUILT_FOR_REPAIR)
    with Store.open(h.store.path, read_only=True) as store:
        assert record_history(store, hurt["id"])
    gone = await call_tool(h.server, "memory_remove", {"id": hurt["id"], "reason": "x"})
    assert gone["removed"] == hurt["id"]


@pytest.mark.parametrize("payload", ["[", "7", DEEP], ids=["torn", "number", "deep"])
@pytest.mark.parametrize(
    "kind", ["store_created", "memory_put", "tombstone_put", "search", "write"]
)
async def test_one_damaged_log_row_keeps_no_read_from_answering(
    workspace: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    kind: str,
    payload: str,
) -> None:
    """The verification names the row, and the store opens, searches, writes
    and reads its events and histories without it."""
    fix_origin_and_identity(monkeypatch, tmp_path)
    set_tau(monkeypatch)
    h = Harness(tmp_path / "store", monkeypatch)
    gone = await h.write("The press is painted green.", scopes=["tools"])
    h.store.tombstone(gone["id"], "wrong")
    kept = await h.write("The press runs at noon.", scopes=["tools"])
    h.store.record_event("search", session="s", query="press")
    _edit(
        h.store.path,
        (
            "UPDATE log SET payload = ? WHERE seq = "
            "(SELECT MIN(seq) FROM log WHERE kind = ?)",
            (payload, kind),
        ),
    )
    since = datetime.now(timezone.utc) - timedelta(days=1)
    with Store.open(h.store.path) as store:
        assert store.log_verify()["status"] == "tampered"
        kinds = [event["kind"] for event in store.iter_events()]
        assert ("write" if kind == "search" else "search") in kinds
        assert [event["kind"] for event in store.events_since(since)] == kinds
        assert list(store.events_of_kinds(("search", "write"), since=since))
        for record_id in (gone["id"], kept["id"]):
            record_history(store, record_id)
            store.body_at(record_id, 10_000, since=since)
    found = await call_tool(h.server, "memory_search", {"query": "press noon"})
    assert kept["id"] in [hit["id"] for hit in found["result"]]
    again = await h.write("The paper comes on Friday.", scopes=["tools"])
    assert again["status"] == "committed"


@pytest.mark.parametrize("column", ["ts", "session", "kind", "payload", "mac"])
def test_a_last_log_row_that_is_no_text_stops_no_write_and_no_forget(
    store_file: Path, keys_dir: Path, column: str
) -> None:
    """Every row is chained to the one before it: nothing was saved again."""
    _edit(
        store_file,
        (
            f"UPDATE log SET {column} = CAST(x'ff41' AS TEXT) "
            "WHERE seq = (SELECT MAX(seq) FROM log)",
            (),
        ),
    )
    with Store.open(store_file, keys_dir=keys_dir) as store:
        (first,) = store.iter_memories()
        store.put_memory(_memory("the ink is changed on Monday"))
        assert store.log_verify()["status"] == "tampered"
        store.forget([first.id])
        assert [m.body for m in store.iter_memories()] == [
            "the ink is changed on Monday\n"
        ]


@pytest.mark.parametrize("payload", ["7", "[", '"ab"'])
def test_a_damaged_payload_beside_a_row_takes_only_what_it_carried(
    payload: str,
) -> None:
    from bettermemory.store_rows import _signed_only

    conn = sqlite3.connect(":memory:")
    conn.row_factory = sqlite3.Row
    value = json.loads(payload) if payload == "7" else payload
    row = conn.execute("SELECT 'x' AS id, ? AS attestation_payload", (value,))
    assert _signed_only(row.fetchone()) == {}
    conn.close()


@pytest.mark.skipif(sys.platform == "win32", reason="Windows can spell the name")
def test_a_folder_name_no_file_system_spells_is_shown_as_unreadable() -> None:
    from bettermemory._response import ResponseBuilder
    from bettermemory.origin import Origin

    shown = ResponseBuilder(stale_after_days=30).origin_to_dict(
        Origin(cwd="/w/x-\ud800")
    )
    assert shown is not None and shown["cwd"] is None
    assert "cwd_bytes_base64" not in shown
    json.dumps(shown).encode("utf-8")


@pytest.mark.parametrize("column", ["id", "a_id", "detector", "note", "verdict_hash_a"])
async def test_a_dispute_that_is_no_text_leaves_the_others_and_the_search(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, column: str
) -> None:
    fix_origin_and_identity(monkeypatch, tmp_path)
    h = Harness(tmp_path / "store", monkeypatch)
    ids = [
        (await h.write(f"The {name} press runs at noon.", scopes=["tools"]))["id"]
        for name in ("red", "blue", "green")
    ]
    row = {
        **dict.fromkeys(("summary_a", "summary_b", "method", "detector"), "x"),
        **{"similarity": 0.5, "status": "pending", "created": "2026-01-01T00:00:00Z"},
    }
    for at, b in enumerate(ids[1:]):
        h.store.put_conflict({"id": f"c{at}", "a_id": ids[0], "b_id": b, **row})
    note = "INSERT INTO memory_links VALUES (?, 'related', ?, CAST(x'ff41' AS TEXT))"
    _edit(
        h.store.path,
        (f"UPDATE conflicts SET {column} = CAST(x'ff41' AS TEXT) WHERE id = 'c0'", ()),
        (note, (ids[0], ids[1])),
    )
    assert [c["id"] for c in h.store.list_conflicts()] == ["c1"]
    assert (ids[0], ids[2], "c1") in h.store.pending_conflict_pairs()
    assert (ids[0], ids[2], "c1") in h.store.open_conflict_pairs()
    found = await call_tool(h.server, "memory_search", {"query": "press"})
    assert {hit["id"] for hit in found["result"]} == set(ids)
