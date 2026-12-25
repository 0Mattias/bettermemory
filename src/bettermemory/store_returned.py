"""The records a write brings back into force (ENG-200).

A record is in force under every record when no active record holds a
``supersedes`` link to it (`in_force`), and out of force where one of
another project does only in that project (`_replaced_for_all`). It comes back into force in one
store transaction: the last record superseding it is removed or put
without the link, or it is itself restored with none superseding it. Each
of those writes names it (`candidates`), and the commit of the
transaction marks it (`settle`, `Store._flush_returns`) with a
``returned_put`` row naming the record and ``via``, the record whose
change brought it back (itself for a restore). The marks are written
last, after the transaction's record rows, so a record's own rows stay
next to each other in the log, and each record is judged as the
transaction leaves it. Every door goes through
the store: memory_remove, memory_update's links, memory_admin restore,
the CLI's restore, capture undo and rollback.

A mark says nothing has read the record against the rules since it came
back.
The store marks every record that comes back, standing or not; the
standing layer reads the mark only for a standing record while the write
review is in force (`standing.held_ids`), which holds it out of force
until its own memory_update reads it against them. A mark on a
record that is not standing holds nothing; the update that makes it
standing reads it, as every such update does. Any memory_update that
reads a marked record against the rules in force drops the mark in its
commit (`handlers.standing_review.release`). Removing the record drops
its mark, and so does a record that supersedes it again; a later return
marks it again.

A mark and its release go to the owner's other devices, the later of two
words standing on all of them (the native build's ``store::out_of_force``,
which reads them from the log). So a word said knowing one from a clock that
runs ahead is said a moment after that one (`_after`). And whoever says that a
record holds says so also where it has no mark, as another one replaces it, if
the last word is that it is out (`said_out`): that one can stop replacing it.

A restore also puts back the index rows of the links into the record:
removing it dropped them (the ``memory_links_cleanup`` trigger deletes
the rows into a deleted record as well as out of it), so a restored
record that an active record still supersedes read as in force. Each
active record whose links name it is put again, unchanged, with the
`RELINK_MARK` payload field, a ``memory_put`` row every build folds the
same way; the trigger is left as it is, since changing it would change
the fold of an existing log kind (CONTRIBUTING.md, "Store versions").

`backfill` marks the records an earlier build brought back: the log shows
a ``supersedes`` link into each from another record's put, or its
restore, and none holds it now. It first puts back the index rows an
earlier build's restore left out (`missing_links`), so a restored record
an active record still supersedes reads as history and is not marked.
Step 2 leaves it to the owner's open (`ensure_backfilled`), which holds
the key the rows are written under.
"""

from __future__ import annotations

import json
import logging
import sqlite3
from collections.abc import Collection, Iterable, Iterator, Mapping
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from typing import TYPE_CHECKING, Any, NamedTuple

from .models import LinkType, MemoryLink
from .store_rows import _unknown_record_fields
from .store_schema import RETURNED_BACKFILL_KEY, UNACCOUNTED
from .store_slots import OVERTAKEN
from .time_utils import isoformat_utc

if TYPE_CHECKING:
    from .store import Store

log = logging.getLogger("bettermemory.store")

__all__ = [
    "RELINK_MARK",
    "Before",
    "Named",
    "backfill",
    "before",
    "candidates",
    "ensure_backfilled",
    "link_past",
    "linking_sources",
    "missing_links",
    "out_before",
    "overtaken",
    "release_row",
    "replaced_by",
    "release_rewritten",
    "returned_rows",
    "said_now",
    "said_out",
    "settle",
]

#: The payload field of a put that only puts a record's link rows back
#: after a restore (`relink`). The fold reads only the record.
RELINK_MARK = "relink"

#: meta's key once `release_rewritten` has read a store.
REWRITTEN_KEY = "returned_rewritten"

#: The links one record holds at most (`models.Memory._check_links`).
LINK_CAP = 64

#: The note of a link `link_past` adds.
PAST_NOTE = "replaced through a memory since removed"

_SUPERSEDES = LinkType.SUPERSEDES.value


class Named(NamedTuple):
    """What names a record for `settle`: the record whose change did, the
    session, and the ``updated`` that one had before."""

    via: str
    session: str | None
    updated: str | None


@dataclass(frozen=True)
class Before:
    """What a record mutation looked like before it was applied: the
    record it writes or deletes, whether it was active, the records its
    ``supersedes`` links held then, and its ``updated``."""

    record_id: str
    active: bool
    superseded: frozenset[str]
    updated: str | None = None


