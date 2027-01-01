"""The store's digest: what a write asks of every record, without loading them.

A write compares its body with every active and removed record (the dedup
gates, the supersession detector) and reads every record's scopes and
working directory (the scope check). Loading and tokenising the corpus for
each of those made a write's cost grow with the store. The digest keeps a
narrow row per record instead (`digest_records`: its raw content tokens,
their count, its claim size, its scopes and its working directory) and the
postings of those tokens (`digest_tokens`), so a write reads the few
records that can score and nothing else.

A search asks two things of every record it could rank: whether the
caller is admitted to it, and how long it is, for BM25's length average.
The row carries those too (the writer's declared client and model, and
`dl`, the length of the stream BM25 scores), so the ranking's statistics
are read from the digest's rows and never from the records
(`digest_admission_rows`).

A session's start asks which records can be standing and which wait for
a standing answer. The row carries the record's category and the sha256
of its body, the one a standing answer names, so both are read without a
body (`digest_ambient_ids`, `digest_unanswered_ids`).

Three rules keep it honest:

- It is derived. No log row carries it, no fold reads it, and a build that
  does not know it (an older release) leaves it alone. Dropping all three
  tables loses nothing: the next write builds them again.
- It follows the log. `digest_state` holds the sequence number and MAC of
  the last record mutation the digest has seen. A call first compares that
  with the log (`_mark`), and applies the mutation rows after it
  (`_ingest`) before it answers, whichever build wrote them. A different
  tokenizer, or a log whose row at that number no longer carries that MAC,
  rebuilds from the records.
- It never decides. `candidates` returns a superset of the records an
  exact scorer can act on (the bound is in its docstring); the scorers in
  `search_dedup` and `supersession` then run unchanged on that superset.
  Where the digest cannot be written (a store open for reading), every
  caller falls back to the full scan it replaces.
"""

from __future__ import annotations

import functools
import hashlib
import json
import logging
import math
import secrets
import sqlite3
from collections import Counter, OrderedDict, defaultdict
from collections.abc import Callable, Iterable, Iterator, Sequence, Set as AbstractSet
from datetime import datetime
from typing import TYPE_CHECKING, Any, NamedTuple, ParamSpec

from .search_dedup import (
    _CONTAINMENT_CEILING,
    _CONTAINMENT_MIN_TOKENS,
    MEDIUM_SIMILARITY,
    raw_content_tokens,
)
from .search_lexicon import (
    _STOPWORDS,
    _expand_kebab,
    _kebab_parts,
    _strip_stopwords,
    tokenize,
    tokenizer_fingerprint,
)
from .log import is_erased
from .models import Confidence
from .native_text import encoded_json, has_surrogates
from .store_rows import (
    UNREADABLE,
    _dt,
    _load_scopes,
    body_sha256,
    readable,
    text_of,
    whole,
)

if TYPE_CHECKING:
    from .models import Memory, TombstonedMemory
    from .store import Store

log = logging.getLogger("bettermemory.store")

#: The record mutations the digest follows: the kinds that put or delete a
#: row of `memories` or `tombstones`.
_KINDS = ("memory_put", "memory_delete", "tombstone_put", "tombstone_delete")

#: Records indexed per transaction while the digest is built, so a build on
#: a large store holds the write lock for one batch at a time.
_BUILD_BATCH = 2000

#: Ids per ``IN (...)`` list, under SQLite's oldest default variable limit.
_IN_CHUNK = 500

#: The digest's tables. The small columns stand before `tokens`, so a read
#: of them stops at the head of a row.
_SCHEMA = """
CREATE TABLE IF NOT EXISTS digest_records (
    doc INTEGER PRIMARY KEY,
    removed INTEGER NOT NULL DEFAULT 0,
    id TEXT NOT NULL DEFAULT '',
    rid INTEGER NOT NULL DEFAULT 0,
    n INTEGER NOT NULL DEFAULT 0,
    claim INTEGER NOT NULL DEFAULT 0,
    stamped INTEGER NOT NULL DEFAULT 0,
    dl INTEGER NOT NULL DEFAULT 0,
    client TEXT,
    model TEXT,
    category TEXT,
    sha TEXT NOT NULL DEFAULT '',
    scopes TEXT NOT NULL DEFAULT '[]',
    cwd TEXT NOT NULL DEFAULT '',
    tokens TEXT NOT NULL DEFAULT ''
);
CREATE UNIQUE INDEX IF NOT EXISTS digest_records_by_id ON digest_records(removed, id);
CREATE INDEX IF NOT EXISTS digest_records_by_category
    ON digest_records(removed, category);
CREATE TABLE IF NOT EXISTS digest_tokens (
    token TEXT NOT NULL DEFAULT '',
    doc INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (token, doc)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS digest_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL DEFAULT ''
) WITHOUT ROWID;
"""

