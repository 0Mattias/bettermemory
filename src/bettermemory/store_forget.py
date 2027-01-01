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
   `erasure.erased_payload` leaves it, its MAC untouched, every row that
   repeats its words and names no memory (the start of the prompt that
   stated it) loses that text (`erasure_told`), and one signed
   ``erased`` row names each of them (`log`, "Erased rows"), so
   `log verify` still answers for the whole chain;
3. the index and the digest lose its words, and after the commit the
   file's freed pages and its write-ahead log are cleared
   (`clear_residue`), and the copies of the store that stopped commands
   left behind are removed (`scratch`).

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

import json
import re
import sqlite3
from collections.abc import Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from .erasure import erased_payload, without_links
from .erasure_told import Told, bodies_held, row_at, walk
from .log import (
    ERASED,
    LogRow,
    erased_rows,
    forgotten_ids,
    is_forgotten,
    payload_sha256,
)
from .models import is_valid_ulid
from .scratch import sweep, sweep_restores
from .store_residue import (
    HELD,
    RESIDUE_CLEARED_KEY,
    RESIDUE_CUT_KEY,
    RESIDUE_REWRITTEN_KEY,
    clear_left_residue,
    clear_residue,
    has_residue,
    merge_index,
)
from .store_rows import UNREADABLE, _unknown_record_fields, body_sha256
from .store_schema import NotFoundError, PairedStoreError
from .store_versions import raise_minimums

if TYPE_CHECKING:
    from .store import Store

#: The revision that reads and writes a store holding ``erased`` rows
#: (schema step 7, `store_steps`).
ERASE_REVISION = 7

#: How many memories one pass over the log looks for (`erasure_told.walk`).
FORGET_BATCH = 100


@dataclass(frozen=True)
class Forgotten:
    """What `forget` did: the ids, how many log rows had their payload
    replaced, the records put again without their links to them, and what
    kept the file from being cleared of them (`clear_residue`; `HELD`
    inside a batch, where the commit is still to come)."""

    ids: tuple[str, ...]
    rows: int
    unlinked: tuple[str, ...]
    residue: str = ""

    @property
    def cleared(self) -> bool:
        """Does the file hold nothing of theirs any more?"""
        return not self.residue