def _targets(conn: sqlite3.Connection, source_id: str) -> frozenset[str]:
    return frozenset(
        str(row[0])
        for row in conn.execute(
            "SELECT target_id FROM memory_links WHERE source_id = ? AND type = ?",
            (source_id, _SUPERSEDES),
        )
    )


def _replaced(conn: sqlite3.Connection, source_id: str) -> frozenset[str]:
    """The records that `source_id` replaces: not one that replaced it in turn,
    later (`store_slots.OVERTAKEN`), whatever becomes of the link."""
    return _targets(conn, source_id) - frozenset(
        str(row[0])
        for row in conn.execute(
            f"SELECT l.target_id FROM memory_links l WHERE l.source_id = ? AND {OVERTAKEN}",
            (source_id,),
        )
    )


def _is_active(conn: sqlite3.Connection, record_id: str) -> bool:
    return (
        conn.execute("SELECT 1 FROM memories WHERE id = ?", (record_id,)).fetchone()
        is not None
    )


def _updated(conn: sqlite3.Connection, record_id: str) -> str | None:
    row = conn.execute(
        "SELECT updated FROM memories WHERE id = ?", (record_id,)
    ).fetchone()
    return None if row is None else str(row[0])


def _superseded(conn: sqlite3.Connection, record_id: str) -> bool:
    """Whether another active record supersedes `record_id`, as `in_force`
    reads it under every record (a link to itself makes nothing history)."""
    row = conn.execute(
        "SELECT 1 FROM memory_links l JOIN memories m ON m.id = l.source_id "
        "WHERE l.type = ? AND l.target_id = ? AND l.source_id != ? LIMIT 1",
        (_SUPERSEDES, record_id, record_id),
    ).fetchone()
    return row is not None


#: The active records that supersede one wherever it is shown, by the homes
#: the two have (`_replaced_for_all`): the same project's, and one written
#: outside any project whose scopes name none (`membership_records.GLOBAL`
#: and ``PROJECT_SCOPE``, which import the store).
#: A merged project's homes keep its id, so its merges are followed.
_CANONICAL_SQL = (
    "COALESCE((WITH RECURSIVE into_(id) AS (SELECT {home}.project UNION "
    "SELECT p.merged_into FROM projects p JOIN into_ ON p.id = into_.id "
    "WHERE p.merged_into IS NOT NULL) "
    "SELECT into_.id FROM into_ LEFT JOIN projects p ON p.id = into_.id "
    "WHERE p.merged_into IS NULL LIMIT 1), {home}.project)"
)
_FOR_ALL_SQL = (
    "SELECT 1 FROM memory_links l JOIN memories m ON m.id = l.source_id "
    "LEFT JOIN homes s ON s.record_id = l.source_id "
    "LEFT JOIN homes t ON t.record_id = l.target_id "
    "WHERE l.type = ? AND l.target_id = ? AND l.source_id != ? "
    "AND (s.project IS NULL OR t.project IS NULL "
    "OR CASE s.project WHEN 'global' "
    "THEN m.scopes_json NOT LIKE '%\"projects:%' "
    "ELSE " + _CANONICAL_SQL.format(home="s") + " = "
    "" + _CANONICAL_SQL.format(home="t") + f" END) AND NOT {OVERTAKEN} LIMIT 1"
)


def _replaced_for_all(conn: sqlite3.Connection, record_id: str) -> bool:
    """Whether another active record supersedes `record_id` for every session
    that is shown it. One of a single project takes a rule of every project
    out of force there alone, so it neither lets go of the mark that holds
    the rule in the others nor keeps one from being put. Of a record with no
    home nothing is known, and it counts as before. The earlier of two that
    replaced each other replaces nothing (`store_slots.OVERTAKEN`)."""
    params = (_SUPERSEDES, record_id, record_id)
    return conn.execute(_FOR_ALL_SQL, params).fetchone() is not None


def _marked(conn: sqlite3.Connection, record_id: str) -> bool:
    row = conn.execute(
        "SELECT 1 FROM returned WHERE record_id = ?", (record_id,)
    ).fetchone()
    return row is not None


def _has_table(conn: sqlite3.Connection) -> bool:
    row = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'returned'"
    ).fetchone()
    return row is not None


