"""The `Store` methods of the telemetry rows, the event reads and the log.

Recording and importing events (`record_event`, `import_event`,
`record_migration`, `record_capture`), the event reads (`iter_events`,
`events_of_kinds`, `events_since`), and the log itself (`log_rows`,
`refold`, the replay that applies every mutation row through
`_apply_mutation` into a scratch database, and `log_verify`). Each method
is a function of `self: Store` that `Store` binds by name. It logs as
`bettermemory.store`. It imports `store_schema` and `store_rows`, and
`store` only for type checking.
"""

from __future__ import annotations

import contextlib
import functools
import json
import logging
import sqlite3
import time
from collections.abc import Callable, Collection, Iterator, Mapping
from datetime import datetime, timezone
from heapq import merge
from operator import itemgetter
from typing import TYPE_CHECKING, Any

from pydantic import ValidationError

from .erasure import without_gone
from .erasure_told import without_gone_names
from .events import _redact_event_fields, named_event_fields
from .identity import Actor
from .log import (
    CAPTURE_KINDS,
    MIGRATE_V8,
    LogRow,
    canonical_payload,
    is_erased,
    iter_rows,
    verify_chain,
)
from .outside_input import CONFIRMED_KIND
from .store_forget import has_synced
from .store_returned import confirming
from .store_schema import (
    FOLDED_TABLES,
    IMPORTED_FROM_V8,
    MEMBERSHIP_SCHEMA,
    MEMBERSHIP_TABLES,
    MUTATION_KINDS,
    SCHEMA,
    _NOT_TELEMETRY,
)
from .store_index import tokenizer_drift
from .store_rows import (
    INDEX_TEXT_COLUMNS,
    _apply_mutation,
    _event_from_columns,
    _iso,
    _key_label,
    _table_rows,
    event_import_payload,
)

if TYPE_CHECKING:
    from .store import Store

log = logging.getLogger("bettermemory.store")


# -- telemetry ----------------------------------------------------------


#: How long a retried event write sleeps before its next try, in seconds
#: (`record_event`'s ``attempts``): long enough for a long write run's
#: chunk boundary to come round (`store.CHUNK_YIELD_SECONDS`), short
#: beside the busy wait the try that failed has already spent.
EVENT_RETRY_PAUSE_SECONDS = 0.05

#: How the session of a row begins that a sync wrote (native
#: `store::exchange`), before the other device's name.
SYNC_SESSION = "sync:"


def _primary_code(exc: BaseException) -> int | None:
    """The SQLite primary result code `exc` carries, None for none."""
    code = getattr(exc, "sqlite_errorcode", None)
    if not isinstance(exc, sqlite3.OperationalError) or not isinstance(code, int):
        return None
    return code & 0xFF


def _busy(exc: BaseException) -> bool:
    """Another writer held the store (SQLITE_BUSY or SQLITE_LOCKED): the
    failure a later try of the same write can get past
    (`store.retryable_code`'s ``store_busy``)."""
    return _primary_code(exc) in (sqlite3.SQLITE_BUSY, sqlite3.SQLITE_LOCKED)


def _time_left(deadline: float | None) -> bool:
    """Whether another try fits before `deadline`: its pause and some
    wait for the lock. Always, without one."""
    if deadline is None:
        return True
    return deadline - time.monotonic() > EVENT_RETRY_PAUSE_SECONDS


@contextlib.contextmanager
def _waiting_until(store: Store, deadline: float | None) -> Iterator[None]:
    """Bound the connection's wait for the lock by `deadline` for the block,
    then give back the busy timeout it had. A connection inside another
    call's transaction already holds the lock and is left alone."""
    if deadline is None or store._tx_depth:
        yield
        return
    held = store.busy_timeout
    left = max(0.0, deadline - time.monotonic())
    if left >= held:
        yield
        return
    store.set_busy_timeout(left)
    try:
        yield
    finally:
        store.set_busy_timeout(held)


