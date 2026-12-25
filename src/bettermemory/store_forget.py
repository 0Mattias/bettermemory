"""`Store.forget`: a removed memory gone, and not kept as a tombstone.

A removal that keeps a tombstone (`Store.tombstone`) can be undone, and
everything the memory said stays in the file: in the tombstone, in every
version of it on the signed log, in the notes of links to it, in the
excerpts the telemetry rows carry, in the search index and in the pages
SQLite freed and did not clear. `forget` takes all of that out of the store:

1. in one transaction, the memory's rows are deleted the way any delete is
   logged (`memory_delete` or `tombstone_delete`, and the deletes of its
   verifications, home, standing answer, conflicts and imports), and each
   other record that links to it is put again without that link;
2. in the same transaction every log row that names it gets the payload
   `erasure.erased_payload` leaves it, its MAC untouched, and one signed
   ``erased`` row names each of them (`log`, "Erased rows"), so
   `log verify` still answers for the whole chain;
3. the index and the digest lose its words, and after the commit the
   file's freed pages and its write-ahead log are cleared
   (`clear_residue`).

What stays in the store: the id, the seq, stamp, session and kind of each
row, each row's MAC, and the ids, scores and codes of events that named
other memories too. What this cannot reach is outside the store file:
backup bundles, exports, saved orphans, an 8.x directory it was imported
from, and the client's own transcripts.

A build that does not know the ``erased`` row would read the replaced
payloads as tampering and would free pages without clearing them, so the
first erase raises the store's minimum reader and writer revisions to
`ERASE_REVISION`. A store nothing was ever forgotten in keeps its own.

A forget is for good. The ``erased`` row names the ids, and every write of
a record the store does not hold asks for its own there
(`log.is_forgotten`, `store_records._refuse_forgotten`), so a copy kept
elsewhere is not taken back. A forget made elsewhere can reach this store
before the memory it is about, or without it: with ``missing_ok`` the id is
recorded all the same, and the memory is refused when it arrives.
"""

from __future__ import annotations

import asyncio
import json
import logging
import sqlite3
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from . import native_program
from .erasure import erased_payload, without_links
from .log import (
    ERASED,
    PRUNED,
    LogRow,
    forgotten_ids,
    is_forgotten,
    payload_sha256,
)
from .models import is_valid_ulid
from .store_rows import _unknown_record_fields, body_sha256
from .store_schema import NotFoundError, PairedStoreError
from .store_versions import raise_minimums

if TYPE_CHECKING:
    from .store import Store

log = logging.getLogger("bettermemory.store")

#: The revision that reads and writes a store holding ``erased`` rows
#: (schema step 7, `store_steps`).
ERASE_REVISION = 7

#: meta's word that the pages freed before this store first forgot a memory
#: have been cleared (`clear_residue`).
RESIDUE_CLEARED_KEY = "freed_pages_cleared"

#: How many memories one pass over the log looks for (`_naming_rows`).
FORGET_BATCH = 100


@dataclass(frozen=True)
class Forgotten:
    """What `forget` did: the ids, how many log rows had their payload
    replaced, the records put again without their links to them, and
    whether the file holds nothing of theirs any more (`clear_residue`;
    False inside a batch, where the commit is still to come)."""

    ids: tuple[str, ...]
    rows: int
    unlinked: tuple[str, ...]
    cleared: bool


