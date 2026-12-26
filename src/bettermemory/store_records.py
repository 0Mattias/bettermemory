"""The `Store` methods that write and read records, answers and tombstones.

The put and its standing answer (`put_memory`, `put_standing`), the reads
of active records (`get_memory`, `load_one`, `load_all`, `list_summaries`
...), tombstones and their restore, and the record surface the handlers
use (`write`, `update`, `mark_verified`, `record_corroboration`,
`rename_scope`, `prune_tombstones`). Each is a function of `self: Store`
that `Store` binds by name (`put_memory = _records.put_memory`), so a patch
of `Store.update` still reaches every `self.update(...)`. They write through
the store's transaction seam (`_transaction`, `_mutate`, `_in_chunks`). A
test that patches `utcnow` or `_row_to_memory` for them patches this module.
It lives apart from `store.py` to keep each module under the package's
2,000-line bound (ENG-96); it imports `store_schema` and `store_rows`, and
`store` only for type checking.
"""

from __future__ import annotations

import functools
import json
import math
import sqlite3
from collections.abc import Callable, Collection, Iterable, Iterator, Mapping, Sequence
from datetime import datetime, timedelta, timezone
from typing import TYPE_CHECKING, Any, overload

from pydantic import ValidationError

from .identity import Actor
from .log import canonical_payload, forgotten_at, is_forgotten
from .models import (
    Category,
    record_payload,
    PATH_TARGET_FIELDS,
    Confidence,
    Memory,
    MemoryLink,
    MemorySummary,
    Source,
    TombstonedMemory,
    TombstonedSummary,
    first_summary_line,
    generate_ulid,
    is_valid_ulid,
    utcnow,
)
from .origin import Origin, is_full_commit_sha
from .time_utils import isoformat_utc
from .store_schema import (
    LOCAL,
    UNACCOUNTED,
    _PROVENANCE_BATCH,
    _WRITABLE_PROVENANCE,
    ConcurrentUpdateError,
    ForgottenError,
    MemoryNotFoundError,
    MemoryRow,
    NotFoundError,
    NotTombstonedError,
    RecordHome,
    StandingAnswer,
    TombstoneRow,
    TombstonedError,
    UnknownFieldsError,
    _scopes_after_rename,
)
from .store_rows import (
    _dt_opt,
    _iso,
    _iso_opt,
    _load_json,
    _row_to_memory,
    _row_to_tombstone,
    _unknown_record_fields,
    body_sha256,
)
from . import store_returned as _returned
from .store_forget import FORGET_BATCH, Found, clear_residue, has_residue, look

if TYPE_CHECKING:
    from .store import Store


# The payload field a corroboration's ``memory_put`` row carries beside
# the record, naming the memory it corroborates
# (`Store.record_corroboration`). The fold reads only the record; the mark
# is what tells a corroboration from an edit in the log.
CORROBORATION_MARK = "corroboration"

#: The payload field of a put that an undo made (`rollback`): when the value of
#: the slot was written that it put back.
PUT_BACK_MARK = "put_back"

# How `Store.record_corroboration` asks whether a session already
# corroborated a memory: a ``memory_put`` row of that session whose payload
# names the memory under `CORROBORATION_MARK`, read through the
# ``log_corroborations`` index (`ADDITIVE_SCHEMA`). One text, so the test
# that reads its query plan reads the query the store runs.
CORROBORATION_CHECK_SQL = (
    "SELECT 1 FROM log WHERE kind = 'memory_put' AND session = ? "
    "AND instr(payload, ?) > 0 LIMIT 1"
)


# Read the optional extension from the signed row using log_by_mac. rc3
# compares all physical columns of a folded table, so new fields cannot
# be projected into its record tables even as nullable columns.
_MEMORY_SELECT = (
    "SELECT memories.*, (SELECT payload FROM log WHERE mac = memories.log_mac "
    "AND kind = 'memory_put' LIMIT 1) AS attestation_payload FROM memories"
)
_TOMBSTONE_SELECT = (
    "SELECT tombstones.*, (SELECT payload FROM log WHERE mac = tombstones.log_mac "
    "AND kind = 'tombstone_put' LIMIT 1) AS attestation_payload FROM tombstones"
)


# -- memories -----------------------------------------------------------


def put_memory(
    self: Store,
    memory: Memory,
    *,
    provenance: str | None = None,
    filename: str | None = None,
    session: str | None = None,
    home: RecordHome | None = None,
    standing: StandingAnswer | None = None,
    marks: Mapping[str, Any] | None = None,
) -> Memory:
    """Insert or replace the record. ``provenance`` None keeps the row's
    label (``local`` for a new row); ``filename`` None keeps the row's
    name. Both are resolved before the row is logged, so the log
    carries what the table holds. ``home`` (design 8.5) writes the
    record's ``homes`` row in the same transaction; None leaves the
    homes table as it is. ``standing`` (unit RS-F7 part 1) writes the
    record's ``standing`` row for this body in the same transaction;
    None leaves the row as it is, and a row naming another body is
    read as no answer (`standing.py`). ``marks`` are `_put_memory`'s.

    Refuses an id that holds a tombstone (TombstonedError): a removed
    record comes back only through `restore`, which takes the tombstone
    away in the same transaction, so no id is ever active and removed
    at once. Refuses an id the store was told to forget
    (ForgottenError): nothing brings that record back, whoever still
    holds a copy of it. The tombstone, the row's label and name and the write are
    read and written under one write lock (`_transaction`)."""
    if provenance is not None and provenance not in _WRITABLE_PROVENANCE:
        raise ValueError(
            f"provenance must be one of {sorted(_WRITABLE_PROVENANCE)}, got {provenance!r}"
        )
    standing_row = None if standing is None else self._standing_row(memory, standing)
    with self._transaction() as tx:
        self._put_memory(
            tx,
            memory,
            provenance=provenance,
            filename=filename,
            session=session,
            home=home,
            standing_row=standing_row,
            marks=marks,
        )
    return memory


def _put_memory(
    self: Store,
    tx: sqlite3.Connection,
    memory: Memory,
    *,
    provenance: str | None,
    filename: str | None,
    session: str | None,
    home: RecordHome | None = None,
    standing_row: Mapping[str, Any] | None = None,
    marks: Mapping[str, Any] | None = None,
) -> None:
    """`put_memory`'s write, inside the caller's transaction. `marks`
    are payload fields beside the record that say what kind of put
    this is (`CORROBORATION_MARK`); the fold reads only the record."""
    removed = tx.execute(
        "SELECT removed_reason FROM tombstones WHERE id = ?", (memory.id,)
    ).fetchone()
    if removed is not None:
        raise TombstonedError(
            f"memory {memory.id} was removed: {removed['removed_reason']}; "
            f"restore it to bring it back"
        )
    existing = tx.execute(
        "SELECT provenance, filename FROM memories WHERE id = ?", (memory.id,)
    ).fetchone()
    if existing is not None:
        provenance = provenance or str(existing["provenance"])
        filename = filename if filename is not None else existing["filename"]
    else:
        _refuse_forgotten(tx, memory.id)
    payload = {
        **(marks or {}),
        "memory": record_payload(memory),
        "provenance": provenance or LOCAL,
        "filename": filename,
    }
    home_row = self._home_row(memory.id, "memory", home)
    self._mutate(tx, "memory_put", payload, session=session)
    if home_row is not None:
        self._mutate(tx, "home_put", {"home": home_row}, session=session)
    if standing_row is not None:
        standing_row = _after_known(tx, standing_row)
        self._mutate(tx, "standing_put", {"standing": standing_row}, session=session)


