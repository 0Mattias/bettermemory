"""Forgetting (`Store.forget`, `memory_remove`): what a forgotten memory said
is gone from the store's files, the signed log still verifies, and nothing
brings the memory back.

The probe is a made-up word. It is put everywhere a memory's text can go,
the store's files are searched for its bytes before and after, and the
search before is what shows the search after can find anything.
"""

from __future__ import annotations

import json
import sqlite3
from datetime import timedelta
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import anchor, backup, log, store_schema
from bettermemory.audit_export import export_lines
from bettermemory.capture import body_hash
from bettermemory.cli import main as cli_main
from bettermemory.cli import tombstones
from bettermemory.config import BehaviorConfig, Config, StorageConfig
from bettermemory.erasure import erased_payload
from bettermemory.events import Recorder
from bettermemory.handlers.remove import FOR_GOOD
from bettermemory.history import record_history
from bettermemory.identity import HEADER_SESSION
from bettermemory.log import (
    ERASED,
    ERASED_PAYLOAD,
    append_row,
    forgotten_ids,
    is_forgotten,
)
from bettermemory.models import LinkType, Memory, MemoryLink, utcnow
from bettermemory.server import build_server
from bettermemory.store import (
    SYNCED,
    ForgottenError,
    NotFoundError,
    StandingAnswer,
    Store,
)
from bettermemory.store_residue import _is_merged
from bettermemory.store_schema import PairedStoreError
from bettermemory.store_versions import StoreVersionError
from bettermemory.time_utils import isoformat_utc

from ._mcp import call_tool
from .test_daemon import _auth, mcp_session, running_app

WORD = "zqxcanary"


def _bytes_with(root: Path, word: str = WORD) -> dict[str, int]:
    """Each file under `root` holding `word`, in either case, and how often."""
    found = {}
    for path in sorted(p for p in root.rglob("*") if p.is_file()):
        count = path.read_bytes().lower().count(word.encode())
        if count:
            found[path.name] = count
    return found


def _settled(store: Store) -> None:
    store.conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")


def _meta(store: Store) -> tuple[str, str]:
    meta = store.meta()
    return meta["min_reader_revision"], meta["min_writer_revision"]


def _payloads(store: Store) -> dict[int, tuple[str, str]]:
    return {row.seq: (row.kind, row.payload) for row in store.log_rows()}


#: A version's id, as sync draws one.
SIGNED = "01M5K000000000000000000009"


LISTED = {
    "admin": "1" * 64,
    "list_json": {
        "list": {"admin": "1" * 64, "revision": 1},
        "signature": "5" * 128,
    },
    "removed_json": [],
}


def _version(memory_id: str, version: str, **fields: Any) -> dict[str, Any]:
    """A version of `memory_id` as sync signs one."""
    return {
        "memory_id": memory_id,
        "id": version,
        "parents_json": [],
        "split_from_json": [],
        "device": "1" * 64,
        "commitment": "c" * 64,
        "salt": "a" * 64,
        "signature": "5" * 128,
        **fields,
    }


def _told_everywhere(store: Store) -> tuple[Memory, Memory]:
    """A memory whose text is in every place the store puts one, and the
    memory that replaced it."""
    old = store.write(
        content=f"The {WORD} deploy key is under the mat.",
        scopes=["ops"],
        claims=[f"path:/srv/{WORD}"],
        session="s1",
    )
    new = store.write(
        content="Deploys go through the vault.",
        scopes=["ops"],
        links=[
            MemoryLink(
                type=LinkType.SUPERSEDES, target_id=old.id, note=f"was: {WORD} mat"
            )
        ],
        session="s1",
    )
    old = store.update(
        store.show(old.id).model_copy(update={"body": f"{WORD}two moved."})
    )
    store.put_standing(old.id, StandingAnswer(0.9, "asked", "test/test"))
    store.put_verification(
        old.id,
        verified_at=old.updated,
        verified_paths=[f"/srv/{WORD}"],
    )
    store.put_membership("version", _version(old.id, SIGNED, salt=f"{WORD} salt"))
    store.put_conflict(
        {
            "id": "cf-1",
            "a_id": old.id,
            "b_id": new.id,
            "summary_a": f"{WORD} quoted",
            "summary_b": "Deploys go through",
            "similarity": 0.5,
            "method": "jaccard",
            "detector": "test",
            "created": "2026-01-01T00:00:00+00:00",
            "status": "pending",
        }
    )
    store.put_import(
        f"/notes/{WORD}.md",
        content_hash="aa",
        imported_at="2026-01-01",
        memory_id=old.id,
    )
    store.record_event("verify", id=old.id, note=f"checked {WORD}")
    store.record_event(
        "prompt_recall",
        top_hits=[
            {"id": old.id, "score": 3.5, "snippet": f"the {WORD} key"},
            {"id": new.id, "score": 1.5, "snippet": "the vault"},
        ],
    )
    store.record_event(
        "use", ids=[old.id, new.id], claim_excerpts=[f"{WORD} says", "vault"]
    )
    store.record_event("standing_guard", standing=[old.id], said=f"drop {WORD}")
    store.digest_mark()
    return old, new


