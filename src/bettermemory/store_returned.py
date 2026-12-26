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

A memory that waits for the user (`outside_input`, `_counts`) replaces
nothing until it is confirmed: it takes no mark off, and its removal puts none.
One that a memory which waits for nobody replaced in turn was a step on the way
to that one, which replaces what the step does. The confirmation names what it
links, and the marks go then.

A memory, or what it replaces, can change where it is shown: its home, a merge
of its project, a ``projects:`` scope (`moved`). The transaction that does it
names the memories linked there, and what the last word says of each is true
again at its commit: a mark that went as another one replaced it is put again.

That a removed memory had replaced a record is the last word on it also while
others replace it, where no mark says it (`_left_by_removed`). A forget leaves
nothing to read that from, so it is said before (`handlers.uncovered.say_left`).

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
from collections.abc import Collection, Iterable, Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from typing import TYPE_CHECKING, Any, NamedTuple

from .models import LinkType, MemoryLink
from .outside_input import KINDS as LABEL_KINDS
from .outside_input import fold as labels_of
from .store_rows import _unknown_record_fields
from .store_schema import RETURNED_BACKFILL_KEY, UNACCOUNTED
from .store_slots import OVERTAKEN
from .time_utils import isoformat_utc

if TYPE_CHECKING:
    from .store import Store

log = logging.getLogger("bettermemory.store")