def before(
    conn: sqlite3.Connection, kind: str, payload: Mapping[str, Any]
) -> Before | None:
    """The state a ``memory_put`` or ``memory_delete`` changes, read before
    it is applied; None for any other kind."""
    if kind == "memory_put":
        record = payload.get("memory")
        record_id = record.get("id") if isinstance(record, Mapping) else None
    elif kind == "memory_delete":
        record_id = payload.get("id")
    else:
        return None
    if not isinstance(record_id, str):
        return None
    active = _is_active(conn, record_id)
    return Before(
        record_id=record_id,
        active=active,
        superseded=_replaced(conn, record_id) if active else frozenset(),
        updated=_updated(conn, record_id),
    )


def candidates(conn: sqlite3.Connection, kind: str, state: Before) -> list[str]:
    """After `kind` was applied: the records whose marks it may change,
    for `settle` to decide at the commit. A removal names each record the
    removed one superseded, which may be back in force, and itself, whose
    mark goes with it; a put names each ``supersedes`` target it dropped,
    which may be back in force, and each it added, which is out of force
    again; a record that was not active had none to drop. A new record is
    reviewed by its write, and a restore names itself
    (`store_records._put_restored`)."""
    if kind == "memory_delete":
        if not state.active:
            return []
        return [*sorted(state.superseded), state.record_id]
    return sorted(state.superseded ^ _replaced(conn, state.record_id))


def settle(
    conn: sqlite3.Connection,
    pending: Mapping[str, Named],
    *,
    now: datetime | None = None,
) -> tuple[
    list[tuple[dict[str, str], str | None]], list[tuple[dict[str, str], str | None]]
]:
    """The ``returned`` rows a transaction's record writes leave due, read
    as the transaction leaves the store: for each named record with the
    record whose change named it and the session, a mark to put when it
    is active, no active record supersedes it for every session that is
    shown it (`_replaced_for_all`) and it has none, and its
    mark to delete when it is no longer active or one does so
    again (a later return marks it again), the deletion
    saying which (``dropped``: ``removed`` or ``superseded``; a release by
    a read against the rules says none, `Store.release_returned`). A record
    that was in force and is now superseded in one project is not marked:
    it came back nowhere. So a mark is only ever on an active record in force
    somewhere. A store whose file lacks the table
    (one step 2 could not write) gets none."""
    if not pending or not _has_table(conn):
        return [], []
    now = now or datetime.now(timezone.utc)
    puts: list[tuple[dict[str, str], str | None]] = []
    deletes: list[tuple[dict[str, str], str | None]] = []
    for record_id, (via, session, updated) in sorted(pending.items()):
        marked = _marked(conn, record_id)
        active = _is_active(conn, record_id)
        if not active or _replaced_for_all(conn, record_id):
            if marked:
                dropped = "superseded" if active else "removed"
                deletes.append(({"record_id": record_id, "dropped": dropped}, session))
        elif not marked and (via == record_id or record_id not in _targets(conn, via)):
            stamp = _latest(updated, _after(_last_word(conn, record_id), now))
            puts.append(
                (
                    {
                        "record_id": record_id,
                        "via": via,
                        "returned": isoformat_utc(stamp),
                    },
                    session,
                )
            )
    return puts, deletes


def _after(known: object, now: datetime) -> datetime:
    """`now`, or a moment after the time `known` where that is not before it."""
    try:
        said = datetime.fromisoformat(str(known))
        return said + timedelta(microseconds=1) if said >= now else now
    except (ValueError, TypeError, OverflowError):
        return now


def said_out(conn: sqlite3.Connection, record_id: str) -> bool:
    """Whether the last word on the record is that it is out of force."""
    row = _last_word_row(conn, record_id)
    return row is not None and row[0] == "returned_put"


def said_now(conn: sqlite3.Connection, record_id: str) -> datetime:
    """The time of what is said now of whether the record holds."""
    return _after(_last_word(conn, record_id), datetime.now(timezone.utc))


def _latest(updated: str | None, now: datetime) -> datetime:
    """`now`, or `updated` where that is later."""
    try:
        return max(now, datetime.fromisoformat(str(updated)))
    except (ValueError, TypeError):
        return now


def _last_word_row(conn: sqlite3.Connection, record_id: str) -> Any:
    return conn.execute(
        "SELECT kind, ts, payload FROM log "
        "WHERE kind IN ('returned_put', 'returned_delete') AND instr(payload, ?) "
        "AND coalesce(json_extract(payload, '$.returned.record_id'), "
        "json_extract(payload, '$.record_id')) = ? "
        "AND json_extract(payload, '$.dropped') IS NULL "
        "ORDER BY seq DESC LIMIT 1",
        (record_id, record_id),
    ).fetchone()


