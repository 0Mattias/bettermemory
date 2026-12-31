"""Fixture: the store's reads of the ``use`` rows and the conflict pairs
(``store_use_reads.jsonl``).

The native build ports `pending_conflict_pairs`, `contradicted_at` and
`_contradictions` of ``store_index.py``
(``native/``, `use_reads`) and is held to these files.

The first line holds the DDL every script starts from: the ``log`` table
with its four indexes, as `gen_store_event_reads` writes it, and a bare
``conflicts`` table. A script is a sequence of lines over ONE object
holding one connection, so the per-store memo the reference keeps on
that object (``_contradicted_held``) carries from
call to call:

- ``{"script": name, "sql": [statement, params]}`` runs a statement on
  the connection (parameters tagged ``i``, ``s``, ``b`` as
  `gen_store_reads` tags them): the log growing, a row's MAC replaced,
  the head row deleted, a column made text that is not UTF-8;
- ``{"script": name, "call": ..., "args": ...}`` calls the reference and
  records ``out`` (the `json.dumps` of the answer), ``raise`` (the class
  raised, absent when none) and ``read`` (where the ``use`` rows were
  read from: ``{"after": seq, "rows": fetched}``, or null when no row
  was read).

`contradicted_at` answers a dict whose keys come from a set of ``str``,
so its order follows ``PYTHONHASHSEED``: ``out`` holds its items sorted,
each ``[id, isoformat]``. `pending_conflict_pairs` answers its triples as
lists. A text argument holding a surrogate is ``{"cps": [...]}``.

No answer depends on the Python release: the stamps are ISO texts every
supported ``fromisoformat`` reads alike, and no payload nests deep. No
answer depends on the SQLite release: the payloads `json_valid` and
`json_extract` see are plain RFC 8259 objects (a repeated key, an escaped
value), never JSON5 and never a blob.
"""

from __future__ import annotations

import json
import sqlite3
from typing import Any, cast

from bettermemory import store_index
from bettermemory.store import Store

from ._common import jsonl

DDL = [
    "CREATE TABLE log (seq INTEGER PRIMARY KEY, ts TEXT NOT NULL, session TEXT, "
    "kind TEXT NOT NULL, payload TEXT NOT NULL, prev_mac TEXT NOT NULL, "
    "mac TEXT NOT NULL)",
    "CREATE INDEX log_by_kind ON log(kind, seq)",
    "CREATE INDEX log_by_ts ON log(ts)",
    "CREATE INDEX log_by_mac ON log(mac)",
    "CREATE INDEX log_by_session ON log(session, seq)",
    "CREATE TABLE conflicts (id TEXT PRIMARY KEY, a_id, b_id, status TEXT)",
]

INSERT = (
    "INSERT INTO log (seq, ts, session, kind, payload, prev_mac, mac) "
    "VALUES (?, ?, ?, ?, ?, 'p', ?)"
)


def tag(v: Any) -> Any:
    if v is None:
        return None
    if isinstance(v, int):
        return ["i", v]
    if isinstance(v, str):
        return ["s", v]
    return ["b", v.hex()]


def _untag(v: Any) -> Any:
    if v is None:
        return None
    kind, value = v
    return bytes.fromhex(value) if kind == "b" else value


def _row(
    seq: int, ts: Any, payload: Any, kind: str = "use", session: Any = "s1"
) -> list[Any]:
    text = payload if isinstance(payload, str) else json.dumps(payload)
    return [INSERT, [seq, ts, session, kind, text, f"m{seq}"]]


def _deep(depth: int) -> str:
    return "[" * depth + "]" * depth


