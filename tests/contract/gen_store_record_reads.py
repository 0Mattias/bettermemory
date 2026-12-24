"""Fixtures: the remaining plain reads of the records
(``store_record_reads.jsonl``, ``store_record_reads_python.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/store/record_reads.rs`` and
``tombstone_reads.rs``. This pins them to `store_records`'
`standing_rows`, `texts_of`, `ids_scoped`, `records_linking_to`,
`standing_candidate_ids`,
`iter_memories` (through `load_all` and `iter_active`), `iter_memory_rows`,
`get_tombstone`, `tombstone_links`, `iter_tombstones`,
`iter_tombstone_rows`, `count_tombstones`, `load_many`, `list_summaries`,
`load_tombstones`, `list_tombstones` and `load_tombstone`.

Each function is called with a stand-in whose ``_conn`` is an in-memory
SQLite connection (``sqlite3.Row`` rows) holding `store_schema.SCHEMA`,
`store_schema.MEMBERSHIP_SCHEMA` (``homes`` and ``standing``) and
`store_digest._SCHEMA` (``digest_records``), as the reference's `Store`
holds them; the ``bare`` store has no membership tables. The stand-in's
`digest_ambient_ids` is `store_digest`'s own, over a `digest_mark` that
answers the case's mark, None, or raises the case's error.

A case is ``{"store", "sql", "fn", "args", "out"}``. ``sql`` is a list of
statements run on a fresh copy of the store before the call (the odd
values the reference's writers never store). ``out`` is ``{"ok":
value}`` or ``{"raised": class, "text": str(exc)}``; ``text`` is left out
(an outcome row) for a pydantic ValidationError, for an exception raised
under `store_rows` (the record reader, whose texts are CPython's
`fromisoformat` and `json` wording) and for one the stand-ins raise.
`sqlite3`'s OperationalError for a text that is not UTF-8 is an outcome
row too: its text quotes the column's bytes as the C library hands them.
`standing_candidate_ids` answers ``{"ok": ids, "warning": text}``,
`records_linking_to` adds ``"admit_saw"``: what the admit stand-in was
handed. Values: a record is its canonical payload text; a float is its
``repr``; a JSON list the reads hand back unvalidated is its
``json.dumps(sort_keys=True)`` text; a datetime is its ``isoformat()``.

``bulk`` is `gen_store_reads_seams`' bulk store of `BULK_N` rows (rebuilt
by the native test by the same rule) with the membership and digest
tables, a ``standing`` row for every third record and a ``homes`` row for
every fifth: its cases record the count and SHA-256 of the answer's JSON.

``store_record_reads_python.jsonl`` holds the raises whose text is the
interpreter's: `float()` and `int()` of a text or a blob, `tuple()` and
`list()` of a JSON number or null.
"""

from __future__ import annotations

import hashlib
import json
import logging
import sqlite3
from datetime import datetime
from typing import Any

from bettermemory import store_digest, store_records
from bettermemory.log import canonical_payload
from bettermemory.models import Memory, TombstonedMemory, record_payload
from bettermemory.search import fts_index_text
from bettermemory.store_rows import _write_memory_row, _write_tombstone_row
from bettermemory.store_schema import MEMBERSHIP_SCHEMA, SCHEMA

from . import gen_store_reads_seams as seams
from ._common import jsonl
from .gen_store_write import ulid

BULK_N = seams.BULK_N
STAMP = "2001-02-03T04:05:06.000000Z"
REMOVED = "2001-03-01T00:00:00.000000Z"
STORE_PATH = "/scratch/store.db"
#: A text that is not UTF-8.
BAD = "CAST(X'ff' AS TEXT)"
TABLES = (
    "memories",
    "memory_links",
    "tombstones",
    "log",
    "homes",
    "standing",
    "digest_records",
)


class _Raised(Exception):
    """Marks an exception a stand-in raised."""


class _Seat:
    digest_ambient_ids = store_digest.digest_ambient_ids
    get_many = store_records.get_many
    iter_memories = store_records.iter_memories
    load_tombstones = store_records.load_tombstones

    def __init__(self, conn: sqlite3.Connection, mark: Any) -> None:
        self._conn = conn
        self._path = STORE_PATH
        self._mark = mark

    def digest_mark(self, build: bool = False) -> str | None:
        if self._mark in ("OverflowError", "IndexError"):
            raise {"OverflowError": OverflowError, "IndexError": IndexError}[
                self._mark
            ]()
        return self._mark


