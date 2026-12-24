"""Fixture: the store's lookups through the digest
(``store_digest_reads.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/digest_reads.rs``. This pins it to
`store_digest`'s `digest_tokens_of`, `digest_scope_groups`,
`digest_ambient_ids`, `digest_unanswered_ids`, `digest_unanswered_shas`, `LightRecord`,
`light_records`, `bodies_of` and `digest_memo`, each run unbound over an
object that holds the connection and answers `digest_mark` from a script.

Lines, in order:

``"k": "header"``: the fixture's name and ``stated_differences``, a map
from each difference's id to one line.

``"k": "store"``: a fresh in-memory store, the connection every later
``call`` line uses until the next store. ``sql`` is its statements, each
``[text, params]`` with every parameter tagged (``["s", text]``, ``["i",
n]``, ``["f", repr]``, ``["b", hex]``, or null); the tables are bare (no
column types), so a hostile value keeps the type it was written with.
``many: n`` names the store built by rule instead (`_many`). A third
store (`_edges`) has no ``tombstones`` table, real values where a text is
read as ``str()``, and repeated ids.

``"k": "call"``: ``pre`` (statements run first, as ``sql``), ``fail``
(statements run next, each refused by SQLite and the error caught, so the
connection holds an earlier error), then ``do``
(``tokens``, ``groups``, ``ambient``, ``unanswered``, ``light``,
``bodies``) with ``ids`` (each a text, or ``{"cps": [...]}`` for one
that holds a surrogate; ``{"many": [start, stop]}`` stands for ``m0000``
style ids in that range) and ``rm`` (removed). ``marks`` is the script
`digest_mark` answers from (``"!overflow"`` raises OverflowError,
``"!index"`` IndexError). The answer: ``r`` (null, ``{"raise": class}``,
or the rows), ``asked`` (the ``build`` argument of each `digest_mark`
call), ``w`` (whether a warning was logged). A call that carries
``difference`` is the corrected answer of that stated difference,
computed here and not asked of the reference (`d1_bind_error`). Maps (``tokens``,
``bodies``) are pairs sorted by key, a token set sorted; the id lists of
``ambient`` and ``unanswered`` are sorted, since their queries have no
ORDER BY. A light record is ``[id, scopes, confidence, body, created,
updated, removed, removed_reason]``, the dates as ``isoformat()`` and the
reason tagged. A scope value is JSON, but a dict is ``{"dict": [[k,
v]...]}`` (its order is the answer's) and a float ``{"float": repr}``. An
answer whose compact JSON is longer than 1,500 characters is ``{"digest":
[length, sha256]}``.

``"k": "memo"``: steps on one store object, each ``mark`` (the scripted
`digest_mark` answer), ``key`` (``["similar", removed, body]``,
``["supersession", body, sorted excluded ids]``, ``["project scopes and
roots"]``) and ``c`` (what compute answers: null, ``"!raise"`` for
ValueError, or a token). Each step answers ``r`` (the token, null or
``{"raise": class}``), ``ran`` (whether compute ran) and ``held`` (the
held keys, least recent first).

Every date is one CPython 3.11 to 3.14 reads alike, and every text the
whitespace split meets is whitespace in every Unicode release since 6,
so no line follows the Python release, the platform or the Unicode data.
"""

from __future__ import annotations

import hashlib
import json
import logging
import sqlite3
from typing import Any, Callable

from bettermemory import store_digest as sd

from ._common import captured_by, jsonl

#: An answer whose compact JSON is longer than this is pinned as its
#: length and SHA-256.
LONG = 1500

#: Records in the store built by rule (`_many`): past two chunks of 500.
MANY = 1300

_SCHEMA = [
    "CREATE TABLE digest_records (doc INTEGER PRIMARY KEY, removed, id, rid, "
    "category, sha, scopes, cwd, tokens)",
    "CREATE TABLE memories (id, scopes_json, confidence, body, created, updated)",
    "CREATE TABLE tombstones (id, scopes_json, confidence, body, created, updated, "
    "removed, removed_reason)",
    "CREATE TABLE standing (record_id, body_sha256)",
]


def tag(v: Any) -> Any:
    if v is None:
        return None
    if isinstance(v, int):
        return ["i", v]
    if isinstance(v, float):
        return ["f", repr(v)]
    if isinstance(v, str):
        return ["s", v]
    return ["b", v.hex()]