def record_event(
    self: Store,
    kind: str,
    *,
    session: str | None = None,
    actor: Actor | Mapping[str, Any] | None = None,
    best_effort: bool = True,
    attempts: int = 1,
    deadline: float | None = None,
    **fields: Any,
) -> LogRow | None:
    """One telemetry row. ``query`` and ``probe_query`` are redacted to
    a hash, a short preview and a length before the row is signed, as
    the v8 recorder redacted them. One that names a memory the store has
    forgotten keeps no free text (`erasure.without_gone`). With ``best_effort``
    a storage failure is logged and swallowed, so a measurement never fails the
    tool call it describes; without it the failure is raised. A write
    another writer's lock refused (`_busy`) is tried up to ``attempts``
    times in all, `EVENT_RETRY_PAUSE_SECONDS` apart, and once only inside
    another call's transaction, which already holds the lock (a busy
    there is not the lock's to give). With a ``deadline`` (a
    `time.monotonic()` reading: a hook body's, `events.within_hook_budget`)
    no try waits for the lock past it, and none is begun once it has
    passed but the first, which takes the lock only if it is free. A
    store open for reading only (its
    key not held here, `Store.key_state`, or opened read-only by its
    versions, SQLITE_READONLY) records no row of any class, with one
    warning, and its reads go on. A kind that names a mutation or a
    control row is a programming error and always raises."""
    if kind in _NOT_TELEMETRY:
        raise ValueError(f"{kind!r} is a mutation or control kind, not an event")
    if self._key is None:
        log.warning(
            "event %s not recorded: %s", kind, self.key_state.refusal(self._path)
        )
        return None
    payload: dict[str, Any] = _redact_event_fields(dict(fields))
    if actor is not None:
        record = actor.to_record() if isinstance(actor, Actor) else dict(actor)
        if record:
            payload.setdefault("actor", record)
    tries = 1 if self._tx_depth else max(1, attempts)
    for attempt in range(1, tries + 1):
        try:
            with _waiting_until(self, deadline), self._transaction() as tx:
                gone = functools.partial(self._forgotten_ids.is_gone, tx)
                said = without_gone(kind, payload, gone)
                if kind == "rename_scope":
                    said = without_gone_names(tx, said)
                if kind == CONFIRMED_KIND:
                    replaced = confirming(tx, str(said.get("id")))
                    self._name_moved(tx, replaced, session)
                return self._append(tx, kind, said, session=session)
        except (sqlite3.Error, OSError, RuntimeError) as exc:
            if attempt < tries and _busy(exc) and _time_left(deadline):
                log.info(
                    "event %s: the store was busy (%s); try %d of %d",
                    kind,
                    exc,
                    attempt + 1,
                    tries,
                )
                time.sleep(EVENT_RETRY_PAUSE_SECONDS)
                continue
            if not best_effort and _primary_code(exc) != sqlite3.SQLITE_READONLY:
                raise
            log.warning("event %s not recorded: %s", kind, exc)
            return None
    return None  # pragma: no cover - the loop returns or raises


def import_event(
    self: Store, event: Mapping[str, Any], *, imported_from: str = IMPORTED_FROM_V8
) -> LogRow:
    """One v8 event as a telemetry row under its original ``ts`` and
    ``session``, the rest of its fields as the payload plus
    ``imported_from``, query fields redacted (``event_import_payload``
    says exactly what). An event without a ``ts`` is stamped now.
    Raises rather than swallowing: a migration wants to know."""
    ts, session, kind, payload = event_import_payload(
        event, imported_from=imported_from
    )
    with self._transaction() as tx:
        return self._append(tx, kind, payload, session=session, ts=ts)