_TABLES = ("digest_records", "digest_tokens", "digest_state")


class DigestDoc(NamedTuple):
    """One record as the digest holds it. `n` is the count of its raw
    content tokens; `claim` the count of its provenance-stripped body's
    when that body is claim-sized (`supersession.claim_sized`), else 0;
    `stamped` says the body carries a provenance stamp, so `tokens` (the
    whole body's) are not the stripped body's."""

    id: str
    n: int
    claim: int
    stamped: bool
    tokens: frozenset[str]


class _Features(NamedTuple):
    tokens: frozenset[str]
    claim: int
    stamped: bool
    dl: int


def _features(body: str) -> _Features:
    """What the digest keeps of a body: the token set the scorers read
    (`search_dedup.raw_content_tokens`), its claim size as the
    supersession detector reads it, and `dl`, the length of the stream
    BM25 scores (`search_bm25.compute_idf`: compounds beside their parts,
    stopwords out, repeats counted). The body is tokenised once."""
    from .supersession import _strip_provenance, claim_sized

    stream = tokenize(body)
    tokens = frozenset(_strip_stopwords(stream))
    dl = len(_strip_stopwords(_expand_kebab(stream)))
    stripped = _strip_provenance(body)
    stamped = stripped != body
    claim = 0
    if claim_sized(stripped):
        claim = len(raw_content_tokens(stripped)) if stamped else len(tokens)
    return _Features(tokens, claim, stamped, dl)


def expanded(tokens: AbstractSet[str]) -> set[str]:
    """`tokens` with every compound's parts beside it, stopword parts left
    out: every token `_pairwise_content_jaccard` can count for the body,
    whatever it is compared with. The postings hold this set, and a query
    asks with it."""
    out = set(tokens)
    for token in tokens:
        out.update(p for p in _kebab_parts(token) if p not in _STOPWORDS)
    return out


def near_pairs(
    token_sets: Sequence[AbstractSet[str]], threshold: float
) -> Iterator[tuple[int, int]]:
    """Every pair of indexes, in order, whose sets can score `threshold` or
    more; the rest is left out unscored, since a store of 15,000 memories
    has a hundred million pairs.

    Above `_CONTAINMENT_CEILING` a score is a pure Jaccard, so two sets that
    reach `threshold` share at least that part of either one's tokens. Each
    set is read rarest token first: the first one they share then stands
    before the last ``threshold * len(raw)`` of both, and only sets that
    share such a token, and that many in all, are paired. Any other
    threshold takes every pair."""
    if not _CONTAINMENT_CEILING < threshold <= 1.0:
        for i, one in enumerate(token_sets):
            if one:
                yield from (
                    (i, j) for j in range(i + 1, len(token_sets)) if token_sets[j]
                )
        return
    full = [expanded(raw) for raw in token_sets]
    held_by = Counter(token for tokens in full for token in tokens)
    least = [max(1, math.ceil(threshold * len(raw) - 1e-9)) for raw in token_sets]
    holders: defaultdict[str, list[int]] = defaultdict(list)
    near: list[tuple[int, int]] = []
    for i, tokens in enumerate(full):
        found: set[int] = set()
        by_rarity = sorted(tokens, key=lambda token: (held_by[token], token))
        for token in by_rarity[: max(0, len(tokens) - least[i] + 1)]:
            found.update(holders[token])
            holders[token].append(i)
        near += [
            (j, i) for j in found if len(tokens & full[j]) >= max(least[i], least[j])
        ]
    yield from sorted(near)


_FINGERPRINT: str | None = None

#: The tables' shape, named in the fingerprint: a digest built with other
#: columns is dropped and built again.
_SHAPE = "records: dl, client, model, category, sha; index: category"

#: Bodies whose features name the rules the digest was built under: a
#: compound, a stopword, a dotted number, a stamped claim and a body past
#: the claim size.
_PROBES = (
    "Claude-Code reads feature_flags from the daemon's config on 3.12.1.",
    "The and of to a an.",
    "Port moved to 9443.\n\n_(consolidate --llm --from-transcript: x)_",
    " ".join(f"word{i}." for i in range(120)),
)


def fingerprint() -> str:
    """The rules a digest row was computed under: the tokenizer's own
    fingerprint and what `_features` and `expanded` give the probes. A
    digest whose state names another is rebuilt."""
    global _FINGERPRINT
    if _FINGERPRINT is None:
        from . import supersession

        parts: list[Any] = [
            _SHAPE,
            tokenizer_fingerprint(),
            supersession.MAX_CLAIM_TOKENS,
            supersession.MAX_CLAIM_SENTENCES,
            supersession._SENTENCE_RE.pattern,
            supersession._PROVENANCE_RE.pattern,
        ]
        for probe in _PROBES:
            found = _features(probe)
            parts.append(
                [
                    sorted(found.tokens),
                    sorted(expanded(found.tokens)),
                    found.claim,
                    found.stamped,
                    found.dl,
                ]
            )
        text = json.dumps(parts, sort_keys=True, ensure_ascii=True)
        _FINGERPRINT = hashlib.sha256(text.encode("ascii")).hexdigest()
    return _FINGERPRINT