def _refuse_forgotten(tx: sqlite3.Connection, record_id: str) -> None:
    """ForgottenError when the store was told to forget `record_id`. Asked
    inside the write's own transaction, for an id no table holds."""
    if is_forgotten(tx, record_id):
        raise ForgottenError(
            f"memory {record_id} was forgotten; a forgotten memory is not taken back"
        )


def _standing_row(memory: Memory, answer: StandingAnswer) -> dict[str, Any]:
    """The ``standing`` row an answer for `memory`'s body is written
    as, checked before anything is written."""
    probability = answer.probability
    if (
        isinstance(probability, bool)
        or not isinstance(probability, (int, float))
        or not math.isfinite(float(probability))
        or not 0.0 <= float(probability) <= 1.0
    ):
        raise ValueError("a standing answer is a probability from 0 to 1")
    if not answer.source or not answer.answered_by:
        raise ValueError("a standing answer names its source and who gave it")
    return {
        "record_id": memory.id,
        "probability": float(probability),
        "body_sha256": body_sha256(memory.body),
        "source": answer.source,
        "answered_by": answer.answered_by,
        "answered": isoformat_utc(datetime.now(timezone.utc)),
    }


def _after_known(tx: sqlite3.Connection, row: Mapping[str, Any]) -> dict[str, Any]:
    """The ``standing`` row `row`, given a moment after the answer that
    stands about the same text where that one is from a clock that runs
    ahead. Of two answers the later one stands on every device of the owner
    (the native build's ``store::beside``), and this one was given knowing
    the other. A store whose file lacks the table knows none."""
    try:
        known = tx.execute(
            "SELECT answered FROM standing WHERE record_id = ? AND body_sha256 = ?",
            (row["record_id"], row["body_sha256"]),
        ).fetchone()
    except sqlite3.OperationalError as exc:
        if "no such table" not in str(exc):
            raise
        known = None
    if known is None:
        return dict(row)
    try:
        ahead = datetime.fromisoformat(str(known[0]))
        if ahead > datetime.fromisoformat(row["answered"]):
            after = isoformat_utc(ahead + timedelta(microseconds=1))
            return {**row, "answered": after}
        return dict(row)
    except (ValueError, TypeError, OverflowError):
        return dict(row)


def put_standing(
    self: Store,
    record_id: str,
    answer: StandingAnswer,
    *,
    session: str | None = None,
) -> dict[str, Any]:
    """Write the standing answer for the active record's current body
    and return the row. Raises NotFoundError for a record that is not
    active. The body the answer names is read under the write lock, so
    it is the body the record has when the row lands."""
    with self._transaction() as tx:
        row = self._standing_row(self.get_memory(record_id), answer)
        row = _after_known(tx, row)
        self._mutate(tx, "standing_put", {"standing": row}, session=session)
    return row


@functools.lru_cache(maxsize=4096)
def _scopes_of(text: str | None) -> tuple[str, ...]:
    """The scopes a row's ``scopes_json`` spells. A store's thousands of
    records spell the same few lists again and again."""
    return tuple(_load_json(text, []))


def standing_rows(
    self: Store, ids: Collection[str] | None = None
) -> list[dict[str, Any]]:
    """Every active record (or those of `ids`) with what its standing
    is read from: id, category, ``updated``, scopes, the project its
    ``homes`` row names (None for none), its row's ``log_mac`` (None
    for a row written without one) and its ``standing`` row's
    probability and body sha (None for no row), newest ``updated``
    first. Bodies are not read: `standing.py` hashes one only when its
    row changed. A store whose file could not take the membership
    tables reads as having no home and no answer."""
    present = {
        str(r[0])
        for r in self._conn.execute(
            "SELECT name FROM sqlite_master WHERE type = 'table' "
            "AND name IN ('homes', 'standing')"
        )
    }
    home = "h.project" if "homes" in present else "NULL"
    answer = "s.probability, s.body_sha256" if "standing" in present else "NULL, NULL"
    joins = ""
    if "homes" in present:
        joins += " LEFT JOIN homes h ON h.record_id = m.id"
    if "standing" in present:
        joins += " LEFT JOIN standing s ON s.record_id = m.id"
    select = (
        f"SELECT m.id, m.category, m.updated, m.scopes_json, {home}, "
        f"m.log_mac, {answer} FROM memories m{joins}"
    )
    order = " ORDER BY m.updated DESC, m.id DESC"
    if ids is None:
        batches: list[tuple[str, list[str]]] = [(select + order, [])]
    else:
        wanted = list(dict.fromkeys(ids))
        batches = [
            (
                f"{select} WHERE m.id IN ({','.join('?' * len(chunk))}){order}",
                chunk,
            )
            for chunk in (
                wanted[start : start + _PROVENANCE_BATCH]
                for start in range(0, len(wanted), _PROVENANCE_BATCH)
            )
        ]
    out: list[dict[str, Any]] = [
        {
            "id": str(raw[0]),
            "category": None if raw[1] is None else str(raw[1]),
            "updated": str(raw[2]),
            "scopes": _scopes_of(raw[3]),
            "recorded": None if raw[4] is None else str(raw[4]),
            "log_mac": None if raw[5] is None else str(raw[5]),
            "probability": None if raw[6] is None else float(raw[6]),
            "body_sha256": None if raw[7] is None else str(raw[7]),
        }
        for sql, params in batches
        for raw in self._conn.execute(sql, params)
    ]
    if len(batches) > 1:
        out.sort(key=lambda row: (row["updated"], row["id"]), reverse=True)
    return out


def body_of(self: Store, record_id: str) -> str | None:
    """The active record's body, or None."""
    row = self._conn.execute(
        "SELECT body FROM memories WHERE id = ?", (record_id,)
    ).fetchone()
    return None if row is None else str(row[0])


