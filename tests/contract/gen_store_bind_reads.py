"""Fixture: the store's reads the objections and the show call through
(``store_bind_reads.jsonl``).

The native build binds them in
``native/crates/bettermemory-core/src/store_bind/`` (`StoreReads`, as
`response_objections::ObjectionStore` and `handlers::show::ShowStore`) and
ports `links_for_many` in ``store/index_reads.rs``. This pins them to the
reference's `Store.links_for_many`, `load_one`, `records_linking_to`,
`scopes_for`, `negative_uses`, `events_of_kinds`, `links_with_status` and
`can_verify`.

Each case calls them on a stand-in whose ``_conn`` is an in-memory SQLite
connection (``sqlite3.Row`` rows) holding the reference's schema, as
`gen_store_record_reads` builds it: its ``main`` store (the records
written by the reference's row writers `_write_memory_row` and
`_write_tombstone_row`), and here two more records whose links cover
every link type, a link both ways, a self link and NULL notes, and
``use`` and ``recall`` rows in the log in and out of the window. The
header holds the tables as written (``tables``, in
`gen_store_record_reads`' layout), which the native test inserts into its
own copy of the schema. A case is ``{"case", "sql", "calls", "out"}``:
``sql`` runs on a fresh copy before the calls (odd values the writers
never store: a BLOB link value, a text that is not UTF-8, a scope list
that is not a list), then every call runs on ONE stand-in, so
`negative_uses`' per-store memo carries from call to call.

An answer is ``{"ok": value}``; a raise is ``{"raised": class, "family":
family}``, the family being the one the objection reads' ``except``
clauses catch it as (``MemoryNotFound``, ``Tombstoned``, ``Os``,
``Sqlite``, or ``["Other", class]``), with ``"text": str(exc)`` for
MemoryNotFoundError and TombstonedError, whose texts reach the show's
refusal. Link rows are ``[type, other id, note]``, a BLOB value
``{"bytes": hex}``. Events are their ``json.dumps`` text. A record is
its canonical payload text. An argument holding a lone surrogate is
``{"cps": [...]}``; no case loads one (the refusal's text would hold
its ``repr``, whose run of backslashes the host-fact guard reads as a
UNC path; `store_bind_reads_robustness` holds it). The stand-in has no key: `trust_rows` answers None
and ``can_verify`` False (the trust half is `store_provenance`'s, pinned by
``store_provenance.jsonl``).

Every ``since`` is aware, so no answer reads the machine's zone (the
native test's local-offset closure is never asked). The ``sweep`` case
reads 1,011 ids over 3,000 links made by one SQL statement both sides
run, and records the answer's count and SHA-256 (`_sweep_digest`).

Gated on pydantic-core (``PYDANTIC_GATED``): a record is read through
the models, and a row the models refuse raises their ValidationError.
Not on the Python release, the Unicode version, the platform or SQLite:
every text compared is the product's own or a ``repr`` of an ASCII str
(a BLOB reason's ``repr`` of ASCII bytes among them), and the bodies are
ASCII. The ``sweep`` case binds 1,011 ids in one ``IN``: above 999, the
limit some SQLite builds set (stated difference D1), and below the
32,766 or more of every SQLite the CPython releases CI runs link; under a
999-limit SQLite that row would be an OperationalError.
"""

from __future__ import annotations

import hashlib
import json
import sqlite3
from datetime import datetime
from typing import Any, cast
from unittest import mock

from bettermemory import (
    standing,
    store_digest,
    store_events,
    store_index,
    store_provenance,
    store_records,
    store_rows,
)
from bettermemory.store import (
    MemoryNotFoundError,
    NotFoundError,
    Store,
    TombstonedError,
)
from bettermemory.store_rows import _write_memory_row

from . import gen_store_record_reads as rr
from ._common import jsonl
from .gen_store_write import ulid

#: A text that is not UTF-8.
BAD = rr.BAD