def imported_event_keys(
    self: Store, imported_from: str = IMPORTED_FROM_V8
) -> set[tuple[str, str | None, str, str]]:
    """``(ts, session, kind, payload text)`` of every telemetry row
    that names ``imported_from``: what a re-run of the importer skips.
    The payload text is the canonical one the row stores, so the
    caller compares ``canonical_payload`` of what it would write.

    A row is keyed with its free-text fields as the writer keeps them now
    (`events.named_event_fields`): an earlier build imported a v8 event
    with its control tokens as given, and the same event read again is
    written with each by its bare name (ENG-189), so without it a re-run
    imported every such event a second time (the round-2 review's
    migrate probe). A row the naming leaves as it is keeps its stored
    text."""
    needle = canonical_payload({"imported_from": imported_from})[1:-1]
    out: set[tuple[str, str | None, str, str]] = set()
    for row in self._conn.execute(
        "SELECT ts, session, kind, payload FROM log WHERE payload LIKE ? ORDER BY seq",
        (f"%{needle}%",),
    ):
        kind = str(row["kind"])
        if kind in _NOT_TELEMETRY:
            continue
        out.add(
            (
                str(row["ts"]),
                None if row["session"] is None else str(row["session"]),
                kind,
                _named_payload(str(row["payload"])),
            )
        )
    return out


def _named_payload(text: str) -> str:
    """A stored payload's text with its free-text fields named as the
    writer names them (`events.named_event_fields`); `text` itself when
    that changes nothing or it is no JSON object."""
    try:
        payload = json.loads(text)
    except (ValueError, RecursionError):
        return text
    if not isinstance(payload, dict):
        return text
    named = named_event_fields(payload)
    return text if named is payload else canonical_payload(named)


def iter_events(self: Store, since_seq: int = 0) -> Iterator[dict[str, Any]]:
    """The telemetry rows in the v8 event shape, seq order: ``ts``,
    ``session`` (when the row has one), ``kind``, then the payload's
    fields. Mutation and control rows are not events and are
    skipped; so are a row whose payload is not an object and a row a
    forget erased (`store_rows._event_from_columns`, which every event
    read goes through)."""
    for row in iter_rows(self._conn, since_seq):
        event = _event_from_columns(row.ts, row.session, row.kind, row.payload)
        if event is not None:
            yield event


def record_migration(
    self: Store,
    *,
    source: str,
    counts: Mapping[str, Any],
    session: str | None = None,
) -> LogRow:
    """The ``migrate_v8`` control row: which v8 directory was read and
    how much of it this run imports, written before the imports it
    counts so the log says what was attested when."""
    from . import __version__

    payload = {
        "imported_from": IMPORTED_FROM_V8,
        "source": source,
        "counts": dict(counts),
        "engine_version": __version__,
    }
    with self._transaction() as tx:
        return self._append(tx, MIGRATE_V8, payload, session=session)


def record_capture(
    self: Store,
    kind: str,
    payload: Mapping[str, Any],
    *,
    session: str | None = None,
    ts: str | None = None,
    guard: Callable[[], None] | None = None,
) -> LogRow:
    """One capture control row (`log.CAPTURE_KINDS`), written whether or
    not telemetry is on: `record_event` refuses control kinds, and the
    event readers skip them, so capture has this writer and
    `capture_rows` as its reader. `guard` runs inside the transaction,
    under the write lock, before the row is appended; whatever it
    raises aborts the write, which is how opening a batch is atomic
    per session. Inside a `batch` the row commits with the batch."""
    if kind not in CAPTURE_KINDS:
        raise ValueError(f"{kind!r} is not a capture kind")
    with self._transaction() as tx:
        if guard is not None:
            guard()
        return self._append(tx, kind, dict(payload), session=session, ts=ts)


def capture_rows(
    self: Store, kinds: Collection[str], *, since_seq: int = 0
) -> Iterator[LogRow]:
    """The capture rows of `kinds` after `since_seq`, in log order,
    read through the log's kind index."""
    names = sorted(set(kinds) & CAPTURE_KINDS)
    if not names:
        return
    placeholders = ",".join("?" * len(names))
    for raw in self._conn.execute(
        "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log "
        f"WHERE kind IN ({placeholders}) AND seq > ? ORDER BY seq",
        (*names, int(since_seq)),
    ):
        if is_erased(str(raw[4])):
            continue
        yield LogRow(
            int(raw[0]),
            str(raw[1]),
            None if raw[2] is None else str(raw[2]),
            str(raw[3]),
            str(raw[4]),
            str(raw[5]),
            str(raw[6]),
        )