def forget(
    self: Store,
    memory_ids: Sequence[str],
    *,
    session: str | None = None,
    missing_ok: bool = False,
    is_pruned: bool = False,
) -> Forgotten:
    """Forget each of `memory_ids`, active or removed (the module
    docstring): all of them, or none when one cannot be. NotFoundError for
    an id the store holds nothing of; an id whose tombstone an earlier
    build pruned is still on the log, and is forgotten there.

    With `missing_ok` an id the store never held is recorded as forgotten
    too, and one already forgotten is passed over, so the same forget made
    twice writes once. The ids returned are those this call forgot. An id
    that is no record's (`models.is_valid_ulid`) is a ValueError and
    nothing is written: the log is searched for what is asked here, and a
    shorter text would match rows that name no memory.

    With `is_pruned` the row on the log says that a prune did it
    (`log.PRUNED`).

    In a store paired with the owner's other devices the native program
    does it (`_forget_everywhere`), and signs it for them."""
    ids = tuple(dict.fromkeys(str(i) for i in memory_ids))
    if not ids:
        return Forgotten((), 0, (), True)
    if missing_ok:
        for memory_id in ids:
            if not is_valid_ulid(memory_id):
                raise ValueError(f"not a memory's id: {memory_id}")
    if is_paired(self._conn):
        return _forget_everywhere(self, ids, session=session, missing_ok=missing_ok)
    rows = 0
    unlinked: list[str] = []
    with self._transaction() as tx:
        if is_paired(tx):
            # Since it was asked, a moment ago.
            raise PairedStoreError(
                "this store was just paired with another of your devices, and "
                "nothing was forgotten. Forget it again."
            )
        if missing_ok:
            ids = tuple(i for i in ids if _is_held(tx, i) or not is_forgotten(tx, i))
        for start in range(0, len(ids), FORGET_BATCH):
            count, relinked = _forget(
                self,
                tx,
                ids[start : start + FORGET_BATCH],
                session=session,
                missing_ok=missing_ok,
                is_pruned=is_pruned,
            )
            rows += count
            unlinked.extend(relinked)
        if ids:
            raise_minimums(tx, ERASE_REVISION)
            _merge_index(tx)
    cleared = False if self._tx_depth else clear_residue(self)
    return Forgotten(ids, rows, tuple(dict.fromkeys(unlinked)), cleared)


def _merge_index(tx: sqlite3.Connection) -> None:
    """Merge the search index, so that no word of a deleted row is left in
    it. FTS5 deletes a row by adding marks: its words again, each to say
    that the row is gone. A merge of all of the index is to drop them, but
    does only where it writes the highest level there is. Where the old
    part is no larger than what is new, FTS5 merges below that, and the
    marks stay in what is one part from then on, which it merges no more.
    So then the index, a small one, is built again."""
    tx.execute("INSERT INTO memories_fts(memories_fts) VALUES ('optimize')")
    record = tx.execute("SELECT block FROM memories_fts_data WHERE id = 10").fetchone()
    if not _is_merged(bytes(record[0])):
        tx.execute("INSERT INTO memories_fts(memories_fts) VALUES ('rebuild')")


def _is_merged(record: bytes) -> bool:
    """Is the search index one part at its highest level, or empty, by the
    record in which FTS5 keeps its structure (`fts5StructureDecode` in its
    fts5_index.c)? False for a record that is another, as that of a table
    with `contentless_delete` is."""
    if record[4:8] == b"\xff\x00\x00\x01":
        return False
    numbers: list[int] = []
    number = 0
    for byte in record[4:]:
        number = number << 7 | byte & 0x7F
        if not byte & 0x80:
            numbers.append(number)
            number = 0
    if len(numbers) < 3:
        return False
    levels, parts = numbers[:2]
    if parts == 0:
        return True
    # How many merge there and how many are there, for each level.
    below = numbers[3 : 3 + 2 * (levels - 1)]
    return parts == 1 and len(below) == 2 * (levels - 1) and not any(below[1::2])


def is_paired(conn: sqlite3.Connection) -> bool:
    """Does the store hold a device list? The other devices take a forget
    only when this device has signed it, and hold copies of the text that
    this build would not look for (native `store::paired`), so one made by
    this build alone would be undone by the next sync."""
    return (
        _holds(conn, "sqlite_master", "name", "device_list")
        and conn.execute("SELECT 1 FROM device_list").fetchone() is not None
    )


def _forget_everywhere(
    self: Store, ids: tuple[str, ...], *, session: str | None, missing_ok: bool
) -> Forgotten:
    """`forget` in a paired store, by the native program. It writes on a
    connection of its own, so it cannot join a transaction of this one."""
    if self._tx_depth:
        raise PairedStoreError(
            "a store that syncs with your other devices forgets nothing inside a batch"
        )
    _refuse_no_ids(ids)
    try:
        done = native_program.forget(self, ids, session=session, missing_ok=missing_ok)
    except native_program.GaveUpError:
        return _done_anyway(self, ids)
    return _as_forgotten(done)


async def forget_everywhere(
    self: Store, memory_id: str, *, session: str | None
) -> Forgotten:
    """The same for a server, which answers others meanwhile: the program can
    wait for a writer and read a long log, and only its call is in a thread
    of its own."""
    ids = (memory_id,)
    _refuse_no_ids(ids)
    try:
        done = await asyncio.to_thread(
            native_program.forget, self, ids, session=session, missing_ok=False
        )
    except native_program.GaveUpError:
        return _done_anyway(self, ids)
    return _as_forgotten(done)