def _connect(membership: bool) -> sqlite3.Connection:
    conn = sqlite3.connect(":memory:")
    conn.row_factory = sqlite3.Row
    conn.executescript(SCHEMA)
    if membership:
        conn.executescript(MEMBERSHIP_SCHEMA)
    conn.executescript(store_digest._SCHEMA)
    return conn


def _mem(n: int, body: str, updated: str = STAMP, **fields: Any) -> Memory:
    record: dict[str, Any] = {
        "id": ulid(n),
        "created": STAMP,
        "updated": updated,
        "scopes": ["global"],
        "confidence": "high",
        "source": "explicit-statement",
        "body": body,
    }
    record.update(fields)
    return Memory.model_validate(record)


def _dead(n: int, removed: str, scopes: list[str], reason: str) -> TombstonedMemory:
    return TombstonedMemory.model_validate(
        {
            "id": ulid(n),
            "created": STAMP,
            "updated": STAMP,
            "scopes": scopes,
            "confidence": "medium",
            "source": "explicit-statement",
            "body": f"gone {n}\nsecond line",
            "removed": removed,
            "removed_reason": reason,
            "removed_session": "sess" if n == 10 else None,
        }
    )


def _link(kind: str, n: int, note: str | None = None) -> dict[str, Any]:
    return {"type": kind, "target_id": ulid(n), "note": note}


def _fill(conn: sqlite3.Connection, membership: bool) -> None:
    put = [
        (_mem(1, "one\nmore", category=None), "a.md", "mac1"),
        (
            _mem(
                2,
                "two",
                "2001-02-04T00:00:00Z",
                scopes=["proj:x", "global"],
                category="ambient",
                links=[_link("supersedes", 1)],
            ),
            None,
            None,
        ),
        (
            _mem(
                3,
                "three",
                scopes=["proj:y"],
                category="ambient",
                links=[_link("extends", 2, f"see {ulid(5)}")],
            ),
            None,
            None,
        ),
        (
            _mem(
                4,
                "four",
                "2001-02-04T00:00:00Z",
                category="fact",
                links=[_link("contradicts", 2), _link("depends_on", 1)],
            ),
            "d.md",
            None,
        ),
        (_mem(5, "five", "2001-02-05T00:00:00Z", scopes=["proj:x"]), None, None),
    ]
    for memory, filename, mac in put:
        _write_memory_row(
            conn, memory, provenance="local", filename=filename, log_mac=mac
        )
    conn.execute(
        "INSERT INTO log (seq, ts, session, kind, payload, prev_mac, mac) "
        "VALUES (1, ?, NULL, 'tombstone_put', ?, '', 'tmac')",
        (STAMP, json.dumps({"memory": {"id": ulid(10)}})),
    )
    for n, removed, scopes, reason, links, corr, last, mac in (
        (9, REMOVED, ["global"], "duplicate", [], 0, None, None),
        (
            10,
            REMOVED,
            ["proj:x"],
            "café 'two'",
            [_link("supersedes", 9, "n")],
            2,
            "2001-02-10T00:00:00Z",
            "tmac",
        ),
        (11, "2001-02-20T00:00:00.000000Z", ["proj:y"], "older", [], 1, None, None),
    ):
        _write_tombstone_row(
            conn,
            _dead(n, removed, scopes, reason),
            provenance="local",
            filename=f"t{n}.md" if n != 11 else None,
            links=links,
            corroborations=corr,
            last_corroborated=last,
            log_mac=mac,
        )
    for gone, n, category in (
        (0, 2, "ambient"),
        (0, 3, "ambient"),
        (1, 9, "ambient"),
        (0, 4, "fact"),
        (0, 7, "ambient"),
    ):
        conn.execute(
            "INSERT INTO digest_records (removed, id, category) VALUES (?, ?, ?)",
            (gone, ulid(n), category),
        )
    if membership:
        for n, project in ((1, "alpha"), (4, "beta"), (8, "orphan")):
            conn.execute(
                "INSERT INTO homes (record_id, kind, project, checkout, rule, decided) "
                "VALUES (?, 'project', ?, NULL, 'r', ?)",
                (ulid(n), project, STAMP),
            )
        for n, probability, sha in (
            (1, 0.9, "s1"),
            (2, 0.25, "s2"),
            (4, 1, "s4"),
            (8, 0.95, "s8"),
        ):
            conn.execute(
                "INSERT INTO standing (record_id, probability, body_sha256, source, "
                "answered_by, answered) VALUES (?, ?, ?, 'model', 'm', ?)",
                (ulid(n), probability, sha, STAMP),
            )


