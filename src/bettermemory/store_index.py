"""The `Store` methods behind search, and the document frequency memo.

The FTS candidate query (`query_candidates`), the link reads
(`links_for_many`, `inbound_links`), the declared scopes, the pending
conflict pairs, `contradicted_at` and `renewed_at`, and the memo behind
`Store.document_frequencies(..., memoised=True)`: `_DOC_FREQS`, keyed on
the log's last memory or home row (`_memory_head`), kept and bounded by
`_memoised_document_frequencies` and `_keep_doc_freqs` and registered with
`_caches`. The admission readers the membership guard pins stay in
`store.py` and import the admission query, the memo's type and its row
mask from here. It lives apart from `store.py` to keep each module under
the package's 2,000-line bound (ENG-96); it imports `store_schema` and
`store_rows`, and `store` only for type checking.

The index's own integrity (ENG-100) is here too: the tokenizer the stored
index text is spelled by, compared at every open with this build's
(`reconciles_tokenizer`, the one line `Store.open` carries), and the
re-spelling an owner's open runs when they differ (`rebuild_index`),
which `bettermemory index rebuild` runs on demand (`cli/index_cmd.py`),
and the checks `doctor` and `backup verify` run on the file's pages and
the index (`index_report`); and the ``PRAGMA optimize`` the daemon runs on
its schedule and at shutdown (`optimize`).
"""

from __future__ import annotations

import contextlib
import contextvars
import functools
import json
import logging
import re
import sqlite3
import threading
import time
from array import array
from collections import OrderedDict
from collections.abc import (
    Callable,
    Collection,
    Generator,
    Iterable,
    Iterator,
    Sequence,
)
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import TYPE_CHECKING, Any, ParamSpec

from . import _caches
from .identity import Actor
from .log import INDEX_REBUILT, STORE_CREATED
from .search import fts_index_text, fts_match_query, tokenizer_fingerprint
from .store_schema import _PROVENANCE_BATCH
from .store_rows import _dt, _iso, _load_json, _load_scopes

if TYPE_CHECKING:
    from .doctor import Check
    from .store import Store

log = logging.getLogger("bettermemory.store")


# Every memory row's admission inputs for the document frequencies: its
# scopes, the project its ``homes`` row names (null for a row with none)
# and its declared writer, in one query.
_ADMISSION_INPUTS = (
    "SELECT m.rowid AS rid, m.id AS id, m.scopes_json AS scopes_json, "
    "h.project AS home_project, "
    "m.actor_client AS actor_client, m.actor_model AS actor_model "
    "FROM memories m LEFT JOIN homes h ON h.record_id = m.id"
)


@dataclass
class _DocFreqInputs:
    """What `Store.document_frequencies(..., memoised=True)` keeps for one
    store while its memories stay as they were: the admission inputs of
    every memory row whose scopes parse, grouped by equal inputs, and each
    term's FTS hits. A row is a bit, its position in the scan; `groups`
    maps `(scopes, home project, actor)` to the mask of the rows that carry
    them (the project the row's ``homes`` row names, None for a row with
    none), and `terms` maps a term to the masks of the rows whose body
    matches it and whose body or scopes match it. `index` maps a row's
    number in `memories`, which is its number in the FTS table, to its
    position. `lengths` holds, beside each group, the sum of its rows'
    BM25 lengths, read from the digest; None when the digest did not
    answer, and the length average is then the pool's. `head` is the log's
    last memory or home row, `(seq, mac)`, when the inputs were read.

    The rest is what lets the inputs follow the log (`_advanced_inputs`).
    `keys` names each group by the columns it was grouped on, `group_of`
    and `length_of` give each position's group and BM25 length, and a
    position with no group (-1) is a row whose scopes stopped parsing.
    `version` counts the times the inputs were advanced since they were
    read, and `changed` lists `(version, row number, position)` for each
    row an advance touched. A term's masks carry, third, the version they
    were read at: masks read at an older one are brought up to date for
    the rows changed since (`_patched_masks`)."""

    head: tuple[int, str]
    groups: tuple[tuple[list[str], str | None, Actor | None, int], ...]
    index: dict[int, int]
    terms: OrderedDict[str, tuple[int, int, int]]
    lengths: tuple[int, ...] | None = None
    keys: tuple[tuple[Any, ...], ...] = ()
    group_of: array[int] | None = None
    length_of: array[int] | None = None
    version: int = 0
    changed: tuple[tuple[int, int, int], ...] = ()


# The document frequency memo of `Store.document_frequencies(...,
# memoised=True)`, the corpus statistics every search above the prefilter
# threshold prices its BM25 legs with: the per-prompt recall's probe,
# `memory_search` and the review sample. The uncached call reads every
# memory row and runs two FTS queries per term on every search, though the
# rows and the hits change only when a memory does. Every change to the
# memories table is a `memory_put` or `memory_delete` row appended to the
# log in the same transaction (`_mutate`; the fold applies the same rows),
# and each row's MAC covers the rows before it, so the log's last memory
# row names the table's state: the memo keeps a store's admission inputs
# and its terms' hits keyed on that row's sequence number and MAC. A
# call whose key differs brings them to it by the rows the log holds
# since (`_advanced_inputs`, `_patched_masks`), and reads them again from
# the store where the log cannot say which row changed. A write, an
# update, a tombstone, a restore, a deletion and an import each append
# such a row; a telemetry row does not, so the searches' own events leave
# the memo as it is.
# A record's home is a `home_put` row (beside its memory's, or alone from
# the migration and an import), so the key is the last row of either.
# What is not kept is the admission itself: `admit` is the search's
# predicate (`admission.Admission`), which follows the project table's
# merges and boundaries for the caller, so it runs on every call, once per
# distinct `(scopes, home project, actor)` instead of once per row; the
# counts are then those of the uncached call. A read inside an open
# transaction is served
# uncached, and a result is kept only when the key read after it is the
# key read before it, so a memory committed meanwhile by another
# connection is never kept under the older key. An edit to the memories
# table outside the store, with no log row, is not seen, as with the event
# window memo. Keyed by the store file and its id, so the daemon's worker
# connections share it; bounded to the most recently read stores, and to
# the most recently used terms per store (two masks of one bit per memory
# row each, about 170 bytes a term at 662 memories). The lock guards each
# look-up and each store, the reads run outside it. Registered with
# `_caches`, which empties it before each test.
DOC_FREQ_STORES = 8
DOC_FREQ_TERMS = 4096