#: The links of the ``sweep`` case: 3,000 rows by one rule.
SWEEP_SQL = (
    "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 2999) "
    "INSERT OR IGNORE INTO memory_links (source_id, type, target_id, note) "
    "SELECT printf('L%04d', i % 1000), "
    "CASE i % 4 WHEN 0 THEN 'supersedes' WHEN 1 THEN 'contradicts' "
    "WHEN 2 THEN 'extends' ELSE 'depends_on' END, "
    "printf('L%04d', (i * 7) % 1000), "
    "CASE WHEN i % 3 = 0 THEN NULL ELSE 'n' || i END FROM n"
)


def sweep_ids() -> list[str]:
    """``L0999`` down to ``L0000``, ``L0000`` to ``L0009`` again, then
    ``absent``."""
    return (
        [f"L{k:04d}" for k in range(999, -1, -1)]
        + [f"L{k:04d}" for k in range(10)]
        + ["absent"]
    )


class _Seat:
    """The attributes the reads touch, the reference's own functions."""

    links_for_many = store_index.links_for_many
    negative_uses = store_index.negative_uses
    load_one = store_records.load_one
    _active_or_raise = store_records._active_or_raise
    records_linking_to = store_records.records_linking_to
    scopes_for = Store.scopes_for
    events_of_kinds = store_events.events_of_kinds
    _window_floor = store_events._window_floor
    _event_from_raw = Store._event_from_raw
    links_with_status = store_provenance.links_with_status
    can_verify = False

    def __init__(self, conn: sqlite3.Connection) -> None:
        self._conn = conn

    def trust_rows(self, ids: list[str]) -> None:
        return None


def _log(conn: sqlite3.Connection, seq: int, ts: str, kind: str, payload: Any) -> None:
    conn.execute(
        "INSERT INTO log (seq, ts, session, kind, payload, prev_mac, mac) "
        "VALUES (?, ?, ?, ?, ?, 'p', ?)",
        (seq, ts, None if seq == 6 else "s1", kind, json.dumps(payload), f"m{seq}"),
    )


def _more(conn: sqlite3.Connection) -> None:
    """Records 6 and 7 with every link type and a link both ways, a self
    link on 7, and the log's use and recall rows."""
    link = rr._link
    for n, links in (
        (
            6,
            [
                link("contradicts", 2),
                link("contradicts", 7, "both"),
                link("extends", 1),
                link("depends_on", 5, "after five"),
                link("supersedes", 9),
            ],
        ),
        (
            7,
            [
                link("contradicts", 6),
                link("supersedes", 2, "n7"),
            ],
        ),
    ):
        memory = rr._mem(n, f"record {n}", scopes=["proj:x"], links=links)
        _write_memory_row(conn, memory, provenance="local", filename=None, log_mac=None)
    u = ulid
    # The models refuse a self link; the table holds one a writer never
    # stores, which the show leaves out of the reverse links.
    conn.execute(
        "INSERT INTO memory_links (source_id, type, target_id, note) VALUES (?, ?, ?, ?)",
        (u(7), "contradicts", u(7), "itself"),
    )
    _log(
        conn,
        2,
        "2001-01-01T00:00:00.000000Z",
        "use",
        {"outcome": "ignored", "ids": [u(2)]},
    )
    _log(
        conn,
        3,
        "2001-02-10T00:00:00.000000Z",
        "use",
        {"outcome": "contradicted", "ids": [u(2)], "note": "wrong"},
    )
    _log(
        conn,
        4,
        "2001-02-11T00:00:00.000000Z",
        "use",
        {"outcome": "used", "ids": [u(4)]},
    )
    _log(conn, 5, "2001-02-12T00:00:00.000000Z", "recall", {"ids": [u(6)]})
    _log(
        conn,
        6,
        "2001-02-13T00:00:00.000000Z",
        "use",
        {"outcome": "ignored", "ids": [u(6)]},
    )
    _log(
        conn,
        7,
        "2001-02-14T12:00:00.000000Z",
        "use",
        {"outcome": "contradicted", "memory_ids": [u(7)]},
    )