def texts_of(
    self: Store, ids: Sequence[str]
) -> list[tuple[str, str | None, str | None, str]]:
    """The id, category, source and body of each active record of `ids`, in
    no order: what a reader of the words alone needs, without the record."""
    wanted = list(dict.fromkeys(ids))
    out: list[tuple[str, str | None, str | None, str]] = []
    for start in range(0, len(wanted), _PROVENANCE_BATCH):
        chunk = wanted[start : start + _PROVENANCE_BATCH]
        for row in self._conn.execute(
            "SELECT id, category, source, body FROM memories "
            f"WHERE id IN ({','.join('?' * len(chunk))})",
            chunk,
        ):
            category = None if row[1] is None else str(row[1])
            source = None if row[2] is None else str(row[2])
            out.append((str(row[0]), category, source, str(row[3])))
    return out


def ids_scoped(self: Store, prefix: str) -> list[str]:
    """The active records with a scope that starts with `prefix`, newest
    ``updated`` first."""
    quoted = json.dumps(prefix, ensure_ascii=False)[:-1]
    return [
        str(row[0])
        for row in self._conn.execute(
            "SELECT id, scopes_json FROM memories WHERE instr(scopes_json, ?) > 0 "
            "ORDER BY updated DESC, id DESC",
            (quoted,),
        )
        if any(str(scope).startswith(prefix) for scope in _load_json(row[1], []))
    ]


def get_memory(self: Store, memory_id: str) -> Memory:
    row = self._conn.execute(_MEMORY_SELECT + " WHERE id = ?", (memory_id,)).fetchone()
    if row is None:
        raise NotFoundError(memory_id)
    return _row_to_memory(row)


def has_memory(self: Store, memory_id: str) -> bool:
    return (
        self._conn.execute(
            "SELECT 1 FROM memories WHERE id = ?", (memory_id,)
        ).fetchone()
        is not None
    )


def get_many(self: Store, ids: Sequence[str]) -> list[Memory]:
    """The records found, in the order asked; unknown ids are skipped."""
    out: list[Memory] = []
    for memory_id in ids:
        row = self._conn.execute(
            _MEMORY_SELECT + " WHERE id = ?", (memory_id,)
        ).fetchone()
        if row is not None:
            out.append(_row_to_memory(row))
    return out


def light_many(
    self: Store, rowids: Sequence[int], *, seed_tokens: bool = False
) -> list[Memory]:
    """The memories at `rowids` (their row numbers in `memories`), in the
    order asked, as a ranking reads them: every field of the record row,
    in one statement per `_PROVENANCE_BATCH` rows, without the signed
    row's path targets and native origin (`_MEMORY_SELECT`'s second read
    per record, which only a returned hit needs: `load_many`). Unknown
    row numbers are skipped.

    With `seed_tokens` each record's token streams are taken from its
    row's index text (`search.seed_memory_tokens`), which the caller has
    checked this build's tokenizer spelled (`index_spelled_here`)."""
    from .search import seed_memory_tokens

    wanted = list(dict.fromkeys(int(r) for r in rowids))
    found: dict[int, Memory] = {}
    for start in range(0, len(wanted), _PROVENANCE_BATCH):
        chunk = wanted[start : start + _PROVENANCE_BATCH]
        for row in self._conn.execute(
            "SELECT memories.rowid AS rid, memories.*, NULL AS attestation_payload "
            f"FROM memories WHERE rowid IN ({','.join('?' * len(chunk))})",
            chunk,
        ):
            memory = _row_to_memory(row)
            if seed_tokens:
                seed_memory_tokens(memory, str(row["body_fts"]))
            found[int(row["rid"])] = memory
    return [found[r] for r in wanted if r in found]


def light_by_ids(
    self: Store, ids: Sequence[str], *, seed_tokens: bool = False
) -> list[Memory]:
    """`light_many` for records named by id: the active records among
    `ids`, in the order asked, without the signed row's fields."""
    from .search import seed_memory_tokens

    wanted = list(dict.fromkeys(ids))
    found: dict[str, Memory] = {}
    for start in range(0, len(wanted), _PROVENANCE_BATCH):
        chunk = wanted[start : start + _PROVENANCE_BATCH]
        for row in self._conn.execute(
            "SELECT memories.*, NULL AS attestation_payload "
            f"FROM memories WHERE id IN ({','.join('?' * len(chunk))})",
            chunk,
        ):
            memory = _row_to_memory(row)
            if seed_tokens:
                seed_memory_tokens(memory, str(row["body_fts"]))
            found[memory.id] = memory
    return [found[i] for i in wanted if i in found]


def records_linking_to(
    self: Store,
    ids: Sequence[str],
    admit: Callable[[list[str]], list[str]] | None = None,
) -> list[Memory]:
    """The active records whose own links name one of `ids`, read from the
    record rows (``links_json``) and not from the links table, without the
    signed row's fields. What a search's link annotations fall back to
    when the links table cannot be read (`_response.attach_link_annotations`):
    every record row is tested, so it is for that path alone. `admit`,
    when given, takes the matching ids and returns those the caller may
    read; only those rows are loaded."""
    wanted = list(dict.fromkeys(str(i) for i in ids))
    matching: dict[str, None] = {}
    for start in range(0, len(wanted), 100):
        chunk = wanted[start : start + 100]
        named = " OR ".join(["instr(links_json, ?) > 0"] * len(chunk))
        for row in self._conn.execute(
            f"SELECT id FROM memories WHERE links_json != '[]' AND ({named})",
            chunk,
        ):
            matching[str(row[0])] = None
    admitted = list(matching) if admit is None else admit(list(matching))
    found: dict[str, Memory] = {}
    for start in range(0, len(admitted), 100):
        chunk = admitted[start : start + 100]
        marks = ", ".join(["?"] * len(chunk))
        for row in self._conn.execute(
            "SELECT memories.*, NULL AS attestation_payload FROM memories "
            f"WHERE id IN ({marks})",
            chunk,
        ):
            memory = _row_to_memory(row)
            found.setdefault(memory.id, memory)
    return list(found.values())


def standing_candidate_ids(self: Store, tau: float | None) -> list[str] | None:
    """The ids of the active records that can be standing: those whose
    category is ``ambient``, and those whose ``standing`` row answers at
    or above `tau` (none of them when `tau` is None). A superset of the
    standing records, read from the digest and the ``standing`` table
    without a record row; `standing.standing_ids` decides each. None when
    the digest does not answer: the caller reads every record's row."""
    ambient = self.digest_ambient_ids()
    if ambient is None:
        return None
    ids: dict[str, None] = dict.fromkeys(ambient)
    if tau is not None:
        try:
            for row in self._conn.execute(
                "SELECT record_id FROM standing WHERE probability >= ?", (tau,)
            ):
                ids[str(row[0])] = None
        except sqlite3.OperationalError:
            # A store whose file could not take the membership tables has
            # no answers.
            pass
    return list(ids)


def iter_memories(self: Store) -> Iterator[Memory]:
    for row in self._conn.execute(_MEMORY_SELECT + " ORDER BY rowid"):
        yield _row_to_memory(row)