def test_nothing_the_memory_said_is_left_in_the_store(
    store: Store, memory_dir: Path
) -> None:
    old, new = _told_everywhere(store)
    _settled(store)
    assert _bytes_with(memory_dir)["memory.sqlite"] > 10

    done = store.forget([old.id])

    assert done.ids == (old.id,)
    assert done.unlinked == (new.id,)
    assert done.cleared is True
    assert _bytes_with(memory_dir) == {}
    assert not store.has_memory(old.id)
    assert store.list_conflicts() == []
    assert store.list_imports() == []
    assert store.verifications_for([old.id]) == {}
    assert store.digest_mark() is not None
    assert [m.id for m in store.load_all()] == [new.id]


def test_a_removed_memory_is_forgotten_with_its_tombstone(
    store: Store, memory_dir: Path
) -> None:
    old, _ = _told_everywhere(store)
    store.tombstone(old.id, reason=f"{WORD} was wrong")
    store.forget([old.id])
    assert store.count_tombstones() == 0
    assert _bytes_with(memory_dir) == {}
    assert store.log_verify()["status"] == "ok"


def test_the_log_still_verifies_and_says_how_many_rows_it_lost(store: Store) -> None:
    old, new = _told_everywhere(store)
    taken = anchor.take(store)
    before = {row.seq: row.mac for row in store.log_rows()}

    done = store.forget([old.id])

    report = store.log_verify()
    assert report["status"] == "ok"
    assert report["problems"] == []
    assert report["erased"] == done.rows > 0
    assert report["fold"]["status"] == "ok"
    # Every row is still there under the MAC it had, so an anchor taken
    # before the forget holds after it.
    after = {row.seq: row.mac for row in store.log_rows()}
    assert {seq: after[seq] for seq in before} == before
    checked = anchor.check_anchors(store.conn, store.store_id, [("a", taken)])
    assert [entry["status"] for entry in checked] == ["ok"]
    assert all(line["verified"] is True for line in export_lines(store))
    assert store.provenance_for([new.id]) == {new.id: "local"}


def test_a_store_nothing_was_forgotten_in_reports_no_erased_rows(store: Store) -> None:
    store.write(content="plain", scopes=["x"])
    assert "erased" not in store.log_verify()


def test_what_stays_is_the_id_and_the_shape_of_shared_rows(store: Store) -> None:
    old, new = _told_everywhere(store)
    store.forget([old.id])
    kinds: dict[str, list[Any]] = {}
    for kind, payload in _payloads(store).values():
        kinds.setdefault(kind, []).append(json.loads(payload))
    assert kinds["prompt_recall"] == [
        {"top_hits": [{"id": old.id, "score": 3.5}, {"id": new.id, "score": 1.5}]}
    ]
    assert kinds["use"] == [{"ids": [old.id, new.id]}]
    assert kinds["verify"] == kinds["conflict_put"] == [{"erased": True}]
    # The other memory keeps every version of itself, less the link.
    puts = [p["memory"] for p in kinds["memory_put"] if "memory" in p]
    assert [(p["id"], p["links"]) for p in puts] == [(new.id, []), (new.id, [])]
    assert store.show(new.id).body.startswith("Deploys go through the vault.")


def test_every_event_read_skips_the_rows_a_forget_erased(store: Store) -> None:
    old, new = _told_everywhere(store)
    store.record_event("show", id=old.id)
    store.record_event("show", id=new.id)
    store.forget([old.id])

    events = list(store.iter_events())
    assert [e for e in events if "erased" in e] == []
    assert events == list(store.iter_events_backward())[::-1]
    assert events == list(store.events_since(old.created - timedelta(days=1)))
    # The rows stay on the log, and one of them is still an event.
    erased = [row for row in store.log_rows() if row.payload == ERASED_PAYLOAD]
    assert {"show", "verify"} <= {row.kind for row in erased}
    assert [e["id"] for e in events if e["kind"] == "show"] == [new.id]


def test_the_history_says_it_was_forgotten(store: Store) -> None:
    old, new = _told_everywhere(store)
    store.forget([old.id])
    history = record_history(store, old.id)
    assert history.state == "forgotten"
    assert history.rows[-1].action == "forgotten"
    assert history.exit_code == 0
    assert all(row.verified for row in record_history(store, new.id).rows)


# -- nobody without the key can pass an edit off as an erasure ---------------


def _edit(store: Store, sql: str, *params: Any) -> None:
    conn = sqlite3.connect(store.path)
    try:
        conn.execute(sql, params)
        conn.commit()
    finally:
        conn.close()