def _store() -> sqlite3.Connection:
    conn = rr._connect(True)
    rr._fill(conn, True)
    _more(conn)
    return conn


def _arg(value: Any) -> Any:
    """A text holding a lone surrogate as its code points."""
    if isinstance(value, str) and any(0xD800 <= ord(c) <= 0xDFFF for c in value):
        return {"cps": [ord(c) for c in value]}
    if isinstance(value, list):
        return [_arg(v) for v in value]
    return value


def _unarg(value: Any) -> Any:
    if isinstance(value, dict):
        return "".join(chr(c) for c in value["cps"])
    if isinstance(value, list):
        return [_unarg(v) for v in value]
    return value


def _cell(value: Any) -> Any:
    return {"bytes": value.hex()} if isinstance(value, bytes) else value


def _rows(rows: list[tuple[Any, Any, Any]]) -> list[list[Any]]:
    return [[_cell(v) for v in row] for row in rows]


def _family(exc: BaseException) -> Any:
    if isinstance(exc, TombstonedError):
        return "Tombstoned"
    if isinstance(exc, MemoryNotFoundError):
        return "MemoryNotFound"
    if isinstance(exc, OSError):
        return "Os"
    if isinstance(exc, sqlite3.Error):
        return "Sqlite"
    return ["Other", type(exc).__name__]


class _Refused(Exception):
    """What the admit stand-in raises."""


def _admit(spec: Any, saw: list[Any]) -> Any:
    if spec is None:
        return None

    def admit(ids: list[str]) -> list[str]:
        saw.append(list(ids))
        if spec == "raise":
            raise _Refused("admission")
        return [i for i in ids if i != spec]

    return admit


def _sweep_digest(answer: dict[str, Any]) -> dict[str, Any]:
    """Count and SHA-256 of one line per row, ``id``, ``>`` or ``<``,
    type, other id and note (``~`` for None), tab-separated."""
    digest = hashlib.sha256()
    for mid, (outbound, inbound) in answer.items():
        for way, rows in ((">", outbound), ("<", inbound)):
            for kind, other, note in rows:
                text = "\t".join([mid, way, kind, other, "~" if note is None else note])
                digest.update((text + "\n").encode())
    return {"count": len(answer), "sha256": digest.hexdigest()}


def _call(seat: _Seat, call: list[Any]) -> Any:
    fn, args = call[0], [_unarg(a) for a in call[1:]]
    store = cast(Store, seat)
    if fn == "links_for_many":
        ids = sweep_ids() if args[0] == "@sweep" else args[0]
        answer = store_index.links_for_many(store, ids)
        if args[0] == "@sweep":
            return _sweep_digest(answer)
        return [[k, _rows(o), _rows(i)] for k, (o, i) in answer.items()]
    if fn == "load_one":
        return rr._value(fn, store_records.load_one(store, args[0]))
    if fn == "records_linking_to":
        saw: list[Any] = []
        try:
            found = store_records.records_linking_to(
                store, args[0], _admit(args[1], saw)
            )
        finally:
            seat.__dict__["_saw"] = saw
        return [rr._value(fn, m) for m in found]
    if fn == "scopes_for":
        return [[k, v] for k, v in Store.scopes_for(store, args[0]).items()]
    if fn == "negative_uses":
        events = store_index.negative_uses(store, datetime.fromisoformat(args[0]))
        return json.dumps(events)
    if fn == "events_of_kinds":
        since = datetime.fromisoformat(args[1])
        rows = store_events.events_of_kinds(store, args[0], since=since, naming=args[2])
        return json.dumps(list(rows))
    if fn == "links_with_status":
        outbound, inbound, trust = store_provenance.links_with_status(store, args[0])
        return [_rows(outbound), _rows(inbound), trust]
    if fn == "can_verify":
        return seat.can_verify
    raise ValueError(fn)