def forget(
    self: Store,
    memory_ids: Sequence[str],
    *,
    session: str | None = None,
    missing_ok: bool = False,
    clear: bool = True,
    found: Found | None = None,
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

    Without `clear` the caller clears the file itself (`clear_residue`),
    once for several forgets. `found` is what `look` found of these ids (or
    of more), for a caller that opens the transaction itself.

    PairedStoreError in a store paired with the owner's other devices
    (`_refuse_paired`), and nothing is written."""
    ids = tuple(dict.fromkeys(str(i) for i in memory_ids))
    if not ids:
        return Forgotten((), 0, ())
    if missing_ok:
        for memory_id in ids:
            if not is_valid_ulid(memory_id):
                raise ValueError(f"not a memory's id: {memory_id}")
    rows = 0
    unlinked: list[str] = []
    if found is None:
        found = Found()
        if not self._tx_depth and len(ids) <= FORGET_BATCH:
            found = look(self, ids)
    with self._transaction() as tx:
        _refuse_paired(tx)
        if missing_ok:
            ids = tuple(i for i in ids if _is_held(tx, i) or not is_forgotten(tx, i))
        for start in range(0, len(ids), FORGET_BATCH):
            count, relinked = _forget(
                self,
                tx,
                ids[start : start + FORGET_BATCH],
                session=session,
                missing_ok=missing_ok,
                found=found,
            )
            rows += count
            unlinked.extend(relinked)
        if ids:
            raise_minimums(tx, ERASE_REVISION)
            merge_index(tx)
    residue = clear_residue(self) if clear and not self._tx_depth else HELD
    if ids:
        sweep()
        sweep_restores(self._path)
    return Forgotten(ids, rows, tuple(dict.fromkeys(unlinked)), residue)


@dataclass(frozen=True)
class Found:
    """What a walk over the log up to the row `upto` found for a forget: the
    seqs of the rows that name one of the ids, and the rows that repeat one
    without naming it, each with the payload it keeps. Read before the write
    transaction opens, because the walk over a long log takes seconds that no
    other writer should wait for; under the lock these rows are read again
    and only later ones are walked (`look`)."""

    upto: int = 0
    naming: tuple[int, ...] = ()
    telling: tuple[tuple[LogRow, str], ...] = ()


def look(self: Store, ids: Sequence[str]) -> Found:
    """The walk over the log that a forget of `ids` needs, before its
    transaction. Nothing is looked for where a text is no memory id: a
    short one would match rows that name none, and `forget` refuses it."""
    if not all(map(is_valid_ulid, ids)):
        return Found()
    conn = self._conn
    walked = walk(conn, ids)
    named = _rows_at(conn, walked.naming)
    told = Told(conn, named, frozenset(ids), bodies_held(conn, ids))
    telling = told.rows(walked)
    return Found(walked.upto, walked.naming, tuple(telling))


def _refuse_paired(tx: sqlite3.Connection) -> None:
    """Raise when the store holds a device list. The other devices take a
    forget only when this device has signed it, and hold copies of the text
    that this build would not look for (native `store::paired`), so one made
    here would be undone by the next sync."""
    if (
        _holds(tx, "sqlite_master", "name", "device_list")
        and tx.execute("SELECT 1 FROM device_list").fetchone()
    ):
        raise PairedStoreError(
            "this store syncs with your other devices, and this build cannot tell "
            "them to forget. Use the native build of bettermemory to forget or prune."
        )


def _forget(
    self: Store,
    tx: sqlite3.Connection,
    ids: tuple[str, ...],
    *,
    session: str | None,
    missing_ok: bool,
    found: Found,
) -> tuple[int, list[str]]:
    """`forget`'s writes for one batch, inside its transaction: how many
    log rows were replaced, and the records put again without a link."""
    from .store_digest import drop_records

    bodies = bodies_held(tx, ids)
    for memory_id in ids:
        if not (missing_ok or _is_held(tx, memory_id)):
            if memory_id not in leftover_ids(tx):
                raise NotFoundError(memory_id)
        _delete_rows(self, tx, memory_id, frozenset(ids), session=session)
    unlinked = _unlink(self, tx, frozenset(ids), session=session)
    walked = walk(tx, ids, found.upto)
    names = re.compile("|".join(map(re.escape, ids))).search
    # `found` can be of more ids than these.
    named = [
        row
        for row in _rows_at(tx, (*found.naming, *walked.naming))
        if names(row.payload)
    ]
    if any(row.seq > found.upto and row.kind == "memory_put" for row in named):
        # Edited since: the new text has words the walk did not look for.
        found, walked = Found(0), walk(tx, ids)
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
    # The rows that repeat a forgotten memory and name none.
    done = {entry[0] for entry in entries}
    told = Told(tx, named, frozenset(ids), bodies)
    for row, left in (*found.telling, *tuple(told.rows(walked))):
        if row.seq in done:
            continue
        if row.seq <= found.upto:
            now = row_at(tx, row.seq)
            if now is None:
                continue
            if now != row:
                row, again = now, told.payload(now)
                if again is None:
                    continue
                left = again
        tx.execute("UPDATE log SET payload = ? WHERE seq = ?", (left, row.seq))
        entries.append([row.seq, row.mac, payload_sha256(left)])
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
    except (ValueError, KeyError, TypeError, RecursionError):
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
    otherwise be folded back. A damaged row is folded into nothing."""
    for raw in tx.execute("SELECT payload FROM log WHERE kind = 'import_put'"):
        try:
            fields = json.loads(raw[0])
        except UNREADABLE:
            continue
        if not isinstance(fields, dict):
            continue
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


def _rows_at(conn: sqlite3.Connection, seqs: Sequence[int]) -> list[LogRow]:
    return [row for row in (row_at(conn, seq) for seq in seqs) if row is not None]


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
        except (ValueError, KeyError, TypeError, RecursionError):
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


def erased_places(conn: sqlite3.Connection) -> set[tuple[str, str | None, str]]:
    """``(ts, session, kind)`` of every row a forget replaced. What an import
    run again compares with, since the payload no longer says what the
    event it was read from says."""
    out: set[tuple[str, str | None, str]] = set()
    for row in erased_rows(conn):
        try:
            seqs = [int(entry[0]) for entry in json.loads(row.payload)["rows"]]
        except (ValueError, KeyError, TypeError, IndexError, RecursionError):
            continue
        for seq in seqs:
            found = conn.execute(
                "SELECT ts, session, kind FROM log WHERE seq = ?", (seq,)
            ).fetchone()
            if found is not None:
                ts, where, kind = found
                out.add((str(ts), None if where is None else str(where), str(kind)))
    return out


def forget_pruned(self: Store, *, session: str | None = None) -> list[str]:
    """Forget what `leftover_ids` finds, a batch to a transaction, and
    return the ids."""
    done: list[str] = []
    found = leftover_ids(self._conn)
    for start in range(0, len(found), FORGET_BATCH):
        batch = found[start : start + FORGET_BATCH]
        done.extend(self.forget(batch, session=session, clear=False).ids)
    if not self._tx_depth and has_residue(self):
        clear_residue(self)
    return done


__all__ = [
    "ERASE_REVISION",
    "HELD",
    "FORGET_BATCH",
    "RESIDUE_CLEARED_KEY",
    "RESIDUE_CUT_KEY",
    "RESIDUE_REWRITTEN_KEY",
    "Forgotten",
    "Found",
    "clear_left_residue",
    "clear_residue",
    "erased_places",
    "forget",
    "forget_pruned",
    "has_residue",
    "leftover_ids",
    "look",
]