def _contradiction_rows() -> list[list[Any]]:
    c = "contradicted"
    return [
        _row(1, "2026-01-01T00:00:00Z", {"outcome": c, "ids": ["a", "b"]}),
        _row(2, "2026-01-01T01:00:00Z", {"outcome": "used", "ids": ["a"]}),
        # An empty `ids` falls through to `memory_ids` (the reference's `or`).
        _row(
            3,
            "2026-01-02T00:00:00+00:00",
            {"outcome": c, "ids": [], "memory_ids": ["c"]},
        ),
        _row(4, "2026-01-01T12:00:00Z", {"outcome": c, "ids": ["a"]}),
        # An older stamp read later: the newer one is kept.
        _row(5, "2025-12-31T00:00:00Z", {"outcome": c, "ids": ["b"]}),
        _row(6, "2026-01-03T00:00:00Z", {"outcome": c, "ids": "a"}),
        _row(7, "yesterday", {"outcome": c, "ids": ["d"]}),
        _row(8, "2026-01-04T00:00:00Z", "not json"),
        _row(9, "2026-01-04T00:00:00Z", "[1, 2]"),
        _row(10, "2026-01-04T00:00:00Z", {"outcome": c, "ids": ["e"]}, kind="recall"),
        _row(11, "2026-01-04T00:00:00Z", {"outcome": "Contradicted", "ids": ["f"]}),
        _row(
            12,
            "2026-01-04T00:00:00Z",
            '{"outcome": "contradict\\u0065d", "ids": ["g"]}',
        ),
        # SQLite's `json_extract` reads the first of a repeated key, `json`
        # the last: the first is selected and dropped, the second not read.
        _row(
            13,
            "2026-01-04T00:00:00Z",
            '{"outcome": "contradicted", "ids": ["h"], "outcome": "ignored"}',
        ),
        _row(
            14,
            "2026-01-04T00:00:00Z",
            '{"outcome": "ignored", "ids": ["i"], "outcome": "contradicted"}',
        ),
        _row(
            15,
            "2026-01-04T00:00:00Z",
            {"outcome": c, "ids": ["j", 5, None, ["k"], True]},
        ),
        _row(16, "2026-01-04T00:00:00Z", {"outcome": c, "ids": 0, "memory_ids": ["l"]}),
        _row(
            17, "2026-01-04T00:00:00Z", {"outcome": c, "ids": None, "memory_ids": "x"}
        ),
        _row(18, "2026-01-04T00:00:00Z", {"outcome": c, "ids": [], "memory_ids": []}),
        # The same instant as row 4 in another offset: the first is kept.
        _row(19, "2026-01-01T13:00:00+01:00", {"outcome": c, "ids": ["a"]}),
        _row(
            20,
            "2026-01-04T00:00:00Z",
            '{"outcome": "contradicted", "ids": ["s\\ud800", "\\u00e9"]}',
        ),
        _row(21, "2026-01-05T00:00:00", {"outcome": c, "ids": ["naive"]}),
        _row(
            22, "2026-01-05T00:00:00.500000+05:30:15", {"outcome": c, "ids": ["offset"]}
        ),
        _row(23, "2026-01-04T00:00:00Z", {"outcome": c, "memory_ids": ["m"]}),
        _row(24, 20260106, {"outcome": c, "ids": ["int_ts"]}),
        _row(
            25,
            "2026-01-04T00:00:00Z",
            '{"outcome": "contradicted", "ids": ["n"], "deep": ' + _deep(50) + "}",
        ),
        _row(26, "2026-01-04T00:00:00Z", {"outcome": c, "ids": {"o": 1}}),
        _row(27, "2026-13-01T00:00:00Z", {"outcome": c, "ids": ["month"]}),
        _row(
            28, "2026-01-04T00:00:00Z", {"outcome": c, "ids": "", "memory_ids": ["p"]}
        ),
        _row(29, "2026-01-04T00:00:00Z", {"outcome": c, "ids": ["c"]}, session=None),
    ]


ALL_IDS = [
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n",
    "o", "p", "x", "naive", "offset", "int_ts", "month", "s\ud800", "é",
    "absent",
]  # fmt: skip


#: A script: its name, the rows it starts from and its steps.
Script = tuple[str, list[list[Any]], list[list[Any]]]