def iter_memory_rows(self: Store) -> Iterator[MemoryRow]:
    """Every active record with its provenance and filename, in
    rowid order: what the mirror writes."""
    for row in self._conn.execute(_MEMORY_SELECT + " ORDER BY rowid"):
        yield MemoryRow(
            memory=_row_to_memory(row),
            provenance=str(row["provenance"]),
            filename=None if row["filename"] is None else str(row["filename"]),
        )


def memory_ids(self: Store) -> list[str]:
    return [
        str(r["id"])
        for r in self._conn.execute("SELECT id FROM memories ORDER BY rowid")
    ]


def count_memories(self: Store) -> int:
    return int(self._conn.execute("SELECT COUNT(*) FROM memories").fetchone()[0])


def has_memories(self: Store) -> bool:
    """Whether the store holds any active memory: one row read."""
    return self._conn.execute("SELECT 1 FROM memories LIMIT 1").fetchone() is not None


def filename_for(self: Store, memory_id: str) -> str | None:
    row = self._conn.execute(
        "SELECT filename FROM memories WHERE id = ?", (memory_id,)
    ).fetchone()
    if row is None:
        raise NotFoundError(memory_id)
    return None if row["filename"] is None else str(row["filename"])


# -- tombstones ---------------------------------------------------------


def tombstone(
    self: Store,
    memory_id: str,
    reason: str,
    *,
    session: str | None = None,
    now: datetime | None = None,
) -> TombstonedMemory:
    """Move the active record to the tombstones, with what its row
    keeps beside it. The record is read under the write lock, so the
    tombstone keeps the record as it stands when it is removed, an
    update that landed first included. An id another writer removed
    first raises TombstonedError with its reason; one the store does
    not hold, NotFoundError."""
    with self._transaction() as tx:
        row = tx.execute(_MEMORY_SELECT + " WHERE id = ?", (memory_id,)).fetchone()
        if row is None:
            gone = tx.execute(
                "SELECT removed_reason FROM tombstones WHERE id = ?", (memory_id,)
            ).fetchone()
            if gone is not None:
                raise TombstonedError(
                    f"memory {memory_id} was removed: {gone['removed_reason']}"
                )
            raise NotFoundError(memory_id)
        memory = _row_to_memory(row)
        removed = now or datetime.now(timezone.utc)
        dead = TombstonedMemory(
            **{
                name: getattr(memory, name)
                for name in TombstonedMemory.model_fields
                if name not in ("removed", "removed_reason", "removed_session")
            },
            removed=removed,
            removed_reason=reason,
            removed_session=session,
        )
        payload = {
            "tombstone": record_payload(dead),
            "provenance": str(row["provenance"]),
            "filename": row["filename"],
            "links": json.loads(row["links_json"]),
            "corroborations": int(row["corroborations"]),
            "last_corroborated": row["last_corroborated"],
        }
        self._mutate(tx, "memory_delete", {"id": memory_id}, session=session)
        self._mutate(tx, "tombstone_put", payload, session=session)
    return dead


def put_tombstone(
    self: Store,
    dead: TombstonedMemory,
    *,
    provenance: str | None = None,
    filename: str | None = None,
    links: Sequence[MemoryLink | Mapping[str, Any]] = (),
    corroborations: int = 0,
    last_corroborated: datetime | None = None,
    session: str | None = None,
) -> TombstonedMemory:
    """Insert or replace a tombstone row directly, with the link list
    and the corroboration rollup the record carried while active, so
    a later ``restore`` is as lossless as one after ``tombstone``.
    ``provenance`` None keeps the row's label (``local`` for a new
    row) and ``filename`` None the row's name, as ``put_memory`` does.
    Refuses an id that is active, since a record is in one table or the
    other, and one the store was told to forget (ForgottenError)."""
    if provenance is not None and provenance not in _WRITABLE_PROVENANCE:
        raise ValueError(
            f"provenance must be one of {sorted(_WRITABLE_PROVENANCE)}, got {provenance!r}"
        )
    link_rows = [
        MemoryLink.model_validate(link).model_dump(mode="json", exclude_none=True)
        for link in links
    ]
    with self._transaction() as tx:
        if self.has_memory(dead.id):
            raise ValueError(f"{dead.id} is active; tombstone it instead")
        existing = tx.execute(
            "SELECT provenance, filename FROM tombstones WHERE id = ?", (dead.id,)
        ).fetchone()
        if existing is not None:
            provenance = provenance or str(existing["provenance"])
            filename = filename if filename is not None else existing["filename"]
        else:
            _refuse_forgotten(tx, dead.id)
        payload = {
            "tombstone": record_payload(dead),
            "provenance": provenance or LOCAL,
            "filename": filename,
            "links": link_rows,
            "corroborations": int(corroborations),
            "last_corroborated": _iso_opt(last_corroborated),
        }
        self._mutate(tx, "tombstone_put", payload, session=session)
    return dead


def get_tombstone(self: Store, memory_id: str) -> TombstonedMemory:
    row = self._conn.execute(
        _TOMBSTONE_SELECT + " WHERE id = ?", (memory_id,)
    ).fetchone()
    if row is None:
        raise NotFoundError(memory_id)
    return _row_to_tombstone(row)


def tombstone_links(self: Store, memory_id: str) -> list[MemoryLink]:
    """The links a tombstone keeps beside its record, which `restore`
    brings back with it."""
    row = self._conn.execute(
        "SELECT links_json FROM tombstones WHERE id = ?", (memory_id,)
    ).fetchone()
    if row is None:
        raise NotFoundError(memory_id)
    return [
        MemoryLink.model_validate(entry) for entry in _load_json(row["links_json"], [])
    ]


def iter_tombstones(self: Store) -> Iterator[TombstonedMemory]:
    for row in self._conn.execute(_TOMBSTONE_SELECT + " ORDER BY removed, rowid"):
        yield _row_to_tombstone(row)


def iter_tombstone_rows(self: Store) -> Iterator[TombstoneRow]:
    """Every tombstone with what its row keeps beside the record, in
    removal order: what the mirror writes."""
    for row in self._conn.execute(_TOMBSTONE_SELECT + " ORDER BY removed, rowid"):
        yield TombstoneRow(
            tombstone=_row_to_tombstone(row),
            provenance=str(row["provenance"]),
            filename=None if row["filename"] is None else str(row["filename"]),
            links=list(_load_json(row["links_json"], [])),
            corroborations=int(row["corroborations"]),
            last_corroborated=_dt_opt(row["last_corroborated"]),
        )


def count_tombstones(self: Store) -> int:
    return int(self._conn.execute("SELECT COUNT(*) FROM tombstones").fetchone()[0])