def _last_word(conn: sqlite3.Connection, record_id: str) -> str | None:
    """When the log's last mark of the record was put, or released
    (``released``, and the row's own time where that says none); None where
    there is none. A mark that was dropped since, with the record or because
    it was replaced again, was the last word all the same."""
    row = _last_word_row(conn, record_id)
    if row is None:
        return None
    payload = json.loads(row[2])
    if row[0] == "returned_put":
        return str(payload["returned"].get("returned"))
    return str(payload.get("released", row[1]))


def release_row(conn: sqlite3.Connection, record_id: str) -> dict[str, str]:
    """The ``returned_delete`` row that releases the record's mark. It says
    when only where that is not the time of the row: the last word is from a
    clock that runs ahead."""
    now = datetime.now(timezone.utc)
    after = _after(_last_word(conn, record_id), now)
    row = {"record_id": record_id}
    return row if after == now else {**row, "released": isoformat_utc(after)}


def linking_sources(
    conn: sqlite3.Connection, record_id: str, link_type: str | None = None
) -> list[str]:
    """The active records, other than `record_id`, whose stored links (of
    `link_type`, when given) name it, oldest id first: the rows the restore
    puts back (`relink`)."""
    out: list[str] = []
    for row in conn.execute(
        "SELECT id, links_json FROM memories WHERE id != ? AND links_json LIKE ? "
        "ORDER BY id",
        (record_id, f'%"{record_id}"%'),
    ):
        try:
            links = json.loads(row[1] or "[]")
        except (TypeError, ValueError):
            continue
        if any(
            isinstance(link, Mapping)
            and link.get("target_id") == record_id
            and link_type in (None, link.get("type"))
            for link in links
        ):
            out.append(str(row[0]))
    return out


def replaced_by(store: Store, record_id: str) -> list[str]:
    """The active records whose stored links supersede `record_id`, active
    or removed: the index holds no row into a removed one. Without one that
    `record_id` replaced in turn, later (`store_slots.OVERTAKEN`)."""
    overtaken = store._conn.execute(
        f"SELECT l.source_id FROM memory_links l WHERE l.target_id = ? AND {OVERTAKEN}",
        (record_id,),
    )
    left = {str(row[0]) for row in overtaken}
    found = linking_sources(store._conn, record_id, _SUPERSEDES)
    return [source for source in found if source not in left]


def overtaken(store: Store, source_id: str, target_id: str) -> bool:
    """Whether `source_id` is the earlier of two active records that each say
    they replaced the other (`store_slots.OVERTAKEN`), and `target_id` holds."""
    row = store._conn.execute(
        "SELECT 1 FROM memory_links l "
        f"WHERE l.source_id = ? AND l.target_id = ? AND {OVERTAKEN}",
        (source_id, target_id),
    ).fetchone()
    return row is not None


def _words(conn: sqlite3.Connection, record_id: str) -> Iterator[dict[str, str] | None]:
    """What the log said of whether the record holds, the last first: the mark
    that put it out, or None where it was said to hold. Nothing from before the
    record was removed, nor that a mark went as another one replaces it."""
    rows = conn.execute(
        "SELECT kind, payload FROM log "
        "WHERE kind IN ('returned_put', 'returned_delete') AND instr(payload, ?) "
        "AND coalesce(json_extract(payload, '$.returned.record_id'), "
        "json_extract(payload, '$.record_id')) = ? ORDER BY seq DESC",
        (record_id, record_id),
    )
    for kind, payload in rows.fetchall():
        said = json.loads(payload)
        if kind == "returned_put":
            yield said["returned"]
        elif "dropped" not in said:
            yield None
        elif said["dropped"] != "superseded":
            return


def out_before(store: Store, record_id: str, undone: Collection[str]) -> str | None:
    """What had put the record out of force already before the records `undone`
    replaced it, by the last word that is not about one of those; None where
    it held. One of them that another active record replaced in turn was a step
    on the way to that one, and still keeps the record out."""
    for mark in _words(store._conn, record_id):
        if mark is None or mark["via"] == record_id:
            return None
        via = mark["via"]
        if via not in undone or set(replaced_by(store, via)) - {record_id}:
            return via
    return None