def test_an_old_payload_put_back_reads_as_tampering(store: Store) -> None:
    old = store.write(content=f"{WORD} one", scopes=["x"])
    put = next(r for r in store.log_rows() if r.kind == "memory_put")
    store.forget([old.id])
    _edit(store, "UPDATE log SET payload = ? WHERE seq = ?", put.payload, put.seq)
    report = store.log_verify()
    assert report["status"] == "tampered"
    assert (put.seq, "mac_mismatch") in {
        (p["seq"], p["problem"]) for p in report["problems"]
    }


def test_blanking_a_row_without_the_key_reads_as_tampering(store: Store) -> None:
    store.write(content="kept", scopes=["x"])
    put = next(r for r in store.log_rows() if r.kind == "memory_put")
    _edit(store, "UPDATE log SET payload = ? WHERE seq = ?", ERASED_PAYLOAD, put.seq)
    assert store.log_verify()["status"] == "tampered"

    # An `erased` row signed with some other key vouches for nothing.
    digest = "4a5c6c7a" * 8
    conn = sqlite3.connect(store.path, isolation_level=None)
    append_row(
        conn,
        key=b"k" * 32,
        kind=ERASED,
        payload={"ids": ["x"], "rows": [[put.seq, put.mac, digest]]},
    )
    conn.close()
    problems = store.log_verify()["problems"]
    assert put.seq in {p["seq"] for p in problems if p["problem"] == "mac_mismatch"}


# -- all or nothing, and only what was asked ----------------------------------


def test_an_unknown_id_forgets_nothing(store: Store) -> None:
    kept = store.write(content="kept", scopes=["x"])
    rows = _payloads(store)
    with pytest.raises(NotFoundError):
        store.forget([kept.id, "01ARZ3NDEKTSV4RRFFQ69G5FAV"])
    assert _payloads(store) == rows
    assert store.has_memory(kept.id)
    assert _meta(store) == ("1", "5")


@pytest.mark.parametrize(
    "raw",
    ["[" * 900 + "]" * 900, "[" * 100_000 + "]" * 100_000, "no list"],
    ids=["deep", "deeper", "no-json"],
)
def test_a_damaged_memory_stops_no_other_forget(store: Store, raw: str) -> None:
    """Its scopes are read to see which are the forgotten one's alone."""
    gone = store.write(content=f"{WORD} one", scopes=["x"])
    damaged = store.write(content="kept", scopes=["x"])
    _edit(store, "UPDATE memories SET scopes_json = ? WHERE id = ?", raw, damaged.id)
    store.forget([gone.id])
    left = [row["id"] for row in store.conn.execute("SELECT id FROM memories")]
    assert left == [damaged.id]


@pytest.mark.parametrize("payload", ["'['", "'7'", "'null'", "CAST(x'ff' AS TEXT)"])
def test_a_damaged_import_row_stops_no_forget_of_an_imported_memory(
    store: Store, payload: str
) -> None:
    """It brought no memory in that a fold could put back."""
    old, new = _told_everywhere(store)
    for source, memory in (("/notes/a.md", new), ("/notes/b.md", new)):
        store.put_import(
            source, content_hash="b", imported_at="2026-01-02", memory_id=memory.id
        )
    _edit(
        store,
        f"UPDATE log SET payload = {payload} WHERE kind = 'import_put' "
        "AND payload LIKE '%/notes/a.md%'",
    )
    assert store.forget([old.id]).ids == (old.id,)
    assert {row["source"] for row in store.list_imports()} == {
        "/notes/a.md",
        "/notes/b.md",
    }


_TORN = "substr(payload, 1, length(payload) - 1)"


@pytest.mark.parametrize(
    ("kind", "damage"),
    [
        ("prompt_recall", _TORN),
        ("prompt_recall", f"substr(payload, 1, instr(payload, '{WORD}') + 11)"),
        ("prompt_recall", "CAST(CAST(payload AS BLOB) || x'ff' AS TEXT)"),
        ("memory_put", _TORN),
        ("memory_put", "CAST(CAST(payload AS BLOB) || x'ff' AS TEXT)"),
    ],
)
def test_no_damaged_row_keeps_a_forgotten_memorys_words(
    store: Store, memory_dir: Path, kind: str, damage: str
) -> None:
    """The start of the prompt that stated it names no memory, and is found
    by the words of a put that can be damaged itself."""
    store.record_event("prompt_recall", probe_query=f"the {WORD} key", top_hits=[])
    old = store.write(content=f"The {WORD} key is under the mat.", scopes=["x"])
    store.write(content="Deploys go through the vault.", scopes=["x"])
    changed = f"UPDATE log SET payload = {damage} WHERE kind = ?"
    _edit(store, f"{changed} AND payload LIKE '%{WORD}%'", kind)
    assert store.forget([old.id]).cleared
    assert _bytes_with(memory_dir) == {}