def restore(self: Store, memory_id: str, *, session: str | None = None) -> Memory:
    """Bring a tombstoned record back as an active one, labelled
    ``local``: this store's own code path put it back. The tombstone
    is read under the write lock, so a restore never brings back a
    record another writer pruned or restored meanwhile."""
    with self._transaction() as tx:
        row = tx.execute(_TOMBSTONE_SELECT + " WHERE id = ?", (memory_id,)).fetchone()
        if row is None:
            raise NotFoundError(memory_id)
        dead = _row_to_tombstone(row)
        memory = Memory(
            **{
                name: getattr(dead, name)
                for name in Memory.model_fields
                if name not in ("links", "corroborations", "last_corroborated")
            },
            links=[
                MemoryLink.model_validate(entry)
                for entry in json.loads(row["links_json"])
            ],
            corroborations=int(row["corroborations"]),
            last_corroborated=_dt_opt(row["last_corroborated"]),
        )
        self._put_restored(tx, memory, row["filename"], session=session)
    return memory


def _put_restored(
    self: Store,
    tx: sqlite3.Connection,
    memory: Memory,
    filename: str | None,
    *,
    session: str | None,
) -> None:
    """A restore's writes, inside its transaction: the tombstone taken
    away and the record put back, labelled ``local``; the record named for
    its ``returned`` mark, which the commit writes when no active record
    supersedes it wherever it is shown (ENG-200, `store_returned`); then the
    index rows of the links into it, which removing it dropped, put back by
    putting each active record whose links name it again unchanged
    (`relink`). The
    record's put follows its tombstone's delete directly, which is how the
    history reads a restore."""
    payload = {
        "memory": record_payload(memory),
        "provenance": LOCAL,
        "filename": filename,
    }
    self._mutate(tx, "tombstone_delete", {"id": memory.id}, session=session)
    self._mutate(tx, "memory_put", payload, session=session)
    # Named first: its own restore brings it back, not a link put again.
    updated = isoformat_utc(memory.updated)
    self._tx_returns.setdefault(memory.id, _returned.Named(memory.id, session, updated))
    self._relink(tx, memory.id, session=session)


def _relink(
    self: Store, tx: sqlite3.Connection, record_id: str, *, session: str | None
) -> list[str]:
    """Put each active record whose stored links name `record_id` again,
    unchanged, so the fold writes the index rows of its links into it
    (`store_returned.linking_sources`); returns the ids put."""
    sources = _returned.linking_sources(tx, record_id)
    return self._put_relinked(tx, dict.fromkeys(sources, record_id), session=session)


def _put_relinked(
    self: Store,
    tx: sqlite3.Connection,
    sources: Mapping[str, str],
    *,
    session: str | None,
) -> list[str]:
    """Put each active record of `sources` again, unchanged, so the fold
    writes the index rows of its links; returns the ids put. The put
    carries `store_returned.RELINK_MARK` with the record whose rows it
    puts back, which the fold ignores. A record whose row the log does not
    account for is left as it is, since putting it would sign a row that
    entered outside the log; so is one a later build wrote, which this
    build may not rewrite (ENG-107)."""
    if not sources:
        return []
    labels = self.provenance_for(list(sources))
    put: list[str] = []
    for source_id, record_id in sources.items():
        if labels.get(source_id) == UNACCOUNTED or _unknown_record_fields(
            tx, source_id
        ):
            continue
        source = tx.execute(_MEMORY_SELECT + " WHERE id = ?", (source_id,)).fetchone()
        if source is None:
            continue
        self._put_memory(
            tx,
            _row_to_memory(source),
            provenance=None,
            filename=None,
            session=session,
            marks={_returned.RELINK_MARK: record_id},
        )
        put.append(source_id)
    return put


def delete_tombstone(
    self: Store, memory_id: str, *, session: str | None = None
) -> None:
    with self._transaction() as tx:
        self._require_row(tx, "tombstones", "id", memory_id)
        self._mutate(tx, "tombstone_delete", {"id": memory_id}, session=session)


def _require_row(tx: sqlite3.Connection, table: str, column: str, key: str) -> None:
    """NotFoundError unless `table` holds a row whose `column` is `key`,
    read inside the caller's transaction: a delete's existence check
    and its write under one lock."""
    found = tx.execute(f"SELECT 1 FROM {table} WHERE {column} = ?", (key,)).fetchone()
    if found is None:
        raise NotFoundError(key)


# -- the record surface the runtime uses -----------------------------------
#
# The v8 store's names, kept where the semantics are unchanged, so the
# handlers, the CLI and the benches port without a rename of their own.


def write(
    self: Store,
    *,
    content: str,
    scopes: list[str],
    confidence: Confidence = Confidence.MEDIUM,
    source: Source = Source.EXPLICIT,
    origin: Origin | None = None,
    category: Category | None = None,
    claims: list[str] | None = None,
    links: list[Any] | None = None,
    actor: Actor | dict[str, Any] | None = None,
    session: str | None = None,
    home: RecordHome | None = None,
    standing: StandingAnswer | None = None,
) -> Memory:
    """Create a new memory: mints the id, stamps created and updated,
    stores the body stripped with one trailing newline. `claims` are
    stored verbatim; parsing and the declare-time check are the write
    handler's job, since they need the origin worktree. `home` and
    `standing` are written with the record (`put_memory`)."""
    now = utcnow()
    memory = Memory(
        id=generate_ulid(),
        created=now,
        updated=now,
        scopes=list(scopes),
        confidence=confidence,
        source=source,
        body=content.strip() + "\n",
        origin=origin,
        actor=Actor.model_validate(actor) if isinstance(actor, dict) else actor,
        category=category,
        claims=list(claims) if claims else [],
        links=[
            entry if isinstance(entry, MemoryLink) else MemoryLink.model_validate(entry)
            for entry in (links or [])
        ],
    )
    # An answer that is none is refused before the store is asked for its lock.
    standing_row = None if standing is None else self._standing_row(memory, standing)
    with self._transaction() as tx:
        memory = memory.model_copy(update={"links": _held_links(self, memory)})
        self._put_memory(
            tx,
            memory,
            provenance=LOCAL,
            filename=None,
            session=session,
            home=home,
            standing_row=standing_row,
        )
    return memory


def _held_links(self: Store, memory: Memory) -> list[MemoryLink]:
    """The links of a new text less those to a forgotten memory: made from
    what was read before the forget, one would bring back its note."""
    return [
        link for link in memory.links if not is_forgotten(self._conn, link.target_id)
    ]


def _keys_of(memory: Memory) -> list[str]:
    return sorted(scope for scope in memory.scopes if scope.startswith("key:"))


def _just_after(updated: datetime) -> datetime:
    """The next date, for an edit that is no later value and that another
    writer has to notice; the last one there is stays."""
    try:
        return updated + timedelta(microseconds=1)
    except OverflowError:
        return updated