def _outcome(seat: _Seat, call: list[Any]) -> dict[str, Any]:
    seat.__dict__.pop("_saw", None)
    try:
        out: dict[str, Any] = {"ok": _call(seat, call)}
    except Exception as exc:  # noqa: BLE001 - the class is the answer
        out = {"raised": type(exc).__name__, "family": _family(exc)}
        if isinstance(exc, (MemoryNotFoundError, TombstonedError)):
            out["text"] = str(exc)
    if "_saw" in seat.__dict__:
        out["admit_saw"] = seat.__dict__["_saw"]
    return out


Case = tuple[str, list[str], list[list[Any]]]


def _link_row(source: int, kind: str, target: str, note: str) -> str:
    return (
        "INSERT INTO memory_links (source_id, type, target_id, note) "
        f"VALUES ('{ulid(source)}', {kind}, {target}, {note})"
    )


def _cases() -> list[Case]:
    u = ulid
    every = [u(n) for n in (1, 2, 3, 4, 5, 6, 7, 9, 10, 11)]
    since = "2001-02-01T00:00:00+00:00"
    later = "2001-02-12T00:00:00+00:00"
    out: list[Case] = [
        (
            "links",
            [],
            [
                ["links_for_many", []],
                ["links_for_many", [u(2)]],
                ["links_for_many", [u(2), u(2)]],
                ["links_for_many", [u(4), u(2), u(4), u(6)]],
                ["links_for_many", [u(7), u(6)]],
                ["links_for_many", [u(77), "not a ulid", ""]],
                ["links_for_many", every],
            ],
        ),
        ("links_surrogate", [], [["links_for_many", [u(2), "a\ud800"]]]),
        ("links_sweep", [SWEEP_SQL], [["links_for_many", "@sweep"]]),
        (
            "links_blob_type",
            [_link_row(5, "X'6869'", f"'{u(2)}'", "NULL")],
            [
                ["links_for_many", [u(2)]],
                ["links_for_many", [u(5)]],
                ["links_with_status", u(2)],
                ["links_with_status", u(5)],
            ],
        ),
        (
            "links_blob_note",
            [_link_row(5, "'extends'", f"'{u(6)}'", "X'00ff'")],
            [["links_for_many", [u(6)]], ["links_with_status", u(6)]],
        ),
        (
            "links_blob_id",
            [_link_row(5, "'extends'", "X'4142'", "NULL")],
            [["links_for_many", [u(5)]], ["links_with_status", u(5)]],
        ),
        (
            "links_not_utf8",
            [_link_row(5, "'extends'", f"'{u(1)}'", BAD)],
            [
                ["links_for_many", [u(5)]],
                ["links_for_many", [u(1)]],
                ["links_for_many", [u(2)]],
                ["links_with_status", u(1)],
            ],
        ),
        (
            "links_numbers",
            [_link_row(5, "12", f"'{u(1)}'", "3.5")],
            [["links_for_many", [u(5), u(1)]], ["links_with_status", u(1)]],
        ),
        ("links_gone", ["DROP TABLE memory_links"], [["links_for_many", [u(2)]]]),
        (
            "load",
            [],
            [
                ["load_one", u(1)],
                ["load_one", u(7)],
                ["load_one", u(9)],
                ["load_one", u(10)],
                ["load_one", u(77)],
                ["load_one", "not a ulid"],
                ["load_one", ""],
            ],
        ),
        ("load_invalid", [rr._mems(1, "confidence", "'bogus'")], [["load_one", u(1)]]),
        (
            "load_bytes_reason",
            [f"UPDATE tombstones SET removed_reason = X'41' WHERE id = '{u(9)}'"],
            [["load_one", u(9)]],
        ),
        (
            "load_not_utf8",
            [rr._mems(3, "body", BAD)],
            [
                ["load_one", u(3)],
                ["load_one", u(2)],
                ["records_linking_to", [u(2)], None],
                ["records_linking_to", [u(1)], None],
            ],
        ),
        (
            "linking",
            [],
            [
                ["records_linking_to", [u(2)], None],
                ["records_linking_to", [u(2), u(1), u(2)], None],
                ["records_linking_to", [u(6)], None],
                ["records_linking_to", [], None],
                ["records_linking_to", [u(77)], None],
                ["records_linking_to", [u(2)], u(4)],
                ["records_linking_to", [u(2)], "raise"],
                ["records_linking_to", ["a\ud800"], None],
            ],
        ),
        (
            "scopes",
            [],
            [
                ["scopes_for", [u(1), u(2), u(9), u(77), u(2), u(6)]],
                ["scopes_for", []],
                ["scopes_for", ["a\ud800"]],
            ],
        ),
        (
            "scopes_odd",
            [
                rr._mems(2, "scopes_json", "'\"x\"'"),
                rr._mems(4, "scopes_json", "'[1, null]'"),
            ],
            [["scopes_for", [u(2), u(4)]]],
        ),
        (
            "scopes_bad_json",
            [rr._mems(2, "scopes_json", "'['")],
            [["scopes_for", [u(2)]]],
        ),
        (
            "scopes_not_utf8",
            [rr._mems(2, "scopes_json", BAD)],
            [["scopes_for", [u(2)]]],
        ),
        (
            "uses",
            [],
            [
                ["negative_uses", since],
                ["negative_uses", later],
                ["negative_uses", "2000-01-01T00:00:00+00:00"],
                ["negative_uses", "2001-02-14T13:00:00+01:00"],
                ["negative_uses", "2002-01-01T00:00:00+00:00"],
            ],
        ),
        ("uses_empty_log", ["DELETE FROM log"], [["negative_uses", since]]),
        (
            "events",
            [],
            [
                ["events_of_kinds", ["use"], since, None],
                ["events_of_kinds", ["recall", "use", "use"], since, None],
                ["events_of_kinds", ["use"], later, [u(6)]],
                ["events_of_kinds", ["use", "recall"], since, [u(6), u(7)]],
                ["events_of_kinds", ["use"], since, []],
                ["events_of_kinds", [], since, None],
                ["events_of_kinds", ["use"], "2003-01-01T00:00:00+00:00", None],
            ],
        ),
        (
            "events_gone",
            ["DROP TABLE log"],
            [["events_of_kinds", ["use"], since, None]],
        ),
        (
            "show",
            [],
            [
                ["links_with_status", u(2)],
                ["links_with_status", u(6)],
                ["links_with_status", u(7)],
                ["links_with_status", u(77)],
                ["can_verify"],
            ],
        ),
    ]
    return out