def _scripts() -> list[Script]:
    """Each script: its name, the rows it starts from and its steps."""
    rows = _contradiction_rows()
    bad = "CAST(X'ff' AS TEXT)"
    contradicted: Script = (
        "contradictions",
        rows,
        [
            ["contradicted_at", []],
            ["contradicted_at", ALL_IDS],
            ["contradicted_at", ["a", "a", "b"]],
            ["contradicted_at", ["absent"]],
            [
                "sql",
                *_row(
                    30,
                    "2026-02-01T00:00:00Z",
                    {"outcome": "contradicted", "ids": ["a", "q"]},
                ),
            ],
            ["contradicted_at", ["a", "q"]],
            [
                "sql",
                *_row(31, "2026-02-02T00:00:00Z", {"outcome": "used", "ids": ["a"]}),
            ],
            ["contradicted_at", ["a"]],
            # An earlier row changed under the memo: the held seq's MAC
            # still holds, so the change is not read.
            [
                "sql",
                "UPDATE log SET mac = 'changed', payload = ? WHERE seq = 1",
                [json.dumps({"outcome": "contradicted", "ids": ["z"]})],
            ],
            [
                "sql",
                *_row(
                    32,
                    "2026-02-03T00:00:00Z",
                    {"outcome": "contradicted", "ids": ["r"]},
                ),
            ],
            ["contradicted_at", ["z", "r", "a"]],
            # The head's MAC replaced: the whole log is read again.
            ["sql", "UPDATE log SET mac = 'replaced' WHERE seq = 32", []],
            ["contradicted_at", ["z", "r", "a"]],
            ["contradicted_at", ["z", "r"]],
            # The head row deleted: the held seq is gone, read again.
            ["sql", "DELETE FROM log WHERE seq = 32", []],
            ["contradicted_at", ["z", "r"]],
            # A row that is not UTF-8 raises; the memo stands as it was.
            [
                "sql",
                *_row(
                    33,
                    "2026-02-04T00:00:00Z",
                    {"outcome": "contradicted", "ids": ["t"]},
                ),
            ],
            ["sql", f"UPDATE log SET ts = {bad} WHERE seq = 33", []],
            ["contradicted_at", ["t", "z"]],
            ["sql", "UPDATE log SET ts = '2026-02-04T00:00:00Z' WHERE seq = 33", []],
            ["contradicted_at", ["t", "z"]],
            ["sql", f"UPDATE log SET mac = {bad} WHERE seq = 33", []],
            ["contradicted_at", ["t"]],
            ["sql", "UPDATE log SET mac = 'm33' WHERE seq = 33", []],
            ["contradicted_at", ["t"]],
        ],
    )
    empty: Script = (
        "empty",
        [],
        [
            ["contradicted_at", ["a"]],
            ["pending_conflict_pairs"],
            [
                "sql",
                *_row(
                    1, "2026-01-01T00:00:00Z", {"outcome": "contradicted", "ids": ["a"]}
                ),
            ],
            ["contradicted_at", ["a"]],
        ],
    )
    conflict_rows: list[list[Any]] = [
        ["INSERT INTO conflicts VALUES (?, ?, ?, ?)", p]
        for p in (
            ["c2", "a", "b", "pending"],
            ["c1", "x", "y", "pending"],
            ["c3", "a", "c", "resolved"],
            ["c0", "d", "e", "Pending"],
            ["c4", 7, "eé", "pending"],
            ["c5", b"ab'", "f", "pending"],
            [None, "n", "o", "pending"],
            [9, "g", "h", "pending"],
        )
    ]
    conflicts: Script = (
        "conflicts",
        conflict_rows,
        [
            ["pending_conflict_pairs"],
            ["sql", "INSERT INTO conflicts VALUES ('c6', 1.5, NULL, 'pending')", []],
            ["pending_conflict_pairs"],
            ["sql", f"INSERT INTO conflicts VALUES ('c7', {bad}, 'z', 'pending')", []],
            ["pending_conflict_pairs"],
            ["sql", "DROP TABLE conflicts", []],
            ["pending_conflict_pairs"],
        ],
    )
    lowest, highest = -(2**63), 2**63 - 1
    bounds: Script = (
        "seq_bounds",
        [
            _row(
                lowest,
                "2026-01-01T00:00:00Z",
                {"outcome": "contradicted", "ids": ["lo"]},
            ),
            _row(
                highest, "2026-01-02T00:00:00Z", {"outcome": "ignored", "ids": ["hi"]}
            ),
        ],
        [
            # The read starts after seq 0: a row below it is never read.
            ["contradicted_at", ["lo", "hi"]],
        ],
    )
    loose = (
        "INSERT INTO log VALUES ({seq}, '2026-01-0{day}T00:00:00Z', 's1', 'use', "
        '\'{{"outcome": "contradicted", "ids": ["{id}"]}}\', \'p\', \'{mac}\')'
    )
    head_steps: list[list[Any]] = []
    # `int(head[0])` of each head a `seq` without integer affinity holds:
    # None raises TypeError, a text or a blob is read as decimal digits,
    # a real is truncated, a number past SQLite's integer raises
    # OverflowError where it is bound.
    for value in (
        "' 2 '",
        "'x'",
        "'99999999999999999999'",
        "'-9223372036854775809'",
        "'1_0'",
        "2.5",
        # A real equal to the held seq: the held row's MAC holds, and the
        # memo answers.
        "2.0",
        "X'33'",
        "X'ff'",
        "'٣'",
        "1e999",
    ):
        head_steps += [
            ["sql", f"UPDATE log SET seq = {value} WHERE mac = 'm2'", []],
            ["contradicted_at", ["a", "b"]],
        ]
    not_integer: Script = (
        "seq_not_integer",
        [
            ["DROP TABLE log", []],
            ["CREATE TABLE log (seq, ts, session, kind, payload, prev_mac, mac)", []],
            [loose.format(seq="NULL", day=1, id="n", mac="m0"), []],
        ],
        [
            ["contradicted_at", ["n"]],
            ["sql", loose.format(seq=1, day=1, id="a", mac="m1"), []],
            ["sql", loose.format(seq="NULL", day=2, id="b", mac="m2"), []],
            *head_steps,
        ],
    )
    return [contradicted, empty, conflicts, bounds, not_integer]