def link_past(
    store: Store, source_id: str, targets: Iterable[str], *, note: str = PAST_NOTE
) -> bool:
    """Give the active record `source_id` its own ``supersedes`` link to
    each of `targets` it has none to: they were replaced by a record it
    replaced, which is about to be removed. Nothing else in it changes, its
    ``updated`` included. Returns whether it was put. A record the log does
    not account for, or one a later build wrote, is left as it is, as
    `Store._put_relinked` leaves them; so is one with no room for the links
    (`LINK_CAP`)."""
    with store.batch():
        if not store.has_memory(source_id):
            return False
        source = store.load_one(source_id)
        linked = {link.target_id for link in source.links if link.type == _SUPERSEDES}
        added = [
            MemoryLink(type=LinkType.SUPERSEDES, target_id=i, note=note)
            for i in dict.fromkeys(targets)
            if i not in linked and i != source_id
        ]
        if (
            not added
            or len(source.links) + len(added) > LINK_CAP
            or store.provenance_for([source_id]).get(source_id) == UNACCOUNTED
            or _unknown_record_fields(store._conn, source_id)
        ):
            return False
        store.put_memory(source.model_copy(update={"links": [*source.links, *added]}))
    return True


def missing_links(conn: sqlite3.Connection) -> dict[str, str]:
    """The active records whose stored links name an active record the
    index holds no row for, each with the first such record by id: the
    rows an earlier build's restore did not put back (`linking_sources`).
    Reads every record's links once."""
    active = {str(row[0]) for row in conn.execute("SELECT id FROM memories")}
    indexed = {
        (str(r[0]), str(r[1]), str(r[2]), r[3])
        for r in conn.execute(
            "SELECT source_id, type, target_id, note FROM memory_links"
        )
    }
    out: dict[str, str] = {}
    for record_id, links_json in conn.execute(
        "SELECT id, links_json FROM memories WHERE links_json IS NOT NULL "
        "AND links_json != '[]' ORDER BY id"
    ):
        try:
            links = json.loads(links_json)
        except (TypeError, ValueError):
            continue
        lost = sorted(
            link["target_id"]
            for link in links
            if isinstance(link, Mapping)
            and link.get("target_id") in active
            and (record_id, link.get("type"), link["target_id"], link.get("note"))
            not in indexed
        )
        if lost:
            out[str(record_id)] = lost[0]
    return out


def returned_rows(
    store: Store, ids: Iterable[str] | None = None
) -> dict[str, dict[str, str]]:
    """The marks of `ids` (every mark when None), keyed by record id. A
    store whose file lacks the table (a read-only file step 2 could not
    write) holds none."""
    wanted = None if ids is None else list(dict.fromkeys(ids))
    if wanted is not None and not wanted:
        return {}
    conn = store._conn
    try:
        if wanted is None:
            rows = conn.execute("SELECT record_id, via, returned FROM returned")
            return {str(r[0]): {"via": str(r[1]), "returned": str(r[2])} for r in rows}
        out: dict[str, dict[str, str]] = {}
        for start in range(0, len(wanted), 500):
            batch = wanted[start : start + 500]
            marks_sql = ",".join("?" * len(batch))
            for r in conn.execute(
                "SELECT record_id, via, returned FROM returned "
                f"WHERE record_id IN ({marks_sql})",
                batch,
            ):
                out[str(r[0])] = {"via": str(r[1]), "returned": str(r[2])}
        return out
    except sqlite3.OperationalError as exc:
        if "no such table" not in str(exc):
            raise
        return {}