def _refuse_no_ids(ids: tuple[str, ...]) -> None:
    """NotFoundError for a text that is no memory's id, which the program
    would take for one of its options."""
    for memory_id in ids:
        if not is_valid_ulid(memory_id):
            raise NotFoundError(memory_id)


def _done_anyway(self: Store, ids: tuple[str, ...]) -> Forgotten:
    """What a program that was stopped did, called while its GaveUpError is
    handled: all of it or nothing, and then that error."""
    if not all(is_forgotten(self._conn, memory_id) for memory_id in ids):
        raise  # noqa: PLE0704
    return Forgotten(ids, 0, (), False)


def _as_forgotten(done: Mapping[str, Any]) -> Forgotten:
    return Forgotten(
        tuple(done["forgotten"]),
        int(done["rows"]),
        tuple(done["unlinked"]),
        bool(done["cleared"]),
    )


def _forget(
    self: Store,
    tx: sqlite3.Connection,
    ids: tuple[str, ...],
    *,
    session: str | None,
    missing_ok: bool,
    is_pruned: bool,
) -> tuple[int, list[str]]:
    """`forget`'s writes for one batch, inside its transaction: how many
    log rows were replaced, and the records put again without a link."""
    from .store_digest import drop_records

    for memory_id in ids:
        if not (missing_ok or _is_held(tx, memory_id)):
            if memory_id not in leftover_ids(tx):
                raise NotFoundError(memory_id)
        _delete_rows(self, tx, memory_id, frozenset(ids), session=session)
    unlinked = _unlink(self, tx, frozenset(ids), session=session)
    named = _naming_rows(tx, ids)
    digests = _body_digests(named, frozenset(ids))
    entries: list[list[Any]] = []
    for row in named:
        if _is_live(tx, row):
            continue
        left = erased_payload(row.kind, row.payload, frozenset(ids), digests)
        if left is None:
            continue
        tx.execute("UPDATE log SET payload = ? WHERE seq = ?", (left, row.seq))
        entries.append([row.seq, row.mac, payload_sha256(left)])
    if is_pruned:
        said = {"ids": list(ids), "rows": entries, PRUNED: True}
        self._append(tx, ERASED, said, session=session)
    else:
        self._append(tx, ERASED, {"ids": list(ids), "rows": entries}, session=session)
    drop_records(tx, ids)
    return len(entries), unlinked


def _is_live(tx: sqlite3.Connection, row: LogRow) -> bool:
    """Is `row` the put an active or removed record stands on now? Its MAC
    is what says the record came from this store (`_pointer_verified`), so
    it is never replaced. `_unlink` has put each such record again without
    its links to the forgotten ones, except the two kinds it leaves."""
    table = {"memory_put": "memories", "tombstone_put": "tombstones"}.get(row.kind)
    if table is None:
        return False
    return _holds(tx, table, "log_mac", row.mac, by=_record_id(row))


def _record_id(row: LogRow) -> str:
    try:
        return str(json.loads(row.payload)[row.kind.split("_", 1)[0]]["id"])
    except (ValueError, KeyError, TypeError):
        return ""


def _delete_rows(
    self: Store,
    tx: sqlite3.Connection,
    memory_id: str,
    ids: frozenset[str],
    *,
    session: str | None,
) -> None:
    """Delete every table row that is about `memory_id`, one of the `ids`
    being forgotten, each through the log row that deletes it."""
    if _holds(tx, "memories", "id", memory_id):
        self._mutate(tx, "memory_delete", {"id": memory_id}, session=session)
    elif _holds(tx, "tombstones", "id", memory_id):
        self._mutate(tx, "tombstone_delete", {"id": memory_id}, session=session)
    for row in tx.execute(
        "SELECT machine_id FROM verifications WHERE memory_id = ? "
        "ORDER BY COALESCE(machine_id, '')",
        (memory_id,),
    ).fetchall():
        machine = None if row[0] is None else str(row[0])
        self._mutate(
            tx,
            "verification_delete",
            {"memory_id": memory_id, "machine_id": machine},
            session=session,
        )
    for table, kind in (("homes", "home_delete"), ("standing", "standing_delete")):
        if _holds(tx, table, "record_id", memory_id):
            self._mutate(tx, kind, {"record_id": memory_id}, session=session)
    for row in tx.execute(
        "SELECT id FROM conflicts WHERE a_id = ? OR b_id = ? ORDER BY id",
        (memory_id, memory_id),
    ).fetchall():
        self._mutate(tx, "conflict_delete", {"id": str(row[0])}, session=session)
    for row in tx.execute(
        "SELECT id FROM versions WHERE memory_id = ? ORDER BY id", (memory_id,)
    ).fetchall():
        self._mutate(
            tx,
            "version_delete",
            {"memory_id": memory_id, "id": str(row[0])},
            session=session,
        )
    for row in tx.execute(
        "SELECT source FROM imports WHERE memory_id = ? ORDER BY source",
        (memory_id,),
    ).fetchall():
        _delete_import(self, tx, str(row[0]), ids, session=session)