class _Counting:
    """The connection, counting the ``use`` rows the main read fetches."""

    def __init__(self, conn: sqlite3.Connection) -> None:
        self.conn = conn
        self.read: dict[str, int] | None = None

    def execute(self, sql: str, params: Any = ()) -> Any:
        cursor = self.conn.execute(sql, params)
        if "json_valid(payload)" not in sql:
            return cursor
        read = {"after": int(params[0]), "rows": 0}
        self.read = read

        def rows() -> Any:
            for row in cursor:
                read["rows"] += 1
                yield row

        return rows()


class _ShimType:
    def __init__(self, conn: _Counting) -> None:
        self._conn = conn


def _shim(conn: _Counting) -> Store:
    """An object holding the connection, typed as the `Store` it stands in
    for: the reads touch `_conn` and the object's own ``__dict__``."""
    return cast(Store, _ShimType(conn))


def _text(s: str) -> Any:
    if any(0xD800 <= ord(c) <= 0xDFFF for c in s):
        return {"cps": [ord(c) for c in s]}
    return s


def _answer(store: Store, step: list[Any]) -> Any:
    if step[0] == "contradicted_at":
        answer = store_index.contradicted_at(store, step[1])
        return sorted([k, v.isoformat()] for k, v in answer.items())
    return [list(p) for p in store_index.pending_conflict_pairs(store)]


def _script_lines(
    name: str, rows: list[list[Any]], steps: list[list[Any]]
) -> list[dict[str, Any]]:
    raw = sqlite3.connect(":memory:")
    raw.row_factory = sqlite3.Row
    for sql in DDL:
        raw.execute(sql)
    lines: list[dict[str, Any]] = []

    def run(sql: str, params: list[Any]) -> None:
        tagged = [tag(p) for p in params]
        raw.execute(sql, [_untag(p) for p in tagged])
        lines.append({"script": name, "sql": [sql, tagged]})

    for sql, params in rows:
        run(sql, params)
    conn = _Counting(raw)
    store = _shim(conn)
    for step in steps:
        if step[0] == "sql":
            run(step[1], step[2])
            continue
        conn.read = None
        line: dict[str, Any] = {
            "script": name,
            "call": step[0],
            "args": _call_args(step),
        }
        try:
            line["out"] = json.dumps(_answer(store, step))
        except Exception as exc:  # noqa: BLE001 - the class is the answer
            line["out"] = None
            line["raise"] = type(exc).__name__
        line["read"] = conn.read
        lines.append(line)
    return lines


def _call_args(step: list[Any]) -> dict[str, Any]:
    if step[0] == "contradicted_at":
        return {"ids": [_text(i) for i in step[1]]}
    return {}


def generate() -> dict[str, bytes]:
    lines: list[Any] = [{"ddl": DDL}]
    for name, rows, steps in _scripts():
        lines.extend(_script_lines(name, rows, steps))
    return {"store_use_reads.jsonl": jsonl(lines)}
