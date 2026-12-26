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

What was read before a forget and is written after it says nothing of the
memory, because its writer asks (`log.is_gone`). A build that did not ask
could write such a row, and no other forget looks for it. So an id already
forgotten can be forgotten again where a row still quotes it (`_quoted`).
"""

from __future__ import annotations

import asyncio
import json
import logging
import re
import sqlite3
from collections.abc import Mapping, Sequence, Set
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from . import native_program
from .erasure import erased_payload, without_gone, without_links
from .erasure_told import Told
from .log import (
    ERASED,
    PRUNED,
    LogRow,
    erased_rows,
    forgotten_ids,
    is_forgotten,
    is_gone,
    payload_sha256,
)
from .models import is_valid_ulid
from .scratch import sweep, sweep_restores
from .store_rows import _unknown_record_fields, body_sha256
from .store_schema import MUTATION_KINDS, NotFoundError, PairedStoreError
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

#: The last ``erased`` row of the log that the file was rewritten after, by
#: its seq in meta, and the last that the write-ahead log was cut after. The
#: native build writes and reads the same two.
RESIDUE_REWRITTEN_KEY = "forgotten_rewritten"
RESIDUE_CUT_KEY = "forgotten_cut"

#: `clear_residue`'s answer where another connection still reads the pages
#: as they were, and a forget's inside a batch, where the commit is to come.
HELD = "held"

#: How many memories one pass over the log looks for (`_naming_rows`).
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
    is_pruned: bool = False,
    clear: bool = True,
    found: Found | None = None,
) -> Forgotten:
    """Forget each of `memory_ids`, active or removed (the module
    docstring): all of them, or none when one cannot be. NotFoundError for
    an id the store holds nothing of; an id whose tombstone an earlier
    build pruned is still on the log, and is forgotten there, as is one
    forgotten before that a row still quotes (`_quoted`).

    With `missing_ok` an id the store never held is recorded as forgotten
    too, and one already forgotten is passed over, so the same forget made
    twice writes once. The ids returned are those this call forgot. An id
    that is no record's (`models.is_valid_ulid`) is a ValueError and
    nothing is written: the log is searched for what is asked here, and a
    shorter text would match rows that name no memory.

    Without `clear` the caller clears the file itself (`clear_residue`),
    once for several forgets. `found` is what `look` found of these ids (or
    of more), for a caller that opens the transaction itself.

    With `is_pruned` the row on the log says that a prune did it
    (`log.PRUNED`).

    In a store that syncs with the owner's other devices, or did once
    (`has_synced`), the native program does it (`_forget_everywhere`), and signs it for them."""
    ids = tuple(dict.fromkeys(str(i) for i in memory_ids))
    if not ids:
        return Forgotten((), 0, ())
    if missing_ok:
        for memory_id in ids:
            if not is_valid_ulid(memory_id):
                raise ValueError(f"not a memory's id: {memory_id}")
    if has_synced(self._conn):
        return _forget_everywhere(self, ids, session=session, missing_ok=missing_ok)
    rows = 0
    unlinked: list[str] = []
    if found is None:
        found = Found()
        if not self._tx_depth and len(ids) <= FORGET_BATCH:
            found = look(self, ids)
    with self._transaction() as tx:
        if has_synced(tx):
            # Since it was asked, a moment ago.
            raise PairedStoreError(
                "this store was just paired with another of your devices, and "
                "nothing was forgotten. Forget it again."
            )
        quoted = _quoted(self, tx, ids)
        if missing_ok:
            ids = tuple(
                i
                for i in ids
                if i in quoted or _is_held(tx, i) or not is_forgotten(tx, i)
            )
        for start in range(0, len(ids), FORGET_BATCH):
            count, relinked = _forget(
                self,
                tx,
                ids[start : start + FORGET_BATCH],
                quoted=quoted,
                session=session,
                missing_ok=missing_ok,
                is_pruned=is_pruned,
                found=found,
            )
            rows += count
            unlinked.extend(relinked)
        if ids:
            raise_minimums(tx, ERASE_REVISION)
            _merge_index(tx)
    residue = clear_residue(self) if clear and not self._tx_depth else HELD
    if ids:
        _sweep_copies(self)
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
    upto = int(conn.execute("SELECT COALESCE(MAX(seq), 0) FROM log").fetchone()[0])
    named = _naming_rows(conn, tuple(ids))
    telling = Told(conn, named, frozenset(ids)).rows()
    return Found(upto, tuple(row.seq for row in named), tuple(telling))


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


def has_synced(conn: sqlite3.Connection) -> bool:
    """Is the store paired (`is_paired`), or was it once? One that was reset
    (``bettermemory device reset``) still holds what the syncs made of its
    memories: a text split off as a memory of its own stands on the log
    under the first one's id too, and only the native program looks for it
    there."""
    held = "SELECT 1 FROM log WHERE kind = 'device_list_put' LIMIT 1"
    return conn.execute(held).fetchone() is not None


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
    _sweep_copies(self)
    return _as_forgotten(done)


def put_at(self: Store, memory_id: str) -> str | None:
    """The row of the log that put the memory as it stands, by its MAC."""
    row = self._conn.execute(
        "SELECT log_mac FROM memories WHERE id = ?", (memory_id,)
    ).fetchone()
    return None if row is None or row[0] is None else str(row[0])


async def forget_everywhere(
    self: Store, memory_id: str, *, session: str | None, read_at: str | None = None
) -> Forgotten:
    """The same for a server, which answers others meanwhile: the program can
    wait for a writer and read a long log, and only its call is in a thread
    of its own. A memory that no longer stands at `read_at` (`put_at`) by
    then stays, and that is `native_program.ChangedError`."""
    ids = (memory_id,)
    _refuse_no_ids(ids)
    try:
        done = await asyncio.to_thread(
            native_program.forget,
            self,
            ids,
            session=session,
            missing_ok=False,
            read_at=read_at,
        )
    except native_program.GaveUpError:
        return _done_anyway(self, ids)
    _sweep_copies(self)
    return _as_forgotten(done)


def _refuse_no_ids(ids: tuple[str, ...]) -> None:
    """NotFoundError for a text that is no memory's id, which the program
    would take for one of its options."""
    for memory_id in ids:
        if not is_valid_ulid(memory_id):
            raise NotFoundError(memory_id)


def _sweep_copies(self: Store) -> None:
    """Remove the copies of the store that stopped commands left (`scratch`)."""
    sweep()
    sweep_restores(self._path)


def _done_anyway(self: Store, ids: tuple[str, ...]) -> Forgotten:
    """What a program that was stopped did, called while its GaveUpError is
    handled: all of it or nothing, and then that error. One forgotten before
    is not done while a row still quotes it (`_quoted`)."""
    if not all(is_forgotten(self._conn, memory_id) for memory_id in ids):
        raise  # noqa: PLE0704
    if _quoted(self, self._conn, ids):
        raise  # noqa: PLE0704
    _sweep_copies(self)
    return Forgotten(ids, 0, (), HELD)


def _as_forgotten(done: Mapping[str, Any]) -> Forgotten:
    return Forgotten(
        tuple(done["forgotten"]),
        int(done["rows"]),
        tuple(done["unlinked"]),
        "" if done["cleared"] else str(done.get("failed") or HELD),
    )


def _forget(
    self: Store,
    tx: sqlite3.Connection,
    ids: tuple[str, ...],
    *,
    quoted: Set[str],
    session: str | None,
    missing_ok: bool,
    is_pruned: bool,
    found: Found,
) -> tuple[int, list[str]]:
    """`forget`'s writes for one batch, inside its transaction: how many
    log rows were replaced, and the records put again without a link."""
    from .store_digest import drop_records

    for memory_id in ids:
        if not (missing_ok or _is_held(tx, memory_id)):
            if memory_id not in quoted and memory_id not in leftover_ids(tx):
                raise NotFoundError(memory_id)
        _delete_rows(self, tx, memory_id, frozenset(ids), session=session)
    unlinked = _unlink(self, tx, frozenset(ids), session=session)
    named = _naming_rows(tx, ids, found)
    if any(row.seq > found.upto and row.kind == "memory_put" for row in named):
        # Edited since: the new text has words the walk did not look for.
        found = Found(0)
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
    told = Told(tx, named, frozenset(ids))
    for row, left in (*found.telling, *told.rows(found.upto)):
        if row.seq in done:
            continue
        if row.seq <= found.upto:
            now = _row_at(tx, row.seq)
            if now is None:
                continue
            if now != row:
                row, again = now, told.payload(now)
                if again is None:
                    continue
                left = again
        tx.execute("UPDATE log SET payload = ? WHERE seq = ?", (left, row.seq))
        entries.append([row.seq, row.mac, payload_sha256(left)])
    if is_pruned:
        said = {"ids": list(ids), "rows": entries, PRUNED: True}
        self._append(tx, ERASED, said, session=session)
    else:
        self._append(tx, ERASED, {"ids": list(ids), "rows": entries}, session=session)
    drop_records(tx, ids)
    return len(entries), unlinked


def _quoted(self: Store, tx: sqlite3.Connection, ids: tuple[str, ...]) -> set[str]:
    """Those of `ids` that were forgotten, and that a row of the log written
    since says more of than its writer may (`erasure.without_gone`). A row
    that a forget took the text from names them no more or says nothing. One
    that a record stands on counts only where `_unlink` puts that again."""
    out: set[str] = set()
    for start in range(0, len(ids), FORGET_BATCH):
        gone = tuple(i for i in ids[start : start + FORGET_BATCH] if is_gone(tx, i))
        for row in _naming_rows(tx, gone) if gone else ():
            stands = _is_live(tx, row)
            for memory_id in gone:
                if memory_id in out or memory_id not in row.payload:
                    continue
                if (
                    _is_put_again(self, tx, row, memory_id)
                    if stands
                    else _says_more(row, memory_id)
                ):
                    out.add(memory_id)
    return out


def _is_put_again(
    self: Store, tx: sqlite3.Connection, row: LogRow, memory_id: str
) -> bool:
    """Does `_unlink` put the record that stands on `row` again without its
    links to `memory_id`?"""
    table = "memories" if row.kind == "memory_put" else "tombstones"
    linking = _linking(self, tx, table, row.kind, frozenset((memory_id,)))
    return _record_id(row) in (source_id for source_id, _ in linking)


def _says_more(row: LogRow, memory_id: str) -> bool:
    """Does `row`, which names `memory_id` and which no record stands on, say
    more of it than its writer may?"""
    if erased_payload(row.kind, row.payload, {memory_id}) is None:
        return False
    if row.kind in MUTATION_KINDS:
        return True
    try:
        fields = json.loads(row.payload)
    except (ValueError, RecursionError):
        return True
    if not isinstance(fields, dict):
        return True
    left = without_gone(row.kind, fields, lambda named: named == memory_id)
    return left != fields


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
    for table, kind in (("memories", "memory_put"), ("tombstones", "tombstone_put")):
        for source_id, payload in _linking(self, tx, table, kind, ids):
            self._mutate(tx, kind, payload, session=session)
            put.append(source_id)
    return put


def _linking(
    self: Store, tx: sqlite3.Connection, table: str, kind: str, ids: frozenset[str]
) -> list[tuple[str, dict[str, Any]]]:
    """The records of `table` that `_unlink` puts again, each with the
    payload it is put with."""
    out: list[tuple[str, dict[str, Any]]] = []
    for source in tx.execute(
        f"SELECT id, log_mac FROM {table} WHERE links_json != '[]' AND ("
        + " OR ".join(["instr(links_json, ?) > 0"] * len(ids))
        + ") ORDER BY id",
        sorted(ids),
    ).fetchall():
        source_id, log_mac = str(source[0]), str(source[1])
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
        holder = payload["memory"] if kind == "memory_put" else payload
        kept = without_links(holder.get("links"), ids)
        if kept == holder.get("links"):
            continue
        holder["links"] = kept
        for mark in _PUT_MARKS:
            payload.pop(mark, None)
        out.append((source_id, payload))
    return out


#: The fields a put carries beside its record that say why that put was
#: made (`store_records.CORROBORATION_MARK` and ``PUT_BACK_MARK``,
#: `store_returned.RELINK_MARK`).
_PUT_MARKS = ("corroboration", "relink", "put_back")


#: Up to how many ids SQLite looks for in each payload, one after another.
_FEW_IDS = 8


def _naming_rows(
    conn: sqlite3.Connection, ids: tuple[str, ...], found: Found | None = None
) -> list[LogRow]:
    """Every log row whose payload contains one of `ids`, in order: one
    walk over the log, however many ids are asked, or over the rows past
    what `found` already looked at."""
    known, after = (found.naming, found.upto) if found is not None else ((), 0)
    names = re.compile("|".join(map(re.escape, ids))).search
    if len(ids) <= _FEW_IDS:
        seqs = [
            int(row[0])
            for row in conn.execute(
                "SELECT seq FROM log WHERE seq > ? AND ("
                + " OR ".join(["instr(payload, ?) > 0"] * len(ids))
                + ") ORDER BY seq",
                (after, *ids),
            )
        ]
    else:
        # Each payload is read once, not once for each id.
        seqs = [
            int(seq)
            for seq, payload in conn.execute(
                "SELECT seq, payload FROM log WHERE seq > ? ORDER BY seq", (after,)
            )
            if names(payload)
        ]
    rows = [_row_at(conn, seq) for seq in (*known, *seqs)]
    return [row for row in rows if row is not None and names(row.payload)]


def _row_at(conn: sqlite3.Connection, seq: int) -> LogRow | None:
    raw = conn.execute(
        "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log WHERE seq = ?",
        (seq,),
    ).fetchone()
    if raw is None:
        return None
    return LogRow(
        int(raw[0]),
        str(raw[1]),
        None if raw[2] is None else str(raw[2]),
        str(raw[3]),
        str(raw[4]),
        str(raw[5]),
        str(raw[6]),
    )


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
    return the ids. In a store that has synced nothing: that its time was up here says
    nothing of the memory on another device, where a forget would go too."""
    if has_synced(self._conn):
        return []
    done: list[str] = []
    found = leftover_ids(self._conn)
    for start in range(0, len(found), FORGET_BATCH):
        batch = found[start : start + FORGET_BATCH]
        done.extend(
            self.forget(batch, session=session, is_pruned=True, clear=False).ids
        )
    if not self._tx_depth and has_residue(self):
        clear_residue(self)
    return done