__all__ = [
    "CAPTURE_UNDONE",
    "RELINK_MARK",
    "ROLLED_BACK",
    "Before",
    "Named",
    "Word",
    "backfill",
    "before",
    "candidates",
    "confirming",
    "counting",
    "counts",
    "ensure_backfilled",
    "is_out_without",
    "link_past",
    "linked_by",
    "linking_sources",
    "missing_links",
    "moved",
    "out_before",
    "pass_on",
    "overtaken",
    "release_row",
    "replaced_by",
    "replaced_wherever",
    "release_rewritten",
    "returned_rows",
    "said_now",
    "said_out",
    "say_without",
    "settle",
    "steps_over",
    "waits",
    "was_undone",
    "words_of",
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

#: How the removal reason begins of what an undo took away: it says that the
#: memory should not have been written, not that what it replaced is outdated.
ROLLED_BACK = "rollback --by-actor: "
CAPTURE_UNDONE = "capture undo: batch "

_SUPERSEDES = LinkType.SUPERSEDES.value


class Word(NamedTuple):
    """What is said of whether a record holds: when, and the record whose
    change put it out of force, None where it holds."""

    said: str
    via: str | None

    def order(self) -> tuple[datetime, str]:
        """The later stands, and of two at one time the one that keeps it out."""
        return _time_of(self.said), self.via or ""


def _time_of(said: str) -> datetime:
    try:
        at = datetime.fromisoformat(said)
    except ValueError:
        at = datetime.min
    return at.replace(tzinfo=at.tzinfo or timezone.utc)


#: The payloads of rows about marks, each with its session.
_Rows = list[tuple[dict[str, str], "str | None"]]


class Kept(NamedTuple):
    """What kept a record out of force before it, or what replaces it, moved
    (`_standing_words`), and the removed ones that had replaced it wherever it was
    shown."""

    words: tuple[Word, ...] = ()
    over: frozenset[str] = frozenset()


class Named(NamedTuple):
    """What names a record for `settle`: the record whose change did, None
    where one of the two is shown elsewhere now, the session, the
    ``updated`` that one had before, and what kept the named one out of force
    before the two parted."""

    via: str | None
    session: str | None
    updated: str | None
    kept: Kept = Kept()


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
    """The records that `source_id` replaces wherever they are shown: those it
    links. None while it waits for the user. Not one that replaced it in turn,
    later (`store_slots.OVERTAKEN`), whatever becomes of the link."""
    return frozenset(
        record_id
        for record_id in _targets(conn, source_id)
        if source_id in _over(conn, record_id, record_id)
        and _counts(conn, source_id, record_id)
    )


def _stepped_over(conn: sqlite3.Connection, source_id: str) -> list[str]:
    """What `source_id` replaces through those that it links and that wait."""
    linked = _targets(conn, source_id)
    return [
        record_id
        for record_id in linked_by(conn, source_id)
        if record_id not in linked
        and _is_over(conn, source_id, record_id)
        and _counts(conn, source_id, record_id)
    ]


def linked_by(conn: sqlite3.Connection, source_id: str) -> list[str]:
    """What `source_id` links as replaced, and what those of them that wait for
    the user link, by themselves or through others."""
    ids = _through(conn, sorted(_targets(conn, source_id)))
    return [i for i in ids if i != source_id]


def _through(conn: sqlite3.Connection, ids: Iterable[str]) -> list[str]:
    out = dict.fromkeys(ids)
    left = list(out)
    while left:
        record_id = left.pop()
        if _waits(conn, record_id):
            more = sorted(_targets(conn, record_id) - out.keys())
            out.update(dict.fromkeys(more))
            left += more
    return list(out)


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
_EVERYWHERE_SQL = (
    "(s.project IS NULL OR t.project IS NULL "
    "OR CASE s.project WHEN 'global' "
    "THEN {newer}.scopes_json NOT LIKE '%\"projects:%' "
    "ELSE " + _CANONICAL_SQL.format(home="s") + " = "
    "" + _CANONICAL_SQL.format(home="t") + " END)"
)
_OVER_SQL = (
    "SELECT DISTINCT l.source_id FROM memory_links l "
    "JOIN memories m ON m.id = l.source_id "
    "LEFT JOIN homes s ON s.record_id = l.source_id "
    "LEFT JOIN homes t ON t.record_id = ? "
    "WHERE l.type = ? AND l.target_id = ? AND l.source_id != l.target_id "
    "AND " + _EVERYWHERE_SQL.format(newer="m") + f" AND NOT {OVERTAKEN} "
    "ORDER BY l.source_id"
)


def _over(conn: sqlite3.Connection, step: str, record_id: str) -> list[str]:
    """The active records that link `step`, the record or one that replaces it,
    as replaced, and that every session is shown which is shown the record. One
    of a single project takes a rule of every project
    out of force there alone, so it neither lets go of the mark that holds
    the rule in the others nor keeps one from being put. Of a record with no
    home nothing is known, and it counts as before. The earlier of two that
    replaced each other replaces nothing (`store_slots.OVERTAKEN`)."""
    rows = conn.execute(_OVER_SQL, (record_id, _SUPERSEDES, step))
    return [str(row[0]) for row in rows.fetchall()]


def _counts(
    conn: sqlite3.Connection, by: str, record_id: str, past: Collection[str] = ()
) -> bool:
    """Whether `by`, which links the record, replaces it: it waits for nobody, or
    is a step on the way to one that does not. `past` are those asked about."""
    if not _waits(conn, by):
        return True
    past = {*past, by, record_id}
    above = (i for i in _over(conn, by, record_id) if i not in past)
    return any(_counts(conn, i, record_id, past) for i in above)


def _is_over(conn: sqlite3.Connection, by: str, record_id: str) -> bool:
    """Whether `by` links the record, itself or through others that wait."""
    seen: set[str] = set()
    left = [record_id]
    while left:
        found = _over(conn, left.pop(), record_id)
        if by in found:
            return True
        left += [i for i in found if i not in seen and _waits(conn, i)]
        seen.update(found)
    return False


def _replaced_for_all(conn: sqlite3.Connection, record_id: str) -> bool:
    """Whether another active record supersedes `record_id` for every session
    that is shown it."""
    return any(_counts(conn, i, record_id) for i in _over(conn, record_id, record_id))


def _waits(conn: sqlite3.Connection, record_id: str) -> bool:
    """Whether a session that had read outside content wrote the record and the
    user has not confirmed it (`outside_input.Label.born`)."""
    kinds = ",".join("?" * len(LABEL_KINDS))
    rows = conn.execute(
        f"SELECT kind, payload FROM log WHERE kind IN ({kinds}) "
        "AND instr(payload, ?) ORDER BY seq",
        (*LABEL_KINDS, record_id),
    )
    said = ({**json.loads(payload), "kind": kind} for kind, payload in rows)
    label = labels_of(said, [record_id]).get(record_id)
    return label is not None and label.born


def _marked(conn: sqlite3.Connection, record_id: str) -> bool:
    row = conn.execute(
        "SELECT 1 FROM returned WHERE record_id = ?", (record_id,)
    ).fetchone()
    return row is not None


def _mark_via(conn: sqlite3.Connection, record_id: str) -> str | None:
    """What put the record out of force, by its mark. A store without the table
    has none."""
    try:
        row = conn.execute(
            "SELECT via FROM returned WHERE record_id = ?", (record_id,)
        ).fetchone()
    except sqlite3.OperationalError:
        if _has_table(conn):
            raise
        return None
    return None if row is None else str(row[0])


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
    superseded = _replaced(conn, record_id) if active else frozenset()
    if kind == "memory_delete":
        superseded |= frozenset(_stepped_over(conn, record_id))
    return Before(
        record_id=record_id,
        active=active,
        superseded=superseded,
        updated=_updated(conn, record_id),
    )


#: The records linked as replaced between one of a project and one of another,
#: of which one is moved by a change of what the project ? is merged into.
_PARTED_SQL = (
    "WITH RECURSIVE part(id) AS (SELECT ? UNION SELECT p.id FROM projects p "
    "JOIN part ON p.merged_into = part.id) "
    "SELECT l.target_id FROM (SELECT source_id, target_id FROM memory_links "
    "WHERE type = 'supersedes' UNION SELECT gone.id, "
    "json_extract(own.value, '$.target_id') FROM tombstones gone, "
    "json_each(gone.links_json) own WHERE json_valid(gone.links_json) "
    "AND json_extract(own.value, '$.type') = 'supersedes') l "
    "JOIN memories m ON m.id = l.target_id "
    "JOIN homes s ON s.record_id = l.source_id "
    "JOIN homes t ON t.record_id = l.target_id WHERE s.project != 'global' "
    "AND (s.project IN (SELECT id FROM part)) != (t.project IN (SELECT id FROM part)) "
    "GROUP BY l.target_id ORDER BY l.target_id"
)


def moved(
    conn: sqlite3.Connection, kind: str, payload: Mapping[str, Any]
) -> dict[str, Kept]:
    """Before a row is applied that changes where a memory is shown, its home,
    its ``projects:`` scopes or what its project is merged into: the records
    whose replacement may not be shown wherever they are any more, or may be
    now, each with what keeps it out of force. Those that the memory replaces, or did
    before it was removed, and itself where another one replaces it, or those of
    the pairs that the merge, or its undoing, joins or parts. And those that one
    put out of force which comes back where they are not shown."""
    found = {i: _kept(conn, i) for i in _moved(conn, kind, payload)}
    if kind == "memory_put":
        # What a restore takes back.
        gone = payload["memory"].get("id")
        if not _is_active(conn, gone):
            for i, (words, over) in found.items():
                found[i] = Kept(tuple(w for w in words if w.via != gone), over)
    return found


def waits(store: Store, record_id: str) -> bool:
    """`_waits`: whether the record waits for the user."""
    return _waits(store._conn, record_id)


def steps_over(store: Store, record_id: str) -> list[str]:
    """`_stepped_over`: what the record replaces, and does not link."""
    return _stepped_over(store._conn, record_id)


def confirming(conn: sqlite3.Connection, record_id: str) -> dict[str, Kept]:
    """Before the user confirms a memory that waits: what it replaces from then
    on, as `moved` names it."""
    return {i: _kept(conn, i) for i in linked_by(conn, record_id)}


def _kept(conn: sqlite3.Connection, record_id: str) -> Kept:
    over = frozenset(gone.id for gone in _removed_over(conn, record_id))
    return Kept(_held_out(conn, record_id), over)


def _held_out(conn: sqlite3.Connection, record_id: str) -> tuple[Word, ...]:
    """What keeps the record out of force once what replaces it does not.
    Nothing for one that nothing replaces, and that has no mark: it holds,
    whatever a build said that knew of no marks."""
    if _mark_via(conn, record_id) is None and not _replaced_for_all(conn, record_id):
        return ()
    return _standing_words(conn, record_id)


def _is_kept(conn: sqlite3.Connection, record_id: str) -> bool:
    """Whether a ``projects:`` scope keeps the active record to some projects."""
    row = conn.execute(
        "SELECT 1 FROM memories WHERE id = ? AND scopes_json LIKE '%\"projects:%'",
        (record_id,),
    ).fetchone()
    return row is not None


def _moved(
    conn: sqlite3.Connection, kind: str, payload: Mapping[str, Any]
) -> Collection[str]:
    if kind == "home_put":
        home = payload["home"]
        record_id = home.get("record_id")
        was = conn.execute(
            "SELECT project FROM homes WHERE record_id = ?", (record_id,)
        ).fetchone()
        if was is None or was[0] == home["project"]:
            return ()
        if not _is_active(conn, record_id):
            links = _links_of_removed(conn, record_id)
            return [i for i in links if _is_active(conn, i)]
        itself = [record_id]
        if not _superseded(conn, record_id):
            itself = itself if _removed_over(conn, record_id, anywhere=True) else []
        return itself + linked_by(conn, record_id)
    if kind == "memory_put":
        memory = payload["memory"]
        linked = _targets(conn, str(memory.get("id")))
        sent = memory.get("links") or ()
        now = {str(i["target_id"]) for i in sent if i["type"] == _SUPERSEDES}
        if not linked and not now:
            return ()
        # What waits says nothing of what it links, and what replaces it does.
        both = sorted(linked | now)
        steps = [i for i in _through(conn, both) if i not in both]
        if not _is_active(conn, memory["id"]):
            return steps + [i for i in both if _mark_via(conn, i) == memory["id"]]
        if _is_kept(conn, memory["id"]) == any(
            str(scope).lower().startswith("projects:")
            for scope in memory.get("scopes") or ()
        ):
            return steps
        return steps + sorted(linked & now)
    if kind == "project_put":
        project = payload["project"]
        was = conn.execute(
            "SELECT merged_into FROM projects WHERE id = ?", (project.get("id"),)
        ).fetchone()
        if was is not None and was[0] != project.get("merged_into"):
            rows = conn.execute(_PARTED_SQL, (project["id"],))
            return [str(row[0]) for row in rows]
    return ()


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


def name(
    conn: sqlite3.Connection, pending: dict[str, Named], record_id: str, named: Named
) -> None:
    """Name `record_id` for `settle`. The first record that let go of it stands,
    then that one of the two moved, and last one that replaces it now."""

    def weight(by: Named) -> int:
        if by.via is None:
            return 1
        is_linked = by.via != record_id and record_id in _targets(conn, by.via)
        return 0 if is_linked else 2

    first = pending.get(record_id)
    if first is None or weight(named) > weight(first):
        pending[record_id] = named


def settle(
    conn: sqlite3.Connection,
    pending: Mapping[str, Named],
    *,
    now: datetime | None = None,
) -> tuple[_Rows, _Rows, _Rows]:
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
    somewhere. One that was out of force before what replaces it no more did is
    so again, by the words that said it (`_after_move`), and one that held does
    still: that is the first of the three, to be written before the marks. A
    store whose file lacks the table (one step 2 could not write) gets none."""
    if not pending or not _has_table(conn):
        return [], [], []
    now = now or datetime.now(timezone.utc)
    holds: _Rows = []
    puts: _Rows = []
    deletes: _Rows = []
    for record_id, (via, session, updated, before) in sorted(pending.items()):
        marked = _marked(conn, record_id)
        active = _is_active(conn, record_id)
        replaced = active and _replaced_for_all(conn, record_id)
        if via is None and active:
            held, marks = _after_move(conn, record_id, before, replaced, now)
            holds += [(row, session) for row in held]
            puts += [(row, session) for row in marks]
            marked = marked or bool(marks)
        if marked and (replaced or not active):
            dropped = "superseded" if active else "removed"
            deletes.append(({"record_id": record_id, "dropped": dropped}, session))
        elif marked or not active or via is None:
            continue
        elif replaced and not _went_past(conn, via, record_id):
            continue
        elif via == record_id or record_id not in _targets(conn, via):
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
            if replaced:
                gone = {"record_id": record_id, "dropped": "superseded"}
                deletes.append((gone, session))
    return holds, puts, deletes


def _went_past(conn: sqlite3.Connection, via: str, record_id: str) -> bool:
    """Whether `via` was removed and had replaced the record by a step that
    waits: its tombstone does not name the record, so it has to be said."""
    row = conn.execute(
        "SELECT removed_reason FROM tombstones WHERE id = ?", (via,)
    ).fetchone()
    return (
        row is not None
        and not was_undone(str(row[0]))
        and record_id not in _links_of_removed(conn, via)
        and record_id != via
        and not _waits(conn, via)
    )


def _after_move(
    conn: sqlite3.Connection,
    record_id: str,
    kept: Kept,
    replaced: bool,
    now: datetime,
) -> tuple[list[dict[str, str]], list[dict[str, str]]]:
    """What is to be said of a record that was moved, or what replaces it was:
    that it holds, and then each mark. What removed records say goes by where the
    two are shown now, so what they said before is written down, and what they
    did not say is taken back."""
    before, over = kept
    if any(gone.id not in over for gone in _removed_over(conn, record_id)):
        return _said_anew(conn, record_id, before, now)
    after = {word.via for word in _standing_words(conn, record_id)}
    again = [word for word in before if word.via not in after]
    out = not replaced and _mark_via(conn, record_id) not in after
    if before and before[-1] not in again and (again or out):
        again.append(before[-1])
    return [], _marks_of(record_id, again, _last(conn, record_id))


def _said_anew(
    conn: sqlite3.Connection, record_id: str, words: Sequence[Word], now: datetime
) -> tuple[list[dict[str, str]], list[dict[str, str]]]:
    """The rows that leave of all that was said of the record `words` alone:
    that it holds, and then a mark for each."""
    row = release_row(conn, record_id, now)
    if not words:
        return [row], []
    last = Word(row.get("released", isoformat_utc(now)), None)
    # The marks come after it.
    held = {**row, "released": last.said}
    return [held], _marks_of(record_id, words, last)


def _marks_of(
    record_id: str, words: Iterable[Word], last: Word | None
) -> list[dict[str, str]]:
    """The marks that `words` speak of, each later than the one before, and than
    the word `last`."""
    marks = []
    for word in words:
        marks.append(_mark_of(record_id, word, last))
        last = Word(marks[-1]["returned"], word.via)
    return marks


def _after(known: object, now: datetime) -> datetime:
    """`now`, or a moment after the time `known` where that is not before it."""
    try:
        said = datetime.fromisoformat(str(known))
        return said + timedelta(microseconds=1) if said >= now else now
    except (ValueError, TypeError, OverflowError):
        return now


def said_out(conn: sqlite3.Connection, record_id: str) -> bool:
    """Whether the last word on the record is that it is out of force."""
    word = _last(conn, record_id)
    return word is not None and word.via is not None


def said_now(conn: sqlite3.Connection, record_id: str) -> datetime:
    """The time of what is said now of whether the record holds."""
    return _after(_last_word(conn, record_id), datetime.now(timezone.utc))


def _latest(updated: str | None, now: datetime) -> datetime:
    """`now`, or `updated` where that is later."""
    try:
        return max(now, datetime.fromisoformat(str(updated)))
    except (ValueError, TypeError):
        return now


def _last(conn: sqlite3.Connection, record_id: str) -> Word | None:
    """The last word on the record of all: the log's, or that one which was
    removed since had replaced it."""
    row = conn.execute(
        "SELECT kind, ts, payload FROM log "
        "WHERE kind IN ('returned_put', 'returned_delete') AND instr(payload, ?) "
        "AND coalesce(json_extract(payload, '$.returned.record_id'), "
        "json_extract(payload, '$.record_id')) = ? "
        "AND json_extract(payload, '$.dropped') IS NULL "
        "ORDER BY seq DESC LIMIT 1",
        (record_id, record_id),
    ).fetchone()
    words = _left_by_removed(conn, record_id)
    words += [] if row is None else [_said(*row)]
    return max(words, key=Word.order, default=None)


def _left_by_removed(conn: sqlite3.Connection, record_id: str) -> list[Word]:
    """What the removed records say that had replaced this one wherever it is
    shown (the native ``out_of_force::left_by_removed``). Nothing says one that
    was undone, or removed while it waited for the user."""
    return [
        Word(isoformat_utc(_time_of(gone.removed)), gone.id)
        for gone in _removed_over(conn, record_id)
        if not was_undone(gone.reason) and not _waits(conn, gone.id)
    ]


def _logged(conn: sqlite3.Connection, record_id: str) -> list[Word]:
    """What the log says of whether the record holds, the last first. Nothing
    from before the record was removed itself, if it is active, nor that a mark
    went as another one replaces it, nor what the restore of the one that a word
    is about took back."""
    is_active = _is_active(conn, record_id)
    rows = conn.execute(
        "SELECT kind, ts, payload, seq FROM log "
        "WHERE kind IN ('returned_put', 'returned_delete') AND instr(payload, ?) "
        "AND coalesce(json_extract(payload, '$.returned.record_id'), "
        "json_extract(payload, '$.record_id')) = ? ORDER BY seq DESC",
        (record_id, record_id),
    )
    words = []
    restored: dict[str, int] = {}
    for kind, ts, payload, seq in rows.fetchall():
        dropped = json.loads(payload).get("dropped")
        if dropped is None:
            word = _said(kind, ts, payload)
            if word.via is not None and word.via not in restored:
                restored[word.via] = _restored_at(conn, word.via)
            if word.via is None or word.via == record_id or seq > restored[word.via]:
                words.append(word)
        elif dropped != "superseded" and is_active:
            break
    return words


def _restored_at(conn: sqlite3.Connection, record_id: str) -> int:
    """The row of the log that last took the tombstone of the record away to put
    it back; 0 for one that was never restored."""
    row = conn.execute(
        "SELECT max(gone.seq) FROM log gone WHERE gone.kind = 'tombstone_delete' "
        "AND json_extract(gone.payload, '$.id') = ?1 AND EXISTS "
        "(SELECT 1 FROM log put WHERE put.kind = 'memory_put' AND put.seq > gone.seq "
        "AND instr(put.payload, ?1) "
        "AND json_extract(put.payload, '$.memory.id') = ?1)",
        (record_id,),
    ).fetchone()
    return int(row[0] or 0)


def _links_of_removed(conn: sqlite3.Connection, gone: str) -> list[str]:
    """What the removed record `gone` had linked as replaced."""
    row = conn.execute(
        "SELECT links_json FROM tombstones WHERE id = ?", (gone,)
    ).fetchone()
    links = json.loads(row[0] or "[]") if row is not None else []
    return list(
        dict.fromkeys(i["target_id"] for i in links if i.get("type") == _SUPERSEDES)
    )


def words_of(conn: sqlite3.Connection, gone: str) -> list[dict[str, str]]:
    """The marks that the tombstone of `gone` stands for: of each active record
    that is out of force or that others replace, and that was not said to hold
    since. Another removed one may keep it out as well, but can be restored."""
    out = []
    for record_id in _links_of_removed(conn, gone):
        if not _is_active(conn, record_id):
            continue
        logged = _logged(conn, record_id)
        for word in _held_out(conn, record_id):
            if word.via == gone and word not in logged:
                out.append(_mark_of(record_id, word, _last(conn, record_id)))
    return out


def _said(kind: str, ts: str, payload: str) -> Word:
    said = json.loads(payload)
    if kind == "returned_put":
        mark = said["returned"]
        return Word(str(mark.get("returned")), str(mark["via"]))
    return Word(str(said.get("released", ts)), None)


class _Gone(NamedTuple):
    """A removed record that can be restored."""

    id: str
    removed: str
    reason: str
    scopes: tuple[str, ...]


#: The removed records that link one as replaced. Not one that it replaced in
#: turn, later.
_REMOVED_SQL = (
    "SELECT gone.id, gone.removed, gone.removed_reason, gone.scopes_json "
    "FROM tombstones gone "
    "LEFT JOIN homes s ON s.record_id = gone.id "
    "LEFT JOIN homes t ON t.record_id = ?1 WHERE gone.id != ?1 "
    "AND instr(gone.links_json, ?1) AND json_valid(gone.links_json) "
    "AND EXISTS (SELECT 1 FROM json_each(gone.links_json) l "
    "WHERE json_extract(l.value, '$.type') = 'supersedes' "
    "AND json_extract(l.value, '$.target_id') = ?1) "
    "AND NOT EXISTS (SELECT 1 FROM memories own, json_each(own.links_json) l "
    "WHERE own.id = ?1 AND (gone.updated, gone.id) < (own.updated, own.id) "
    "AND json_extract(l.value, '$.type') = 'supersedes' "
    "AND json_extract(l.value, '$.target_id') = gone.id) AND "
)


def _removed_over(
    conn: sqlite3.Connection, record_id: str, *, anywhere: bool = False
) -> list[_Gone]:
    """The removed records that had replaced this one wherever it is shown, or
    `anywhere`, as the native ``out_of_force::left_by_removed`` reads them."""
    where = "1" if anywhere else _EVERYWHERE_SQL.format(newer="gone")
    rows = conn.execute(_REMOVED_SQL + where, (record_id,))
    return [
        _Gone(str(r[0]), str(r[1]), str(r[2]), tuple(json.loads(r[3] or "[]")))
        for r in rows.fetchall()
    ]


def was_undone(reason: str) -> bool:
    """Whether an undo removed a memory, by the reason of its removal."""
    return reason.startswith((ROLLED_BACK, CAPTURE_UNDONE))


def _standing_words(conn: sqlite3.Connection, record_id: str) -> tuple[Word, ...]:
    """The words that put the record out of force where nothing replaces it, of
    the log and the removed records, the last one of each record last; none
    where it holds. Nothing from before it was restored itself, nor one about a
    memory that is active and replaces it: its removal was taken back."""
    words = [*_logged(conn, record_id), *_left_by_removed(conn, record_id)]
    out: dict[str, Word] = {}
    for word in sorted(words, key=Word.order, reverse=True):
        if word.via is None:
            break
        if word.via == record_id:
            out[word.via] = word
            break
        if record_id not in _targets(conn, word.via):
            out.setdefault(word.via, word)
    return tuple(out.values())[::-1]


def _mark_of(record_id: str, word: Word, last: Word | None) -> dict[str, str]:
    """The mark that `word` speaks of. Said again after the word `last`, which is
    later, it is a moment after that."""
    said = word.said
    if last is not None and last.order() > word.order():
        said = isoformat_utc(_after(last.said, _time_of(last.said)))
    return {"record_id": record_id, "via": str(word.via), "returned": said}


def is_out_without(store: Store, ids: Iterable[str]) -> set[str]:
    """Those of `ids` that would be marked if what replaces them were shown
    elsewhere (`moved`)."""
    return {i for i in ids if _standing_words(store._conn, i)}


def _last_word(conn: sqlite3.Connection, record_id: str) -> str | None:
    """When the last word on the record was said (`_last`); None where there is
    none. A mark that was dropped since, with the record or because
    it was replaced again, was the last word all the same."""
    word = _last(conn, record_id)
    return None if word is None else word.said


def release_row(
    conn: sqlite3.Connection, record_id: str, now: datetime | None = None
) -> dict[str, str]:
    """The ``returned_delete`` row that releases the record's mark. It says
    when only where that is not the time of the row: the last word is from a
    clock that runs ahead."""
    now = now or datetime.now(timezone.utc)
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


def counting(store: Store, record_id: str) -> list[str]:
    """Those of `replaced_by` that wait for nobody, or are a step on the way to
    one that does not."""
    return [i for i in replaced_by(store, record_id) if counts(store, i, record_id)]


def counts(store: Store, by: str, record_id: str) -> bool:
    """`_counts`: whether the link of `by` over the record says anything yet."""
    return _counts(store._conn, by, record_id)


def replaced_wherever(store: Store, record_id: str) -> bool:
    """`_replaced_for_all`: another active record replaces it wherever it is."""
    return _replaced_for_all(store._conn, record_id)


def overtaken(store: Store, source_id: str, target_id: str) -> bool:
    """Whether `source_id` is the earlier of two active records that each say
    they replaced the other (`store_slots.OVERTAKEN`), and `target_id` holds."""
    row = store._conn.execute(
        "SELECT 1 FROM memory_links l "
        f"WHERE l.source_id = ? AND l.target_id = ? AND {OVERTAKEN}",
        (source_id, target_id),
    ).fetchone()
    return row is not None


def _words(store: Store, record_id: str) -> list[Word]:
    """What was said of whether the record holds, the last first: by the log
    (`_logged`), and by each removed one that had replaced it, wherever that was
    shown. Undone ones are among them."""
    conn = store._conn
    removed = _removed_over(conn, record_id, anywhere=True)
    newer = {gone.id: gone.scopes for gone in removed}
    covering = _covering(store, record_id, newer) if newer else ()
    words = [
        Word(isoformat_utc(_time_of(i.removed)), i.id)
        for i in removed
        if i.id in covering
    ]
    return sorted([*_logged(conn, record_id), *words], key=Word.order, reverse=True)


def pass_on(store: Store, undone: Iterable[str]) -> None:
    """Link each active memory that replaced one of `undone` in turn to what that
    one had replaced (`link_past`): it stands in its place, wherever it is shown,
    and once it is confirmed, if it waits."""
    for gone in undone:
        targets = _links_of_removed(store._conn, gone)
        heads = replaced_by(store, gone) if targets else []
        if not heads:
            continue
        scopes = store.get_tombstone(gone).scopes
        covered = {i for i in targets if _covering(store, i, {gone: scopes})}
        homes = {
            str(row["record_id"]): row["project"]
            for row in store.membership_rows(
                "homes", column_in=("record_id", [gone, *heads])
            )
        }
        for head in heads:
            beside = homes.get(head) == homes.get(gone)
            link_past(store, head, [i for i in targets if beside or i in covered])


def _covering(
    store: Store, record_id: str, newer: Mapping[str, Sequence[str]]
) -> list[str]:
    """Those of `newer`, each with the scopes of a removed one, that are shown
    wherever the record is (`admission.covers`). Of one with no home nothing is
    known, and it counts."""
    from .admission import Admission, covers
    from .membership import SEARCH_AUTO_SCOPE, Membership

    # Its homes are read, with merges followed; no machine is asked for.
    model = Membership(store, "")
    homes = model.homes([record_id, *newer])
    admission = Admission(SEARCH_AUTO_SCOPE, None, model)
    here = homes.get(record_id)

    def is_covering(by: str) -> bool:
        home = homes.get(by)
        if home is None or here is None:
            return True
        if newer[by]:
            home = admission.row_home(newer[by], home.project)
        return covers(admission, home, here)

    return [by for by in newer if is_covering(by)]


def out_before(
    store: Store,
    record_id: str,
    undone: Collection[str],
    past: Collection[str] = (),
    until: Word | None = None,
) -> str | None:
    """What had put the record out of force already before the records `undone`
    replaced it, by what the history says; None where it held.

    Neither one that was removed while it waited for the user counts, nor an
    undone one, now or earlier. But where another memory replaced that one in turn,
    and was removed before it, it was a step on the way there, and still keeps the
    record out. One that was active then has a link of its own (`pass_on`), and
    speaks for itself. `past` are the records asked about on the way here, and
    `until` is the removal of the last one: what was said later is no part of it."""
    conn = store._conn
    past = {*past, record_id}
    for word in _words(store, record_id):
        via = word.via
        if until is not None and word.order() > until.order():
            continue
        if via is None or via == record_id:
            return None
        if _is_active(conn, via):
            if via in undone or record_id in _targets(conn, via):
                continue
            return None
        if _waits(conn, via):
            continue
        if via not in undone and not _is_undone(conn, via):
            return via
        if via not in past and out_before(store, via, undone, past, word) is not None:
            return via
    return None


def say_without(
    store: Store, record_id: str, undone: Collection[str], out: str | None
) -> None:
    """Take back what was said of the active record by the records `undone`, and
    by those undone before, but where one was a step to another (`out_before`).
    `out` is what keeps the record out of force without them."""
    with store.batch():
        conn = store._conn
        now = datetime.now(timezone.utc)
        said = _standing_words(conn, record_id)
        words = [
            word
            for word in said
            if word.via == record_id
            or (
                out is not None
                and word.via is not None
                and (
                    (word.via not in undone and not _is_undone(conn, word.via))
                    or out_before(store, word.via, undone, {record_id}, word)
                )
            )
        ]
        if out is not None and all(word.via != out for word in words):
            words.append(Word(isoformat_utc(now), out))
        replaced = _replaced_for_all(conn, record_id)
        if words == list(said) and (replaced or _marked(conn, record_id)):
            return
        held, marks = _said_anew(conn, record_id, words, now)
        for row in held:
            store._mutate(conn, "returned_delete", row, session=None)
        for mark in marks:
            store._mutate(conn, "returned_put", {"returned": mark}, session=None)
        if replaced:
            store.drop_returned(record_id)


def _is_undone(conn: sqlite3.Connection, record_id: str) -> bool:
    row = conn.execute(
        "SELECT removed_reason FROM tombstones WHERE id = ?", (record_id,)
    ).fetchone()
    return row is not None and was_undone(str(row[0]))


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