def _delete_import(
    self: Store,
    tx: sqlite3.Connection,
    source: str,
    ids: frozenset[str],
    *,
    session: str | None,
) -> None:
    """Delete the import row of `source`, the path the memory was read
    from. The delete's own log row would name that path again, so it is
    written only where the log needs one: when an earlier import of the
    same path brought in another record, whose row stays and would
    otherwise be folded back."""
    for raw in tx.execute("SELECT payload FROM log WHERE kind = 'import_put'"):
        fields = json.loads(raw[0])
        if fields.get("source") == source and fields.get("memory_id") not in ids:
            self._mutate(tx, "import_delete", {"source": source}, session=session)
            return
    tx.execute("DELETE FROM imports WHERE source = ?", (source,))


def _is_held(tx: sqlite3.Connection, memory_id: str) -> bool:
    """Is `memory_id` an active or a removed record of this store?"""
    return _holds(tx, "memories", "id", memory_id) or _holds(
        tx, "tombstones", "id", memory_id
    )


def _holds(
    tx: sqlite3.Connection,
    table: str,
    column: str,
    value: str,
    *,
    by: str | None = None,
) -> bool:
    """Does `table` hold a row whose `column` is `value` (and whose id is
    `by`, when given)?"""
    sql, params = f"SELECT 1 FROM {table} WHERE {column} = ?", [value]
    if by is not None:
        sql, params = f"{sql} AND id = ?", [value, by]
    return tx.execute(sql, params).fetchone() is not None


def _unlink(
    self: Store,
    tx: sqlite3.Connection,
    ids: frozenset[str],
    *,
    session: str | None,
) -> list[str]:
    """Put each other record whose stored links name one of `ids` again
    without those links, everything else in it unchanged; returns the ids
    put, active records first. A record the log does not account for is
    left as it is, since putting it would sign a row that entered outside
    the log, and so is one a later build wrote with fields this one does
    not know (`Store._put_relinked` leaves the same two)."""
    put: list[str] = []
    for table, kind, key in (
        ("memories", "memory_put", "memory"),
        ("tombstones", "tombstone_put", "tombstone"),
    ):
        sources = [
            (str(row[0]), str(row[1]))
            for row in tx.execute(
                f"SELECT id, log_mac FROM {table} WHERE links_json != '[]' AND ("
                + " OR ".join(["instr(links_json, ?) > 0"] * len(ids))
                + ") ORDER BY id",
                sorted(ids),
            ).fetchall()
        ]
        for source_id, log_mac in sources:
            if _unknown_record_fields(tx, source_id):
                continue
            if self._pointer_verified(source_id, kind, log_mac) is False:
                continue
            signed = tx.execute(
                "SELECT payload FROM log WHERE mac = ? AND kind = ?", (log_mac, kind)
            ).fetchone()
            if signed is None:
                continue
            payload = json.loads(signed[0])
            holder = payload[key] if key == "memory" else payload
            kept = without_links(holder.get("links"), ids)
            if kept == holder.get("links"):
                continue
            holder["links"] = kept
            for mark in _PUT_MARKS:
                payload.pop(mark, None)
            self._mutate(tx, kind, payload, session=session)
            put.append(source_id)
    return put


#: The fields a put carries beside its record that say why that put was
#: made (`store_records.CORROBORATION_MARK`, `store_returned.RELINK_MARK`).
_PUT_MARKS = ("corroboration", "relink")


def _naming_rows(tx: sqlite3.Connection, ids: tuple[str, ...]) -> list[LogRow]:
    """Every log row whose payload contains one of `ids`, in order: one
    walk over the log, however many ids are asked."""
    return [
        LogRow(
            int(raw[0]),
            str(raw[1]),
            None if raw[2] is None else str(raw[2]),
            str(raw[3]),
            str(raw[4]),
            str(raw[5]),
            str(raw[6]),
        )
        for raw in tx.execute(
            "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log "
            "WHERE seq > 0 AND ("
            + " OR ".join(["instr(payload, ?) > 0"] * len(ids))
            + ") ORDER BY seq",
            ids,
        )
    ]