def _updated_in_slot(memory: Memory, current: Memory, says_the_same: bool) -> datetime:
    """When an edit of `current` was made. Of two values of one key the one
    changed last is current (`store_slots`). So a new text is dated after
    the stored one also where that is ahead of this machine's clock, as one
    from another device can be, and an edit of anything but the text and
    the key moves the date by the least there is."""
    now, keys = utcnow(), _keys_of(current)
    if not keys:
        return now
    after = _just_after(current.updated)
    is_same = says_the_same and keys == _keys_of(memory)
    return after if is_same else max(now, after)


def update(
    self: Store,
    memory: Memory,
    *,
    force: bool = False,
    preserve_verification: bool = False,
    session: str | None = None,
    standing: StandingAnswer | None = None,
    said_anew: bool = False,
    marks: Mapping[str, Any] | None = None,
) -> Memory:
    """Replace an active record with the caller's edit. The caller's
    `memory.updated` is the snapshot it read; unless `force`, a stored
    `updated` that differs raises ConcurrentUpdateError so the caller
    re-reads and retries. `preserve_verification` keeps the stored
    verification fields over the snapshot's (a metadata edit must not
    undo a verify that landed in between); a content edit leaves it
    False and resets them on purpose. The corroboration rollup is
    store-owned and carried over, but for `said_anew`, a new statement in
    the record's place, which nobody has repeated. ``standing`` writes the
    edited body's standing answer in the same transaction. A memory with a
    key is dated as `_updated_in_slot` says. `marks` are `_put_memory`'s.

    The stored record is read, compared and replaced under one write
    lock (`_transaction`): of two updates built on one snapshot exactly
    one lands and the other raises ConcurrentUpdateError, and an update
    that races a removal either lands before it or finds the record
    removed (TombstonedError), never bringing it back."""
    with self._transaction():
        current = self._active_or_raise(memory.id)
        if not force and current.updated != memory.updated:
            raise ConcurrentUpdateError(memory.id, current.updated)
        carried: dict[str, object] = {
            "updated": _updated_in_slot(memory, current, preserve_verification),
            "corroborations": 0 if said_anew else current.corroborations,
            "last_corroborated": None if said_anew else current.last_corroborated,
        }
        if preserve_verification:
            carried.update(
                {
                    "last_verified_at": current.last_verified_at,
                    "verified_paths": list(current.verified_paths),
                    "verified_commits": list(current.verified_commits),
                    "verified_versions": list(current.verified_versions),
                    "verified_absent_paths": list(current.verified_absent_paths),
                    **{field: getattr(current, field) for field in PATH_TARGET_FIELDS},
                    "claims": list(current.claims),
                    "verified_head": current.verified_head,
                }
            )
        carried["links"] = _held_links(self, memory)
        new_memory = memory.model_copy(update=carried)
        Memory.model_validate(new_memory.model_dump())
        return self.put_memory(
            new_memory, session=session, standing=standing, marks=marks
        )


def mark_verified(
    self: Store,
    memory_id: str,
    *,
    verified_paths: list[str] | None = None,
    verified_commits: list[str] | None = None,
    verified_versions: list[str] | None = None,
    verified_absent_paths: list[str] | None = None,
    verified_path_targets: dict[str, str | None] | None = None,
    verified_absent_path_targets: dict[str, str | None] | None = None,
    claims: list[str] | None = None,
    verified_head: str | None = None,
    expected_last_verified_at: datetime | None = None,
    expected_updated: datetime | None = None,
    check_expected: bool = False,
    session: str | None = None,
) -> Memory:
    """Stamp `last_verified_at` now and replace whichever attestation
    lists the caller passed (None leaves a list as it is; `verified_head`
    is always written). Writes the record and this host's verification
    row in one transaction, whose write lock is taken before the record
    is read: the stamp lands on the record as it stands, and a record
    removed meanwhile raises TombstonedError. With `check_expected`, a
    stored stamp or `updated` that differs from the caller's snapshot
    raises ConcurrentUpdateError."""
    if verified_head is not None:
        verified_head = verified_head.strip().lower()
        if not is_full_commit_sha(verified_head):
            raise ValueError(
                "verified_head must be a full commit hash (40 or 64 hex "
                f"characters), got {verified_head!r}"
            )
    with self._transaction() as tx:
        existing = self._active_or_raise(memory_id)
        if check_expected and (
            existing.last_verified_at != expected_last_verified_at
            or (expected_updated is not None and existing.updated != expected_updated)
        ):
            raise ConcurrentUpdateError(memory_id, existing.updated)
        verified_now = utcnow()
        changes: dict[str, object] = {"last_verified_at": verified_now}
        if verified_paths is not None:
            changes["verified_paths"] = list(verified_paths)
        if verified_commits is not None:
            changes["verified_commits"] = list(verified_commits)
        if verified_versions is not None:
            changes["verified_versions"] = list(verified_versions)
        if verified_absent_paths is not None:
            changes["verified_absent_paths"] = list(verified_absent_paths)
        for field, targets, inputs in (
            ("verified_path_targets", verified_path_targets, verified_paths),
            (
                "verified_absent_path_targets",
                verified_absent_path_targets,
                verified_absent_paths,
            ),
        ):
            if targets is not None or inputs is not None:
                changes[field] = dict(targets) if targets is not None else None
        if claims is not None:
            changes["claims"] = list(claims)
        changes["verified_head"] = verified_head
        new_memory = existing.model_copy(update=changes)
        Memory.model_validate(new_memory.model_dump())
        row = tx.execute(
            "SELECT provenance, filename FROM memories WHERE id = ?", (memory_id,)
        ).fetchone()
        payload = {
            "memory": record_payload(new_memory),
            "provenance": str(row["provenance"]),
            "filename": row["filename"],
        }
        stamp = {
            "memory_id": memory_id,
            "machine_id": None,
            "verified_at": _iso(verified_now),
            "verified_head": verified_head,
            "verified_paths": list(new_memory.verified_paths),
            "verified_commits": list(new_memory.verified_commits),
            "verified_versions": list(new_memory.verified_versions),
            "verified_absent_paths": list(new_memory.verified_absent_paths),
            **{
                field: targets
                for field in PATH_TARGET_FIELDS
                if (targets := getattr(new_memory, field)) is not None
            },
        }
        self._mutate(tx, "memory_put", payload, session=session)
        self._mutate(tx, "verification_put", stamp, session=session)
    return new_memory


@overload
def record_corroboration(
    self: Store, memory_id: str, *, session: None = None
) -> Memory: ...


@overload
def record_corroboration(
    self: Store, memory_id: str, *, session: str
) -> Memory | None: ...