def test_a_damaged_row_that_names_two_memories_is_erased_whole(store: Store) -> None:
    """Nothing of it is kept, or the stand-in for its damage would be signed."""
    old, new = _told_everywhere(store)
    _edit(
        store,
        "UPDATE log SET payload = CAST(replace(CAST(payload AS BLOB), CAST('vault' "
        "AS BLOB), x'76ff') AS TEXT) WHERE kind = 'prompt_recall'",
    )
    store.forget([old.id])
    rows = [p for kind, p in _payloads(store).values() if kind == "prompt_recall"]
    assert rows == [ERASED_PAYLOAD]


def test_two_memories_forgotten_one_after_the_other(store: Store) -> None:
    """A row that names both is replaced twice, and stands by the later."""
    a = store.write(content="a", scopes=["x"])
    b = store.write(content="b", scopes=["x"])
    store.record_event("use", ids=[a.id, b.id], claim_excerpts=["a", "b"])
    store.record_event("search", returned=[a.id, b.id], note="ab")
    store.forget([a.id])
    store.forget([b.id])
    assert store.log_verify()["status"] == "ok"
    assert forgotten_ids(store.conn) == {a.id, b.id}


def test_a_capture_undo_loses_the_hash_of_the_forgotten_body() -> None:
    """The refusal of a body undone before rests on its hash, which could
    be used to test a guess at it."""
    ids = ("01ARZ3NDEKTSV4RRFFQ69G5FAV", "01BX5ZZKBKACTAV9WEVGEMMVS0")
    payload = json.dumps(
        {"batch": "b1", "body_hashes": [body_hash("x"), body_hash("y")], "ids": ids}
    )
    left = erased_payload("capture_undo", payload, {ids[0]}, {body_hash("x")})
    assert left is not None
    assert json.loads(left)["body_hashes"] == [body_hash("y")]


@pytest.mark.parametrize("kind", ["rekey", "store_created", "erased", "memory_delete"])
def test_the_rows_the_chain_and_the_fold_need_stay(kind: str) -> None:
    payload = '{"id":"01ARZ3NDEKTSV4RRFFQ69G5FAV"}'
    assert erased_payload(kind, payload, {"01ARZ3NDEKTSV4RRFFQ69G5FAV"}) is None


# -- a forget is for good -----------------------------------------------------

NEVER_HELD = "01ARZ3NDEKTSV4RRFFQ69G5FAV"


@pytest.mark.parametrize("removed_first", [False, True])
def test_a_forgotten_memory_is_not_taken_back(
    store: Store, memory_dir: Path, removed_first: bool
) -> None:
    """A copy kept elsewhere (another device's, a backup's) is refused
    active and removed, and the refusal writes nothing."""
    copy = store.write(content=f"{WORD} one", scopes=["x"])
    dead = store.tombstone(copy.id, reason="x")
    if not removed_first:
        store.restore(copy.id)
    store.forget([copy.id])
    rows = _payloads(store)

    for label in (None, SYNCED):
        with pytest.raises(ForgottenError, match="is not taken back"):
            store.put_memory(copy, provenance=label)
        with pytest.raises(ForgottenError, match="is not taken back"):
            store.put_tombstone(dead, provenance=label)

    assert _payloads(store) == rows
    assert not store.has_memory(copy.id)
    assert store.count_tombstones() == 0
    _settled(store)
    assert _bytes_with(memory_dir) == {}
    # The refusal is for that id alone.
    kept = store.write(content="kept", scopes=["x"])
    assert store.has_memory(kept.id)


def test_an_edit_made_before_the_forget_brings_no_link_back(
    store: Store, memory_dir: Path
) -> None:
    """The caller read the record while it still linked to the forgotten one,
    and a link's note can quote what it points to."""
    gone, stays, other = (
        store.write(content=body, scopes=["x"])
        for body in ("the ladder", "the shed", "the kettle")
    )
    links = [
        MemoryLink(type=LinkType.EXTENDS, target_id=gone.id, note=f"see {WORD}"),
        MemoryLink(type=LinkType.EXTENDS, target_id=stays.id),
    ]
    read = store.update(other.model_copy(update={"links": links}))
    store.forget([gone.id])
    done = store.update(read.model_copy(update={"body": "the kettle, moved"}))
    assert [link.target_id for link in done.links] == [stays.id]
    _settled(store)
    assert _bytes_with(memory_dir) == {}