def _file() -> bytes:
    lines: list[Any] = []
    for name, sql, calls in _cases():
        conn = _store()
        for statement in sql:
            conn.execute(statement)
        seat = _Seat(conn)
        outs = [_outcome(seat, call) for call in calls]
        line: dict[str, Any] = {
            "case": name,
            "calls": [_arg(c) for c in calls],
            "out": outs,
        }
        if sql:
            line["sql"] = sql
        lines.append(line)
    header = {
        "fixture": "store_bind_reads",
        "cases": len(lines),
        "tables": rr._dump(_store()),
    }
    return jsonl([header, *lines])


def generate() -> dict[str, bytes]:
    return {"store_bind_reads.jsonl": _file()}


# -- store_bind_standing.jsonl ----------------------------------------------
#
# The standing reads `StandingReads` binds (`StandingStore` and
# `LinkReader`): `Store.body_of`, `standing_rows`, `digest_unanswered_ids`,
# `returned_rows`, `standing_candidate_ids`, `get_many`,
# `tombstone_links`, `inbound_links` and `standing.out_of_force`, the
# reference's own functions on a stand-in over the store above, with the
# header's ``base_sql`` run on it first (standing rows current and stale,
# ``returned`` marks). A case is ``{"case", "sql", "tau", "mark", "calls",
# "out"}``: ``tau`` is whether the write review is in force
# (`standing.current_tau` patched), ``mark`` what the stand-in's
# `digest_mark` answers (a mark, null for None, or the class it raises).
# Every call runs on one stand-in, the body sha memo cleared at the case's
# start.
#
# An answer is ``{"ok": value, "marks": [build, ...]}``, ``marks`` being
# the `digest_mark` calls the read made; ``standing_candidate_ids`` adds
# ``"warned"`` (whether the digest read logged its warning). A raise is
# ``{"raised": class, "marks": [...]}``, except `tombstone_links`'
# NotFoundError, an ordinary answer (``{"not_found": true}``) after which
# the reads go on. After the first raise the reference's caller has
# stopped: each later call is ``{"carried": class}``, the class the
# binding then holds, and the binding answers it empty without a mark.
# A standing row holding a scope that is not a str is a row the binding
# declines (``"declined": true`` beside the reference's answer; such a
# call is a case's last).