def has_residue(self: Store) -> bool:
    """Was something forgotten that the files were not cleared of since?"""
    return _last_erased(self._conn) > _seq_of(self._conn, RESIDUE_CUT_KEY)


def clear_residue(self: Store) -> str:
    """Clear what SQLite still holds of deleted rows in the store's files:
    "" when nothing is left, `HELD` where another connection kept it from
    finishing, else what SQLite said.

    Every connection of this build overwrites what it frees (``PRAGMA
    secure_delete``, `store._connect`). That leaves two things: pages an
    earlier build or a tool freed without it, and the copies SQLite itself
    leaves in the unused part of a page when it moves rows between pages.
    One of those can be older than the forget, and hold every word of the
    memory. So after each forget the file is rewritten from the rows it
    holds (``VACUUM``). Then the write-ahead log, which holds the pages as
    they were, is copied into the file and cut to nothing.

    What keeps it from finishing (a reader of older pages, a full disk) is
    logged and never raised, because the memory is already forgotten. meta
    says after which ``erased`` row each half was last done, so the next
    forget, prune or owner's open (`clear_left_residue`) does what is owed."""
    try:
        left = _clear(self)
    except (sqlite3.Error, MemoryError) as exc:
        left = str(exc) or type(exc).__name__
        log.warning(
            "store %s: a memory was forgotten, and the store's freed space is "
            "not cleared yet (%s); the next forget or start tries again",
            self._path,
            left,
        )
        return left
    if left:
        log.info(
            "store %s: another connection kept the write-ahead log from being "
            "cleared after a forget; the next forget or start tries again",
            self._path,
        )
    return left