def untag(v: Any) -> Any:
    if v is None:
        return None
    kind, x = v
    read: dict[str, Callable[[Any], Any]] = {
        "i": int,
        "f": float,
        "s": str,
        "b": bytes.fromhex,
    }
    return read[kind](x)


def _digest(*row: Any) -> list[Any]:
    return [
        "INSERT INTO digest_records (doc, removed, id, rid, category, sha, scopes, "
        "cwd, tokens) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        [tag(v) for v in row],
    ]


def _memory(*row: Any) -> list[Any]:
    return [
        "INSERT INTO memories (rowid, id, scopes_json, confidence, body, created, "
        "updated) VALUES (?, ?, ?, ?, ?, ?, ?)",
        [tag(v) for v in row],
    ]


def _tomb(*row: Any) -> list[Any]:
    return [
        "INSERT INTO tombstones (rowid, id, scopes_json, confidence, body, created, "
        "updated, removed, removed_reason) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        [tag(v) for v in row],
    ]


def _standing(record_id: Any, sha: Any) -> list[Any]:
    return [
        "INSERT INTO standing (record_id, body_sha256) VALUES (?, ?)",
        [tag(record_id), tag(sha)],
    ]


def _sql(text: str) -> list[Any]:
    return [text, []]


D1 = "2026-01-02T03:04:05Z"
D2 = "2026-01-03T00:00:00+02:00"


def _small() -> list[list[Any]]:
    out = [
        _digest(
            1,
            0,
            "a1",
            3,
            "ambient",
            "h1",
            '["projects:x", "y"]',
            "/w",
            "alpha beta  gamma",
        ),
        _digest(
            2, 0, "a2", 1, "fact", "h2", '["y"]', "/w", "beta　delta\x1cepsilon\x85zeta"
        ),
        _digest(3, 0, "a3", 2, "ambient", "h3", '["projects:x", "y"]', "/w", None),
        _digest(4, 1, "a1", 4, "fact", "h4", '["z"]', "", "removed tokens"),
        _digest(5, 0, 7, 5, "ambient", "h5", "[]", "", 12345),
        _digest(6, 0, b"blob-id", 6, "fact", "h6", None, 3, b"x y"),
        _digest(7, 0, "a7", 7, "ambient", "h7", '{"k2": 1, "k1": 2}', "/v", 1.5),
        _digest(8, 0, "a8", 8, "fact", "h8", '"ab"', "/v", "t8"),
        _digest(9, 1, "r9", 9, "ambient", "h9", "[]", "", "gone"),
        _digest(
            10, 0, "a10", 0, "Ambient", "h10", '[1, 2.5, true, null, ["n"]]', "", ""
        ),
        _digest(11, 0, b"ambient", 11, b"ambient", "h11", b'["q"]', b"/b", "blob"),
        _standing("a1", "h1"),
        _standing("a2", "zz"),
        _standing(7, "h5"),
        _standing("a7", "h7"),
        _standing("a8", None),
        _standing("a10", "h10"),
        _standing(b"ambient", "h11"),
        _memory(5, "m1", '["s"]', "high", "body one", D1, D2),
        _memory(2, "m2", "[]", 3, 42, "2026-01-01", "2026-01-01T00:00:00"),
        _memory(9, "m3", None, None, b"bytes body", "2026-01-01T00:00:00.123456Z", D1),
        _memory(1, "m4", '{"b": 1, "a": [2]}', 0.5, "b4", D1, D1),
        _memory(3, "m1", '["other"]', "low", "body one", D2, D2),
        _memory(4, 8, "[]", "high", "integer id", D1, D1),
        _memory(6, "m6", b'["blob"]', "high", "blob scopes", D1, D1),
        _memory(7, "m7", '"text"', "high", "text scopes", D1, D1),
        _memory(8, "t1", "[]", "high", "an active t1", D1, D1),
        _memory(50, "bd5", "[]", "high", "x", "not a date", D1),
        _memory(60, "bd4", "nope", "high", "x", D1, D1),
        _memory(61, "bd2", "[]", "high", "x", 5, D1),
        _memory(62, "bd3", "[]", "high", "x", b"2026-01-01", D1),
        _memory(63, "bd6", "[]", "high", "x", D1, "2026-13-01"),
        _memory(64, "bd7", 7, "high", "x", D1, D1),
        _memory(65, "bd8", "nope", "high", "x", 5, D1),
        _memory(66, "bd1", "[]", "high", "x", "2026-02-30T00:00:00", D1),
        _memory(67, "bd10", "[1.5]", "high", "x", None, D1),
        _memory(68, "bd9", "[]", "high", "x", D1, D1),
        _sql("UPDATE memories SET body = CAST(X'ff' AS TEXT) WHERE id = 'bd9'"),
        _tomb(1, "t1", "[]", "high", "tomb one", D1, D1, "2026-03-01T00:00:00Z", "dup"),
        _tomb(
            2, "t2", '["s"]', "low", "tomb two", D1, D1, "2026-03-01T00:00:00Z", None
        ),
        _tomb(
            3, "t3", "[]", "high", "tomb three", D1, D1, "2026-02-01T00:00:00+00:00", 5
        ),
        _tomb(
            4,
            "t4",
            "[]",
            "high",
            "tomb four",
            D1,
            D1,
            "2026-03-01T00:00:00+05:00",
            b"x",
        ),
        _tomb(5, "t5", "[]", "high", "tomb five", D1, D1, 7, "int removed"),
        _tomb(6, "t6", "[]", "high", "tomb six", D1, D1, None, "null removed"),
        _tomb(7, "t7", "[]", "high", "tomb seven", D1, D1, "2026-03-01T00:00:00Z", 1.5),
        _tomb(8, "t8", "[]", "high", "tomb eight", D1, D1, "2026-04-01", "date only"),
    ]
    return out