# -- the state ---------------------------------------------------------------


def _state(conn: sqlite3.Connection) -> dict[str, str] | None:
    """`digest_state` as a dict, or None for a store with no digest."""
    try:
        return {
            str(k): str(v)
            for k, v in conn.execute("SELECT key, value FROM digest_state")
        }
    except sqlite3.OperationalError:
        return None


def _set_state(conn: sqlite3.Connection, **values: str) -> None:
    conn.executemany(
        "INSERT OR REPLACE INTO digest_state(key, value) VALUES (?, ?)",
        list(values.items()),
    )


def _head(conn: sqlite3.Connection) -> int:
    """The sequence number of the log's last record mutation, 0 with none.
    One probe per kind on `log_by_kind`."""
    head = 0
    for kind in _KINDS:
        row = conn.execute(
            "SELECT seq FROM log WHERE kind = ? ORDER BY seq DESC LIMIT 1", (kind,)
        ).fetchone()
        if row is not None and int(row[0]) > head:
            head = int(row[0])
    return head


def _mac_at(conn: sqlite3.Connection, seq: int) -> str:
    if seq <= 0:
        return ""
    row = conn.execute("SELECT mac FROM log WHERE seq = ?", (seq,)).fetchone()
    return "" if row is None or row[0] is None else str(row[0])


def _built(conn: sqlite3.Connection, state: dict[str, str] | None) -> int | None:
    """The sequence number the digest has seen, or None when it has to be
    rebuilt: no digest, another fingerprint, a build that did not finish,
    or a log whose row at that number is not the one the digest saw."""
    if state is None or state.get("fingerprint") != fingerprint():
        return None
    seen = state.get("seq")
    if seen is None or not (seen.isascii() and seen.isdigit()) or len(seen) > 18:
        return None  # none, or no number a row can have
    if _mac_at(conn, int(seen)) != state.get("mac", ""):
        return None
    return int(seen)


# -- writing rows ------------------------------------------------------------


def _drop_entry(conn: sqlite3.Connection, doc: int, tokens: str) -> None:
    held = expanded(frozenset(tokens.split())) if tokens else set()
    conn.executemany(
        "DELETE FROM digest_tokens WHERE token = ? AND doc = ?",
        [(token, doc) for token in held],
    )
    conn.execute("DELETE FROM digest_records WHERE doc = ?", (doc,))


def _put_entry(
    conn: sqlite3.Connection,
    *,
    removed: bool,
    record_id: str,
    rid: int,
    body: str,
    scopes: str,
    cwd: str,
    client: str | None = None,
    model: str | None = None,
    category: str | None = None,
) -> None:
    """Write one record's digest row and postings, replacing any it had.
    `scopes`, `client` and `model` are the record row's own columns
    (``scopes_json``, ``actor_client``, ``actor_model``), kept as they are
    spelled there."""
    found = _features(body)
    old = conn.execute(
        "SELECT doc, tokens FROM digest_records WHERE removed = ? AND id = ?",
        (int(removed), record_id),
    ).fetchone()
    if old is not None:
        _drop_entry(conn, int(old[0]), str(old[1]))
    cursor = conn.execute(
        "INSERT INTO digest_records("
        "removed, id, rid, n, claim, stamped, dl, client, model, category, sha, "
        "scopes, cwd, tokens) "
        "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (
            int(removed),
            record_id,
            rid,
            len(found.tokens),
            found.claim,
            int(found.stamped),
            found.dl,
            client,
            model,
            category,
            body_sha256(body),
            scopes,
            cwd,
            " ".join(sorted(found.tokens)),
        ),
    )
    doc = cursor.lastrowid
    conn.executemany(
        "INSERT OR IGNORE INTO digest_tokens(token, doc) VALUES (?, ?)",
        [(token, doc) for token in sorted(expanded(found.tokens))],
    )


def _cwd_of(record: Memory | TombstonedMemory) -> str:
    """The record's working directory as the ``cwd`` column holds it: one
    whose name is not UTF-8, which a TEXT cannot, as an ASCII JSON string
    (`_cwd_from` reads it back). No absolute path starts with a quote."""
    cwd = (record.origin.cwd or "") if record.origin is not None else ""
    return encoded_json(cwd) if has_surrogates(cwd) else cwd


def _cwd_from(column: str) -> str:
    return str(json.loads(column)) if column.startswith('"') else column