#: The most strings `events_of_kinds` narrows by (`naming`): one
#: ``instr`` term each. A longer list reads every row of the kinds.
NAMING_BOUND = 200
#: The start of a window no row is stamped before. It is the whole log and
#: its floor is not looked up: that is a walk over every stamp, 25 ms on
#: 400,000 rows, which a session start made two or three times.
_WHOLE_LOG = "1970-01-01T00:00:00"


def events_of_kinds(
    self: Store,
    kinds: Collection[str],
    *,
    since: datetime,
    naming: Collection[str] | None = None,
) -> Iterator[dict[str, Any]]:
    """The telemetry rows of `kinds` stamped at or after `since`, in
    log order. The cut is `events_since`'s (the instant to the second,
    compared against the whole stamp), and so is the start: the window's
    floor, the first row so stamped (`_window_floor`). From there the
    log's kind index gives each kind's rows by sequence number, so a
    window at the log's end costs the rows of those kinds inside it and
    not every row the log ever held of them (at a hundred times the
    owner's store, 1.5 million rows walked for 2,480 returned).

    `naming` keeps only the rows whose payload text holds one of those
    strings, each as the log spells a string (`log.canonical_payload`):
    every row that names one in any field, and possibly a row that holds
    the same characters elsewhere, so the reader still decides what a row
    says. SQLite makes the test before a row is parsed, which is what a
    reader of a few records' events over a long window pays for (a
    search's rejection notes, thirty days of ``use`` rows). An empty
    `naming` reads nothing."""
    names = sorted(set(kinds))
    if not names:
        return
    needles: list[str] = []
    if naming is not None:
        needles = sorted({json.dumps(str(n), ensure_ascii=False)[1:-1] for n in naming})
        if not needles:
            return
        if len(needles) > NAMING_BOUND:
            needles = []
    cut = _iso(since.astimezone(timezone.utc)).replace("+00:00", "Z")[:19]
    floor = 0 if cut <= _WHOLE_LOG else self._window_floor(cut)
    if floor is None:
        return
    placeholders = ",".join("?" * len(names))
    held = ""
    if needles:
        held = "AND (" + " OR ".join(["instr(payload, ?) > 0"] * len(needles)) + ") "
    for raw in self._conn.execute(
        "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log "
        f"WHERE kind IN ({placeholders}) AND seq >= ? AND ts >= ? {held}"
        "ORDER BY seq",
        (*names, floor, cut, *needles),
    ):
        event = self._event_from_raw(raw)
        if event is not None:
            yield event


def session_events_of_kinds(
    self: Store, session: str, kinds: Collection[str]
) -> Iterator[dict[str, Any]]:
    """The telemetry rows of `kinds` recorded under `session`, in log
    order, whenever they were stamped: what a session's recall state
    is rebuilt from. Read through `log_by_session`, named by ``INDEXED
    BY`` because the planner otherwise takes the kind index and compares
    the session on every row the log holds of those kinds. A store
    without the index (schema step 6 has not run on it) refuses the
    hint; the rows are then read by that walk."""
    names = sorted(set(kinds))
    if not names:
        return
    placeholders = ",".join("?" * len(names))
    hinted = (
        "SELECT seq, ts, session, kind, payload, prev_mac, mac "
        "FROM log INDEXED BY log_by_session "
        f"WHERE session = ? AND kind IN ({placeholders}) ORDER BY seq"
    )
    try:
        rows = self._conn.execute(hinted, (session, *names))
    except sqlite3.OperationalError:
        rows = self._conn.execute(
            hinted.replace(" INDEXED BY log_by_session", ""), (session, *names)
        )
    for raw in rows:
        event = self._event_from_raw(raw)
        if event is not None:
            yield event