def _many_rows(n: int) -> list[list[Any]]:
    """The store `many` names: rows by rule, each id ``m{i:04d}``."""
    out: list[list[Any]] = []
    for i in range(n):
        rid = f"m{i:04d}"
        out.append(
            _digest(
                i + 1,
                1 if i % 5 == 4 else 0,
                rid,
                n - i,
                "ambient" if i % 7 == 0 else "fact",
                f"h{i % 3}",
                f'["s{i % 4}"]',
                f"/w{i % 3}",
                f"t{i % 11} u{i % 13} v{i}",
            )
        )
        out.append(
            _memory(
                (i * 7919) % n + 1,
                rid,
                f'["s{i % 4}"]',
                "medium",
                f"body {i}",
                f"2026-01-{1 + i % 28:02d}T00:00:00Z",
                f"2026-02-{1 + i % 28:02d}T00:00:00Z",
            )
        )
        if i % 2 == 0:
            out.append(
                _tomb(
                    i // 2 + 1,
                    rid,
                    "[]",
                    "low",
                    f"gone {i}",
                    "2026-01-01T00:00:00Z",
                    "2026-01-01T00:00:00Z",
                    f"2026-02-{1 + i % 5:02d}T00:00:00Z",
                    f"r{i % 3}" if i % 4 else None,
                )
            )
        if i % 3 == 0:
            out.append(_standing(rid, f"h{i % 3}" if i % 2 == 0 else "x"))
    return out


class _Holder:
    """The store as the unbound functions read it: its connection, its
    path, and `digest_mark` answering from a script."""

    def __init__(self, conn: sqlite3.Connection, marks: list[Any]) -> None:
        self._conn = conn
        self._path = "S"
        self.marks = list(marks)
        self.asked: list[bool] = []

    def digest_mark(self, *, build: bool = True) -> str | None:
        self.asked.append(build)
        answer = self.marks.pop(0)
        if answer == "!overflow":
            raise OverflowError("Python int too large to convert to SQLite INTEGER")
        if answer == "!index":
            raise IndexError("tuple index out of range")
        return answer


class _Caught(logging.Handler):
    def __init__(self) -> None:
        super().__init__()
        self.count = 0

    def emit(self, record: logging.LogRecord) -> None:
        self.count += 1


def _connect(statements: list[list[Any]]) -> sqlite3.Connection:
    conn = sqlite3.connect(":memory:", isolation_level=None)
    conn.row_factory = sqlite3.Row
    _run_sql(conn, [_sql(s) for s in _SCHEMA] + statements)
    return conn


def _run_sql(conn: sqlite3.Connection, statements: list[list[Any]]) -> None:
    for text, params in statements:
        conn.execute(text, [untag(p) for p in params])


def _out(value: Any) -> Any:
    text = json.dumps(value, separators=(",", ":"), ensure_ascii=False)
    if len(text) <= LONG:
        return value
    return {"digest": [len(text), hashlib.sha256(text.encode()).hexdigest()]}