def _index_record(conn: sqlite3.Connection, removed: bool, record_id: str) -> None:
    """Bring one id's digest row in `memories` (or `tombstones` under
    `removed`) to what that table holds now: written from the record as the
    store's own loader reads it, dropped when the table has no such row."""
    from .store_records import _MEMORY_SELECT, _TOMBSTONE_SELECT
    from .store_rows import _row_to_memory, _row_to_tombstone

    table = "tombstones" if removed else "memories"
    key = conn.execute(
        f"SELECT rowid FROM {table} WHERE id = ?", (record_id,)
    ).fetchone()
    if key is None:
        old = conn.execute(
            "SELECT doc, tokens FROM digest_records WHERE removed = ? AND id = ?",
            (int(removed), record_id),
        ).fetchone()
        if old is not None:
            _drop_entry(conn, int(old[0]), str(old[1]))
        return
    select = _TOMBSTONE_SELECT if removed else _MEMORY_SELECT
    row = conn.execute(select + " WHERE id = ?", (record_id,)).fetchone()
    record: Memory | TombstonedMemory = (
        _row_to_tombstone(row) if removed else _row_to_memory(row)
    )
    _put_entry(
        conn,
        removed=removed,
        record_id=record.id,
        rid=int(key[0]),
        body=record.body,
        scopes=text_of(row["scopes_json"]) or "",
        cwd=_cwd_of(record),
        client=readable(row["actor_client"]),
        model=readable(row["actor_model"]),
        category=readable(row["category"]),
    )


def _mutated_ids(conn: sqlite3.Connection, after: int) -> tuple[list[str], int]:
    """The ids the record mutations after sequence number `after` name, in
    first-seen order, and the last such row's number (`after` with none)."""
    marks = ", ".join("?" for _ in _KINDS)
    ids: dict[str, None] = {}
    last = after
    for row in conn.execute(
        f"SELECT seq, kind, payload FROM log WHERE kind IN ({marks}) AND seq > ? ORDER BY seq",
        (*_KINDS, after),
    ):
        last = int(row[0])
        if is_erased(str(row[2])):
            # A forgotten memory's: `drop_records` took it out already.
            continue
        payload = json.loads(row[2])
        kind = str(row[1])
        if kind == "memory_put":
            record_id = payload["memory"]["id"]
        elif kind == "tombstone_put":
            record_id = payload["tombstone"]["id"]
        else:
            record_id = payload["id"]
        ids[str(record_id)] = None
    return list(ids), last


def drop_records(conn: sqlite3.Connection, ids: Iterable[str]) -> None:
    """Take `ids`, which a forget has deleted, out of the digest whether or
    not it has read that far in the log (`store_forget`): the puts it would
    learn of them from are no longer there to read. Where a build was
    stopped before it had a state, all it left goes: nothing says what that
    holds, and the next build starts from nothing."""
    if _state(conn) is None:
        conn.execute("DROP TABLE IF EXISTS digest_records")
        conn.execute("DROP TABLE IF EXISTS digest_tokens")
        return
    for record_id in ids:
        for removed in (False, True):
            _index_record(conn, removed, record_id)


def _ingest(conn: sqlite3.Connection, after: int) -> None:
    """Apply the record mutations after `after` and move the state to the
    last of them."""
    ids, last = _mutated_ids(conn, after)
    for record_id in ids:
        for removed in (False, True):
            _index_record(conn, removed, record_id)
    if last != after:
        _set_state(conn, seq=str(last), mac=_mac_at(conn, last))


# -- the build ---------------------------------------------------------------


def _build(self: Store) -> bool:
    """Empty the digest and index every record, one batch per transaction.
    The first transaction names this build in the state and reads the log's
    head; a batch that finds another build's name stops, and that build
    finishes. False when this build stopped."""
    token = secrets.token_hex(8)
    with self._transaction() as conn:
        # Dropped, not emptied: a digest another build made may have other
        # columns, and CREATE TABLE IF NOT EXISTS would keep them.
        for table in _TABLES:
            conn.execute(f"DROP TABLE IF EXISTS {table}")
        for statement in _SCHEMA.split(";"):
            if statement.strip():
                conn.execute(statement)
        start = _head(conn)
        _set_state(conn, fingerprint=fingerprint(), build=token)
    for removed in (False, True):
        table = "tombstones" if removed else "memories"
        after = 0
        while True:
            with self._transaction() as conn:
                if (_state(conn) or {}).get("build") != token:
                    return False
                keys = conn.execute(
                    f"SELECT rowid, id FROM {table} WHERE rowid > ? ORDER BY rowid LIMIT ?",
                    (after, _BUILD_BATCH),
                ).fetchall()
                for _rowid, record_id in keys:
                    _index_record(conn, removed, str(record_id))
            if len(keys) < _BUILD_BATCH:
                break
            after = int(keys[-1][0])
    with self._transaction() as conn:
        if (_state(conn) or {}).get("build") != token:
            return False
        conn.execute("DELETE FROM digest_state WHERE key = 'build'")
        _set_state(conn, seq=str(start), mac=_mac_at(conn, start))
    return True