#: The sessions a row of which carries a harness session's stamp, by the
#: first row of each that can carry one: a server's stamp is fixed when it
#: starts. The recursion steps from one session to the next in
#: `log_by_session` and so reads one row a session, not every row.
_STAMPED_SESSIONS_SQL = (
    "WITH RECURSIVE every(name) AS ("
    "SELECT MIN(session) FROM log INDEXED BY log_by_session UNION ALL "
    "SELECT (SELECT MIN(session) FROM log INDEXED BY log_by_session "
    "WHERE session > every.name) FROM every WHERE every.name IS NOT NULL) "
    "SELECT name FROM every WHERE name IS NOT NULL AND instr((SELECT payload "
    "FROM log INDEXED BY log_by_session WHERE session = every.name AND kind IN "
    "('search', 'show', 'update', 'write') ORDER BY seq LIMIT 1), ?) > 0"
)


_LOG_COLUMNS = "seq, ts, session, kind, payload, prev_mac, mac"


def events_known_to(
    self: Store,
    kinds: Collection[str],
    *,
    naming: str,
    since: datetime,
    session: str,
    harness_session: str | None = None,
    numbered: bool = False,
) -> Iterator[dict[str, Any]]:
    """The telemetry rows of `kinds` that hold `naming` and tell what one
    session knew of it and who wrote it, in log order: its own rows, those
    a hook recorded under `harness_session`, those another server of that
    conversation stamped with it, and every ``write`` and ``update`` row
    since `since`, whosever it is. The texts a sync brought are among them
    (`texts_arrived`).

    `events_of_kinds` reads the same rows and every other session's
    searches, which are most of a log: over a second where 122,000 rows
    named one memory. Here a session's rows come through `log_by_session`
    and the writes through `log_by_kind`. A store without one of the
    indexes refuses the hint and is read as that does. `numbered` adds each
    row's ``seq``."""
    names = sorted(set(kinds))
    cut = _iso(since.astimezone(timezone.utc)).replace("+00:00", "Z")[:19]
    floor = self._window_floor(cut)
    if floor is None or not names:
        return
    sessions = {session}

    named = json.dumps(naming, ensure_ascii=False)[1:-1]
    these = f"kind IN ({','.join('?' * len(names))}) AND instr(payload, ?) > 0"
    try:
        if harness_session:
            stamp = json.dumps(harness_session, ensure_ascii=False)[1:-1]
            sessions.add(harness_session)
            sessions.update(
                str(row[0])
                for row in self._conn.execute(_STAMPED_SESSIONS_SQL, (stamp,))
            )
        rows = self._conn.execute(
            f"SELECT {_LOG_COLUMNS} FROM log "
            "WHERE seq IN (SELECT seq FROM log INDEXED BY log_by_session WHERE "
            f"session IN ({','.join('?' * len(sessions))}) UNION "
            "SELECT seq FROM log INDEXED BY log_by_kind "
            "WHERE kind IN ('update', 'write') AND seq >= ?) "
            f"AND {these} ORDER BY seq",
            (*sorted(sessions), floor, *names, named),
        )
    except sqlite3.OperationalError:
        rows = self._conn.execute(
            f"SELECT {_LOG_COLUMNS} FROM log WHERE seq >= ? AND {these} ORDER BY seq",
            (floor, *names, named),
        )
    known = ((int(raw["seq"]), self._event_from_raw(raw)) for raw in rows)
    for seq, event in merge(known, texts_arrived(self, naming), key=itemgetter(0)):
        if event is not None:
            if numbered:
                event["seq"] = seq
            yield event


#: What an update replaces whole, by its name in the log's events.
_PARTS = {"content": "body", "scopes": "scopes", "links": "links"}
_PART_SQL = (
    "coalesce(json_extract(payload, '$.memory.{0}'), "
    "json_extract(payload, '$.tombstone.{0}'))"
)

#: Each row that put the memory or its removal, and which of `_PARTS` are not
#: what they were in the one before. A row that was damaged is `log_verify`'s
#: to tell.
_TEXTS_SQL = (
    "SELECT seq, ts, session, "
    + ", ".join(
        f"{sql} IS NOT lag({sql}) OVER (ORDER BY seq) AS {part}"
        for part, sql in ((p, _PART_SQL.format(at)) for p, at in _PARTS.items())
    )
    + " FROM log WHERE kind IN ('memory_put', 'tombstone_put') "
    "AND instr(payload, ?1) > 0 AND CASE WHEN json_valid(payload) THEN "
    "coalesce(json_extract(payload, '$.memory.id'), "
    "json_extract(payload, '$.tombstone.id')) END = ?1 ORDER BY seq"
)