def record_corroboration(
    self: Store, memory_id: str, *, session: str | None = None
) -> Memory | None:
    """Bump the corroboration rollup without touching `updated`: a
    dedup-rejected write is the stored claim recurring, evidence it
    still holds, not a rewrite.

    With a `session`, once per memory and session: a session that has
    already corroborated the memory gets None and nothing is written.
    The check reads the log for this session's corroboration rows
    (``CORROBORATION_MARK``, through the ``log_corroborations``
    index), and the check and the write are one transaction under the
    write lock, so parallel calls of one session, on the daemon's tool
    workers or from another process, corroborate once. Without a
    session every call corroborates."""
    with self._transaction() as tx:
        existing = self._active_or_raise(memory_id)
        if session is not None and self._corroborated(tx, memory_id, session):
            return None
        bumped = existing.model_copy(
            update={
                "corroborations": existing.corroborations + 1,
                "last_corroborated": utcnow(),
            }
        )
        self._put_memory(
            tx,
            bumped,
            provenance=None,
            filename=None,
            session=session,
            marks={CORROBORATION_MARK: memory_id},
        )
    return bumped


def _corroborated(tx: sqlite3.Connection, memory_id: str, session: str) -> bool:
    """Whether `session` has a corroboration row for `memory_id` in the
    log: a ``memory_put`` row of that session whose payload names the
    memory under ``CORROBORATION_MARK``. A body's own quotes are escaped
    in the payload text, so only the mark itself matches."""
    needle = canonical_payload({CORROBORATION_MARK: memory_id})[1:-1]
    return tx.execute(CORROBORATION_CHECK_SQL, (session, needle)).fetchone() is not None


def _active_or_raise(self: Store, memory_id: str) -> Memory:
    """The active record, or the v8 errors: TombstonedError for a
    removed id, MemoryNotFoundError otherwise, which says of a forgotten
    one that it was removed for good and when."""
    if not is_valid_ulid(memory_id):
        raise MemoryNotFoundError(f"invalid id: {memory_id!r}")
    row = self._conn.execute(_MEMORY_SELECT + " WHERE id = ?", (memory_id,)).fetchone()
    if row is not None:
        return _row_to_memory(row)
    dead = self._conn.execute(
        "SELECT removed_reason FROM tombstones WHERE id = ?", (memory_id,)
    ).fetchone()
    if dead is not None:
        raise TombstonedError(
            f"memory {memory_id} was removed: {dead['removed_reason']}"
        )
    forgotten = forgotten_at(self._conn, memory_id)
    if forgotten is not None:
        at = forgotten[:16].replace("T", " ")
        raise MemoryNotFoundError(
            f"memory {memory_id} was removed for good at {at} UTC. Save what it "
            "said again only if the user asks for it"
        )
    raise MemoryNotFoundError(f"no memory with id {memory_id}")


def load_one(self: Store, memory_id: str) -> Memory:
    """One active memory by id; raises if missing or tombstoned."""
    return self._active_or_raise(memory_id)


def show(self: Store, memory_id: str) -> Memory:
    return self._active_or_raise(memory_id)


def load_many(self: Store, ids: list[str]) -> list[Memory]:
    """The active records among `ids`, in the order asked;
    unknown and tombstoned ids are skipped."""
    return self.get_many(ids)


def load_all(self: Store) -> list[Memory]:
    """Every active memory in row order, which is insertion order."""
    return list(self.iter_memories())


def iter_active(self: Store) -> Iterator[Memory]:
    return self.iter_memories()


def list_summaries(self: Store, scopes: list[str] | None = None) -> list[MemorySummary]:
    """Like `load_all` but body-stripped, filtered to memories carrying
    at least one of `scopes` when given."""
    out: list[MemorySummary] = []
    wanted = set(scopes) if scopes else None
    for memory in self.iter_memories():
        if wanted is not None and not (set(memory.scopes) & wanted):
            continue
        out.append(
            MemorySummary(
                id=memory.id,
                scopes=memory.scopes,
                confidence=memory.confidence,
                summary=first_summary_line(memory.body),
                created=memory.created,
                updated=memory.updated,
                last_verified_at=memory.last_verified_at,
                category=memory.category,
                actor=memory.actor,
            )
        )
    return out


def load_tombstones(self: Store) -> list[TombstonedMemory]:
    """Every tombstone, most recently removed first."""
    return [
        _row_to_tombstone(row)
        for row in self._conn.execute(
            _TOMBSTONE_SELECT + " ORDER BY removed DESC, rowid DESC"
        )
    ]


def list_tombstones(
    self: Store, scopes: list[str] | None = None
) -> list[TombstonedSummary]:
    out: list[TombstonedSummary] = []
    wanted = set(scopes) if scopes else None
    for dead in self.load_tombstones():
        if wanted is not None and not (set(dead.scopes) & wanted):
            continue
        out.append(
            TombstonedSummary(
                id=dead.id,
                scopes=dead.scopes,
                confidence=dead.confidence,
                summary=first_summary_line(dead.body),
                created=dead.created,
                updated=dead.updated,
                last_verified_at=dead.last_verified_at,
                category=dead.category,
                removed=dead.removed,
                removed_reason=dead.removed_reason,
                removed_session=dead.removed_session,
            )
        )
    return out


def load_tombstone(self: Store, memory_id: str) -> TombstonedMemory:
    if not is_valid_ulid(memory_id):
        raise MemoryNotFoundError(f"invalid id: {memory_id!r}")
    row = self._conn.execute(
        _TOMBSTONE_SELECT + " WHERE id = ?", (memory_id,)
    ).fetchone()
    if row is None:
        raise MemoryNotFoundError(f"no tombstone with id {memory_id}")
    return _row_to_tombstone(row)


def restore_trimmed(
    self: Store,
    memory_id: str,
    *,
    drop_claims: Iterable[str] = (),
    drop_verified_paths: Iterable[str] = (),
    clear_verification: bool = False,
    drop_verified_head: bool = False,
    session: str | None = None,
) -> Memory:
    """`restore`, minus the trust fields the caller found no longer
    hold on this machine (the restore handler's trust strip). Raises
    NotTombstonedError for an active id. The record and its tombstone
    are read under the write lock, as `restore` reads them."""
    if not is_valid_ulid(memory_id):
        raise MemoryNotFoundError(f"invalid id: {memory_id!r}")
    with self._transaction() as tx:
        if self.has_memory(memory_id):
            raise NotTombstonedError(
                f"memory {memory_id} is active; nothing to restore"
            )
        row = tx.execute(_TOMBSTONE_SELECT + " WHERE id = ?", (memory_id,)).fetchone()
        if row is None:
            raise MemoryNotFoundError(f"no tombstone with id {memory_id}")
        dead = _row_to_tombstone(row)
        fields: dict[str, Any] = {
            name: getattr(dead, name)
            for name in Memory.model_fields
            if name not in ("links", "corroborations", "last_corroborated")
        }
        gone_claims = set(drop_claims)
        if gone_claims:
            fields["claims"] = [c for c in dead.claims if c not in gone_claims]
        gone_paths = set(drop_verified_paths)
        if gone_paths:
            fields["verified_paths"] = [
                v for v in dead.verified_paths if v not in gone_paths
            ]
            if dead.verified_path_targets is not None:
                fields["verified_path_targets"] = {
                    raw: target
                    for raw, target in dead.verified_path_targets.items()
                    if raw not in gone_paths
                }
        if clear_verification:
            fields["last_verified_at"] = None
        if drop_verified_head:
            fields["verified_head"] = None
        memory = Memory(
            **fields,
            links=[
                MemoryLink.model_validate(entry)
                for entry in json.loads(row["links_json"])
            ],
            corroborations=int(row["corroborations"]),
            last_corroborated=_dt_opt(row["last_corroborated"]),
        )
        self._put_restored(tx, memory, row["filename"], session=session)
    return memory