class _Standing:
    """The reads the standing half makes, the reference's own functions."""

    body_of = store_records.body_of
    standing_rows = store_records.standing_rows
    get_many = store_records.get_many
    tombstone_links = store_records.tombstone_links
    standing_candidate_ids = store_records.standing_candidate_ids
    digest_ambient_ids = store_digest.digest_ambient_ids
    digest_unanswered_ids = store_digest.digest_unanswered_ids
    inbound_links = store_index.inbound_links
    returned_rows = Store.returned_rows

    def __init__(self, conn: sqlite3.Connection, mark: Any) -> None:
        self._conn = conn
        self._path = rr.STORE_PATH
        self._mark = mark
        self.marks: list[bool] = []

    def digest_mark(self, build: bool = True) -> str | None:
        self.marks.append(build)
        if self._mark in _MARK_RAISES:
            raise _MARK_RAISES[self._mark]()
        return cast("str | None", self._mark)


#: What the stand-in's `digest_mark` raises, by the case's ``mark``.
_MARK_RAISES: dict[str, type[Exception]] = {
    "OverflowError": OverflowError,
    "IndexError": IndexError,
    "RuntimeError": RuntimeError,
}


def _standing_base() -> list[str]:
    """Record 1's and 5's answers current (for their bodies), 6's stale,
    and marks on 1, 2, 5, 6 and an id with no record."""
    u = ulid
    sha = store_rows.body_sha256
    out = [
        f"UPDATE standing SET body_sha256 = '{sha('one' + chr(10) + 'more')}' "
        f"WHERE record_id = '{u(1)}'",
    ]
    for n, probability, digest in ((5, 0.8, sha("five")), (6, 0.7, "s6")):
        out.append(
            "INSERT INTO standing (record_id, probability, body_sha256, source, "
            f"answered_by, answered) VALUES ('{u(n)}', {probability}, '{digest}', "
            f"'model', 'm', '{rr.STAMP}')"
        )
    # The record a mark names: an active one for 6, gone for the rest.
    for n, via in (
        (1, "restore"),
        (2, "restore"),
        (5, "restore"),
        (6, u(1)),
        (77, "restore"),
    ):
        out.append(
            "INSERT INTO returned (record_id, via, returned) "
            f"VALUES ('{u(n)}', '{via}', '{rr.STAMP}')"
        )
    return out


def _memory(m: Any) -> list[str]:
    return [m.id, m.body]


def _standing_call(seat: _Standing, call: list[Any], tau: bool) -> Any:
    fn, args = call[0], call[1:]
    store = cast(Store, seat)
    if fn == "body_of":
        return store_records.body_of(store, args[0])
    if fn == "standing_rows":
        return [
            [
                r["id"],
                r["category"],
                r["updated"],
                list(r["scopes"]),
                r["recorded"],
                r["log_mac"],
                r["probability"],
                r["body_sha256"],
            ]
            for r in store_records.standing_rows(store, args[0])
        ]
    if fn == "returned_rows":
        return list(Store.returned_rows(store, args[0]))
    if fn == "digest_unanswered_ids":
        return store_digest.digest_unanswered_ids(store)
    if fn == "standing_candidate_ids":
        return store_records.standing_candidate_ids(store, args[0])
    if fn == "get_many":
        return [_memory(m) for m in store_records.get_many(store, args[0])]
    if fn == "tombstone_links":
        return [
            [link.type.value, link.target_id, link.note]
            for link in store_records.tombstone_links(store, args[0])
        ]
    if fn == "inbound_links":
        found = store_index.inbound_links(store, args[0], args[1])
        return [[k, [list(r) for r in v]] for k, v in sorted(found.items())]
    if fn == "held_ids":
        with mock.patch.object(standing, "current_tau", lambda: 0.5 if tau else None):
            return sorted(standing.out_of_force(store, args[0]))
    raise ValueError(fn)