def _bulk(conn: sqlite3.Connection) -> None:
    seams._bulk(conn)
    for i in range(1, BULK_N + 1):
        if i % 3 == 0:
            conn.execute(
                "INSERT INTO standing (record_id, probability, body_sha256, source, "
                "answered_by, answered) VALUES (?, ?, ?, 'model', 'm', ?)",
                (ulid(i), (i % 10) / 10, f"s{i}", STAMP),
            )
        if i % 5 == 0:
            conn.execute(
                "INSERT INTO homes (record_id, kind, project, checkout, rule, decided) "
                "VALUES (?, 'project', ?, NULL, 'r', ?)",
                (ulid(i), f"p{i % 4}", STAMP),
            )


def _store(name: str) -> sqlite3.Connection:
    if name == "bulk":
        conn = _connect(True)
        _bulk(conn)
        return conn
    conn = _connect(name != "bare")
    if name != "empty":
        _fill(conn, name != "bare")
    return conn


def _dump(conn: sqlite3.Connection) -> dict[str, Any]:
    out = {}
    for table in TABLES:
        cur = conn.execute(f"SELECT * FROM {table} ORDER BY rowid")
        out[table] = {
            "columns": [d[0] for d in cur.description],
            "rows": [list(r) for r in cur.fetchall()],
        }
    return out


def _iso(value: datetime | None) -> str | None:
    return None if value is None else value.isoformat()


def _json(value: Any) -> str:
    return json.dumps(value, sort_keys=True)


def _value(fn: str, value: Any) -> Any:
    if isinstance(value, (Memory, TombstonedMemory)):
        return canonical_payload(record_payload(value))
    if fn == "texts_of":
        return sorted(map(list, value))
    if isinstance(value, list):
        return [_value(fn, v) for v in value]
    if fn == "standing_rows":
        return [
            value["id"],
            value["category"],
            value["updated"],
            _json(list(value["scopes"])),
            value["recorded"],
            value["log_mac"],
            None if value["probability"] is None else repr(value["probability"]),
            value["body_sha256"],
        ]
    if fn == "iter_memory_rows":
        return [_value(fn, value.memory), value.provenance, value.filename]
    if fn == "iter_tombstone_rows":
        return [
            _value(fn, value.tombstone),
            value.provenance,
            value.filename,
            _json(value.links),
            str(value.corroborations),
            _iso(value.last_corroborated),
        ]
    if fn == "tombstone_links":
        return [value.type.value, value.target_id, value.note]
    if fn in ("list_summaries", "list_tombstones"):
        out = [value.id, list(value.scopes), value.summary, _iso(value.updated)]
        if fn == "list_tombstones":
            out += [_iso(value.removed), value.removed_reason, value.removed_session]
        return out
    return value


def _worded(exc: BaseException) -> bool:
    """Whether the row keeps `str(exc)`: not for a ValidationError, an
    exception raised under the record reader, or one a stand-in raised."""
    if type(exc).__name__ == "ValidationError" or isinstance(exc, _Raised):
        return False
    if isinstance(exc, sqlite3.OperationalError) and str(exc).startswith(
        "Could not decode to UTF-8"
    ):
        return False
    tb = exc.__traceback__
    frames = []
    while tb is not None:
        frames.append(tb.tb_frame.f_code.co_filename)
        tb = tb.tb_next
    if any(f.endswith("store_rows.py") for f in frames):
        return False
    return not frames[-1].endswith("gen_store_record_reads.py")