_CAME_SQL = (
    "SELECT max(seq) AS seq, ts, session FROM log "
    "WHERE kind IN ('memory_put', 'tombstone_put', 'version_put') AND seq > ? "
    "AND substr(session, 1, ?) = ? AND instr(payload, ?) > 0"
)


def texts_arrived(
    self: Store, memory_id: str, *, after: int = 0
) -> list[tuple[int, dict[str, Any]]]:
    """The rows past `after` by which a sync gave the memory another text,
    other scopes or other links than it had, each with its number, as the
    ``update`` of another session.
    No session here wrote them, so the log holds no such event: the device
    where the change was made has it. A text can come with its removal, and
    a restore here only brings it back.

    Where a forget erased what the memory said before its first row left,
    nothing says whether a text came, and the last row of a sync that names the
    memory counts: at most one ``stale`` reply too many."""
    if not has_synced(self._conn):
        return []
    came = self._conn.execute(
        _CAME_SQL, (after, len(SYNC_SESSION), SYNC_SESSION, memory_id)
    ).fetchone()
    if came["seq"] is None:
        return []
    out: list[tuple[int, dict[str, Any]]] = []
    puts = self._conn.execute(_TEXTS_SQL, (memory_id,)).fetchall()
    for raw in puts:
        by = str(raw["session"] or "").startswith(SYNC_SESSION)
        parts = [part for part in _PARTS if raw[part]]
        if by and parts and raw["seq"] > after:
            out.append((int(raw["seq"]), _as_update(raw, memory_id, parts)))
    if not out and puts and came["seq"] < puts[0]["seq"]:
        out.append((int(came["seq"]), _as_update(came, memory_id, list(_PARTS))))
    return out


def _as_update(raw: Any, memory_id: str, parts: list[str]) -> dict[str, Any]:
    event: dict[str, Any] = {"kind": "update", "id": memory_id, "ts": str(raw["ts"])}
    event |= {"fields": parts, "session": str(raw["session"])}
    return event


def body_at(self: Store, memory_id: str, seq: int, *, since: datetime) -> str | None:
    """The memory's text as it stood at the log row `seq`, off the last
    ``memory_put`` of it up to there, or None where the log has none from
    `since` on or a forget erased it."""
    cut = _iso(since.astimezone(timezone.utc)).replace("+00:00", "Z")[:19]
    floor = self._window_floor(cut)
    if floor is None:
        return None
    for raw in self._conn.execute(
        "SELECT payload FROM log WHERE kind = 'memory_put' AND seq BETWEEN ? AND ? "
        "AND instr(payload, ?) > 0 ORDER BY seq DESC",
        (floor, seq, memory_id),
    ):
        memory = json.loads(raw["payload"]).get("memory")
        # A memory that links to this one names it too.
        if isinstance(memory, dict) and memory.get("id") == memory_id:
            body = memory.get("body")
            return body if isinstance(body, str) else None
    return None


def events_after(
    self: Store, seq: int, kinds: Collection[str]
) -> Iterator[dict[str, Any]]:
    """The telemetry rows of `kinds` past the log row `seq`, in log order:
    what was recorded while a call ran. By the row number and not a stamp,
    which two processes take in one order and commit in another."""
    names = sorted(set(kinds))
    if not names:
        return
    for raw in self._conn.execute(
        "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log "
        f"WHERE seq > ? AND kind IN ({','.join('?' * len(names))}) ORDER BY seq",
        (seq, *names),
    ):
        event = self._event_from_raw(raw)
        if event is not None:
            yield event


# -- the event reads --------------------------------------------------------