def _py(value: Any) -> Any:
    """A JSON value as the fixture spells it (the module text)."""
    if isinstance(value, dict):
        return {"dict": [[k, _py(v)] for k, v in value.items()]}
    if isinstance(value, list):
        return [_py(v) for v in value]
    if isinstance(value, float):
        return {"float": repr(value)}
    return value


def _ids(spec: list[Any]) -> list[str]:
    out: list[str] = []
    for item in spec:
        if isinstance(item, dict) and "many" in item:
            start, stop = item["many"]
            out += [f"m{i:04d}" for i in range(start, stop)]
        elif isinstance(item, dict):
            out.append("".join(chr(c) for c in item["cps"]))
        else:
            out.append(item)
    return out


def _light(rec: sd.LightRecord) -> list[Any]:
    return [
        rec.id,
        _py(rec.scopes),
        rec.confidence,
        rec.body,
        rec.created.isoformat(),
        rec.updated.isoformat(),
        None if rec.removed is None else rec.removed.isoformat(),
        tag(rec.removed_reason),
    ]


_SHAPES: dict[str, Callable[[Any], Any]] = {
    "tokens": lambda r: [[k, sorted(v)] for k, v in sorted(r.items())],
    "groups": lambda r: None if r is None else [[_py(s), cwd, n] for s, cwd, n in r],
    "ambient": lambda r: None if r is None else sorted(r),
    "unanswered": lambda r: None if r is None else sorted(r),
    "shas": lambda r: None if r is None else sorted(map(list, r.items())),
    "light": lambda r: [_light(x) for x in r],
    "bodies": lambda r: [[k, v] for k, v in sorted(r.items())],
}


#: Stated difference D1: the reference's answer and this file's.
STATED_D1 = (
    "an id that does not encode raises UnicodeEncodeError, not the "
    "connection's last SQLite error from an earlier, unrelated statement"
)


def d1_bind_error(call: dict[str, Any]) -> dict[str, Any]:
    """D1: the class the first id that does not encode as UTF-8 raises
    as it binds. CPython 3.13.13's `sqlite3` reuses the statement of a
    text the connection ran before and, when a bind fails there, raises
    the connection's last SQLite error instead (OperationalError with an
    earlier statement's message) where one is held. That answer follows
    the connection's error history and the release's statement cache,
    so the reference is not asked."""
    for i in dict.fromkeys(_ids(call["ids"])):
        try:
            i.encode("utf-8")
        except UnicodeEncodeError as exc:
            return {
                "k": "call",
                **call,
                "r": {"raise": type(exc).__name__},
                "asked": [],
                "w": False,
            }
    raise AssertionError(call)


def _fail(conn: sqlite3.Connection, texts: list[str]) -> None:
    for text in texts:
        try:
            conn.execute(text)
        except sqlite3.Error:
            continue
        raise AssertionError(text)


def _call(conn: sqlite3.Connection, call: dict[str, Any]) -> dict[str, Any]:
    _run_sql(conn, call.get("pre", []))
    _fail(conn, call.get("fail", []))
    if call.get("difference") == "D1":
        return d1_bind_error(call)
    holder = _Holder(conn, call.get("marks", []))
    ids = _ids(call.get("ids", []))
    rm = call.get("rm", False)
    run: Callable[[], Any] = {
        "tokens": lambda: sd.digest_tokens_of(holder, ids, removed=rm),  # type: ignore[arg-type]
        "groups": lambda: sd.digest_scope_groups(holder),  # type: ignore[arg-type]
        "ambient": lambda: sd.digest_ambient_ids(holder),  # type: ignore[arg-type]
        "unanswered": lambda: sd.digest_unanswered_ids(holder),  # type: ignore[arg-type]
        "shas": lambda: sd.digest_unanswered_shas(holder),  # type: ignore[arg-type]
        "light": lambda: sd.light_records(holder, ids, removed=rm),  # type: ignore[arg-type]
        "bodies": lambda: sd.bodies_of(holder, ids),  # type: ignore[arg-type]
    }[call["do"]]
    caught = _Caught()
    with captured_by(logging.getLogger("bettermemory.store"), caught):
        try:
            r = _out(_SHAPES[call["do"]](run()))
        except Exception as exc:  # noqa: BLE001 - the class is the answer
            r = {"raise": type(exc).__name__}
    assert not holder.marks, call
    return {"k": "call", **call, "r": r, "asked": holder.asked, "w": caught.count > 0}