def _admit(spec: Any, saw: list[Any]) -> Any:
    if spec is None:
        return None

    def admit(ids: list[str]) -> list[str]:
        saw.append(list(ids))
        if spec == "raise":
            raise _Raised("admission")
        if spec == "@even":
            return ids[::2]
        if spec == "@twice":
            # Each id in two chunks of 100 for the load.
            return ids + [ulid(2000 + k) for k in range(100)] + ids
        return [i for i in ids if i != spec]

    return admit


def _call(seat: _Seat, fn: str, args: list[Any], extra: dict[str, Any]) -> Any:
    if fn == "standing_candidate_ids":
        return store_records.standing_candidate_ids(seat, args[0])  # type: ignore[arg-type]
    if fn == "records_linking_to":
        saw: list[Any] = []
        extra["admit_saw"] = saw
        return store_records.records_linking_to(seat, args[0], _admit(args[1], saw))  # type: ignore[arg-type]
    if fn in (
        "iter_memory_rows",
        "iter_tombstone_rows",
        "iter_tombstones",
        "iter_active",
    ):
        return list(getattr(store_records, fn)(seat))
    return getattr(store_records, fn)(seat, *args)


class _Warnings(logging.Handler):
    def __init__(self) -> None:
        super().__init__()
        self.texts: list[str] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.texts.append(record.getMessage())


def _outcome(
    store: str, sql: list[str], fn: str, args: list[Any], mark: Any, digest: bool
) -> dict[str, Any]:
    conn = _store(store)
    for statement in sql:
        conn.execute(statement)
    seat = _Seat(conn, mark)
    extra: dict[str, Any] = {}
    handler = _Warnings()
    logger = logging.getLogger("bettermemory.store")
    logger.addHandler(handler)
    try:
        value = _value(fn, _call(seat, fn, args, extra))
    except Exception as exc:
        out: dict[str, Any] = {"raised": type(exc).__name__}
        if _worded(exc):
            out["text"] = str(exc)
        out.update(extra)
        return out
    finally:
        logger.removeHandler(handler)
    if digest:
        text = json.dumps(value, sort_keys=True, ensure_ascii=True)
        out = {"count": len(value), "sha256": hashlib.sha256(text.encode()).hexdigest()}
    else:
        out = {"ok": value}
    if fn == "standing_candidate_ids":
        out["warning"] = handler.texts[0] if handler.texts else None
    if "admit_saw" in extra and not digest:
        out["admit_saw"] = extra["admit_saw"]
    return out


Case = tuple[str, list[str], str, list[Any]]


def _std(n: int, column: str, value: str) -> str:
    return f"UPDATE standing SET {column} = {value} WHERE record_id = '{ulid(n)}'"


def _mems(n: int, column: str, value: str) -> str:
    return f"UPDATE memories SET {column} = {value} WHERE id = '{ulid(n)}'"


def _tomb(n: int, column: str, value: str) -> str:
    return f"UPDATE tombstones SET {column} = {value} WHERE id = '{ulid(n)}'"