# -- the store's methods -----------------------------------------------------


def _mark(conn: sqlite3.Connection) -> str | None:
    """What the digest has seen, as one string, when that is the log's last
    record mutation; None when the digest is behind or has to be rebuilt."""
    state = _state(conn)
    seen = _built(conn, state)
    if seen is None or state is None or seen != _head(conn):
        return None
    return f"{seen}:{state.get('mac', '')}"


def digest_mark(self: Store, *, build: bool = True) -> str | None:
    """Bring the digest to the log's last record mutation and name the
    state it reached. None when it could not be (a store this open may not
    write, a busy lock, another process building it): the caller scans the
    records instead.

    With `build` false a digest that has to be built from the records is
    left as it is and the answer is None. A search or a hook asks that
    way: it applies the few rows a digest is behind by, and never pays
    for a build, which the owner's open and a write do."""
    try:
        mark = _mark(self._conn)
        if mark is not None:
            return mark
        if not build and _built(self._conn, _state(self._conn)) is None:
            return None
        with self._transaction() as conn:
            seen = _built(conn, _state(conn))
            if seen is not None:
                _ingest(conn, seen)
                return _mark(conn)
        if not build or not _build(self):
            return None
        with self._transaction() as conn:
            seen = _built(conn, _state(conn))
            if seen is None:
                return None
            _ingest(conn, seen)
            return _mark(conn)
    except (sqlite3.Error, OSError, KeyError, *UNREADABLE) as exc:
        log.warning(
            "store %s: the digest could not be brought current (%s)", self._path, exc
        )
        return None


def digest_sync(self: Store) -> bool:
    """`digest_mark`, as whether the digest is current."""
    return self.digest_mark() is not None


_P = ParamSpec("_P")


def keeps_digest(open_: Callable[_P, Store]) -> Callable[_P, Store]:
    """`Store.open`'s decorator: the owner's writing open (its
    ``allow_rekey``) brings the digest current before it returns, building
    it on a store that has none or one made under other rules. That is
    where the one build of an existing store is paid (0.5 s at 1,500
    records, 65 s at 150,000: bench/scale), as its schema steps are, so
    no search or hook waits for it. A reader's open leaves the digest as
    it is, and a store that cannot be written opens as it stands
    (`digest_mark` answers None and says why once). After it a piece of
    the usage rows nothing reads any more is emptied (`store_usage`), the file is
    cleared of what a forget had to leave (`store_forget.clear_left_residue`),
    and the copies of the store that stopped commands left are removed
    (`scratch`)."""
    from .scratch import sweep, sweep_restores
    from .store_forget import clear_left_residue
    from .store_usage import empty_some

    @functools.wraps(open_)
    def opened(*args: _P.args, **kwargs: _P.kwargs) -> Store:
        store = open_(*args, **kwargs)
        if kwargs.get("allow_rekey") and _may_write(store):
            store.digest_mark()
            empty_some(store)
            clear_left_residue(store)
            sweep()
            sweep_restores(store.path)
        return store

    return opened


def _may_write(store: Store) -> bool:
    """Whether this connection may write the digest: not opened
    read-only, holding the store's key, and not held to reading by its
    versions (``PRAGMA query_only``)."""
    if store._read_only or not store.has_key:
        return False
    return not store.conn.execute("PRAGMA query_only").fetchone()[0]


#: Answers kept per store while the records stand as they were read.
_MEMO_ENTRIES = 16


def digest_memo(self: Store, key: Any, compute: Callable[[], Any]) -> Any:
    """`compute()`, or what it returned for `key` earlier while no record
    has changed since. A write's review is several calls carrying one
    body; each asks the same questions of the same records. An answer of
    None (the digest was not available) is never kept."""
    mark = self.digest_mark()
    if mark is None:
        return compute()
    held: dict[str, Any] = self.__dict__.setdefault("_digest_held", {})
    if held.get("mark") != mark:
        held.clear()
        held["mark"] = mark
        held["answers"] = OrderedDict()
    answers: OrderedDict[Any, Any] = held["answers"]
    if key in answers:
        answers.move_to_end(key)
        return answers[key]
    answer = compute()
    if answer is not None:
        answers[key] = answer
        while len(answers) > _MEMO_ENTRIES:
            answers.popitem(last=False)
    return answer