def clear_left_residue(self: Store) -> None:
    """Clear the files where a stop, a busy store or a full disk kept an
    earlier forget from it. For the owner's open: it waits for no other
    connection, and says nothing, since the next one tries again."""
    try:
        if not has_residue(self):
            return
        waits = self._busy_timeout
        self.set_busy_timeout(0.0)
        try:
            _clear(self)
        finally:
            self.set_busy_timeout(waits)
    except (sqlite3.Error, MemoryError) as exc:
        log.info("store %s: freed space not cleared yet (%s)", self._path, exc)


def _clear(self: Store) -> str:
    conn = self._conn
    # Read before the rewrite: what another connection forgets during it is
    # left for the next.
    last = _last_erased(conn)
    if last > _seq_of(conn, RESIDUE_REWRITTEN_KEY) or not _holds(
        conn, "meta", "key", RESIDUE_CLEARED_KEY
    ):
        # The rewrite goes through the write-ahead log, all of the file. A
        # reader that keeps the log from being cut would keep each rewrite
        # in it too, and a full disk needs the room.
        if not _cut_log(conn):
            return HELD
        try:
            _rewrite(self, last)
        except sqlite3.Error:
            _cut_log(conn)
            raise
    if not _cut_log(conn):
        return HELD
    if last > _seq_of(conn, RESIDUE_CUT_KEY):
        _put_seq(conn, RESIDUE_CUT_KEY, last)
    return ""