def _cases() -> list[Case]:
    u = ulid
    out: list[Case] = []
    # standing_rows
    for store in ("main", "bare", "empty"):
        out.append((store, [], "standing_rows", [None]))
    out.append(("main", ["DROP TABLE homes"], "standing_rows", [None]))
    out.append(("main", ["DROP TABLE standing"], "standing_rows", [None]))
    for ids in ([u(4), u(1), u(4), u(77)], [], [u(2), u(5)]):
        out.append(("main", [], "standing_rows", [ids]))
    for value in ("'1.5'", "' inf '", "'1_0'", "'-Infinity'", "'1e5_0'", "X'32'"):
        out.append(("main", [_std(1, "probability", value)], "standing_rows", [[u(1)]]))
    out.append(("main", [_std(1, "body_sha256", "7")], "standing_rows", [[u(1)]]))
    out.append(("main", [_std(1, "probability", "'٥'")], "standing_rows", [[u(1)]]))
    for value in ('\'{"a": 1, "b": 2}\'', "'\"ab\"'", "'[1, \"x\"]'", "'nope'"):
        out.append(
            ("main", [_mems(5, "scopes_json", value)], "standing_rows", [[u(5)]])
        )
    out.append(("main", [_mems(5, "log_mac", "'m5'")], "standing_rows", [[u(5)]]))
    # Python whitespace that is not ASCII around the text (U+3000, U+0085).
    out.append(
        (
            "main",
            [_std(1, "probability", "char(12288) || '1.5' || char(133)")],
            "standing_rows",
            [[u(1)]],
        )
    )
    # Two statements whose answers concatenate out of order: sorted again.
    out.append(("main", [], "standing_rows", ["@spread"]))
    # A text that is not UTF-8: OperationalError as the cursor fetches it.
    out.append(("main", [_mems(1, "category", BAD)], "standing_rows", [[u(1)]]))
    # texts_of: no order, so the answer is sorted.
    for asked in ([u(4), u(1), u(4), u(77)], [], [u(2), u(5)], "@spread"):
        out.append(("main", [], "texts_of", [asked]))
    for column, value in (
        ("category", "NULL"),
        ("source", "7"),
        ("body", "1.5"),
        ("category", BAD),
        ("body", BAD),
    ):
        out.append(("main", [_mems(1, column, value)], "texts_of", [[u(1), u(2)]]))
    # ids_scoped: a scope of the list starts with it, and no other text does.
    scoped = [
        _mems(n, "scopes_json", value)
        for n, value in (
            (1, '\'["key:a", "ops"]\''),
            (2, '\'["ops", "key:"]\''),
            (3, '\'["my\\"key:x"]\''),
            (4, '\'["xkey:a", "keys"]\''),
            (5, "'{\"key:b\": 1}'"),
        )
    ]
    for sql in ([], scoped, [*scoped, _mems(1, "updated", "'2036-01-01T00:00:00Z'")]):
        for prefix in ("key:", "projects:", "ops"):
            out.append(("main", sql, "ids_scoped", [prefix]))
    for value in ("'[\"key:a\"'", "'\"key:\"'", "'7'", "'null'", BAD):
        out.append(("main", [_mems(1, "scopes_json", value)], "ids_scoped", ["key:"]))
    # records_linking_to
    for ids, admit in (
        ([u(1)], None),
        ([u(2), u(1), u(2)], None),
        ([u(5)], None),
        ([u(1), u(2)], u(2)),
        ([u(1)], "raise"),
        ([u(77)], None),
        ([], None),
        ([u(1), u(2)], "@even"),
    ):
        out.append(("main", [], "records_linking_to", [ids, admit]))
    out.append(
        ("main", [_mems(4, "links_json", "'[]'")], "records_linking_to", [[u(1)], None])
    )
    # Record 4 matches in both chunks of 100: the admit sees it once.
    out.append(("main", [], "records_linking_to", ["@link101", u(77)]))
    # An admit answering each id twice, 100 apart: each record loaded once.
    out.append(("main", [], "records_linking_to", [[u(1)], "@twice"]))
    out.append(
        ("main", [_mems(4, "category", BAD)], "records_linking_to", [[u(1)], None])
    )
    # standing_candidate_ids: [tau, mark]
    for tau, mark in (
        (0.5, "m"),
        (None, "m"),
        (0.0, "m"),
        (2.0, "m"),
        (0.5, None),
        (0.5, "OverflowError"),
        (0.5, "IndexError"),
    ):
        out.append(("main", [], "standing_candidate_ids", [tau, mark]))
    out.append(("bare", [], "standing_candidate_ids", [0.5, "m"]))
    out.append(
        ("main", ["DROP TABLE digest_records"], "standing_candidate_ids", [0.5, "m"])
    )
    out.append(
        ("main", ["DELETE FROM digest_records"], "standing_candidate_ids", [0.95, "m"])
    )
    # A record id that is not UTF-8 stops the standing read with an
    # OperationalError, which is swallowed: the ids read before it stay.
    out.append(
        (
            "main",
            [
                "UPDATE standing SET record_id = CAST(X'ff' AS TEXT) WHERE probability = 1.0"
            ],
            "standing_candidate_ids",
            [0.0, "m"],
        )
    )
    # Two digest rows naming one ambient id: the id once.
    out.append(
        (
            "main",
            [
                "DROP INDEX digest_records_by_id",
                "INSERT INTO digest_records (removed, id, category) "
                f"VALUES (0, '{u(2)}', 'ambient')",
            ],
            "standing_candidate_ids",
            [None, "m"],
        )
    )
    # An error other than OperationalError escapes: SQLITE_TOOBIG is
    # DataError.
    out.append(
        (
            "bare",
            [
                "CREATE VIEW standing AS SELECT zeroblob(2000000000) AS record_id, "
                "1.0 AS probability"
            ],
            "standing_candidate_ids",
            [0.5, "m"],
        )
    )
    # the memory listings
    for store in ("main", "empty"):
        for fn in ("load_all", "iter_active", "iter_memory_rows"):
            out.append((store, [], fn, []))
    out.append(
        (
            "main",
            [_mems(4, "filename", "NULL"), _mems(1, "provenance", "7")],
            "iter_memory_rows",
            [],
        )
    )
    out.append(("main", [_mems(4, "confidence", "'bogus'")], "load_all", []))
    out.append(("main", [_mems(4, "confidence", "'bogus'")], "iter_memory_rows", []))
    out.append(("main", [_mems(4, "body", BAD)], "load_all", []))
    out.append(("main", [], "load_many", [[u(4), u(77), u(4), u(1)]]))
    for scopes in (None, [], ["proj:x"], ["proj:y", "nope"], ["nope"]):
        out.append(("main", [], "list_summaries", [scopes]))
        out.append(("main", [], "list_tombstones", [scopes]))
    # tombstones
    for fn in ("get_tombstone", "tombstone_links"):
        for key in (u(10), u(9), u(1), "", "x'y"):
            out.append(("main", [], fn, [key]))
    out.append(
        ("main", [_tomb(9, "links_json", "'{\"a\": 1}'")], "tombstone_links", [u(9)])
    )
    out.append(
        (
            "main",
            [_tomb(9, "links_json", '\'[{"type": "bogus"}]\'')],
            "tombstone_links",
            [u(9)],
        )
    )
    for store in ("main", "empty"):
        for fn in (
            "iter_tombstones",
            "iter_tombstone_rows",
            "load_tombstones",
            "count_tombstones",
        ):
            out.append((store, [], fn, []))
    # A digit text past `i64` is a REAL before the read: 2**64, a double
    # every SQLite's text-to-REAL conversion reads exactly.
    for value in (
        "1.7",
        "'18446744073709551616'",
        "'1_000'",
        "'١٢'",
        "X'3132'",
        "' 7 '",
        "-0.5",
    ):
        out.append(
            ("main", [_tomb(9, "corroborations", value)], "iter_tombstone_rows", [])
        )
    out.append(
        ("main", [_tomb(9, "last_corroborated", "'nope'")], "iter_tombstone_rows", [])
    )
    out.append(
        ("main", [_tomb(9, "links_json", "'\"ab\"'")], "iter_tombstone_rows", [])
    )
    out.append(
        ("main", [_tomb(11, "confidence", "'bogus'")], "iter_tombstone_rows", [])
    )
    out.append(("main", [_tomb(11, "confidence", "'bogus'")], "load_tombstones", []))
    out.append(("main", [_tomb(11, "confidence", "'bogus'")], "get_tombstone", [u(11)]))
    out.append(("main", [_tomb(9, "removed_reason", BAD)], "get_tombstone", [u(9)]))
    out.append(("main", [_tomb(9, "removed_reason", BAD)], "iter_tombstone_rows", []))
    for key in (
        u(10),
        u(1),
        u(77),
        "abc",
        "",
        u(10).lower(),
        u(10) + " ",
        "01J" + "U" * 23,
    ):
        out.append(("main", [], "load_tombstone", [key]))
    return out