def test_an_event_under_the_forgotten_memorys_own_id_keeps_nothing(
    store: Store, memory_dir: Path
) -> None:
    """A verify, a write, an update or a restore commits, the memory is
    forgotten, and the call's row comes after. Its paths and scopes say what
    the memory held, and a forget leaves none of such a row."""
    gone = store.write(content="the deploy key", scopes=["ops"])
    store.record_event("verify", id=gone.id, verified_paths=[f"/srv/{WORD}"])
    store.forget([gone.id])
    for kind, fields in (
        ("verify", {"verified_paths": [f"/srv/{WORD}"], "verified_versions": []}),
        ("write", {"status": "committed", "scopes": [WORD]}),
        ("restore", {"claims_dropped": [f"path:/srv/{WORD}"]}),
    ):
        store.record_event(kind, session="s1", id=gone.id, **fields)
    rows = list(_payloads(store).values())
    assert rows[-3:] == [(k, ERASED_PAYLOAD) for k in ("verify", "write", "restore")]
    # The forget's own word that the memory went stands.
    store.record_event("remove", id=gone.id, forgotten=True)
    assert list(store.iter_events())[-1]["forgotten"] is True
    assert store.log_verify()["status"] == "ok"
    _settled(store)
    assert _bytes_with(memory_dir) == {}


def test_a_batch_holding_a_forgotten_memory_writes_none_of_it(store: Store) -> None:
    gone = store.write(content="gone", scopes=["x"])
    store.forget([gone.id])
    other = gone.model_copy(update={"id": NEVER_HELD})
    with pytest.raises(ForgottenError), store.batch():
        store.put_memory(other)
        store.put_memory(gone)
    assert store.load_all() == []


def test_a_forgotten_memory_is_refused_after_the_store_is_opened_again(
    store: Store,
) -> None:
    gone = store.write(content="gone", scopes=["x"])
    store.forget([gone.id])
    with Store.open(store.path) as again, pytest.raises(ForgottenError):
        again.put_memory(gone)


def test_a_forget_is_recorded_before_the_memory_ever_arrives(
    store: Store, memory_dir: Path
) -> None:
    kept = store.write(
        content="kept",
        scopes=["x"],
        links=[
            MemoryLink(type=LinkType.EXTENDS, target_id=NEVER_HELD, note=f"{WORD} said")
        ],
    )
    late = kept.model_copy(update={"id": NEVER_HELD, "body": f"{WORD} late"})
    store.record_event("search", returned=[NEVER_HELD], note=f"{WORD} found")

    done = store.forget([NEVER_HELD], missing_ok=True)

    assert (done.ids, done.unlinked, done.cleared) == ((NEVER_HELD,), (kept.id,), True)
    assert is_forgotten(store.conn, NEVER_HELD)
    assert record_history(store, NEVER_HELD).state == "forgotten"
    assert store.log_verify()["status"] == "ok"
    assert _meta(store) == ("7", "7")
    assert _bytes_with(memory_dir) == {}
    with pytest.raises(ForgottenError):
        store.put_memory(late, provenance=SYNCED)
    assert [m.id for m in store.load_all()] == [kept.id]


def test_what_another_device_forgot_is_refused_here(store: Store) -> None:
    """A signed forget keeps its memory out by itself, whatever the log says
    of it, and stays when the same memory is forgotten here too."""
    kept = store.write(content="kept", scopes=["x"])
    late = kept.model_copy(update={"id": NEVER_HELD})
    signed = {
        "memory_id": NEVER_HELD,
        "at": "2026-12-22T01:02:03Z",
        "device": "1" * 64,
        "signature": "5" * 128,
    }
    store.put_membership("forget", signed)

    assert is_forgotten(store.conn, NEVER_HELD)
    assert not is_forgotten(store.conn, kept.id)
    assert forgotten_ids(store.conn) == {NEVER_HELD}
    with pytest.raises(ForgottenError):
        store.put_memory(late, provenance=SYNCED)

    store.forget([NEVER_HELD], missing_ok=True)
    assert [dict(row) for row in store.membership_rows("forgets")] == [signed]
    assert store.refold()["status"] == "ok"


def test_the_versions_of_a_forgotten_memory_go_and_no_others(store: Store) -> None:
    gone = store.write(content="gone", scopes=["x"])
    kept = store.write(content="kept", scopes=["x"])
    for memory_id in (gone.id, kept.id):
        for version in (SIGNED, NEVER_HELD):
            store.put_membership("version", _version(memory_id, version))
    store.forget([gone.id])
    left = store.membership_rows("versions")
    assert [(row["memory_id"], row["id"]) for row in left] == [
        (kept.id, NEVER_HELD),
        (kept.id, SIGNED),
    ]
    puts = [p for kind, p in _payloads(store).values() if kind == "version_put"]
    assert puts.count(ERASED_PAYLOAD) == 2
    assert sum(gone.id in payload for payload in puts) == 0
    assert store.log_verify()["status"] == "ok"