def _share(conn: sqlite3.Connection, mark: str, tokens: AbstractSet[str]) -> None:
    """Fill ``temp.digest_shared`` with, for every record holding a token
    of `expanded(tokens)`, how many it holds, beside its kind and sizes.
    The three questions a write asks (active, removed, claims) read this
    one count, so it is taken once: the table names the query it holds in
    ``temp.digest_asked``, in the same transaction as its rows, so a
    rollback or a new connection never leaves a name without them."""
    query = sorted(expanded(tokens))
    asked = hashlib.sha256(
        (mark + "\n" + "\n".join(query)).encode("utf-8", "surrogatepass")
    ).hexdigest()
    try:
        row = conn.execute("SELECT asked FROM temp.digest_asked").fetchone()
        if row is not None and row[0] == asked:
            return
    except sqlite3.OperationalError:
        conn.execute(
            "CREATE TEMP TABLE IF NOT EXISTS digest_query(token TEXT PRIMARY KEY) WITHOUT ROWID"
        )
        conn.execute(
            "CREATE TEMP TABLE IF NOT EXISTS digest_shared("
            "doc INTEGER PRIMARY KEY, shared INTEGER, removed INTEGER, n INTEGER, claim INTEGER)"
        )
        conn.execute("CREATE TEMP TABLE IF NOT EXISTS digest_asked(asked TEXT)")
    conn.execute("DELETE FROM temp.digest_asked")
    conn.execute("DELETE FROM temp.digest_query")
    conn.execute("DELETE FROM temp.digest_shared")
    conn.executemany(
        "INSERT INTO temp.digest_query(token) VALUES (?)", [(token,) for token in query]
    )
    conn.execute(
        "INSERT INTO temp.digest_shared(doc, shared, removed, n, claim) "
        "SELECT s.doc, s.shared, d.removed, d.n, d.claim FROM ("
        "  SELECT p.doc AS doc, COUNT(*) AS shared "
        "  FROM temp.digest_query q JOIN digest_tokens p ON p.token = q.token "
        "  GROUP BY p.doc) s JOIN digest_records d ON d.doc = s.doc"
    )
    conn.execute("INSERT INTO temp.digest_asked(asked) VALUES (?)", (asked,))