def events_since(self: Store, since: datetime) -> Iterator[dict[str, Any]]:
    """The telemetry rows stamped at or after `since`, in log order:
    what a window read wants. The cut is the instant to the second,
    nineteen characters, compared against the whole stamp: both
    stamp spellings (``Z`` and ``+00:00``) share that prefix and a
    nineteen-character string sorts below any longer one that starts
    with it, so ``ts >= cut`` reads as a cut on the prefix. The read
    starts at the window's floor, the first row so stamped, found
    through the `log_by_ts` index (`_window_floor`), and walks the rows
    from there in log order, so a window at the log's end costs its
    own rows and not the log's (measured 0.07 ms against 2.1 ms for a
    100-row window on 34,000 rows). A reader of some kinds' rows asks
    `events_of_kinds`, which parses only those."""
    cut = _iso(since.astimezone(timezone.utc)).replace("+00:00", "Z")
    # Both spellings sort correctly against an ISO instant to the
    # second; a `Z` sorts after `+`, so the cut compares on the prefix.
    prefix = cut[:19]
    floor = self._window_floor(prefix)
    if floor is None:
        return
    for raw in self._conn.execute(
        "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log "
        "WHERE seq >= ? AND ts >= ? ORDER BY seq",
        (floor, prefix),
    ):
        event = self._event_from_raw(raw)
        if event is not None:
            yield event


def _window_floor(
    self: Store, prefix: str, *, head_seq: int | None = None
) -> int | None:
    """The sequence number of the first row stamped at or after `prefix`
    (at or before `head_seq` when given): where a window read starts.
    Found through `log_by_ts`, named by ``INDEXED BY`` because the
    planner otherwise takes the rows in sequence order for the MIN and
    reads most of the log for a window at its end (1.4 ms against
    4 µs on 34,000 rows). None when no row is stamped in the window.
    A row stamped later than the rows after it (an import, a clock set
    back) lowers the floor, and the read from it is then the scan it
    was before, never more. A store whose index is gone (it has been
    in the schema since 9.0.0rc1, and `open` re-creates nothing, so
    only a hand-altered one) refuses the hint; the floor is then read
    without it, by the scan every window read was before."""
    hinted = "SELECT MIN(seq) FROM log INDEXED BY log_by_ts WHERE ts >= ?"
    params: tuple[Any, ...] = (prefix,)
    if head_seq is not None:
        hinted += " AND seq <= ?"
        params = (prefix, head_seq)
    try:
        row = self._conn.execute(hinted, params).fetchone()
    except sqlite3.OperationalError:
        plain = hinted.replace(" INDEXED BY log_by_ts", "")
        row = self._conn.execute(plain, params).fetchone()
    value = None if row is None else row[0]
    return None if value is None else int(value)


def iter_events_backward(self: Store) -> Iterator[dict[str, Any]]:
    """The telemetry rows newest first."""
    for raw in self._conn.execute(
        "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log "
        "ORDER BY seq DESC"
    ):
        event = self._event_from_raw(raw)
        if event is not None:
            yield event


# -- the log ------------------------------------------------------------


def log_rows(self: Store, since_seq: int = 0) -> list[LogRow]:
    return list(iter_rows(self._conn, since_seq))