def _small_calls() -> list[dict[str, Any]]:
    m = "3:m"
    return [
        {"do": "tokens", "ids": ["a1", "a2", "a3", "a1", "zz", "7", "a7", "a8", "a10"]},
        {"do": "tokens", "ids": ["a1", "r9", "a2"], "rm": True},
        {"do": "tokens", "ids": []},
        {"do": "groups", "marks": [m]},
        {"do": "groups", "marks": [None]},
        {"do": "groups", "marks": ["!overflow"]},
        {"do": "groups", "marks": ["!index"]},
        {"do": "ambient", "marks": [m]},
        {"do": "ambient", "marks": [None]},
        {"do": "ambient", "marks": ["!overflow"]},
        {"do": "unanswered", "marks": [m]},
        {"do": "unanswered", "marks": [None]},
        {"do": "unanswered", "marks": ["!index"]},
        {"do": "shas", "marks": [m]},
        {"do": "shas", "marks": [None]},
        {"do": "shas", "marks": ["!index"]},
        {
            "do": "light",
            "ids": ["m1", "m2", "m3", "m4", "zz", "m2", "8", "m6", "m7", "t1"],
        },
        {"do": "light", "ids": []},
        {
            "do": "light",
            "ids": ["t1", "t2", "t3", "t4", "t7", "t8", "m1", "t2"],
            "rm": True,
        },
        {"do": "light", "ids": ["t1", "t5"], "rm": True},
        {"do": "light", "ids": ["t6"], "rm": True},
        {"do": "light", "ids": ["bd1"]},
        {"do": "light", "ids": ["bd2"]},
        {"do": "light", "ids": ["bd3"]},
        {"do": "light", "ids": ["bd4"]},
        {"do": "light", "ids": ["bd4", "bd5"]},
        {"do": "light", "ids": ["bd6"]},
        {"do": "light", "ids": ["bd7"]},
        {"do": "light", "ids": ["bd8"]},
        {"do": "light", "ids": ["bd10"]},
        {"do": "light", "ids": ["m1", "bd9"]},
        {"do": "light", "ids": ["m1", {"cps": [0x62, 0xD800]}]},
        {"do": "bodies", "ids": ["m1", "m2", "m3", "m4", "zz", "m2", "8", "t1"]},
        {"do": "bodies", "ids": ["m1", "bd9"]},
        {"do": "bodies", "ids": []},
        # Scopes of every JSON shape, one group at a time.
        {
            "do": "groups",
            "marks": [m],
            "pre": [_sql("DELETE FROM digest_records WHERE doc > 2")],
        },
        {
            "do": "groups",
            "marks": [m],
            "pre": [_sql("UPDATE digest_records SET scopes = 'nope' WHERE doc = 2")],
        },
        {
            "do": "groups",
            "marks": [m],
            "pre": [_sql("UPDATE digest_records SET scopes = 5 WHERE doc = 2")],
        },
        {
            "do": "groups",
            "marks": [m],
            "pre": [_sql("UPDATE digest_records SET scopes = '5' WHERE doc = 2")],
        },
        {
            "do": "groups",
            "marks": [m],
            "pre": [_sql("UPDATE digest_records SET scopes = 'null' WHERE doc = 2")],
        },
        {
            "do": "groups",
            "marks": [m],
            "pre": [_sql("UPDATE digest_records SET scopes = 'true' WHERE doc = 2")],
        },
        {
            "do": "groups",
            "marks": [m],
            "pre": [_sql("UPDATE digest_records SET scopes = X'ff' WHERE doc = 2")],
        },
        {
            "do": "groups",
            "marks": [m],
            "pre": [_sql("UPDATE digest_records SET scopes = '\"\"' WHERE doc = 2")],
        },
        {
            "do": "groups",
            "marks": [m],
            "pre": [
                _sql(
                    "UPDATE digest_records SET scopes = '[]', cwd = CAST(X'ff' AS TEXT) WHERE doc = 2"
                )
            ],
        },
        {
            "do": "ambient",
            "marks": [m],
            "pre": [
                _sql(
                    "UPDATE digest_records SET id = CAST(X'fe' AS TEXT), category = 'ambient' WHERE doc = 2"
                )
            ],
        },
        {"do": "unanswered", "marks": [m]},
        {
            "do": "tokens",
            "ids": ["a1"],
            "pre": [
                _sql(
                    "UPDATE digest_records SET tokens = CAST(X'ff' AS TEXT) WHERE doc = 1"
                )
            ],
        },
        {"do": "unanswered", "marks": [m], "pre": [_sql("DROP TABLE standing")]},
        {"do": "shas", "marks": [m]},
        {"do": "ambient", "marks": [m]},
        {"do": "groups", "marks": [m], "pre": [_sql("DROP TABLE digest_records")]},
        {"do": "ambient", "marks": [m]},
        {"do": "unanswered", "marks": [m]},
        {"do": "tokens", "ids": ["a1"]},
        {"do": "tokens", "ids": []},
        {
            "do": "light",
            "ids": ["t1"],
            "rm": True,
            "pre": [_sql("DROP TABLE tombstones")],
        },
        {"do": "light", "ids": [], "rm": True},
    ]