def _rewrite(self: Store, last: int) -> None:
    """Rewrite the file from the rows it holds, for all that was forgotten
    up to the row `last` of the log."""
    conn = self._conn
    rows = "SELECT rowid FROM tombstones ORDER BY rowid"
    named = conn.execute(rows).fetchall()
    # In memory: the rows would stand in a temporary file otherwise.
    conn.execute("PRAGMA temp_store = MEMORY")
    try:
        conn.execute("VACUUM")
    finally:
        conn.execute("PRAGMA temp_store = DEFAULT")
    # The digest names tombstones by a row number that SQLite says a VACUUM
    # may change. No version has been seen to, and building the digest again
    # takes far longer than all of this in a large store, so it is looked for.
    moved = conn.execute(rows).fetchall() != named
    if moved:
        conn.execute("DROP TABLE IF EXISTS digest_state")
    conn.execute(
        "INSERT OR IGNORE INTO meta(key, value) VALUES (?, '1')",
        (RESIDUE_CLEARED_KEY,),
    )
    if moved:
        self.digest_mark()
    _put_seq(conn, RESIDUE_REWRITTEN_KEY, last)


def _cut_log(conn: sqlite3.Connection) -> bool:
    """Copy the write-ahead log into the file and cut it to nothing: False
    where another connection keeps it for longer than this one waits."""
    busy = conn.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()
    return busy is None or not busy[0]


def _last_erased(conn: sqlite3.Connection) -> int:
    row = conn.execute(
        "SELECT COALESCE(MAX(seq), 0) FROM log WHERE kind = ?", (ERASED,)
    ).fetchone()
    return int(row[0])


def _seq_of(conn: sqlite3.Connection, key: str) -> int:
    """What meta says under `key`, 0 where that is no number."""
    row = conn.execute(
        "SELECT COALESCE(MAX(CAST(value AS INTEGER)), 0) FROM meta WHERE key = ?",
        (key,),
    ).fetchone()
    return int(row[0])


def _put_seq(conn: sqlite3.Connection, key: str, seq: int) -> None:
    """Say `seq` under `key`, unless another connection said more."""
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?, CAST(? AS TEXT)) ON CONFLICT(key) "
        "DO UPDATE SET value = excluded.value "
        "WHERE CAST(excluded.value AS INTEGER) > CAST(value AS INTEGER)",
        (key, seq),
    )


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