def _row_mask(positions: Iterable[int], width: int) -> int:
    """The int whose bit `p` is set for each `p` in `positions`, each
    below `width`; built in a bytearray, linear in `width`."""
    bits = bytearray((width + 7) // 8)
    for position in positions:
        bits[position >> 3] |= 1 << (position & 7)
    return int.from_bytes(bits, "little")


_DOC_FREQS: OrderedDict[tuple[str, str], _DocFreqInputs] = OrderedDict()
_DOC_FREQS_LOCK = threading.Lock()


@_caches.register
def _clear_doc_freqs() -> None:
    with _DOC_FREQS_LOCK:
        _DOC_FREQS.clear()


# -- search seams ---------------------------------------------------------


def _match_query(self: Store, text: str) -> str:
    """`fts_match_query` of `text`, without the spellings no memory holds."""

    def held(word: str) -> bool:
        found = self._conn.execute(
            "SELECT 1 FROM memories_fts WHERE memories_fts MATCH ? LIMIT 1",
            (f'"{word}"',),
        )
        return found.fetchone() is not None

    return fts_match_query(text, held=held)


def query_candidates(
    self: Store,
    text: str,
    *,
    scopes: Sequence[str] | None = None,
    client: str | None = None,
    model: str | None = None,
    max_results: int = 100,
) -> list[tuple[str, float]]:
    """``[(memory_id, bm25), ...]`` ascending, the v8 index query
    verbatim: the MATCH from ``fts_match_query``, scopes as an OR over
    the space-padded list, the actor filters as exact equality that an
    undeclared row never matches, and the cap applied in SQL."""
    if not text.strip():
        return []
    match_query = _match_query(self, text)
    if not match_query:
        return []
    sql = (
        "SELECT m.id, bm25(memories_fts) AS score "
        "FROM memories_fts "
        "JOIN memories m ON m.rowid = memories_fts.rowid "
        "WHERE memories_fts MATCH ? "
    )
    params: list[Any] = [match_query]
    if scopes:
        sql += "AND (" + " OR ".join(["m.scopes_text LIKE ?"] * len(scopes)) + ") "
        params.extend(f"% {s} %" for s in scopes)
    if client is not None:
        sql += "AND m.actor_client IS NOT NULL AND m.actor_client = ? "
        params.append(client)
    if model is not None:
        sql += "AND m.actor_model IS NOT NULL AND m.actor_model = ? "
        params.append(model)
    sql += "ORDER BY score ASC LIMIT ?"
    params.append(int(max_results))
    rows = self._conn.execute(sql, params).fetchall()
    return [(str(row["id"]), float(row["score"])) for row in rows]


def ranked_rows(self: Store, text: str, *, limit: int | None = None) -> list[int]:
    """The row numbers of the memories `text` matches, best first by the
    FTS table's own rank and by row number among equals, at most `limit`
    when given. Read from the FTS table alone: no record row is touched,
    so the cost is the index's and not the records'. The match is
    `fts_match_query`'s, as `query_candidates`'; no filter is applied
    here, since the caller admits each row itself. Empty for a query with
    no token."""
    if not text.strip():
        return []
    match_query = _match_query(self, text)
    if not match_query:
        return []
    sql = (
        "SELECT rowid FROM memories_fts WHERE memories_fts MATCH ? "
        "ORDER BY bm25(memories_fts), rowid"
    )
    params: list[Any] = [match_query]
    if limit is not None:
        sql += " LIMIT ?"
        params.append(int(limit))
    return [int(row[0]) for row in self._conn.execute(sql, params)]


def _ranked_batches(
    self: Store, text: str, batch: int
) -> Generator[list[int], None, None]:
    """`ranked_rows(text)` in its order, `batch` row numbers at a time,
    from one statement: the index scores every match once, and a caller
    that stops after a few batches leaves the rest of the rows unread.

    The statement stays open between batches and holds the connection to
    the snapshot it began on, so the caller begins no write on this store
    until the batches are closed: under an open statement a write that
    another writer has committed ahead of fails at once, without waiting
    for the lock (`ranked_admitted_rows` is the one caller)."""
    if not text.strip():
        return
    match_query = _match_query(self, text)
    if not match_query:
        return
    cursor = self._conn.execute(
        "SELECT rowid FROM memories_fts WHERE memories_fts MATCH ? "
        "ORDER BY bm25(memories_fts), rowid",
        (match_query,),
    )
    try:
        while True:
            rows = cursor.fetchmany(int(batch))
            if not rows:
                return
            yield [int(row[0]) for row in rows]
    finally:
        cursor.close()


def newest_rows(self: Store, *, limit: int, offset: int = 0) -> list[int]:
    """The row numbers of `limit` memories from the `offset`-th newest,
    newest ``updated`` first and the greater id first among equals (the
    browse order, `search._browse_hits`). Walks `memories_by_updated`, so
    a caller that stops after a few batches reads only those rows."""
    return [
        int(row[0])
        for row in self._conn.execute(
            "SELECT rowid FROM memories ORDER BY updated DESC, id DESC LIMIT ? OFFSET ?",
            (int(limit), int(offset)),
        )
    ]


def rows_updated_since(self: Store, since: datetime) -> list[int]:
    """The row numbers of the memories whose ``updated`` stamp is at or
    after the second `since` falls in, newest first: a superset of those
    updated after `since`, read through `memories_by_updated`. The stamps
    are compared as text on their first nineteen characters, which every
    spelling of a UTC stamp shares; the caller compares the parsed stamp."""
    cut = _iso(since.astimezone(timezone.utc))[:19]
    return [
        int(row[0])
        for row in self._conn.execute(
            "SELECT rowid FROM memories WHERE updated >= ? ORDER BY updated DESC, id DESC",
            (cut,),
        )
    ]


def index_spelled_here(self: Store) -> bool:
    """Whether the store's index text is spelled by this build's
    tokenizer (`tokenizer_drift`): a row's ``body_fts`` is then the stream
    this build's tokenizer gives its body, and a ranking may read it in
    place of tokenising the body (`search.seed_memory_tokens`)."""
    return tokenizer_drift(self._conn) is None


def links_for_many(
    self: Store, memory_ids: Iterable[str]
) -> dict[
    str, tuple[list[tuple[str, str, str | None]], list[tuple[str, str, str | None]]]
]:
    """Outbound and inbound link rows per id, the v8 shape: outbound
    ``(type, target_id, note)``, inbound ``(type, source_id, note)``."""
    ids = list(dict.fromkeys(memory_ids))
    out: dict[
        str,
        tuple[list[tuple[str, str, str | None]], list[tuple[str, str, str | None]]],
    ] = {mid: ([], []) for mid in ids}
    if not ids:
        return out
    placeholders = ",".join("?" * len(ids))
    for row in self._conn.execute(
        "SELECT source_id, type, target_id, note FROM memory_links "
        f"WHERE source_id IN ({placeholders}) ORDER BY source_id, type, target_id",
        ids,
    ):
        out[row["source_id"]][0].append((row["type"], row["target_id"], row["note"]))
    for row in self._conn.execute(
        "SELECT target_id, type, source_id, note FROM memory_links "
        f"WHERE target_id IN ({placeholders}) ORDER BY target_id, type, source_id",
        ids,
    ):
        out[row["target_id"]][1].append((row["type"], row["source_id"], row["note"]))
    return out


def inbound_links(
    self: Store, target_ids: Iterable[str], types: Collection[str]
) -> dict[str, list[tuple[str, str, str]]]:
    """``{target: [(type, source_id, source updated)]}`` for the links of
    `types` into each of `target_ids`, oldest source first (id breaking
    a tie). A link's source is always an active memory: the cleanup
    trigger drops a removed one's rows. What `in_force` walks."""
    ids = list(dict.fromkeys(target_ids))
    kinds = sorted(set(types))
    out: dict[str, list[tuple[str, str, str]]] = {}
    if not ids or not kinds:
        return out
    marks = ",".join("?" * len(kinds))
    for start in range(0, len(ids), _PROVENANCE_BATCH):
        batch = ids[start : start + _PROVENANCE_BATCH]
        placeholders = ",".join("?" * len(batch))
        for row in self._conn.execute(
            "SELECT l.target_id AS target_id, l.type AS type, "
            "l.source_id AS source_id, m.updated AS updated "
            "FROM memory_links l JOIN memories m ON m.id = l.source_id "
            f"WHERE l.type IN ({marks}) AND l.target_id IN ({placeholders}) "
            "ORDER BY l.target_id, m.updated, l.source_id",
            (*kinds, *batch),
        ):
            out.setdefault(str(row["target_id"]), []).append(
                (str(row["type"]), str(row["source_id"]), str(row["updated"]))
            )
    return out


def _memory_head(self: Store) -> tuple[int, str]:
    """The log's last memory or home row, or `index_rebuilt` row, `(seq,
    mac)`: the key of the document frequency memo. A rebuild re-spells
    the index text the FTS hits are read from (`rebuild_index`), in this
    process or another, so its row moves the key too. `(0, "")` on a log
    with none. Each MAX is one probe of `log_by_kind`."""
    row = self._conn.execute(
        "SELECT seq, mac FROM log WHERE seq = (SELECT MAX(s) FROM ("
        "SELECT MAX(seq) AS s FROM log WHERE kind = 'memory_put' "
        "UNION ALL SELECT MAX(seq) AS s FROM log WHERE kind = 'memory_delete' "
        "UNION ALL SELECT MAX(seq) AS s FROM log WHERE kind = 'home_put' "
        "UNION ALL SELECT MAX(seq) AS s FROM log WHERE kind = 'home_delete' "
        f"UNION ALL SELECT MAX(seq) AS s FROM log WHERE kind = '{INDEX_REBUILT}'))"
    ).fetchone()
    if row is None:
        return 0, ""
    return int(row["seq"]), str(row["mac"])


def _memoised_document_frequencies(
    self: Store,
    unique: list[str],
    admit: Callable[[list[str], str | None, Actor | None], bool],
) -> tuple[int, dict[str, int], dict[str, int], float | None] | None:
    """`document_frequencies` through the document frequency memo, with
    the admitted rows' average BM25 length (None when the memo's inputs
    carry no lengths)."""
    entry, fresh, key, head = _current_inputs(self)
    known: dict[str, tuple[int, int, int]] = {}
    behind: dict[str, tuple[int, int, int]] = {}
    with _DOC_FREQS_LOCK:
        for term in unique:
            masks = entry.terms.get(term)
            if masks is not None:
                entry.terms.move_to_end(term)
                (known if masks[2] == entry.version else behind)[term] = masks
    # The predicate runs on every call, once per group: it is not a
    # function of the store alone.
    admitted, length = _admitted_mask(entry, admit)
    found: dict[str, tuple[int, int, int]] = {}
    if admitted:
        for term in unique:
            if term in known:
                continue
            if term in behind:
                found[term] = _patched_masks(self, term, behind[term], entry)
            else:
                found[term] = (*self._term_masks(term, entry), entry.version)
    if (fresh or found) and self._memory_head() == head:
        self._keep_doc_freqs(key, entry, found, fresh=fresh)
    if not admitted:
        return None
    body_df: dict[str, int] = {}
    scope_df: dict[str, int] = {}
    for term in unique:
        body_mask, any_mask, _version = known.get(term) or found[term]
        body_count = (body_mask & admitted).bit_count()
        any_count = (any_mask & admitted).bit_count()
        if body_count:
            body_df[term] = body_count
        if any_count:
            scope_df[term] = any_count
    size = admitted.bit_count()
    average = length / size if entry.lengths is not None and size else None
    return size, body_df, scope_df, average


def _current_inputs(
    self: Store,
) -> tuple[_DocFreqInputs, bool, tuple[str, str], tuple[int, str]]:
    """The memo's inputs for this store at its memory head: the entry,
    whether this call made it, and the memo's key and the head it stands
    at. An entry kept at an older head is brought to this one by the
    record rows the log holds since (`_advanced_inputs`); with none kept,
    or one that cannot follow, the inputs are read from the store."""
    key = (str(self._path), self._store_id)
    head = self._memory_head()
    with _DOC_FREQS_LOCK:
        entry = _DOC_FREQS.get(key)
        if entry is not None and entry.head == head:
            _DOC_FREQS.move_to_end(key)
            return entry, False, key, head
    if entry is not None:
        advanced = _advanced_inputs(self, entry, head)
        if advanced is not None:
            return advanced, True, key, head
    return self._read_doc_freq_inputs(head), True, key, head


#: The log rows that move the memo's key (`_memory_head`).
_HEAD_KINDS = ("memory_put", "memory_delete", "home_put", "home_delete", INDEX_REBUILT)

#: Rows an entry follows before the inputs are read again: `changed` and
#: the work of bringing a term's masks up to date both grow with it.
_ADVANCE_ROWS = 256

#: Changed rows a term's masks are brought up to date for; past it the
#: term's two queries are read whole.
_PATCH_ROWS = 8

#: Rows of a term the patch reads from the lowest changed row number up
#: before it gives way to the whole read (`_patched_masks`).
_PATCH_WINDOW = 64


def _advanced_inputs(
    self: Store, entry: _DocFreqInputs, head: tuple[int, str]
) -> _DocFreqInputs | None:
    """`entry` brought to `head` by the record rows the log holds after
    the entry's own head, as a new entry; None when it has to be read
    from the store instead.

    A `memory_put` or a home row names the record it changed, and a
    record keeps its row number when it is written again (the upsert), so
    the rows the log names are read as they stand now and each takes its
    place: a new row a new position, a changed row its old one under the
    group its inputs now name. That is what a read of every row would
    hold, without reading the rows that did not change. Three things are
    not followed. A `memory_delete` names an id whose row number is gone
    with the row, and a rebuilt index re-spells the text the terms' hits
    are read from. An entry read without the digest carries no lengths to
    keep. And a log whose row at the entry's head no longer carries its
    MAC is another history."""
    if entry.lengths is None or entry.group_of is None or entry.length_of is None:
        return None
    seq, mac = entry.head
    if head[0] <= seq:
        return None
    conn = self._conn
    row = conn.execute("SELECT mac FROM log WHERE seq = ?", (seq,)).fetchone()
    if row is None or str(row[0]) != mac:
        return None
    marks = ",".join("?" * len(_HEAD_KINDS))
    ids: dict[str, None] = {}
    try:
        for kind, payload in conn.execute(
            f"SELECT kind, payload FROM log WHERE kind IN ({marks}) "
            "AND seq > ? AND seq <= ? ORDER BY seq",
            (*_HEAD_KINDS, seq, head[0]),
        ):
            if kind == "memory_put":
                record_id = json.loads(payload)["memory"]["id"]
            elif kind == "home_put":
                record_id = json.loads(payload)["home"]["record_id"]
            elif kind == "home_delete":
                record_id = json.loads(payload)["record_id"]
            else:
                return None
            ids[str(record_id)] = None
            if len(ids) + len(entry.changed) > _ADVANCE_ROWS:
                return None
    except (KeyError, TypeError, ValueError, RecursionError):
        return None
    if self.digest_mark(build=False) is None:
        return None
    rows: list[tuple[int, str, str | None, str | None, str | None, int]] = []
    wanted = list(ids)
    try:
        for start in range(0, len(wanted), _PROVENANCE_BATCH):
            chunk = wanted[start : start + _PROVENANCE_BATCH]
            rows.extend(
                (int(r[0]), str(r[1]), r[2], r[3], r[4], int(r[5]))
                for r in conn.execute(
                    "SELECT d.rid, d.scopes, h.project, d.client, d.model, d.dl "
                    "FROM digest_records d LEFT JOIN homes h ON h.record_id = d.id "
                    f"WHERE d.removed = 0 AND d.id IN ({','.join('?' * len(chunk))})",
                    chunk,
                )
            )
    except sqlite3.Error:
        return None

    index = dict(entry.index)
    group_of = array("i", entry.group_of)
    length_of = array("q", entry.length_of)
    groups = list(entry.groups)
    lengths = list(entry.lengths)
    keys = list(entry.keys)
    number_of = {key: number for number, key in enumerate(keys)}
    version = entry.version + 1
    changed = list(entry.changed)
    for rid, scopes_text, home_project, client, model, length in rows:
        scopes = _load_scopes(scopes_text)
        position = index.get(rid)
        if position is None:
            if scopes is None:
                continue
            position = len(index)
            index[rid] = position
            group_of.append(-1)
            length_of.append(0)
        else:
            was = group_of[position]
            if was >= 0:
                had_scopes, had_home, had_actor, mask = groups[was]
                groups[was] = (had_scopes, had_home, had_actor, mask & ~(1 << position))
                lengths[was] -= length_of[position]
            group_of[position] = -1
            length_of[position] = 0
        changed.append((version, rid, position))
        if scopes is None:
            continue
        group_key = (scopes_text, home_project, client, model)
        number = number_of.get(group_key)
        if number is None:
            actor = (
                Actor(client=client, model=model)
                if (client is not None or model is not None)
                else None
            )
            number = len(groups)
            number_of[group_key] = number
            keys.append(group_key)
            groups.append((list(scopes), home_project, actor, 0))
            lengths.append(0)
        now_scopes, now_home, now_actor, mask = groups[number]
        groups[number] = (now_scopes, now_home, now_actor, mask | (1 << position))
        lengths[number] += length
        group_of[position] = number
        length_of[position] = length
    with _DOC_FREQS_LOCK:
        terms = OrderedDict(entry.terms)
    return _DocFreqInputs(
        head=head,
        groups=tuple(groups),
        index=index,
        terms=terms,
        lengths=tuple(lengths),
        keys=tuple(keys),
        group_of=group_of,
        length_of=length_of,
        version=version,
        changed=tuple(changed),
    )


def _patched_masks(
    self: Store, term: str, masks: tuple[int, int, int], entry: _DocFreqInputs
) -> tuple[int, int, int]:
    """A term's masks, read at an older version of `entry`, as
    `Store._term_masks` reads them now: the two bits of each row changed
    since are set from what the FTS table says of that row.

    The table is asked for the term's rows from the lowest changed row
    number up, highest first. Written records take the highest numbers,
    so after a write that is the end of the term's list, which the table
    reaches without walking the rest: 35 µs for a term 5,500 rows hold,
    where asking for one row by number walks to it (185 µs) and the whole
    list takes a millisecond (ten times the owner's store). The term is
    read whole instead past `_PATCH_ROWS` changed rows, and when more
    than `_PATCH_WINDOW` of its rows stand at or above the lowest one,
    which is an old record written again."""
    body, either, seen = masks
    rows = dict.fromkeys(
        (rid, position) for version, rid, position in entry.changed if version > seen
    )
    if not rows:
        return body, either, entry.version
    if len(rows) > _PATCH_ROWS:
        return (*self._term_masks(term, entry), entry.version)
    low = min(rid for rid, _position in rows)
    quoted = '"' + term.replace('"', '""') + '"'

    def matching(match_expr: str) -> set[int] | None:
        found = [
            int(row[0])
            for row in self._conn.execute(
                "SELECT rowid FROM memories_fts WHERE memories_fts MATCH ? "
                "AND rowid >= ? ORDER BY rowid DESC LIMIT ?",
                (match_expr, low, _PATCH_WINDOW + 1),
            )
        ]
        return None if len(found) > _PATCH_WINDOW else set(found)

    # Either column first, with no column named: a phrase matches inside
    # one column, so these are the rows `_term_masks` finds in either. A
    # column filter is applied as the list is walked, so naming a column
    # the term never occurs in walks the whole list to find nothing; the
    # body is asked only when a changed row matched at all.
    in_either = matching(quoted)
    if in_either is None:
        return (*self._term_masks(term, entry), entry.version)
    in_body: set[int] = set()
    if any(rid in in_either for rid, _position in rows):
        found_in_body = matching(f"body_fts : {quoted}")
        if found_in_body is None:
            return (*self._term_masks(term, entry), entry.version)
        in_body = found_in_body
    for rid, position in rows:
        bit = 1 << position
        body = body | bit if rid in in_body else body & ~bit
        either = either | bit if rid in in_either else either & ~bit
    return body, either, entry.version


def _admitted_mask(
    entry: _DocFreqInputs,
    admit: Callable[[list[str], str | None, Actor | None], bool],
) -> tuple[int, int]:
    """The mask of the rows of `entry` whose group `admit` admits, and the
    sum of their BM25 lengths (0 where the entry carries none)."""
    admitted = 0
    length = 0
    for position, (scopes, home_project, actor, mask) in enumerate(entry.groups):
        if admit(list(scopes), home_project, actor):
            admitted |= mask
            if entry.lengths is not None:
                length += entry.lengths[position]
    return admitted, length


def admitted_rows(
    self: Store,
    rowids: Sequence[int],
    admit: Callable[[list[str], str | None, Actor | None], bool],
) -> list[int]:
    """Those of `rowids` (row numbers in `memories`) whose record `admit`
    admits, in the order given. `admit` is `document_frequencies`'s
    predicate over `(scopes, home project, actor)`, and the rows are
    decided from the document frequency memo's inputs, so no record is
    read to learn that a request does not admit it. A row whose scopes do
    not parse is admitted nowhere, as the statistics count it nowhere.

    A row the memo's inputs do not hold is decided from its own columns,
    in one statement per `_PROVENANCE_BATCH`: a record written after the
    inputs were read, and a row no log row put in the table, which a
    search still delivers under the label its provenance read gives it
    (``unaccounted``). Inside a transaction every row is decided that
    way."""
    wanted = [int(r) for r in rowids]
    if not wanted:
        return []
    return _admitter(self, admit)(wanted)


def _admitter(
    self: Store,
    admit: Callable[[list[str], str | None, Actor | None], bool],
) -> Callable[[list[int]], list[int]]:
    """`admitted_rows` for one predicate, with the memo's inputs brought
    current here, once: what it returns decides rows from them and reads
    only the rows they do not hold, so it begins no write."""
    if self._tx_depth or self._conn.in_transaction:
        return lambda wanted: _admitted_rows_read(self, wanted, admit)
    entry, fresh, key, head = _current_inputs(self)
    admitted, _ = _admitted_mask(entry, admit)
    if fresh and self._memory_head() == head:
        self._keep_doc_freqs(key, entry, {}, fresh=True)
    bits = admitted.to_bytes((len(entry.index) + 7) // 8 or 1, "little")
    index = entry.index

    def decide(wanted: list[int]) -> list[int]:
        unknown = [rid for rid in wanted if rid not in index]
        read = set(_admitted_rows_read(self, unknown, admit)) if unknown else set()
        out: list[int] = []
        for rid in wanted:
            position = index.get(rid)
            if position is None:
                if rid in read:
                    out.append(rid)
            elif bits[position >> 3] & (1 << (position & 7)):
                out.append(rid)
        return out

    return decide


def ranked_admitted_rows(
    self: Store,
    text: str,
    admit: Callable[[list[str], str | None, Actor | None], bool],
    *,
    size: int,
    batch: int,
) -> list[int]:
    """The first `size` rows of `ranked_rows(text)` that `admit` admits,
    from one statement read `batch` rows at a time, so the index ranks
    the matches once and the rows past the last batch needed are never
    read. The memo's inputs are brought current before the statement
    opens (`_admitter`), which may write the digest; nothing writes while
    it is open (`_ranked_batches`)."""
    decide = _admitter(self, admit)
    out: list[int] = []
    batches = _ranked_batches(self, text, batch)
    try:
        for rows in batches:
            out.extend(decide(rows))
            if len(out) >= size:
                break
    finally:
        batches.close()
    return out[:size]


def admitted_share(
    self: Store,
    admit: Callable[[list[str], str | None, Actor | None], bool],
) -> tuple[int, int] | None:
    """How many of the store's memory rows `admit` admits, and how many
    rows there are, from the document frequency memo's inputs: the
    predicate runs once per group and no row is read. None inside a
    transaction, where the memo is not consulted."""
    if self._tx_depth or self._conn.in_transaction:
        return None
    entry, fresh, key, head = _current_inputs(self)
    admitted, _ = _admitted_mask(entry, admit)
    if fresh and self._memory_head() == head:
        self._keep_doc_freqs(key, entry, {}, fresh=True)
    return admitted.bit_count(), len(entry.index)


def _admitted_rows_read(
    self: Store,
    wanted: list[int],
    admit: Callable[[list[str], str | None, Actor | None], bool],
) -> list[int]:
    """`admitted_rows` from the rows' own admission inputs."""
    out: list[int] = []
    for start in range(0, len(wanted), _PROVENANCE_BATCH):
        chunk = wanted[start : start + _PROVENANCE_BATCH]
        rows = {
            int(row["rid"]): row
            for row in self._conn.execute(
                f"{_ADMISSION_INPUTS} WHERE m.rowid IN ({','.join('?' * len(chunk))})",
                chunk,
            )
        }
        for rid in chunk:
            row = rows.get(rid)
            if row is None:
                continue
            scopes = _load_scopes(row["scopes_json"])
            if scopes is None:
                continue
            client, model = row["actor_client"], row["actor_model"]
            actor = (
                Actor(client=client, model=model)
                if (client is not None or model is not None)
                else None
            )
            if admit(list(scopes), row["home_project"], actor):
                out.append(rid)
    return out


def _keep_doc_freqs(
    key: tuple[str, str],
    entry: _DocFreqInputs,
    found: dict[str, tuple[int, int, int]],
    *,
    fresh: bool,
) -> None:
    """Store `entry`, made at the store's current memory head, or add
    `found` to the entry already kept at that head."""
    with _DOC_FREQS_LOCK:
        current = _DOC_FREQS.get(key)
        if current is not entry:
            # A kept entry was replaced or dropped since this call read
            # it, or another connection kept one at this head first:
            # its masks index its own scan, so `found` is not merged.
            if not fresh or (current is not None and current.head == entry.head):
                return
            _DOC_FREQS[key] = entry
        entry.terms.update(found)
        for term in found:
            entry.terms.move_to_end(term)
        while len(entry.terms) > DOC_FREQ_TERMS:
            entry.terms.popitem(last=False)
        _DOC_FREQS.move_to_end(key)
        while len(_DOC_FREQS) > DOC_FREQ_STORES:
            _DOC_FREQS.popitem(last=False)


def declared_scopes(self: Store, record_ids: Sequence[str]) -> dict[str, list[str]]:
    """``{id: scopes}`` for the memories and episodes asked, as written;
    an id that is neither (a removed memory) is absent. What
    `membership.Membership.homes` reads a global record's named
    projects from."""
    wanted = list(dict.fromkeys(record_ids))
    out: dict[str, list[str]] = {}
    for table in ("memories", "episodes"):
        for start in range(0, len(wanted), _PROVENANCE_BATCH):
            batch = wanted[start : start + _PROVENANCE_BATCH]
            placeholders = ",".join("?" * len(batch))
            for row in self._conn.execute(
                f"SELECT id, scopes_json FROM {table} WHERE id IN ({placeholders})",
                batch,
            ):
                scopes = _load_scopes(row["scopes_json"])
                if scopes is not None:
                    out[str(row["id"])] = [str(scope) for scope in scopes]
    return out


def pending_conflict_pairs(self: Store) -> list[tuple[str, str, str]]:
    """``(a_id, b_id, pair id)`` for every conflict row whose status is
    ``pending``, whatever the detector: the recall surface's disputed
    mark, one query per brief and per prompt."""
    return [
        (str(row["a_id"]), str(row["b_id"]), str(row["id"]))
        for row in self._conn.execute(
            "SELECT a_id, b_id, id FROM conflicts WHERE status = 'pending' ORDER BY id"
        )
    ]


def open_conflict_pairs(self: Store) -> list[tuple[str, str, str]]:
    """The conflict pairs that still ask something: both memories are active
    and neither replaces the other. A side that was removed, forgotten or
    replaced leaves nothing to choose between, and its row stays pending
    until a scan drops it (`conflicts.upsert_scan`). A pair the user ruled a
    contradiction asks until one of the two is dealt with: while the
    ``contradicts`` link stands and both say what was judged."""
    rows = self._conn.execute(
        "SELECT id, a_id, b_id, status, verdict_hash_a, verdict_hash_b "
        "FROM conflicts AS c WHERE (status = 'pending' OR status = 'confirmed' "
        "AND EXISTS (SELECT 1 FROM memory_links WHERE type = 'contradicts' "
        "AND ((source_id = c.a_id AND target_id = c.b_id) "
        "OR (source_id = c.b_id AND target_id = c.a_id)))) "
        "AND EXISTS (SELECT 1 FROM memories WHERE id = c.a_id) "
        "AND EXISTS (SELECT 1 FROM memories WHERE id = c.b_id) "
        "AND NOT EXISTS (SELECT 1 FROM memory_links WHERE type = 'supersedes' "
        "AND ((source_id = c.a_id AND target_id = c.b_id) "
        "OR (source_id = c.b_id AND target_id = c.a_id))) ORDER BY id"
    ).fetchall()
    judged = [row for row in rows if row["status"] == "confirmed"]
    changed: set[str] = set()
    if judged:
        # Imported here: `conflicts` reads this module's queries.
        from .conflicts import _body_hash

        ids = list({row[side] for row in judged for side in ("a_id", "b_id")})
        says = {memory.id: _body_hash(memory.body) for memory in self.light_by_ids(ids)}
        changed = {
            row["id"]
            for row in judged
            for side in ("a", "b")
            if row[f"verdict_hash_{side}"] not in (None, says.get(row[f"{side}_id"]))
        }
    return [
        (str(row["a_id"]), str(row["b_id"]), str(row["id"]))
        for row in rows
        if row["id"] not in changed
    ]


def contradicted_at(self: Store, memory_ids: Sequence[str]) -> dict[str, datetime]:
    """The newest ``use`` event with outcome ``contradicted`` naming
    each of `memory_ids`, by id; ids never contradicted are absent.
    Every session and the whole log count, since a contradiction stays
    open until the record is updated or verified, however long ago it
    was recorded.

    The ``use`` rows are read once per store object and then only past
    the last row read (`_contradictions`): the log only grows, so what
    earlier rows said still stands, and a prompt does not walk every
    ``use`` row the store ever took to learn that nothing new was
    contradicted."""
    wanted = set(memory_ids)
    if not wanted:
        return {}
    newest = _contradictions(self)
    return {memory_id: newest[memory_id] for memory_id in wanted if memory_id in newest}


def _contradictions(self: Store) -> dict[str, datetime]:
    """Every contradicted id with its newest stamp, read from the ``use``
    rows through the log's kind index (`_newest_stamps`). The outcome is
    filtered in SQL, so the rows of every other outcome (nearly all of
    them) are never parsed here."""
    return _newest_stamps(
        self,
        "_contradicted_held",
        "kind = 'use'",
        "json_extract(payload, '$.outcome') = 'contradicted'",
        lambda fields: (
            fields.get("ids") or fields.get("memory_ids")
            if fields.get("outcome") == "contradicted"
            else None
        ),
    )


def renewed_at(self: Store, memory_ids: Sequence[str]) -> dict[str, datetime]:
    """The last time each of `memory_ids` was opened (a ``show`` row), put
    back in force by the user (a ``restore`` row that is no refusal) or used by
    a reply (a ``use`` row whose outcome is ``applied`` or
    ``corrected`` and which the server did not write by itself, ``auto``),
    by id; ids never opened or used are absent. What `lifetimes` reads on
    a prompt, kept like `contradicted_at`'s answer."""
    wanted = set(memory_ids)
    if not wanted:
        return {}
    newest = _newest_stamps(
        self,
        "_renewed_held",
        "kind IN ('show', 'use', 'restore')",
        "(kind = 'show' OR (kind = 'restore' AND "
        "json_type(payload, '$.status') IS NULL) OR (json_extract(payload, '$.outcome') "
        "IN ('applied', 'corrected') "
        "AND json_type(payload, '$.auto') IS NOT 'true'))",
        lambda fields: (
            (fields.get("ids") or fields.get("memory_ids"))
            if "outcome" in fields
            else [fields.get("id")]
        ),
    )
    return {memory_id: newest[memory_id] for memory_id in wanted if memory_id in newest}


def _newest_stamps(
    self: Store,
    memo: str,
    kinds: str,
    where: str,
    read_ids: Callable[[dict[str, Any]], Any],
) -> dict[str, datetime]:
    """Every id `read_ids` reads off the payload of a log row that is of
    `kinds` and passes `where`, with the newest stamp of such a row. The
    store object keeps the answer under `memo` with the sequence number and
    MAC of the last row it covers. A call reads the rows after that one; a
    log whose row at that number no longer carries that MAC (a rollback, a
    replaced history) is read again from its start."""
    held = self.__dict__.get(memo)
    conn = self._conn
    head = conn.execute("SELECT seq, mac FROM log ORDER BY seq DESC LIMIT 1").fetchone()
    if head is None:
        return {}
    head_seq, head_mac = int(head[0]), str(head[1])
    after = 0
    newest: dict[str, datetime] = {}
    if held is not None:
        row = conn.execute(
            "SELECT mac FROM log WHERE seq = ?", (held["seq"],)
        ).fetchone()
        if row is not None and str(row[0]) == held["mac"]:
            if held["seq"] == head_seq:
                return dict(held["newest"])
            after, newest = int(held["seq"]), dict(held["newest"])
    for row in conn.execute(
        f"SELECT ts, payload FROM log WHERE {kinds} AND seq > ? AND seq <= ? "
        f"AND json_valid(payload) AND {where} ORDER BY seq",
        (after, head_seq),
    ):
        try:
            fields = json.loads(row["payload"])
        except (ValueError, RecursionError):
            continue
        ids = read_ids(fields) if isinstance(fields, dict) else None
        if not isinstance(ids, list):
            continue
        try:
            stamp = _dt(str(row["ts"]))
        except ValueError:
            continue
        for memory_id in ids:
            if isinstance(memory_id, str):
                previous = newest.get(memory_id)
                if previous is None or stamp > previous:
                    newest[memory_id] = stamp
    self.__dict__[memo] = {
        "seq": head_seq,
        "mac": head_mac,
        "newest": newest,
    }
    return dict(newest)


#: The outcomes a search's rejection note reads (`_response`).
_NEGATIVE_OUTCOMES = ("ignored", "contradicted")


def negative_uses(self: Store, since: datetime) -> list[dict[str, Any]]:
    """The ``use`` events stamped at or after `since` whose outcome is
    ``ignored`` or ``contradicted``, oldest first.

    A search asks this on every call, to say which of its hits were
    rejected lately, and about three ``use`` rows in a hundred are
    negative. So the rows are read once per store object and then only
    past the last row read, as `_contradictions` reads its own: the log
    only grows, and what earlier rows said still stands. The store object
    keeps the events with the sequence number and MAC of the last row
    they cover and the stamp they reach back to. A log whose row at that
    number no longer carries that MAC (a rollback, a replaced history),
    or a `since` before that stamp, reads the window again from its
    floor. The outcome is filtered in SQL, so the rows of every other
    outcome are never parsed here."""
    conn = self._conn
    head = conn.execute("SELECT seq, mac FROM log ORDER BY seq DESC LIMIT 1").fetchone()
    if head is None:
        return []
    head_seq, head_mac = int(head[0]), str(head[1])
    cut = _iso(since.astimezone(timezone.utc)).replace("+00:00", "Z")[:19]
    held = self.__dict__.get("_negative_held")
    events: list[dict[str, Any]] = []
    after: int | None = None
    if held is not None and held["cut"] <= cut:
        row = conn.execute(
            "SELECT mac FROM log WHERE seq = ?", (held["seq"],)
        ).fetchone()
        if row is not None and str(row[0]) == held["mac"]:
            after = int(held["seq"])
            events = [e for e in held["events"] if str(e.get("ts", ""))[:19] >= cut]
            if after == head_seq:
                held["events"], held["cut"] = events, cut
                return list(events)
    if after is None:
        floor = self._window_floor(cut, head_seq=head_seq)
        after = None if floor is None else floor - 1
    if after is not None:
        marks = ",".join("?" * len(_NEGATIVE_OUTCOMES))
        for raw in conn.execute(
            "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log "
            "WHERE kind = 'use' AND seq > ? AND seq <= ? AND ts >= ? "
            "AND json_valid(payload) "
            f"AND json_extract(payload, '$.outcome') IN ({marks}) ORDER BY seq",
            (after, head_seq, cut, *_NEGATIVE_OUTCOMES),
        ):
            event = self._event_from_raw(raw)
            if event is not None:
                events.append(event)
    self.__dict__["_negative_held"] = {
        "seq": head_seq,
        "mac": head_mac,
        "cut": cut,
        "events": events,
    }
    return list(events)


# -- the tokenizer the index is spelled by (ENG-100) ----------------------
#
# Each memory row keeps its index text (`body_fts`, `scopes_fts`) as this
# build's tokenizer spells its body and scopes
# (`search_lexicon.fts_index_text`), and the FTS5 table indexes that text, so a
# query matches a memory only while the tokenizer that spells the query is the
# one that spelled the row. The signed log names that tokenizer
# (`search_lexicon.tokenizer_fingerprint`): the `store_created` row from
# `Store.create`, then the `index_rebuilt` row of each re-spelling
# (`stored_fingerprint`); meta keeps a copy. Every open compares it with this
# build's (`reconciles_tokenizer`). The owner's writing open re-spells a store
# whose fingerprint differs (`rebuild_index`), in one write
# transaction, as the owner's open runs a store's schema steps
# (`store_versions.check_versions`); every other open says so once and
# searches the index as it stands, so a memory spelled by the old
# tokenizer may not be found until the owner's next open.

#: meta's key for the tokenizer the stored index text is spelled by.
TOKENIZER_FINGERPRINT_KEY = "tokenizer_fingerprint"

#: Why an index was spelled again, as its `index_rebuilt` row says: an
#: owner's open found it spelled by another tokenizer than this build's,
#: or `bettermemory index rebuild` was run.
REBUILT_FOR_TOKENIZER = "tokenizer"
REBUILT_FOR_REPAIR = "repair"

_P = ParamSpec("_P")

# The stores this process has said it searches under another tokenizer's
# spelling, or failed to re-spell, with the two fingerprints: said once,
# not at every connection a reader or a daemon's worker opens.
_DRIFT_TOLD: set[tuple[str, ...]] = set()
_DRIFT_TOLD_LOCK = threading.Lock()


@_caches.register
def _clear_drift_told() -> None:
    with _DRIFT_TOLD_LOCK:
        _DRIFT_TOLD.clear()


@dataclass(frozen=True)
class IndexRebuild:
    """One re-spelling of a store's index (`rebuild_index`), as its
    `index_rebuilt` row records it: why, the tokenizer fingerprints meta
    named before (None when it named none) and after, how many memory rows
    were read and how many of them changed their index text, the row's
    seq, and how long the write transaction ran, in seconds. The
    fingerprint before is the one the log named (`stored_fingerprint`)."""

    reason: str
    old_fingerprint: str | None
    new_fingerprint: str
    memories: int
    respelled: int
    seq: int
    seconds: float


def stored_fingerprint(conn: sqlite3.Connection) -> str | None:
    """The tokenizer the store's index text is spelled by, as the signed
    log names it last: the newest `index_rebuilt` row's `new_fingerprint`,
    or the `store_created` row's `tokenizer_fingerprint`. Both rows are in
    the MAC'd chain, so an edit of meta, which nothing signs, moves neither
    the fold's comparison nor a re-spelling. meta's copy only for a log
    that names none; None when meta has none either. Two indexed reads
    (`log_by_kind`)."""
    named: tuple[int, str] | None = None
    for kind, key in (
        (INDEX_REBUILT, "new_fingerprint"),
        (STORE_CREATED, TOKENIZER_FINGERPRINT_KEY),
    ):
        row = conn.execute(
            "SELECT seq, payload FROM log WHERE kind = ? ORDER BY seq DESC LIMIT 1",
            (kind,),
        ).fetchone()
        if row is None:
            continue
        try:
            payload = _load_json(row[1], None)
        except (ValueError, RecursionError):
            # Not JSON: `log verify` reads the row as tampered; the open
            # goes by the rows that name one.
            payload = None
        value = payload.get(key) if isinstance(payload, dict) else None
        if isinstance(value, str) and (named is None or int(row[0]) > named[0]):
            named = (int(row[0]), value)
    if named is not None:
        return named[1]
    row = conn.execute(
        "SELECT value FROM meta WHERE key = ?", (TOKENIZER_FINGERPRINT_KEY,)
    ).fetchone()
    return None if row is None else str(row[0])


def tokenizer_drift(conn: sqlite3.Connection) -> tuple[str | None, str] | None:
    """`(stored, live)` when the tokenizer the log names
    (`stored_fingerprint`) is not this build's
    (`search_lexicon.tokenizer_fingerprint`), None when they agree. Two indexed
    reads of the log; the live digest is computed once a process."""
    stored = stored_fingerprint(conn)
    live = tokenizer_fingerprint()
    return None if stored == live else (stored, live)


def cannot_write(store: Store) -> str | None:
    """Why this connection may not re-spell the index, or None when it
    may: it holds the key the log row is signed with, it was not opened
    read-only, and its versions let it write (``PRAGMA query_only`` off,
    `store_versions.check_versions`)."""
    if store._read_only:
        return "it was opened read-only"
    if not store.has_key:
        return "it was opened without the store's key"
    if store.conn.execute("PRAGMA query_only").fetchone()[0]:
        return "this build may only read the store"
    return None


def _first_told(*told: str) -> bool:
    with _DRIFT_TOLD_LOCK:
        if told in _DRIFT_TOLD:
            return False
        _DRIFT_TOLD.add(told)
        return True


#: What a drift warning names instead of the file the open read, while
#: set (`drift_named`).
_DRIFT_SUBJECT: contextvars.ContextVar[str | None] = contextvars.ContextVar(
    "_DRIFT_SUBJECT", default=None
)


@contextlib.contextmanager
def drift_named(subject: str) -> Iterator[None]:
    """While inside, an open that finds its index spelled by another
    tokenizer names `subject` instead of the file it opened, and says
    what holds for it: `backup verify` opens a private copy of a bundle's
    snapshot, whose path means nothing to its reader, and which no open
    of this build re-spells; a store restored from the bundle is
    re-spelled at its own owner's first open. Said once a process per
    subject and pair of fingerprints."""
    token = _DRIFT_SUBJECT.set(subject)
    try:
        yield
    finally:
        _DRIFT_SUBJECT.reset(token)


def _tell_drift(path: Path, stored: str | None, live: str, why: str) -> None:
    subject = _DRIFT_SUBJECT.get()
    if subject is not None:
        if _first_told(subject, stored or "", live):
            log.warning(
                "%s: its search index is spelled by tokenizer %s and this "
                "build's is %s; it is read as it stands, and a store restored "
                "from it is re-spelled at that store's first writing open by "
                "its owner",
                subject,
                (stored or "none")[:16],
                live[:16],
            )
        return
    if not _first_told(str(path), stored or "", live):
        return
    log.warning(
        "store %s: its search index is spelled by tokenizer %s and this "
        "build's is %s; this open does not re-spell it (%s), so a search may "
        "miss memories until the owner's next writing open does (the "
        "daemon's start, any writing command, or `bettermemory index rebuild`)",
        path,
        (stored or "none")[:16],
        live[:16],
        why,
    )


def settle_tokenizer(store: Store, *, owner: bool) -> IndexRebuild | None:
    """Compare the tokenizer `store`'s index is spelled by with this
    build's, and when they differ re-spell it at the owner's writing open
    (`owner`, the open's ``allow_rekey``, on a connection that may write:
    `cannot_write`), or else say so once (`_tell_drift`) and leave it.
    The rebuild never fails the open: whatever it raises (a busy or full
    store, or a row it cannot spell, such as scopes that are not text,
    which only an editor of the file writes), its transaction is rolled
    back (`Store._transaction`), the failure is said once a process,
    naming `bettermemory index rebuild`, and the store opens as it stands.
    Returns the rebuild, or None."""
    drift = tokenizer_drift(store.conn)
    if drift is None:
        return None
    stored, live = drift
    why = cannot_write(store) or (None if owner else "not the owner's writing open")
    if why is not None:
        _tell_drift(store.path, stored, live, why)
        return None
    try:
        return rebuild_index(store, reason=REBUILT_FOR_TOKENIZER)
    except Exception as exc:
        if not _first_told(str(store.path), stored or "", live, "failed"):
            return None
        log.warning(
            "store %s: its search index is spelled by tokenizer %s and this "
            "build's is %s, and re-spelling it failed (%s); a search may miss "
            "memories until a later writing open re-spells it, or "
            "`bettermemory index rebuild` does",
            store.path,
            (stored or "none")[:16],
            live[:16],
            exc,
        )
        return None


def reconciles_tokenizer(open_: Callable[_P, Store]) -> Callable[_P, Store]:
    """`Store.open`'s decorator: once the open has returned a store,
    whichever of its paths it took (a reader's, a reclaim, a rekey), its
    index's tokenizer is settled (`settle_tokenizer`) with the open's own
    ``allow_rekey`` as the owner's word. An exception the settling raises
    closes the store before it propagates."""

    # The owner's word is the caller's ``allow_rekey``, not whether the
    # open may write: an open `store_versions.check_versions` downgrades to a
    # reader sets ``PRAGMA query_only``, as it does whenever it downgrades,
    # and `cannot_write` reads that. A downgrade that left query_only off
    # would let this re-spell a store the open was told not to write.
    @functools.wraps(open_)
    def opened(*args: _P.args, **kwargs: _P.kwargs) -> Store:
        store = open_(*args, **kwargs)
        try:
            settle_tokenizer(store, owner=bool(kwargs.get("allow_rekey")))
        except BaseException:
            store.close()
            raise
        return store

    return opened


def _spelled(row: sqlite3.Row) -> tuple[str, str]:
    """A memory row's index text as this build spells it."""
    scopes = " ".join(_load_scopes(row["scopes_json"]) or [])
    return fts_index_text(str(row["body"])), fts_index_text(scopes)


def rebuild_index(store: Store, *, reason: str) -> IndexRebuild | None:
    """Re-spell `store`'s index with this build's tokenizer, in one write
    transaction (`Store._transaction`, ``BEGIN IMMEDIATE``: the store's
    write lock, held to the commit): every memory row's `body_fts` and
    `scopes_fts` is set from its body and scopes as
    `search_lexicon.fts_index_text` spells them now (only the rows whose text
    changes are written), the FTS5 table is rebuilt from those columns
    (``'rebuild'``), meta's `tokenizer_fingerprint` names this build's
    tokenizer, and one `index_rebuilt` row records it, so `log verify` and `log
    export` see it. No record changes: the fold applies no `index_rebuilt` row.

    To spell the text is most of the work, seconds in a large store. It is
    done before the lock is taken, so other writers don't wait for it, and
    under the lock only for a memory that was written meanwhile.

    With `reason` `REBUILT_FOR_TOKENIZER`, the tokenizer the log names is
    read again under the lock and a store another opener re-spelled while
    this one waited is left alone (None). A busy, full or failing store raises
    `sqlite3.Error` with nothing written; the caller says what it means."""
    started = time.monotonic()
    ahead: dict[tuple[Any, Any], tuple[str, str]] = {}
    if not store._tx_depth:
        for row in store.conn.execute("SELECT body, scopes_json FROM memories"):
            ahead[row["body"], row["scopes_json"]] = _spelled(row)
    with store._transaction() as tx:
        stored = stored_fingerprint(tx)
        live = tokenizer_fingerprint()
        if reason == REBUILT_FOR_TOKENIZER and stored == live:
            return None
        memories = 0
        changed: list[tuple[str, str, int]] = []
        for row in tx.execute(
            "SELECT rowid, body, scopes_json, body_fts, scopes_fts FROM memories"
        ):
            memories += 1
            body_fts, scopes_fts = ahead.get(
                (row["body"], row["scopes_json"])
            ) or _spelled(row)
            if body_fts != row["body_fts"] or scopes_fts != row["scopes_fts"]:
                changed.append((body_fts, scopes_fts, int(row["rowid"])))
        tx.executemany(
            "UPDATE memories SET body_fts = ?, scopes_fts = ? WHERE rowid = ?",
            changed,
        )
        tx.execute("INSERT INTO memories_fts(memories_fts) VALUES ('rebuild')")
        tx.execute(
            "INSERT INTO meta(key, value) VALUES (?, ?) "
            "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            (TOKENIZER_FINGERPRINT_KEY, live),
        )
        appended = store._append(
            tx,
            INDEX_REBUILT,
            {
                "reason": reason,
                "old_fingerprint": stored,
                "new_fingerprint": live,
                "memories": memories,
                "respelled": len(changed),
            },
            session=None,
        )
    rebuilt = IndexRebuild(
        reason=reason,
        old_fingerprint=stored,
        new_fingerprint=live,
        memories=memories,
        respelled=len(changed),
        seq=appended.seq,
        seconds=time.monotonic() - started,
    )
    log.info(
        "store %s: search index re-spelled (%s): tokenizer %s to %s, %d of %d "
        "memories re-spelled in %.3f s",
        store.path,
        reason,
        (stored or "none")[:16],
        live[:16],
        rebuilt.respelled,
        rebuilt.memories,
        rebuilt.seconds,
    )
    return rebuilt


# -- the index's integrity (ENG-100) --------------------------------------
#
# Nothing read a store's pages or compared its FTS5 index with the rows it
# indexes, so a torn page, or an index that lost a memory's entries (a
# write that bypassed the triggers, a damaged shadow page), dropped
# records from search without a word. `doctor` (its `index` check) and
# `backup verify` (on the bundle's snapshot) now run both checks:
# SQLite's ``PRAGMA quick_check``, and FTS5's ``integrity-check`` in the
# form that compares an external-content table's index with its content
# (rank 1; the plain form checks the index's own structure only). That
# command is an INSERT, which every read-only connection refuses
# (``mode=ro``, ``immutable``, ``query_only``: probed), and `doctor` and
# `backup verify` read through one; so it runs on a copy in memory of the
# indexed columns and the index's four shadow tables, made with the
# store's own table definition (its ``sqlite_master`` text, so a store
# whose FTS5 table an older schema defined is checked as it was built),
# and writes nothing beside the store.

#: How many problems `PRAGMA quick_check` is asked to list at most.
QUICK_CHECK_MESSAGES = 20

#: The start of an FTS5 table named ``memories_fts`` as ``sqlite_master``
#: keeps its definition: what the integrity check's copy is made with, and
#: the only statement from the file it runs.
_FTS_DEFINITION = re.compile(
    r"\s*CREATE\s+VIRTUAL\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?"
    r"[\"`\[]?memories_fts[\"`\]]?\s+USING\s+fts5\s*\(",
    re.I,
)

#: The shadow tables FTS5 keeps an external-content table's index in.
_FTS_SHADOWS = ("data", "idx", "docsize", "config")

#: The repairs the findings name.
REPAIR_PAGES = (
    "a page of the store file is damaged: restore the newest bundle that "
    "`bettermemory backup verify` reads ok with `bettermemory backup restore`, "
    "which keeps the damaged file aside; `bettermemory log verify` reads what "
    "the file still holds"
)
REPAIR_INDEX = (
    "run `bettermemory index rebuild`: it rebuilds the index from the "
    "memories, which a drift leaves as they are"
)
REPAIR_TOKENIZER = (
    "the owner's next writing open re-spells it (the daemon's next start, or "
    "any writing command); `bettermemory index rebuild` does it now"
)


@dataclass(frozen=True)
class IndexReport:
    """What the checks found on one store connection (`index_report`):
    `pages`, `PRAGMA quick_check`'s messages, empty when it reads ok;
    `fts`, what FTS5's integrity-check said, None when the index matches
    the rows; `tokenizer`, `(stored, live)` when meta names another
    tokenizer than this build's (`tokenizer_drift`); the memory rows
    copied; and how long the checks took, in seconds."""

    pages: tuple[str, ...]
    fts: str | None
    tokenizer: tuple[str | None, str] | None
    memories: int
    seconds: float


def quick_check(conn: sqlite3.Connection) -> tuple[str, ...]:
    """``PRAGMA quick_check``'s messages, at most `QUICK_CHECK_MESSAGES`,
    or none when the file reads ok: every page of every table and index
    read, without `integrity_check`'s comparison of each index with its
    table. A file too damaged to answer reads as the error SQLite gave."""
    try:
        rows = conn.execute(f"PRAGMA quick_check({QUICK_CHECK_MESSAGES})").fetchall()
    except sqlite3.DatabaseError as exc:
        return (str(exc),)
    messages = tuple(str(row[0]) for row in rows)
    return () if messages == ("ok",) else messages


def fts_integrity(conn: sqlite3.Connection) -> tuple[str | None, int]:
    """FTS5's integrity-check of `memories_fts` against the rows it
    indexes (``INSERT INTO memories_fts(memories_fts, rank) VALUES
    ('integrity-check', 1)``), run on a copy in memory of the memories'
    `rowid`, `body_fts` and `scopes_fts` and the four shadow tables, so it
    runs on a read-only connection and writes nothing beside the store.
    The copy's FTS5 table is made with the store's own definition, read
    from ``sqlite_master``: the tokenizer arguments it was built with are
    the ones its terms were split by, whatever this build's schema says,
    and `bettermemory index rebuild` keeps them too. A definition that is
    not an FTS5 table named ``memories_fts`` is not run. Returns what the
    check said (None when the index matches the rows, or why it could not
    be checked) and how many memory rows were copied."""
    try:
        row = conn.execute(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?",
            ("memories_fts",),
        ).fetchone()
    except sqlite3.DatabaseError as exc:
        return f"the index could not be read: {exc}", 0
    definition = None if row is None or row[0] is None else str(row[0])
    if definition is None or _FTS_DEFINITION.match(definition) is None:
        return "the store has no FTS5 table memories_fts to check", 0
    scratch = sqlite3.connect(":memory:", isolation_level=None)
    copied = 0
    try:
        scratch.execute(
            "CREATE TABLE memories("
            "rowid INTEGER PRIMARY KEY, body_fts TEXT, scopes_fts TEXT)"
        )
        try:
            scratch.execute(definition)
        except sqlite3.Error as exc:
            return f"the index's definition could not be made again: {exc}", copied
        scratch.execute("BEGIN")
        try:
            for row in conn.execute("SELECT rowid, body_fts, scopes_fts FROM memories"):
                scratch.execute(
                    "INSERT INTO memories(rowid, body_fts, scopes_fts) VALUES (?, ?, ?)",
                    tuple(row),
                )
                copied += 1
            for name in _FTS_SHADOWS:
                table = f"memories_fts_{name}"
                columns = [
                    str(r[1]) for r in scratch.execute(f"PRAGMA table_info({table})")
                ]
                listed = ", ".join(columns)
                scratch.execute(f"DELETE FROM {table}")
                scratch.executemany(
                    f"INSERT INTO {table}({listed}) "
                    f"VALUES ({', '.join('?' * len(columns))})",
                    (tuple(r) for r in conn.execute(f"SELECT {listed} FROM {table}")),
                )
        except sqlite3.DatabaseError as exc:
            return f"the index could not be read: {exc}", copied
        scratch.execute("COMMIT")
        try:
            scratch.execute(
                "INSERT INTO memories_fts(memories_fts, rank) "
                "VALUES ('integrity-check', 1)"
            )
        except sqlite3.DatabaseError as exc:
            return str(exc), copied
        return None, copied
    finally:
        scratch.close()


def index_report(store: Store) -> IndexReport:
    """The file's pages (`quick_check`), the FTS5 index against the rows
    (`fts_integrity`) and the tokenizer the index is spelled by
    (`tokenizer_drift`), on `store`'s connection, which may be read-only."""
    started = time.monotonic()
    conn = store.conn
    pages = quick_check(conn)
    fts, memories = fts_integrity(conn)
    try:
        drift = tokenizer_drift(conn)
    except sqlite3.DatabaseError:
        drift = None
    return IndexReport(pages, fts, drift, memories, time.monotonic() - started)


def _more(items: Sequence[str]) -> str:
    return f" (and {len(items) - 1} more)" if len(items) > 1 else ""


def doctor_check(directory: Path | None, report: IndexReport | None = None) -> Check:
    """`doctor`'s `index` check: `report`, the `index_report` the store
    check ran on its own read-only open (`doctor.check_store`, so a closed
    store is copied once, not twice), or else one run on a read-only open
    of the store at `directory` made here, and each problem a finding
    naming its repair. A damaged page
    fails (records are at stake); an index that does not match its rows
    and an index spelled by another tokenizer warn (the records are whole,
    and one command or the next writing open repairs it). A store that
    does not open, or that sits in a backup bundle, is the `store`
    check's failure, and this one reads "not checked"."""
    from .backup import bundle_manifest_beside
    from .doctor import FAIL, OK, WARN, Check, Finding, _from_findings, _not_checked
    from .store import STORE_FILENAME, Store

    if directory is None:
        return _not_checked(
            "index", "the store's directory is not known", "fix the config first"
        )
    path = directory / STORE_FILENAME
    if not path.is_file():
        if path.exists():
            return _not_checked(
                "index", "the store does not open", "fix the store first"
            )
        return Check("index", OK, "no store yet; its index is written with it")
    if bundle_manifest_beside(path) is not None:
        return _not_checked(
            "index", "the store is a backup bundle's file", "copy it out first"
        )
    if report is None:
        from .restore_lock import RestoreRunningError

        try:
            store = Store.open(path, read_only=True)
        except RestoreRunningError:
            return _not_checked(
                "index",
                "a restore of the store is running",
                "run `bettermemory doctor` again when the restore has finished",
            )
        except (ValueError, sqlite3.Error, OSError):
            return _not_checked(
                "index", "the store does not open", "fix the store first"
            )
        with store:
            report = index_report(store)
    live = tokenizer_fingerprint()
    details: dict[str, Any] = {
        "path": str(path),
        "quick_check": list(report.pages) or "ok",
        "fts_integrity": report.fts or "ok",
        "tokenizer_fingerprint": live,
        "stored_tokenizer_fingerprint": (
            live if report.tokenizer is None else report.tokenizer[0]
        ),
        "memories": report.memories,
        "seconds": round(report.seconds, 6),
    }
    findings: list[Finding] = []
    if report.pages:
        findings.append(
            Finding(
                FAIL,
                f"{path} has a damaged page (SQLite's quick_check: "
                f"{report.pages[0]}{_more(report.pages)})",
                REPAIR_PAGES,
            )
        )
    if report.fts is not None:
        findings.append(
            Finding(
                WARN,
                f"{path}'s search index does not match its memories (FTS5 "
                f"integrity-check: {report.fts}): a search can miss a memory, or "
                "offer one for words it does not hold",
                REPAIR_INDEX,
            )
        )
    if report.tokenizer is not None:
        stored, _ = report.tokenizer
        findings.append(
            Finding(
                WARN,
                f"{path}'s search index is spelled by tokenizer "
                f"{(stored or 'none')[:16]} and this build's is {live[:16]}: a "
                "search misses the memories the old one spelled",
                REPAIR_TOKENIZER,
            )
        )
    return _from_findings(
        "index",
        findings,
        ok_summary=(
            f"{path}: every page reads (quick_check) and the search index matches "
            f"its {report.memories} memories (FTS5 integrity-check)"
        ),
        details=details,
    )


def index_problems(store: Store) -> list[dict[str, Any]]:
    """`backup verify`'s problems from `index_report` on the bundle's
    snapshot. A damaged page is ``snapshot_unreadable``, the problem the
    verification gives when its own reads meet one (verdict `mismatched`,
    so `backup restore` refuses the bundle), with ``check`` naming
    quick_check. An index that does not match its rows is
    ``index_drift``, which leaves the verdict as it is: the records are
    whole, and `bettermemory index rebuild` repairs the restored store.
    A snapshot spelled by an older tokenizer is no problem: the restored
    store's owner's open re-spells it."""
    report = index_report(store)
    problems: list[dict[str, Any]] = []
    if report.pages:
        problems.append(
            {
                "problem": "snapshot_unreadable",
                "check": "quick_check",
                "detail": "; ".join(report.pages[:3]) + _more(report.pages[2:]),
            }
        )
    if report.fts is not None:
        problems.append(
            {
                "problem": "index_drift",
                "detail": report.fts,
                "repair": "restore it, then run `bettermemory index rebuild`",
            }
        )
    return problems


# -- the query planner's statistics (ENG-100) -----------------------------

#: The bits ``PRAGMA optimize`` runs with: 0x02, analyse the tables that
#: may benefit, and 0x10000, look at every table, not only those this
#: connection queried. The daemon's own connection queries little (its
#: workers' connections do the reading), so without 0x10000 it would
#: analyse nothing. SQLite added the bit in 3.46.0; an older one ignores it.
OPTIMIZE_MASK = 0x10002


def optimize(store: Store, *, why: str) -> bool:
    """``PRAGMA optimize`` on `store`'s connection, for the daemon (`why`:
    ``schedule`` or ``shutdown``, for the log). It analyses only a table
    whose statistics are missing or behind its size, under the bounded
    `analysis_limit` SQLite sets for it, so it is cheap: 2.4 ms the first
    time on 5,000 memories, 5.5 us when nothing needs it (ENG-100). An
    analysis writes ``sqlite_stat1``, which needs the write lock: the
    connection's busy timeout is 0 for the call, so a store another
    connection is writing is skipped rather than waited on, and the next
    run tries again. Returns whether it ran; a store busy, read-only by
    its versions or closed is logged and skipped."""
    started = time.monotonic()
    try:
        wait = store.busy_timeout
        store.set_busy_timeout(0)
        try:
            store.conn.execute(f"PRAGMA optimize({OPTIMIZE_MASK})")
        finally:
            store.set_busy_timeout(wait)
    except (sqlite3.Error, ValueError) as exc:
        log.info("store %s: PRAGMA optimize (%s) skipped: %s", store.path, why, exc)
        return False
    log.debug(
        "store %s: PRAGMA optimize (%s) in %.6f s",
        store.path,
        why,
        time.monotonic() - started,
    )
    return True


def optimize_apart(store: Store, why: str) -> bool:
    """`optimize` on a connection of its own (`Store.reopen`, busy timeout
    0), opened, run and closed on the calling thread: for a caller that
    must not block the thread `store`'s connection serves. The daemon
    runs it in its event loop's executor, since the first run on a store
    with no statistics counts every table (measured on synthetic stores:
    1.8 ms at 5,000 memories, 399 ms at 50,000, 1.8 s at 250,000).
    `PRAGMA optimize` looks at every table on any connection (0x10000),
    so a fresh one analyses what the daemon's would. A store that does
    not open again is logged and skipped. Returns whether it ran."""
    try:
        other = store.reopen(busy_timeout=0)
    except (sqlite3.Error, ValueError, OSError) as exc:
        log.info("store %s: PRAGMA optimize (%s) skipped: %s", store.path, why, exc)
        return False
    try:
        return optimize(other, why=why)
    finally:
        other.close()