def test_this_build_does_not_forget_in_a_store_that_syncs(
    store: Store, capsys: pytest.CaptureFixture[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    """The other devices would not hear of it, and would send it back."""
    old = store.write(content="old", scopes=["x"])
    kept = store.write(content="kept", scopes=["x"])
    store.tombstone(old.id, "stale")
    store.put_membership("device_list", LISTED)
    rows = _payloads(store)
    for ids, missing_ok in (([kept.id], False), ([NEVER_HELD], True)):
        with pytest.raises(PairedStoreError, match="other devices"):
            store.forget(ids, missing_ok=missing_ok)
    monkeypatch.setattr(
        "bettermemory.store_records.utcnow", lambda: utcnow() + timedelta(days=9)
    )
    monkeypatch.setattr(
        tombstones, "cli_context", lambda: SimpleNamespace(store=store, config=Config())
    )
    with pytest.raises(SystemExit) as stopped:
        tombstones._cli_tombstones_prune(
            older_than_days=1, dry_run=False, json_out=False, parser=None
        )
    assert stopped.value.code == 1
    assert "Use the native build" in capsys.readouterr().err
    assert _payloads(store) == rows
    assert [m.id for m in store.load_all()] == [kept.id]
    assert [t.id for t in store.load_tombstones()] == [old.id]


def test_a_store_without_the_tables_of_sync_still_says_what_it_forgot(
    store: Store,
) -> None:
    gone = store.write(content="gone", scopes=["x"])
    store.forget([gone.id])
    store.conn.execute("DROP TABLE forgets")
    assert is_forgotten(store.conn, gone.id)
    assert forgotten_ids(store.conn) == {gone.id}


def test_the_same_forget_made_twice_writes_once(store: Store) -> None:
    held = store.write(content="held", scopes=["x"])
    asked = [NEVER_HELD, held.id]
    assert store.forget(asked, missing_ok=True).ids == tuple(asked)
    rows = _payloads(store)
    assert store.forget(asked, missing_ok=True).ids == ()
    assert _payloads(store) == rows
    # Without `missing_ok` an id the store holds nothing of is still an error.
    with pytest.raises(NotFoundError):
        store.forget([NEVER_HELD])


def test_nothing_forgotten_leaves_a_store_open_to_earlier_builds(store: Store) -> None:
    assert store.forget([], missing_ok=True).ids == ()
    assert _meta(store) == ("1", "5")


@pytest.mark.parametrize("text", ["", "id", "x", NEVER_HELD.lower(), NEVER_HELD + "\n"])
def test_a_text_that_is_no_memorys_id_forgets_nothing(store: Store, text: str) -> None:
    """The log is searched for the id as text, so a short one would blank
    rows that have nothing to do with it."""
    kept = store.write(content="x id", scopes=["x"])
    store.record_event("use", ids=[kept.id], claim_excerpts=["x"])
    rows = _payloads(store)
    with pytest.raises(ValueError, match="not a memory's id"):
        store.forget([kept.id, text], missing_ok=True)
    assert _payloads(store) == rows
    assert store.has_memory(kept.id)


# -- the file itself ----------------------------------------------------------


def test_pages_freed_before_the_first_forget_are_cleared(
    store: Store, memory_dir: Path
) -> None:
    """A connection without ``secure_delete``, an earlier build's say,
    leaves what it frees in the file; the first forget rewrites it."""
    memory = store.write(content=f"{WORD} " + "filler " * 400, scopes=["x"])
    store.conn.execute("PRAGMA secure_delete = OFF")
    for n in range(20):
        store.update(
            store.show(memory.id).model_copy(update={"body": f"{WORD}{n} " * 900})
        )
    store.tombstone(memory.id, reason="x")
    store.conn.execute("PRAGMA secure_delete = ON")
    assert store.forget([memory.id]).cleared is True
    assert _bytes_with(memory_dir) == {}
    assert store.meta()["freed_pages_cleared"] == "1"


def test_the_search_index_keeps_no_word(store: Store, memory_dir: Path) -> None:
    """FTS5 deletes a row by adding its words again with a mark. In a small
    store those stay when the index is merged, in the rows of a table."""
    held = {
        store.write(
            content=" ".join(
                f"{(n * 7919 + i * 104729) % 1048576:05x}gnu{n}x"
                for i in range(9 + 9 * n)
            ),
            scopes=["x"],
        ).id: f"gnu{n}x"
        for n in range(1, 9)
    }
    for memory_id, word in list(held.items())[:6]:
        store.forget([memory_id])
        del held[memory_id]
        assert _bytes_with(memory_dir, word) == {}
        for other, kept in held.items():
            hits = store.conn.execute(
                "SELECT count(*) FROM memories_fts_data WHERE instr(block, ?)",
                (kept.encode(),),
            ).fetchone()
            assert hits[0], other


def test_an_index_of_another_kind_is_not_taken_for_a_merged_one() -> None:
    merged = bytes([0, 0, 0, 7, 2, 1, 9, 0, 0, 0, 1, 3, 1, 1])
    below = bytes([0, 0, 0, 7, 3, 1, 9, 0, 0, 0, 1, 3, 1, 1, 0, 0])
    assert _is_merged(merged) and not _is_merged(below)
    assert not _is_merged(merged[:4] + b"\xff\x00\x00\x01" + merged[4:])
    assert not _is_merged(merged[:5])


def test_a_reader_holding_a_snapshot_delays_only_the_clearing(
    store: Store, memory_dir: Path
) -> None:
    memory = store.write(content=f"{WORD} one", scopes=["x"])
    other = store.write(content="another", scopes=["x"])
    store.conn.execute("PRAGMA busy_timeout = 50")
    reader = sqlite3.connect(store.path, isolation_level=None)
    reader.execute("BEGIN")
    reader.execute("SELECT count(*) FROM memories").fetchone()
    try:
        done = store.forget([memory.id])
        assert done.cleared is False
        assert not store.has_memory(memory.id)
        assert store.log_verify()["status"] == "ok"
    finally:
        reader.execute("ROLLBACK")
        reader.close()
    assert store.forget([other.id]).cleared is True
    assert _bytes_with(memory_dir) == {}


def test_a_digest_that_lost_its_state_keeps_no_word(
    store: Store, memory_dir: Path
) -> None:
    """The first rewrite takes the state away and builds the digest again. A
    stop between the two leaves what the digest held."""
    word = "gnutwo2"  # A digest holds other words by their stems.
    first = store.write(content="the kettle", scopes=["x"])
    memory = store.write(content=f"{word} one", scopes=["x"])
    store.write(content="the ladder", scopes=["x"])
    store.digest_mark()
    store.forget([first.id])
    store.digest_mark()
    held = "SELECT count(*) FROM digest_records WHERE instr(tokens, ?)"
    assert store.conn.execute(held, (word,)).fetchone()[0] == 1
    store.conn.execute("DROP TABLE digest_state")
    assert store.forget([memory.id]).cleared is True
    assert _bytes_with(memory_dir, word) == {}
    assert store.digest_mark() is not None


def test_a_backup_taken_before_keeps_it_and_one_after_does_not(
    store: Store, tmp_path: Path
) -> None:
    memory = store.write(content=f"{WORD} one", scopes=["x"])
    before = Path(backup.create_backup(store.path, out_dir=tmp_path / "a")["bundle"])
    store.forget([memory.id])
    after = Path(backup.create_backup(store.path, out_dir=tmp_path / "b")["bundle"])
    assert _bytes_with(before) != {}
    assert _bytes_with(after) == {}
    assert backup.verify_bundle(after)["status"] == backup.OK


# -- which builds may open the store ------------------------------------------


def test_only_a_store_that_forgot_something_keeps_earlier_builds_out(
    store: Store,
) -> None:
    memory = store.write(content="one", scopes=["x"])
    assert _meta(store) == ("1", "5")
    store.forget([memory.id])
    assert _meta(store) == ("7", "7")
    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(store_schema, "SCHEMA_REVISION", 6)
        with pytest.raises(StoreVersionError, match="upgrade bettermemory"):
            Store.open(store.path)
    Store.open(store.path).close()


# -- pruning ------------------------------------------------------------------


@pytest.mark.parametrize(
    "raw", ["[", "[" * 100_000 + "]" * 100_000], ids=["cut", "deep"]
)
@pytest.mark.parametrize("prune", [False, True])
def test_a_damaged_memory_keeps_no_other_from_being_forgotten(
    store: Store, memory_dir: Path, raw: str, prune: bool
) -> None:
    old, new = _told_everywhere(store)
    if prune:
        store.tombstone(old.id, reason=f"{WORD} wrong")
    _edit(store, "UPDATE memories SET scopes_json = ? WHERE id = ?", raw, new.id)
    if prune:
        assert store.prune_tombstones(timedelta(0)) == [old.id]
    else:
        assert store.forget([old.id]).rows > 0
    assert _bytes_with(memory_dir) == {}


def test_a_prune_forgets(store: Store, memory_dir: Path) -> None:
    old, _ = _told_everywhere(store)
    store.tombstone(old.id, reason=f"{WORD} wrong")
    assert store.prune_tombstones(timedelta(0)) == [old.id]
    assert _bytes_with(memory_dir) == {}
    assert store.log_verify()["status"] == "ok"


def test_what_an_earlier_prune_left_on_the_log_is_forgotten(
    store: Store, memory_dir: Path
) -> None:
    gone = store.write(content=f"{WORD} one", scopes=["x"])
    store.tombstone(gone.id, reason="x")
    store.delete_tombstone(gone.id)
    kept = store.write(content="kept", scopes=["x"])
    store.tombstone(kept.id, reason="x")
    store.restore(kept.id)
    _settled(store)
    assert _bytes_with(memory_dir) != {}
    assert store.forget_pruned() == [gone.id]
    assert _bytes_with(memory_dir) == {}
    assert store.has_memory(kept.id)
    assert store.forget_pruned() == []


# -- memory_remove ------------------------------------------------------------


@pytest.fixture
def server(store: Store, memory_dir: Path) -> Any:
    return build_server(
        config=Config(
            storage=StorageConfig(directory=str(memory_dir)),
            behavior=BehaviorConfig(),
        ),
        store=store,
    )


async def test_memory_remove_forgets_and_needs_no_reason(
    server: Any, store: Store, memory_dir: Path
) -> None:
    memory = store.write(content=f"{WORD} one", scopes=["x"])
    said = await call_tool(server, "memory_remove", {"id": memory.id})
    assert said == {"removed": memory.id, "forgotten": True, "note": FOR_GOOD}
    assert "restorable=True" in FOR_GOOD and "nothing restores it" in FOR_GOOD
    assert store.count_tombstones() == 0
    assert _bytes_with(memory_dir) == {}
    with pytest.raises(ToolError):
        await call_tool(server, "memory_remove", {"id": memory.id})


async def test_a_reason_given_to_a_forget_is_not_kept(
    server: Any, store: Store, memory_dir: Path
) -> None:
    memory = store.write(content="one", scopes=["x"])
    await call_tool(
        server, "memory_remove", {"id": memory.id, "reason": f"{WORD} was wrong"}
    )
    _settled(store)
    assert _bytes_with(memory_dir) == {}


async def test_a_restorable_removal_keeps_its_tombstone_until_it_is_forgotten(
    server: Any, store: Store, memory_dir: Path
) -> None:
    memory = store.write(content=f"{WORD} one", scopes=["x"])
    with pytest.raises(ToolError, match="needs a non-empty reason"):
        await call_tool(server, "memory_remove", {"id": memory.id, "restorable": True})
    await call_tool(
        server,
        "memory_remove",
        {"id": memory.id, "reason": "wrong", "restorable": True},
    )
    assert store.get_tombstone(memory.id).removed_reason == "wrong"
    said = await call_tool(server, "memory_remove", {"id": memory.id})
    assert said["forgotten"] is True
    assert _bytes_with(memory_dir) == {}


async def test_a_session_under_a_wrong_clock_does_not_hide_what_came_after_it(
    store: Store, memory_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The clock stood an hour ahead during one session, as before a
    computer's first time sync. Every later session was told that nothing
    had changed since, until that hour had passed."""
    config = Config(storage=StorageConfig(directory=str(memory_dir)))
    Recorder(store=store, session_id="sess_first").record("search", query="right")
    ahead = isoformat_utc(utcnow() + timedelta(hours=1))
    with monkeypatch.context() as wrong:
        wrong.setattr(log, "_utcnow_iso", lambda: ahead)
        Recorder(store=store, session_id="sess_ahead").record("search", query="wrong")
    assert [row["ts"] for row in store.iter_events()][-1] == ahead
    kept = store.write(content="Deploys go through the vault.", scopes=["x"])
    async with running_app(config, store) as client:
        async with mcp_session(
            client, headers=_auth(**{HEADER_SESSION: "sess_second"})
        ) as session:
            said = await session.call_tool(
                "memory_search", {"query": "", "since_prior_session": True}
            )
    assert kept.id in str(said.structured_content)


async def test_a_forget_does_not_move_the_prior_sessions_end(
    store: Store, memory_dir: Path
) -> None:
    """`since_prior_session` starts at the last event of another session. A
    show of a memory forgotten since is no event, so what was written before
    that show is still new to this session."""
    config = Config(storage=StorageConfig(directory=str(memory_dir)))
    Recorder(store=store, session_id="sess_first").record("search", query="earlier")
    gone = store.write(
        content="Backups run nightly from the Oslo bucket.", scopes=["x"]
    )
    kept = store.write(content="Deploys go through the vault.", scopes=["x"])

    async def new_here(session: Any) -> set[str]:
        said = await session.call_tool(
            "memory_search", {"query": "", "since_prior_session": True}
        )
        assert not said.is_error
        return {hit["id"] for hit in said.structured_content["result"]}

    async with running_app(config, store) as client:
        async with mcp_session(
            client, headers=_auth(**{HEADER_SESSION: "sess_second"})
        ) as session:
            assert kept.id in await new_here(session)
            Recorder(store=store, session_id="sess_first").record("show", id=gone.id)
            assert await new_here(session) == set()
            said = await session.call_tool("memory_remove", {"id": gone.id})
            assert not said.is_error
            assert await new_here(session) == {kept.id}


def test_a_prune_of_everything_says_why_it_is_refused(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """`--older-than 0` was answered "--older-than is required"."""
    monkeypatch.setattr(
        "sys.argv", ["bettermemory", "tombstones", "prune", "--older-than", "0"]
    )
    with pytest.raises(SystemExit) as ended:
        cli_main()
    assert ended.value.code == 2
    assert "--older-than 0: 1 day is the least" in capsys.readouterr().err