def _body_digests(rows: Sequence[LogRow], ids: frozenset[str]) -> frozenset[str]:
    """The hashes of every body the forgotten records had on the log, as
    other rows spell them: the body's own SHA-256 and the normalized one a
    capture undo keeps."""
    from .capture import body_hash

    out: set[str] = set()
    for row in rows:
        if row.kind not in ("memory_put", "tombstone_put"):
            continue
        try:
            record = json.loads(row.payload)[row.kind.split("_", 1)[0]]
            if record["id"] in ids and isinstance(record["body"], str):
                out.update((body_sha256(record["body"]), body_hash(record["body"])))
        except (ValueError, KeyError, TypeError):
            continue
    return frozenset(out)


def leftover_ids(conn: sqlite3.Connection) -> list[str]:
    """The records whose tombstone was pruned before pruning erased
    anything: gone from the tables, never forgotten, and still on the log
    in full. In the order they were pruned."""
    named = dict.fromkeys(
        str(row[0])
        for row in conn.execute(
            "SELECT json_extract(payload, '$.id') FROM log "
            "WHERE kind = 'tombstone_delete' AND json_valid(payload) ORDER BY seq"
        )
        if isinstance(row[0], str)
    )
    if not named:
        return []
    held = {
        str(row[0])
        for table in ("memories", "tombstones")
        for row in conn.execute(f"SELECT id FROM {table}")
    } | forgotten_ids(conn)
    return [i for i in named if i not in held]


def forget_pruned(self: Store, *, session: str | None = None) -> list[str]:
    """Forget what `leftover_ids` finds, a batch to a transaction, and
    return the ids. In a paired store nothing: that its time was up here says
    nothing of the memory on another device, where a forget would go too."""
    if is_paired(self._conn):
        return []
    done: list[str] = []
    found = leftover_ids(self._conn)
    for start in range(0, len(found), FORGET_BATCH):
        batch = found[start : start + FORGET_BATCH]
        done.extend(self.forget(batch, session=session, is_pruned=True).ids)
    return done


def clear_residue(self: Store) -> bool:
    """Clear what SQLite still holds of deleted rows in the store's files,
    and say whether nothing is left. Every connection of this build
    overwrites what it frees (``PRAGMA secure_delete``, `store._connect`),
    but pages freed before that, by an earlier build or a tool without it,
    keep their bytes, so the first time a store forgets anything the file
    is rewritten without them (``VACUUM``), once (`RESIDUE_CLEARED_KEY`).
    Then the write-ahead log, which holds the pages as they were, is
    copied into the file and cut to nothing.

    Another connection reading or writing meanwhile can keep either from
    finishing. That is logged and answered False, never raised, because the
    memory is already forgotten: the next `forget` tries again, and SQLite
    itself drops the write-ahead log when the last connection closes."""
    conn = self._conn
    try:
        cleared = conn.execute(
            "SELECT 1 FROM meta WHERE key = ?", (RESIDUE_CLEARED_KEY,)
        ).fetchone()
        if cleared is None:
            # The digest names tombstones by a row number VACUUM may
            # change, so it is built again after one.
            conn.execute("DROP TABLE IF EXISTS digest_state")
            conn.execute("PRAGMA temp_store = MEMORY")
            try:
                conn.execute("VACUUM")
            finally:
                conn.execute("PRAGMA temp_store = DEFAULT")
            conn.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES (?, '1')",
                (RESIDUE_CLEARED_KEY,),
            )
            self.digest_mark()
        busy = conn.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()
    except sqlite3.Error as exc:
        log.warning(
            "store %s: a memory was forgotten, and the store's freed space is "
            "not cleared yet (%s); the next forget tries again",
            self._path,
            exc,
        )
        return False
    if busy is not None and busy[0]:
        log.info(
            "store %s: another connection kept the write-ahead log from being "
            "cleared after a forget; it goes when the last connection closes",
            self._path,
        )
        return False
    return True


__all__ = [
    "ERASE_REVISION",
    "FORGET_BATCH",
    "RESIDUE_CLEARED_KEY",
    "Forgotten",
    "clear_residue",
    "forget",
    "forget_pruned",
    "leftover_ids",
]