def _many_calls() -> list[dict[str, Any]]:
    m = "9:m"
    spread = [{"many": [0, 1400]}, "m0001", "m0600", "m0003"]
    return [
        {"do": "tokens", "ids": spread},
        {"do": "tokens", "ids": spread, "rm": True},
        {"do": "tokens", "ids": [{"many": [495, 505]}]},
        {"do": "groups", "marks": [m]},
        {"do": "ambient", "marks": [m]},
        {"do": "unanswered", "marks": [m]},
        {"do": "light", "ids": spread},
        {"do": "light", "ids": spread, "rm": True},
        {"do": "light", "ids": [{"many": [498, 503]}, "m0499", "m0000"]},
        {"do": "light", "ids": [{"many": [0, 20]}, {"many": [0, 20]}], "rm": True},
        {"do": "bodies", "ids": spread},
        {"do": "bodies", "ids": [{"many": [499, 502]}, {"many": [0, 1001]}]},
    ]


def _edges() -> list[list[Any]]:
    """A store with no `tombstones` table, real ids, tokens, confidences
    and bodies (spelled by `float.__repr__`), and repeated ids (the last
    row of a repeated key is the one a map keeps)."""
    return [
        _sql("DROP TABLE tombstones"),
        _digest(1, 0, 1e16, 1, "ambient", "h1", "[]", "/w", "a"),
        _digest(2, 0, 2.5e-07, 2, "ambient", "h2", "[]", "/w", "b"),
        _digest(3, 0, -0.0, 3, "ambient", "h3", "[]", "/w", "c"),
        _digest(4, 0, "d", 4, "fact", "h4", "[]", "/w", "p"),
        _digest(5, 0, "d", 5, "fact", "h5", "[]", "/w", "q"),
        _digest(6, 0, "f", 6, "fact", "h6", "[]", "/w", 7.0),
        _digest(7, 0, "g", 7, "fact", "h7", "[]", "/w", 1e-05),
        _memory(1, "x", "[]", 1e16, 1e-05, D1, D1),
        _memory(2, "m", "[]", "high", "b1", D1, D1),
        _memory(3, "m", "[]", 7.0, "b2", D1, D1),
        _memory(4, "y", "[]", -0.0, 1e300, D1, D1),
    ]


def _edges_calls() -> list[dict[str, Any]]:
    m = "5:m"
    return [
        {"do": "tokens", "ids": ["d", "f", "g"]},
        {"do": "ambient", "marks": [m]},
        {"do": "unanswered", "marks": [m]},
        {"do": "bodies", "ids": ["m", "x", "y"]},
        {"do": "light", "ids": ["x", "m", "y"]},
        # The statement is prepared before the ids bind: the missing
        # table answers before the id that does not encode.
        {"do": "light", "ids": ["t1", {"cps": [0x62, 0xD800]}], "rm": True},
        # D1: the statement for one id has run on this connection, and
        # the connection holds an earlier, unrelated error.
        {"do": "light", "ids": ["x"]},
        {
            "do": "light",
            "ids": [{"cps": [0x62, 0xD800]}],
            "fail": ["SELECT * FROM nosuch"],
            "difference": "D1",
        },
    ]


def _memo_key(key: list[Any]) -> tuple[Any, ...]:
    if key[0] == "similar":
        return ("similar", key[1], key[2])
    if key[0] == "supersession":
        return ("supersession", key[1], frozenset(key[2]))
    return (key[0],)