def _python_cases() -> list[Case]:
    u = ulid
    out: list[Case] = []
    for value in ("'x'", "X'78'", "X'ff'", "'1 2'"):
        out.append(("main", [_std(1, "probability", value)], "standing_rows", [[u(1)]]))
    for value in ("'5'", "'null'", "'1.5'", "'true'"):
        out.append(
            ("main", [_mems(5, "scopes_json", value)], "standing_rows", [[u(5)]])
        )
    # 4,301 digits (past `int()`'s limit) and 300 letters (past the 200
    # characters `int()`'s message keeps), spelled by SQLite.
    nines = "'1_' || replace(hex(zeroblob(2150)), '0', '9')"
    letters = "replace(hex(zeroblob(150)), '0', 'x')"
    out.append(("main", [_std(1, "probability", letters)], "standing_rows", [[u(1)]]))
    for value in (nines, letters, "'abc'", "X'6162'", "X'1c3132'", "''"):
        out.append(
            ("main", [_tomb(9, "corroborations", value)], "iter_tombstone_rows", [])
        )
    # float() and int() strip ASCII's six spaces and the non-ASCII ones,
    # not U+001C to U+001F, which `str.isspace` counts.
    # A blob is read as ASCII only: a byte 0xA0 (U+00A0, a space in a
    # text) refuses the whole value.
    for value in (
        "char(28) || '1.5'",
        "'1.5' || char(31)",
        "X'1c312e35'",
        "X'2722'",
        "X'a0312e35'",
    ):
        out.append(("main", [_std(1, "probability", value)], "standing_rows", [[u(1)]]))
    for value in (
        f"char(28) || {nines}",
        f"{nines} || char(31)",
        "'1__' || replace(hex(zeroblob(2150)), '0', '9')",
        "9e999",
    ):
        out.append(
            ("main", [_tomb(9, "corroborations", value)], "iter_tombstone_rows", [])
        )
    out.append(("main", [_tomb(9, "links_json", "'5'")], "iter_tombstone_rows", []))
    out.append(("main", [_tomb(9, "links_json", "'null'")], "tombstone_links", [u(9)]))
    return out