def refold(self: Store) -> dict[str, Any]:
    """Replay every mutation row into a scratch database and compare
    each folded table with the live one. ``unaccounted`` lists live
    rows the replay does not produce (planted or edited), ``missing``
    the replayed rows the live table lacks (deleted). A row whose
    payload cannot be applied is reported as ``payload_invalid`` and
    skipped. The membership tables are folded by the same replay and
    reported under ``membership``, table by table; a membership table
    the live store lacks (a read-only store an earlier build created)
    reads as empty.

    The replay spells each memory's index text (`INDEX_TEXT_COLUMNS`)
    with this build's tokenizer, so the live rows' text is compared only
    while the signed log names that tokenizer (the last `index_rebuilt`
    row, else `store_created`: `store_index.stored_fingerprint`): then an
    edit of the text alone reads as one of the row. While it names another
    (a store an older build wrote, before its owner's open re-spells it,
    `store_index.rebuild_index`), the two columns are left out on both
    sides, so a tokenizer change never reads as tampering (ENG-100). The
    FTS5 index itself is no table the fold compares: `doctor`'s `index`
    check and `backup verify` read it against the rows."""
    scratch = sqlite3.connect(":memory:", isolation_level=None)
    scratch.row_factory = sqlite3.Row
    problems: list[dict[str, Any]] = []
    try:
        scratch.executescript(SCHEMA)
        scratch.executescript(MEMBERSHIP_SCHEMA)
        scratch.execute("BEGIN")
        for row in iter_rows(self._conn):
            if row.kind not in MUTATION_KINDS or is_erased(row.payload):
                # A forgotten memory's rows put nothing: whether they may
                # be erased at all is the chain's to say (`log.row_stands`).
                continue
            try:
                payload = json.loads(row.payload)
                if not isinstance(payload, dict):
                    raise TypeError("payload is not an object")
                _apply_mutation(scratch, row.kind, payload, log_mac=row.mac)
            except (ValueError, KeyError, TypeError, ValidationError) as exc:
                problems.append(
                    {
                        "seq": row.seq,
                        "kind": row.kind,
                        "problem": "payload_invalid",
                        "detail": str(exc).splitlines()[0][:200],
                    }
                )
        scratch.execute("COMMIT")
        tables: dict[str, Any] = {}
        membership: dict[str, Any] = {}
        diverged = bool(problems)
        present = {
            str(r[0])
            for r in self._conn.execute(
                "SELECT name FROM sqlite_master WHERE type = 'table'"
            )
        }
        spelled_elsewhere = tokenizer_drift(self._conn) is not None
        for table in (*FOLDED_TABLES, *MEMBERSHIP_TABLES):
            skip = (
                INDEX_TEXT_COLUMNS if spelled_elsewhere and table == "memories" else ()
            )
            live = _table_rows(self._conn, table, skip=skip) if table in present else {}
            folded = _table_rows(scratch, table, skip=skip)
            unaccounted = sorted(
                (_key_label(table, k) for k, v in live.items() if folded.get(k) != v),
                key=str,
            )
            missing = sorted(
                (_key_label(table, k) for k in folded if k not in live), key=str
            )
            if unaccounted or missing:
                diverged = True
            report = tables if table in FOLDED_TABLES else membership
            report[table] = {
                "unaccounted": unaccounted,
                "missing": missing,
                "rows": len(live),
            }
        # In place: a connection `reopen` made shares this set, and a
        # worker may read it meanwhile. Add first, then drop the rest:
        # each step is one call on the set, and between them it holds
        # every id still unaccounted, never fewer.
        found = set(tables["memories"]["unaccounted"])
        self._unaccounted_memory_ids.update(found)
        self._unaccounted_memory_ids.intersection_update(found)
        return {
            "status": "diverged" if diverged else "ok",
            "tables": tables,
            "membership": membership,
            "problems": problems,
        }
    finally:
        scratch.close()


def log_verify(self: Store) -> dict[str, Any]:
    """The chain report merged with the fold: ``tampered`` when a row
    fails its MAC, the chain breaks, the head names a row the log no
    longer has, the origin anchor no longer matches it, or a table
    differs from the fold; ``unverifiable`` when a segment's key or
    the head is absent; ``ok`` otherwise. ``origin`` is the anchor
    check (`log.OriginCheck.to_dict`)."""
    chain = verify_chain(
        self._conn, keyring=self._keyring, current_fingerprint=self.key_fingerprint
    ).to_dict()
    fold = self.refold()
    problems = list(chain["problems"]) + list(fold["problems"])
    problems.sort(key=lambda p: (int(p["seq"]), str(p["problem"])))
    status = chain["status"]
    if fold["status"] != "ok":
        status = "tampered"
    return {
        "status": status,
        "path": str(self._path),
        "store_id": self._store_id,
        "key_fingerprint": self.key_fingerprint,
        "rows": chain["rows"],
        **({"erased": chain["erased"]} if "erased" in chain else {}),
        "segments": chain["segments"],
        "head": chain["head"],
        "origin": chain["origin"],
        "problems": problems,
        "fold": {
            "status": fold["status"],
            "tables": fold["tables"],
            "membership": fold["membership"],
        },
        "unaccounted_ids": list(fold["tables"]["memories"]["unaccounted"]),
    }