def digest_candidates(
    self: Store,
    tokens: AbstractSet[str],
    *,
    removed: bool,
    floor: float,
    claims: bool = False,
) -> list[DigestDoc] | None:
    """Every record `_pairwise_content_jaccard` can score at `floor` or
    above against a body whose raw content tokens are `tokens`, and
    possibly more; None when the digest is not available.

    The bound. Let `shared` be the tokens of `expanded(tokens)` the record's
    postings hold, `n` the count of `tokens` and `m` the record's (its
    `claim` under `claims`, which also keeps to claim-sized records and
    compares their provenance-stripped bodies). The scorer's two sets are
    subsets of the two expanded sets and supersets of the two raw sets, so
    its intersection is at most `shared` and its union at least
    ``max(n, m)``. A Jaccard of `floor` therefore needs
    ``shared >= floor * max(n, m)``. Its containment score counts only when
    the smaller set has `_CONTAINMENT_MIN_TOKENS` tokens and the score is
    `MEDIUM_SIMILARITY` or more, which needs ``shared`` to reach both
    ``MEDIUM_SIMILARITY * _CONTAINMENT_MIN_TOKENS`` and
    ``MEDIUM_SIMILARITY * min(n, m)``. A record that meets neither cannot
    score, and is left out.
    """
    if not tokens:
        return None
    mark = self.digest_mark()
    if mark is None:
        return None
    conn = self._conn
    size = "s.claim" if claims else "s.n"
    n = len(tokens)
    # Whole numbers only: thousandths of the floor rounded down, which can
    # only admit more.
    floor_milli = int(floor * 1000)
    medium_milli = int(MEDIUM_SIMILARITY * 1000)
    contained = -(-medium_milli * _CONTAINMENT_MIN_TOKENS // 1000)
    try:
        _share(conn, mark, tokens)
        rows = conn.execute(
            "SELECT d.id, d.n, d.claim, d.stamped, d.tokens "
            "FROM temp.digest_shared s JOIN digest_records d ON d.doc = s.doc "
            f"WHERE s.removed = ? AND {size} > 0 AND ("
            f"  s.shared * 1000 >= ? * MAX(?, {size}) "
            f"  OR (s.shared >= ? AND s.shared * 1000 >= ? * MIN(?, {size})))",
            (int(removed), floor_milli, n, contained, medium_milli, n),
        ).fetchall()
        return [
            DigestDoc(
                id=str(row[0]),
                n=int(row[1]),
                claim=int(row[2]),
                stamped=bool(row[3]),
                tokens=frozenset(str(row[4]).split()),
            )
            for row in rows
        ]
    except sqlite3.Error as exc:
        log.warning("store %s: the digest could not be read (%s)", self._path, exc)
        return None


class DigestShare(NamedTuple):
    """One record `digest_candidates` would return, without its tokens:
    its sizes as `DigestDoc` names them, and `shared`, how many tokens of
    the asked body's expanded set its postings hold."""

    id: str
    n: int
    claim: int
    stamped: bool
    shared: int


def digest_shares(
    self: Store,
    tokens: AbstractSet[str],
    *,
    removed: bool,
    floor: float,
    claims: bool = False,
) -> list[DigestShare] | None:
    """The records `digest_candidates` returns for the same arguments,
    each with its shared count in place of its tokens; None when the
    digest is not available. A caller that ranks the records by what they
    can score (`search_dedup.similarity_bound`) reads the tokens of those
    it gets to (`digest_tokens_of`) and of no other."""
    if not tokens:
        return None
    mark = self.digest_mark()
    if mark is None:
        return None
    conn = self._conn
    size = "s.claim" if claims else "s.n"
    n = len(tokens)
    floor_milli = int(floor * 1000)
    medium_milli = int(MEDIUM_SIMILARITY * 1000)
    contained = -(-medium_milli * _CONTAINMENT_MIN_TOKENS // 1000)
    try:
        _share(conn, mark, tokens)
        rows = conn.execute(
            "SELECT d.id, d.n, d.claim, d.stamped, s.shared "
            "FROM temp.digest_shared s JOIN digest_records d ON d.doc = s.doc "
            f"WHERE s.removed = ? AND {size} > 0 AND ("
            f"  s.shared * 1000 >= ? * MAX(?, {size}) "
            f"  OR (s.shared >= ? AND s.shared * 1000 >= ? * MIN(?, {size})))",
            (int(removed), floor_milli, n, contained, medium_milli, n),
        ).fetchall()
        return [
            DigestShare(
                id=str(row[0]),
                n=int(row[1]),
                claim=int(row[2]),
                stamped=bool(row[3]),
                shared=int(row[4]),
            )
            for row in rows
        ]
    except sqlite3.Error as exc:
        log.warning("store %s: the digest could not be read (%s)", self._path, exc)
        return None


def digest_tokens_of(
    self: Store, ids: Iterable[str], *, removed: bool = False
) -> dict[str, frozenset[str]]:
    """The digest's token sets of the records among `ids`, by id: what
    `DigestDoc.tokens` holds for each. A record the digest no longer
    holds is absent."""
    wanted = list(dict.fromkeys(ids))
    out: dict[str, frozenset[str]] = {}
    for start in range(0, len(wanted), _IN_CHUNK):
        chunk = wanted[start : start + _IN_CHUNK]
        marks = ", ".join("?" for _ in chunk)
        for row in self._conn.execute(
            "SELECT id, tokens FROM digest_records "
            f"WHERE removed = ? AND id IN ({marks})",
            (int(removed), *chunk),
        ):
            out[str(row[0])] = frozenset(str(row[1]).split())
    return out


def digest_scope_groups(self: Store) -> list[tuple[list[str], str, int]] | None:
    """The active records' (scopes, working directory, count) groups, in
    the order `load_all` first meets each; None when the digest is not
    available. What `scope_match` reads in place of every record."""
    if self.digest_mark() is None:
        return None
    try:
        rows = self._conn.execute(
            "SELECT scopes, cwd, COUNT(*), MIN(rid) FROM digest_records "
            "WHERE removed = 0 GROUP BY scopes, cwd ORDER BY MIN(rid)"
        ).fetchall()
        return [
            (_load_scopes(whole(row[0])) or [], _cwd_from(str(row[1])), int(row[2]))
            for row in rows
        ]
    except sqlite3.Error as exc:
        log.warning("store %s: the digest could not be read (%s)", self._path, exc)
        return None


def digest_admission_rows(
    self: Store,
) -> list[tuple[int, str, str | None, str | None, str | None, int]] | None:
    """Every active record as a ranking's statistics read it: its row
    number in `memories`, its scopes as the row spells them, the project
    its ``homes`` row names (None for none), its writer's declared client
    and model, and its BM25 length. None when the digest is not current
    and applying the rows it is behind by does not make it so; it is never
    built here (`digest_mark`)."""
    if self.digest_mark(build=False) is None:
        return None
    try:
        return [
            (int(r[0]), str(r[1]), whole(r[2]), whole(r[3]), whole(r[4]), int(r[5]))
            for r in self._conn.execute(
                "SELECT d.rid, d.scopes, h.project, d.client, d.model, d.dl "
                "FROM digest_records d LEFT JOIN homes h ON h.record_id = d.id "
                "WHERE d.removed = 0"
            )
        ]
    except sqlite3.Error as exc:
        log.warning("store %s: the digest could not be read (%s)", self._path, exc)
        return None


def digest_ambient_ids(self: Store) -> list[str] | None:
    """The ids of the active records whose category is ``ambient``, read
    through the digest's index on category; None when the digest is not
    current (`digest_mark` with no build)."""
    if self.digest_mark(build=False) is None:
        return None
    try:
        return [
            str(r[0])
            for r in self._conn.execute(
                "SELECT id FROM digest_records WHERE removed = 0 AND category = ?",
                ("ambient",),
            )
        ]
    except sqlite3.Error as exc:
        log.warning("store %s: the digest could not be read (%s)", self._path, exc)
        return None


def digest_unanswered_ids(self: Store) -> list[str] | None:
    """The ids of the active records with no standing answer for the body
    they hold: no ``standing`` row, or one that names another body's
    sha256. None when the digest is not current or the store has no
    ``standing`` table; the caller then reads every record's row."""
    if self.digest_mark(build=False) is None:
        return None
    try:
        return [
            str(r[0])
            for r in self._conn.execute(
                "SELECT d.id FROM digest_records d "
                "LEFT JOIN standing s ON s.record_id = d.id "
                "WHERE d.removed = 0 "
                "AND (s.record_id IS NULL OR s.body_sha256 != d.sha)"
            )
        ]
    except sqlite3.Error:
        return None


def digest_unanswered_shas(self: Store) -> dict[str, str] | None:
    """The records of `digest_unanswered_ids`, each with the sha256 of its
    body; None where that answers None."""
    if self.digest_mark(build=False) is None:
        return None
    try:
        return {
            str(r[0]): str(r[1])
            for r in self._conn.execute(
                "SELECT d.id, d.sha FROM digest_records d "
                "LEFT JOIN standing s ON s.record_id = d.id "
                "WHERE d.removed = 0 "
                "AND (s.record_id IS NULL OR s.body_sha256 != d.sha)"
            )
        }
    except sqlite3.Error:
        return None


class LightRecord(NamedTuple):
    """The fields of a record a `SimilarHit` is built from, read without
    the rest of the row."""

    id: str
    scopes: list[str]
    confidence: str
    body: str
    created: datetime
    updated: datetime
    removed: datetime | None
    removed_reason: str | None


def light_records(
    self: Store, ids: Iterable[str], *, removed: bool
) -> list[LightRecord]:
    """`LightRecord`s of the records among `ids`, in the order the full
    loaders give them: row order for active records (`load_all`), most
    recently removed first for tombstones (`load_tombstones`). One that
    cannot be read is left out."""
    wanted = list(dict.fromkeys(ids))
    table = "tombstones" if removed else "memories"
    extra = ", removed, removed_reason" if removed else ""
    found: list[sqlite3.Row] = []
    for start in range(0, len(wanted), _IN_CHUNK):
        chunk = wanted[start : start + _IN_CHUNK]
        marks = ", ".join("?" for _ in chunk)
        found.extend(
            self._conn.execute(
                f"SELECT rowid, id, scopes_json, confidence, body, created, updated{extra} "
                f"FROM {table} WHERE id IN ({marks})",
                chunk,
            )
        )
    if removed:
        found.sort(
            key=lambda row: (str(row["removed"]), int(row["rowid"])), reverse=True
        )
    else:
        found.sort(key=lambda row: int(row["rowid"]))
    read = (_light_record(row, removed=removed) for row in found)
    return [record for record in read if record is not None]


def _light_record(row: sqlite3.Row, *, removed: bool) -> LightRecord | None:
    """The row's fields, or None where one of them cannot be read: a record
    damaged in the store's file is like no text, and keeps none from being
    saved."""
    scopes = _load_scopes(row["scopes_json"])
    if scopes is None:
        return None
    try:
        return LightRecord(
            id=str(row["id"]),
            scopes=scopes,
            confidence=Confidence(row["confidence"]).value,
            body=str(row["body"]),
            created=_dt(row["created"]),
            updated=_dt(row["updated"]),
            removed=_dt(row["removed"]) if removed else None,
            removed_reason=readable(row["removed_reason"]) if removed else None,
        )
    except UNREADABLE:
        return None


def bodies_of(self: Store, ids: Iterable[str]) -> dict[str, str]:
    """The bodies of the active records among `ids`, by id."""
    wanted = list(dict.fromkeys(ids))
    out: dict[str, str] = {}
    for start in range(0, len(wanted), _IN_CHUNK):
        chunk = wanted[start : start + _IN_CHUNK]
        marks = ", ".join("?" for _ in chunk)
        for row in self._conn.execute(
            f"SELECT id, body FROM memories WHERE id IN ({marks})", chunk
        ):
            body = text_of(row[1])
            if body is not None:
                out[str(row[0])] = body
    return out