def rename_scope(
    self: Store,
    old: str,
    new: str,
    *,
    include_tombstones: bool = True,
    session: str | None = None,
) -> dict[str, list[Any]]:
    """Replace scope `old` with `new` on every record carrying it, the
    list deduplicated in place; active records get a fresh `updated`.
    Returns the ids changed under `active` and `tombstoned`; `failed`
    is present only when a record could not be rewritten, and what it
    tried to write is taken back (`_transaction`'s savepoint).

    The records are rewritten in chunks (`_in_chunks`), so a rename
    over a large store never holds the write lock past
    `CHUNK_HOLD_SECONDS` at a time; each record is read again under
    its chunk's lock and rewritten from what it holds then. A run cut
    short leaves the rest carrying `old`, and running it again renames
    those."""
    result: dict[str, list[Any]] = {"active": [], "tombstoned": []}
    if old == new:
        return result
    failed: list[dict[str, str]] = []

    def rename_active(memory_id: str) -> None:
        row = self._conn.execute(
            _MEMORY_SELECT + " WHERE id = ?", (memory_id,)
        ).fetchone()
        if row is None:
            return
        memory = _row_to_memory(row)
        renamed = _scopes_after_rename(memory.scopes, old, new)
        if renamed is None:
            return
        # Of two values of one key the one changed last is current
        # (`store_slots`), and another scope's name changes no value.
        keeps = _keys_of(memory) and not old.startswith("key:")
        updated = _just_after(memory.updated) if keeps else utcnow()
        refreshed = memory.model_copy(update={"scopes": renamed, "updated": updated})
        try:
            self.put_memory(refreshed, session=session)
        except (ValueError, ValidationError) as exc:
            failed.append({"id": memory.id, "reason": str(exc)})
            return
        result["active"].append(memory.id)

    def rename_removed(memory_id: str) -> None:
        raw = self._conn.execute(
            _TOMBSTONE_SELECT + " WHERE id = ?", (memory_id,)
        ).fetchone()
        if raw is None:
            return
        dead = _row_to_tombstone(raw)
        renamed = _scopes_after_rename(dead.scopes, old, new)
        if renamed is None:
            return
        payload = {
            "tombstone": record_payload(dead.model_copy(update={"scopes": renamed})),
            "provenance": str(raw["provenance"]),
            "filename": raw["filename"],
            "links": list(_load_json(raw["links_json"], [])),
            "corroborations": int(raw["corroborations"]),
            "last_corroborated": raw["last_corroborated"],
        }
        try:
            with self._transaction() as tx:
                self._mutate(tx, "tombstone_put", payload, session=session)
        except UnknownFieldsError as exc:
            # A later build's removed record: left to that build, and the
            # rename goes on to the rest.
            failed.append({"id": dead.id, "reason": str(exc)})
            return
        result["tombstoned"].append(dead.id)

    renaming = [
        memory
        for memory in self.iter_memories()
        if _scopes_after_rename(memory.scopes, old, new) is not None
    ]
    # Where a key itself is renamed, the value changed last goes last.
    first = datetime.min.replace(tzinfo=timezone.utc)
    renaming.sort(
        key=lambda memory: (
            memory.updated
            if any(scope.startswith("key:") for scope in memory.scopes)
            else first
        )
    )
    self._in_chunks([memory.id for memory in renaming], rename_active)
    if include_tombstones:
        self._in_chunks(
            [
                dead.id
                for dead in self.iter_tombstones()
                if _scopes_after_rename(dead.scopes, old, new) is not None
            ],
            rename_removed,
        )
    if failed:
        result["failed"] = failed
    return result


def prune_tombstones(
    self: Store,
    older_than: timedelta,
    *,
    now: datetime | None = None,
    session: str | None = None,
) -> list[str]:
    """Forget the memories removed longer than `older_than` ago
    (`Store.forget`: the tombstone and what the log kept of the record).
    Returns the ids pruned, oldest removal first. They go in batches of
    `store_forget.FORGET_BATCH`, since each batch walks the log once
    (`store_forget.look`, before its write lock), and each batch in a chunk
    of its own (`_in_chunks`), each tombstone's age read again under its
    chunk's write lock, so one restored or replaced meanwhile is left alone. The freed space is cleared once, at the end.

    A tombstone a later build wrote with a field this build does not
    define (`UnknownFieldsError`) is left for that build, and the prune
    goes on to the rest.

    A failure part way raises, and the ids are not returned: the chunks
    committed before it stay committed (those tombstones are gone),
    the failing chunk is rolled back, and the rest are still there.
    Running it again with the same cutoff prunes what is left."""
    cutoff = (now or utcnow()) - older_than
    doomed = sorted(
        (dead.removed, dead.id)
        for dead in self.iter_tombstones()
        if dead.removed < cutoff
    )
    pruned: list[str] = []

    def prune(batch: list[str], *, found: Found | None) -> None:
        due = [memory_id for memory_id in batch if still_due(memory_id)]
        if due:
            done = self.forget(due, session=session, is_pruned=True, found=found)
            pruned.extend(done.ids)

    def still_due(memory_id: str) -> bool:
        raw = self._conn.execute(
            _TOMBSTONE_SELECT + " WHERE id = ?", (memory_id,)
        ).fetchone()
        return (
            raw is not None
            and _row_to_tombstone(raw).removed < cutoff
            and not _unknown_record_fields(self._conn, memory_id)
        )

    ids = [memory_id for _, memory_id in doomed]
    for start in range(0, len(ids), FORGET_BATCH):
        batch = ids[start : start + FORGET_BATCH]
        found = None
        if not self._tx_depth:
            if start:
                self._yield_between_chunks()
            # The walk over the log is most of the work. It is done before the
            # lock is taken, so other writers don't wait for it.
            found = look(self, batch)
        self._in_chunks([batch], functools.partial(prune, found=found))
    # Also what an earlier forget was kept from clearing: a prune that finds
    # nothing to prune is how its message says to try again.
    if not self._tx_depth and has_residue(self):
        clear_residue(self)
    return pruned