def _declines(call: list[Any], answer: Any) -> bool:
    """`StandingReads` declines a standing row with a scope not a str."""
    return call[0] == "standing_rows" and any(
        not isinstance(s, str) for row in answer for s in row[3]
    )


def _standing_outcomes(
    seat: _Standing, calls: list[list[Any]], tau: bool
) -> list[dict[str, Any]]:
    outs: list[dict[str, Any]] = []
    carried: str | None = None
    for call in calls:
        if carried is not None:
            outs.append({"carried": carried})
            continue
        seat.marks = []
        try:
            with mock.patch.object(store_digest.log, "warning") as warned:
                out: dict[str, Any] = {"ok": _standing_call(seat, call, tau)}
            if call[0] == "standing_candidate_ids":
                out["warned"] = warned.called
            if _declines(call, out["ok"]):
                out["declined"] = True
        except NotFoundError:
            if call[0] != "tombstone_links":
                raise
            out = {"not_found": True}
        except Exception as exc:  # noqa: BLE001 - the class is the answer
            carried = type(exc).__name__
            out = {"raised": carried}
        out["marks"] = list(seat.marks)
        outs.append(out)
    return outs


StandingCase = tuple[str, list[str], bool, Any, list[list[Any]]]


def _standing_cases() -> list[StandingCase]:
    u = ulid
    walked = ["supersedes", "extends"]
    held = [u(1), u(2), u(5), u(6), u(77)]
    return [
        (
            "reads",
            [],
            True,
            "m",
            [
                ["body_of", u(1)],
                ["body_of", u(9)],
                ["body_of", u(77)],
                ["standing_rows", None],
                ["standing_rows", [u(6), u(1), u(6), u(77)]],
                ["returned_rows", None],
                ["returned_rows", [u(6), u(1), u(77), u(6), u(3)]],
                ["returned_rows", []],
                ["digest_unanswered_ids"],
                ["standing_candidate_ids", 0.3],
                ["standing_candidate_ids", None],
                ["get_many", [u(2), u(77), u(1), u(2)]],
                ["get_many", []],
                ["tombstone_links", u(10)],
                ["tombstone_links", u(9)],
                ["tombstone_links", u(2)],
                ["standing_rows", [u(5)]],
                ["inbound_links", [u(2), u(1), u(77), u(2)], walked],
                ["inbound_links", [u(2)], []],
                ["held_ids", held],
                ["held_ids", []],
                ["held_ids", [u(6), u(3)]],
            ],
        ),
        ("untaued", [], False, "m", [["held_ids", held], ["returned_rows", [u(1)]]]),
        (
            "digest_missing",
            [],
            True,
            None,
            [
                ["digest_unanswered_ids"],
                ["standing_candidate_ids", 0.3],
                ["standing_rows", [u(1)]],
            ],
        ),
        (
            "digest_overflow",
            [],
            True,
            "OverflowError",
            [
                ["standing_candidate_ids", 0.3],
                ["digest_unanswered_ids"],
                ["held_ids", held],
                ["tombstone_links", u(2)],
            ],
        ),
        (
            "digest_index",
            [],
            True,
            "IndexError",
            [["digest_unanswered_ids"], ["body_of", u(1)], ["get_many", [u(1)]]],
        ),
        (
            "digest_raised",
            [],
            True,
            "RuntimeError",
            [["standing_candidate_ids", 0.3], ["standing_rows", None]],
        ),
        (
            "bare",
            ["DROP TABLE homes", "DROP TABLE standing", "DROP TABLE returned"],
            True,
            "m",
            [
                ["standing_rows", None],
                ["returned_rows", None],
                ["returned_rows", [u(1)]],
                ["held_ids", held],
                ["digest_unanswered_ids"],
                ["standing_candidate_ids", 0.3],
            ],
        ),
        (
            "digest_gone",
            ["DROP TABLE digest_records"],
            True,
            "m",
            [
                ["standing_candidate_ids", 0.3],
                ["digest_unanswered_ids"],
                ["standing_rows", [u(1)]],
            ],
        ),
        (
            "tomb_corrupt",
            [rr._tomb(10, "links_json", "'['")],
            True,
            "m",
            [
                ["tombstone_links", u(9)],
                ["tombstone_links", u(10)],
                ["standing_candidate_ids", 0.3],
                ["held_ids", held],
                ["tombstone_links", u(2)],
            ],
        ),
        (
            "tomb_invalid_link",
            [rr._tomb(10, "links_json", '\'[{"type": "bogus", "target_id": "x"}]\'')],
            True,
            "m",
            [["tombstone_links", u(10)], ["get_many", [u(1)]]],
        ),
        (
            "returned_broken",
            ["DROP TABLE returned", "CREATE TABLE returned (record_id TEXT)"],
            True,
            "m",
            [
                ["held_ids", [u(1)]],
                ["standing_candidate_ids", 0.3],
                ["digest_unanswered_ids"],
            ],
        ),
        (
            "rows_bad_json",
            [rr._mems(1, "scopes_json", "'['")],
            True,
            "m",
            [["standing_rows", [u(5)]], ["standing_rows", [u(1)]], ["body_of", u(5)]],
        ),
        (
            "rows_not_utf8",
            [rr._mems(5, "updated", BAD)],
            True,
            "m",
            [["standing_rows", None], ["inbound_links", [u(2)], walked]],
        ),
        (
            "body_not_utf8",
            [rr._mems(1, "body", BAD)],
            True,
            "m",
            [["body_of", u(1)], ["held_ids", held]],
        ),
        (
            "held_not_utf8",
            [rr._mems(5, "body", BAD)],
            True,
            "m",
            [["held_ids", [u(1)]], ["held_ids", [u(5), u(1)]], ["held_ids", [u(1)]]],
        ),
        (
            "get_many_invalid",
            [rr._mems(1, "confidence", "'bogus'")],
            True,
            "m",
            [
                ["get_many", [u(2)]],
                ["get_many", [u(2), u(1)]],
                ["standing_rows", [u(2)]],
            ],
        ),
        (
            "links_gone",
            ["DROP TABLE memory_links"],
            True,
            "m",
            [["inbound_links", [u(2)], []], ["inbound_links", [u(2)], walked]],
        ),
        (
            "scope_not_str",
            [rr._mems(5, "scopes_json", "'[1, \"x\"]'")],
            True,
            "m",
            [["standing_rows", [u(1)]], ["standing_rows", [u(5)]]],
        ),
    ]


def _standing_file() -> bytes:
    base = _standing_base()
    lines: list[Any] = []
    try:
        for name, sql, tau, mark, calls in _standing_cases():
            standing._clear_shas()
            conn = _store()
            for statement in [*base, *sql]:
                conn.execute(statement)
            seat = _Standing(conn, mark)
            line: dict[str, Any] = {
                "case": name,
                "tau": tau,
                "mark": mark,
                "calls": calls,
                "out": _standing_outcomes(seat, calls, tau),
            }
            if sql:
                line["sql"] = sql
            lines.append(line)
    finally:
        standing._clear_shas()
    header = {
        "fixture": "store_bind_standing",
        "cases": len(lines),
        "base_sql": base,
        "tables": rr._dump(_store()),
    }
    return jsonl([header, *lines])


def generate_standing() -> dict[str, bytes]:
    return {"store_bind_standing.jsonl": _standing_file()}