def backfill(store: Store, *, session: str | None = None) -> list[str]:
    """Mark the records an earlier build brought back into force, in one
    transaction, and clear meta's backfill key in it: every active record
    a ``memory_put`` row's ``supersedes`` link from another record named,
    or a ``tombstone_delete`` row restored, that no active record
    supersedes now and no mark holds. A record this build has marked
    before is left to this build (a backfill that failed at one open runs
    at the next, after writes). The index rows a restore left out are put
    back first (`missing_links`, `Store._put_relinked`). Returns the ids
    marked. Reads the log's record puts once."""
    named: set[str] = {
        str(row[0])
        for row in store._conn.execute(
            "SELECT json_extract(payload, '$.id') FROM log "
            "WHERE kind = 'tombstone_delete'"
        )
        if isinstance(row[0], str)
    }
    for (payload,) in store._conn.execute(
        "SELECT payload FROM log WHERE kind = 'memory_put'"
    ):
        try:
            record = json.loads(payload).get("memory") or {}
        except (TypeError, ValueError, AttributeError):
            continue
        source = record.get("id")
        for link in record.get("links") or ():
            if (
                isinstance(link, Mapping)
                and link.get("type") == _SUPERSEDES
                and isinstance(link.get("target_id"), str)
                and link["target_id"] != source
            ):
                named.add(link["target_id"])
    named -= {
        str(row[0])
        for row in store._conn.execute(
            "SELECT coalesce(json_extract(payload, '$.returned.record_id'), "
            "json_extract(payload, '$.record_id')) FROM log "
            "WHERE kind IN ('returned_put', 'returned_delete')"
        )
        if isinstance(row[0], str)
    }
    marked: list[str] = []
    with store._transaction() as tx:
        store._put_relinked(tx, missing_links(tx), session=session)
        stamp = isoformat_utc(datetime.now(timezone.utc))
        for record_id in sorted(named):
            if (
                _is_active(tx, record_id)
                and not _superseded(tx, record_id)
                and not _marked(tx, record_id)
            ):
                store._mutate(
                    tx,
                    "returned_put",
                    {
                        "returned": {
                            "record_id": record_id,
                            "via": record_id,
                            "returned": stamp,
                        }
                    },
                    session=session,
                )
                marked.append(record_id)
        tx.execute("DELETE FROM meta WHERE key = ?", (RETURNED_BACKFILL_KEY,))
    return marked


def ensure_backfilled(store: Store) -> list[str]:
    """The run-at-open hook: `backfill` once a step 2 left meta's key and
    the store's key is held; else nothing. A failed backfill is logged and
    leaves the key, so the next open runs it again. Returns the ids
    marked."""
    if not store.has_key:
        return []
    row = store._conn.execute(
        "SELECT value FROM meta WHERE key = ?", (RETURNED_BACKFILL_KEY,)
    ).fetchone()
    if row is None:
        return []
    try:
        marked = backfill(store)
    except (sqlite3.Error, OSError, ValueError) as exc:
        # The key stays, so the next open tries again; the store is
        # served meanwhile with the marks it has.
        log.warning(
            "returned: the backfill failed and will run at the next open: %s", exc
        )
        return []
    if marked:
        log.info(
            "returned: %d records an earlier build brought back into force "
            "marked to be read against the rules in force",
            len(marked),
        )
    return marked


def release_rewritten(store: Store) -> list[str]:
    """Once in a store: drop the marks of the records whose text was changed
    after they came back into force. An update that sends a marked record's
    text settles it (`handlers.uncovered.says_it_holds`). A release candidate
    before that rule kept the mark, which held nothing out there, so the
    first open here would take a value written and shown since out of every
    session, unasked. Returns the ids released. A store with no mark is left
    as it is, so a command that only reads writes nothing. A failure is logged and
    leaves the key, so the next open tries again."""
    if not store.has_key:
        return []
    row = store._conn.execute(
        "SELECT 1 FROM meta WHERE key = ?", (REWRITTEN_KEY,)
    ).fetchone()
    if row is not None or not returned_rows(store):
        return []
    released: list[str] = []
    try:
        with store._transaction() as tx:
            released = [i for i in _rewritten(store) if store.release_returned(i)]
            tx.execute(
                "INSERT OR IGNORE INTO meta(key, value) VALUES (?, '1')",
                (REWRITTEN_KEY,),
            )
    except (sqlite3.Error, OSError, ValueError) as exc:
        log.warning(
            "returned: reading the rewritten records failed and will run at the "
            "next open: %s",
            exc,
        )
        return []
    if released:
        log.info(
            "returned: %d records whose text was changed after they came back "
            "into force are in force again",
            len(released),
        )
    return released


def _rewritten(store: Store) -> list[str]:
    """The marked records whose text differs from the one they had when they
    were marked, by id."""
    marks = returned_rows(store)
    marked = {
        memory.id: memory.body
        for memory in store.get_many(list(marks))
        if isoformat_utc(memory.updated) > marks[memory.id]["returned"]
    }
    if not marked:
        return []
    bodies: dict[str, str] = {}
    then: dict[str, str] = {}
    for kind, payload in store._conn.execute(
        "SELECT kind, payload FROM log WHERE kind IN ('memory_put', 'returned_put') "
        "ORDER BY seq"
    ):
        try:
            fields = json.loads(payload)
            if kind == "memory_put":
                bodies[fields["memory"]["id"]] = fields["memory"]["body"]
            else:
                record_id = fields["returned"]["record_id"]
                then[record_id] = bodies[record_id]
        except (TypeError, ValueError, KeyError):
            continue
    return sorted(i for i, body in marked.items() if i in then and then[i] != body)