def _key_out(key: tuple[Any, ...]) -> list[Any]:
    if key[0] == "supersession":
        return ["supersession", key[1], sorted(key[2])]
    return list(key)


def _memo(steps: list[dict[str, Any]]) -> dict[str, Any]:
    holder = _Holder(sqlite3.connect(":memory:"), [])
    out = []
    for step in steps:
        holder.marks = [step["mark"]]
        ran = []

        def compute(c: Any = step["c"]) -> Any:
            ran.append(True)
            if c == "!raise":
                raise ValueError("computed")
            return c

        try:
            r = sd.digest_memo(holder, _memo_key(step["key"]), compute)  # type: ignore[arg-type]
        except Exception as exc:  # noqa: BLE001 - the class is the answer
            r = {"raise": type(exc).__name__}
        held = holder.__dict__.get("_digest_held", {}).get("answers", {})
        out.append(
            {**step, "r": r, "ran": bool(ran), "held": [_key_out(k) for k in held]}
        )
    return {"k": "memo", "steps": out}


def _sim(i: int, rm: bool = False) -> list[Any]:
    return ["similar", rm, f"body {i}"]


def _memo_scripts() -> list[list[dict[str, Any]]]:
    m = "1:m"
    seventeen = [{"mark": m, "key": _sim(i), "c": f"v{i}"} for i in range(17)]
    scope = ["project scopes and roots"]
    sup: list[Any] = ["supersession", "new body", ["b", "a"]]
    shared: list[dict[str, Any]] = [
        {"mark": m, "key": sup, "c": "p0"},
        {"mark": m, "key": scope, "c": "g0"},
    ]
    return [
        # Seventeen keys: the first goes; a held one moves to the end.
        seventeen
        + [
            {"mark": m, "key": _sim(5), "c": "again"},
            {"mark": m, "key": _sim(0), "c": "v0 again"},
            {"mark": m, "key": _sim(1), "c": "v1 again"},
        ],
        # None and an error are not kept.
        [
            {"mark": m, "key": _sim(0), "c": None},
            {"mark": m, "key": _sim(0), "c": "!raise"},
            {"mark": m, "key": _sim(0), "c": "kept"},
            {"mark": m, "key": _sim(0), "c": "not asked"},
            {"mark": m, "key": _sim(0, True), "c": "removed pass"},
        ],
        # No mark computes and keeps nothing and leaves what is held; a
        # mark that raises runs nothing; a new mark drops what is held.
        [
            {"mark": m, "key": scope, "c": "s1"},
            {"mark": None, "key": scope, "c": "s2"},
            {"mark": None, "key": _sim(3), "c": "s3"},
            {"mark": m, "key": scope, "c": "s4"},
            {"mark": "!overflow", "key": scope, "c": "s5"},
            {"mark": "!index", "key": sup, "c": "s6"},
            {"mark": "2:m", "key": scope, "c": "s7"},
            {"mark": m, "key": scope, "c": "s8"},
        ],
        # The three callers share the sixteen.
        shared
        + [{"mark": m, "key": _sim(i), "c": f"v{i}"} for i in range(14)]
        + [
            {"mark": m, "key": ["supersession", "new body", ["a", "b"]], "c": "p1"},
            {"mark": m, "key": ["supersession", "new body", ["a"]], "c": "p2"},
            {"mark": m, "key": scope, "c": "g1"},
            {"mark": m, "key": ["supersession", "body 0", []], "c": "p3"},
            {"mark": m, "key": _sim(1), "c": "v1 again"},
        ],
    ]


def generate() -> dict[str, bytes]:
    lines: list[dict[str, Any]] = [
        {
            "k": "header",
            "fixture": "store_digest_reads",
            "stated_differences": {"D1": STATED_D1},
        }
    ]
    small = _small()
    lines.append({"k": "store", "sql": small})
    conn = _connect(small)
    lines += [_call(conn, c) for c in _small_calls()]
    conn.close()
    lines.append({"k": "store", "many": MANY})
    conn = _connect(_many_rows(MANY))
    lines += [_call(conn, c) for c in _many_calls()]
    conn.close()
    edges = _edges()
    lines.append({"k": "store", "sql": edges})
    conn = _connect(edges)
    lines += [_call(conn, c) for c in _edges_calls()]
    conn.close()
    lines += [_memo(s) for s in _memo_scripts()]
    return {"store_digest_reads.jsonl": jsonl(lines)}