#: The bulk cases' arguments by rule: ``@ids`` is ``ulid(BULK_N + 2)``
#: down to ``ulid(1)``.
#: ``@spread`` is ``ulid(1)``, 500 ids no record has and ``ulid(5)``
#: (two statements of `standing_rows`); ``@link101`` is ``ulid(1)``, 99
#: such ids and ``ulid(2)`` (two chunks of `records_linking_to`).
def _bulk_arg(arg: Any) -> Any:
    if arg == "@ids":
        return [ulid(i) for i in range(BULK_N + 2, 0, -1)]
    if arg == "@spread":
        return [ulid(1), *(ulid(1000 + k) for k in range(500)), ulid(5)]
    if arg == "@link101":
        return [ulid(1), *(ulid(1000 + k) for k in range(99)), ulid(2)]
    return arg


def _bulk_cases() -> list[Case]:
    return [
        ("bulk", [], "standing_rows", [None]),
        ("bulk", [], "standing_rows", ["@ids"]),
        ("bulk", [], "records_linking_to", ["@ids", None]),
        ("bulk", [], "records_linking_to", ["@ids", "@even"]),
        ("bulk", [], "standing_candidate_ids", [0.5, "m"]),
        ("bulk", [], "iter_memory_rows", []),
    ]


def _file(name: str, cases: list[Case], header_tables: bool) -> bytes:
    lines = []
    for store, sql, fn, args in cases:
        real = [_bulk_arg(a) for a in args]
        mark = None
        call_args = real
        if fn == "standing_candidate_ids":
            mark = real[1]
            call_args = real[:1]
        out = _outcome(store, sql, fn, call_args, mark, store == "bulk")
        line: dict[str, Any] = {"store": store, "fn": fn, "args": args, "out": out}
        if sql:
            line["sql"] = sql
        lines.append(line)
    header: dict[str, Any] = {"fixture": name, "cases": len(lines), "path": STORE_PATH}
    if header_tables:
        header["tables"] = _dump(_store("main"))
        bulk = _store("bulk")
        header["bulk"] = {
            "n": BULK_N,
            "first": seams._dump_row(bulk, 1),
            "body_fts_7": fts_index_text(seams._bulk_body(7)),
        }
    return jsonl([header, *lines])


def generate() -> dict[str, bytes]:
    return {
        "store_record_reads.jsonl": _file(
            "store_record_reads", _cases() + _bulk_cases(), True
        )
    }


def generate_python() -> dict[str, bytes]:
    """The raises worded by the running CPython (the file is gated on the
    release)."""
    return {
        "store_record_reads_python.jsonl": _file(
            "store_record_reads_python", _python_cases(), False
        )
    }
