"""Fixture: the store's reads of the ``use`` rows and the conflict pairs
(``store_use_reads.jsonl``, ``store_use_reads_naive.jsonl``).

The native build ports `pending_conflict_pairs`, `contradicted_at`,
`renewed_at`, `_newest_stamps` and `negative_uses` of ``store_index.py``
(``native/``, `use_reads`) and is held to these files.

The first line holds the DDL every script starts from: the ``log`` table
with its four indexes, as `gen_store_event_reads` writes it, and a bare
``conflicts`` table. A script is a sequence of lines over ONE object
holding one connection, so the per-store memo the reference keeps on
that object (``_contradicted_held``, ``_renewed_held``,
``_negative_held``) carries from call to call:

- ``{"script": name, "sql": [statement, params]}`` runs a statement on
  the connection (parameters tagged ``i``, ``s``, ``b`` as
  `gen_store_reads` tags them): the log growing, a row's MAC replaced,
  the head row deleted, a column made text that is not UTF-8;
- ``{"script": name, "call": ..., "args": ...}`` calls the reference and
  records ``out`` (the `json.dumps` of the answer), ``raise`` (the class
  raised, absent when none) and ``read`` (where the ``use`` rows were
  read from: ``{"after": seq, "rows": fetched}``, or null when no row
  was read).

`contradicted_at` and `renewed_at` answer a dict whose keys come from a set of ``str``,
so its order follows ``PYTHONHASHSEED``: ``out`` holds its items sorted,
each ``[id, isoformat]``. `negative_uses` answers events, written as
`json.dumps` writes them. `pending_conflict_pairs` answers its triples as
lists. A text argument holding a surrogate is ``{"cps": [...]}``.

No answer depends on the Python release: the stamps are ISO texts every
supported ``fromisoformat`` reads alike, and no payload nests deep. No
answer depends on the SQLite release: the payloads `json_valid` and
`json_extract` see are plain RFC 8259 objects (a repeated key, an escaped
value), never JSON5 and never a blob.

``store_use_reads_naive.jsonl`` holds `negative_uses` given a naive
``since``, which the reference reads as the machine's local time, under
``TZ`` set to a fixed zone with `time.tzset` and given back: POSIX only.
"""

from __future__ import annotations

import json
import os
import sqlite3
import sys
import time
from datetime import datetime
from typing import Any, cast

from bettermemory import store_events, store_index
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

#: The fixed zone of the naive reads: UTC+05:30, as POSIX ``TZ`` spells it.
NAIVE_TZ = "XST-05:30"
NAIVE_OFFSET = 19800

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
    renewed_rows = [
        _row(1, "2026-01-01T00:00:00Z", {"id": "a", "session": "s"}, kind="show"),
        _row(2, "2026-01-03T00:00:00Z", {"outcome": "applied", "ids": ["b", "a"]}),
        _row(3, "2026-01-02T00:00:00Z", {"id": "a"}, kind="show"),
        _row(4, "2026-01-04T00:00:00Z", {"outcome": "corrected", "ids": ["c"]}),
        # What the server settled by itself renews nothing; a flag that is
        # not `true` is not that.
        _row(
            5,
            "2026-01-05T00:00:00Z",
            {"outcome": "applied", "ids": ["b", "d"], "auto": True},
        ),
        _row(
            6,
            "2026-01-05T00:00:00Z",
            {"outcome": "applied", "ids": ["e"], "auto": False},
        ),
        _row(
            7, "2026-01-05T00:00:00Z", {"outcome": "applied", "ids": ["f"], "auto": 1}
        ),
        _row(8, "2026-01-06T00:00:00Z", {"outcome": "ignored", "ids": ["c", "g"]}),
        _row(9, "2026-01-06T00:00:00Z", {"outcome": "contradicted", "ids": ["g"]}),
        _row(10, "2026-01-06T00:00:00Z", {"id": "g"}, kind="recall"),
        # `ids` that hold nothing give their place to `memory_ids`.
        _row(
            11,
            "2026-01-07T00:00:00Z",
            {"outcome": "applied", "ids": [], "memory_ids": ["h"]},
        ),
        # A show is read by its outcome where it holds one.
        _row(
            12,
            "2026-01-07T00:00:00Z",
            {"id": "i", "outcome": "applied", "ids": ["j"]},
            kind="show",
        ),
        _row(13, "2026-01-07T00:00:00Z", {"id": ["k"]}, kind="show"),
        _row(14, "2026-01-07T00:00:00Z", {"outcome": "applied", "ids": "l"}),
        _row(15, "2026-01-07T00:00:00Z", {"id": "m", "outcome": None}, kind="show"),
        _row(16, "2026-01-07T00:00:00Z", "[1]", kind="show"),
        _row(17, "2026-01-07T00:00:00Z", "not json", kind="show"),
        _row(18, "no stamp", {"id": "n"}, kind="show"),
        _row(19, "2026-01-07T01:00:00+02:00", {"id": "h"}, kind="show"),
        _row(20, "2026-01-07T00:00:00Z", {}, kind="show"),
    ]
    asked = list("abcdefghijklmn")
    renewed: Script = (
        "renewals",
        renewed_rows,
        [
            ["renewed_at", []],
            ["renewed_at", asked],
            # The memo answers, and it is not the contradictions' own.
            ["renewed_at", ["a", "a", "absent"]],
            ["contradicted_at", ["g", "a"]],
            ["renewed_at", ["g", "a"]],
            [
                "sql",
                *_row(21, "2026-02-01T00:00:00Z", {"id": "g"}, kind="show"),
            ],
            ["renewed_at", ["g", "a"]],
            ["sql", "UPDATE log SET mac = 'replaced' WHERE seq = 21", []],
            ["renewed_at", ["g"]],
            ["contradicted_at", ["g"]],
            ["sql", f"UPDATE log SET payload = {bad} WHERE seq = 21", []],
            ["sql", "UPDATE log SET mac = 'again' WHERE seq = 21", []],
            ["renewed_at", ["g", "a"]],
        ],
    )
    empty: Script = (
        "empty",
        [],
        [
            ["contradicted_at", ["a"]],
            ["renewed_at", ["a"]],
            ["negative_uses", "2026-01-01T00:00:00+00:00"],
            ["negative_uses", "0001-01-01T00:00:00+01:00"],
            ["pending_conflict_pairs"],
            [
                "sql",
                *_row(
                    1, "2026-01-01T00:00:00Z", {"outcome": "contradicted", "ids": ["a"]}
                ),
            ],
            ["contradicted_at", ["a"]],
            ["negative_uses", "2026-01-01T00:00:00+00:00"],
        ],
    )
    negative_rows = [
        _row(1, "2026-01-01T00:00:00Z", {"outcome": "ignored", "id": "m1"}),
        _row(
            2, "2026-01-01T00:00:00.500000Z", {"outcome": "contradicted", "ids": ["m2"]}
        ),
        _row(3, "2026-01-02T00:00:00+00:00", {"outcome": "used", "id": "m3"}),
        _row(
            4,
            "2026-01-02T00:00:00Z",
            {"outcome": "ignored", "ts": "x", "kind": "y", "n": 1.5},
        ),
        _row(
            5, "2026-01-02T00:00:01Z", {"outcome": "ignored", "id": "m5"}, kind="recall"
        ),
        _row(6, "2026-01-03T00:00:00Z", {"outcome": "Ignored", "id": "m6"}),
        _row(7, "2026-01-03T00:00:00Z", "not json"),
        _row(
            8,
            "2026-01-03T00:00:00Z",
            '{"outcome": "ignored", "outcome": "used", "id": "m8"}',
        ),
        _row(
            9,
            "2026-01-01T12:00:00Z",
            {"outcome": "contradicted", "id": "m9"},
            session=None,
        ),
        _row(10, "2026-01-04T00:00:00Z", {"outcome": "ignored", "id": "é\ud800"}),
        _row(11, "2025-12-31T00:00:00Z", {"outcome": "ignored", "id": "m11"}),
        _row(
            12,
            "2026-01-03T00:00:00.999999+00:00",
            {"outcome": "contradicted", "id": "m12"},
        ),
    ]
    negative: Script = (
        "negative",
        negative_rows,
        [
            ["negative_uses", "2026-01-02T00:00:00+00:00"],
            ["negative_uses", "2026-01-02T00:00:00+00:00"],
            # Later: the held window is cut, nothing is read.
            ["negative_uses", "2026-01-03T00:00:00+00:00"],
            # On the second the cut keeps; more than 19 characters would
            # drop row 12.
            ["negative_uses", "2026-01-03T00:00:00.999999+00:00"],
            # Earlier: read again from the window's floor.
            ["negative_uses", "2026-01-01T00:00:00+00:00"],
            [
                "sql",
                *_row(13, "2026-01-05T00:00:00Z", {"outcome": "ignored", "id": "m13"}),
            ],
            [
                "sql",
                *_row(14, "2026-01-05T00:00:00Z", {"outcome": "used", "id": "m14"}),
            ],
            ["negative_uses", "2026-01-02T05:30:00+05:30"],
            ["negative_uses", "2026-01-02T23:00:00-01:00:30"],
            # The head's MAC replaced: read again from the floor.
            ["sql", "UPDATE log SET mac = 'replaced' WHERE seq = 14", []],
            ["negative_uses", "2026-01-03T00:00:00+00:00"],
            ["sql", "DELETE FROM log WHERE seq = 14", []],
            ["negative_uses", "2026-01-03T00:00:00+00:00"],
            # A window past every row: no floor, nothing read, an empty
            # window held.
            ["negative_uses", "2027-01-01T00:00:00+00:00"],
            ["negative_uses", "2027-06-01T00:00:00+00:00"],
            ["negative_uses", "2026-01-05T00:00:00+00:00"],
            ["negative_uses", "0001-01-01T00:00:00+01:00"],
            ["negative_uses", "9999-12-31T23:00:00-02:00"],
            ["negative_uses", "0999-06-01T00:00:00+00:00"],
            # A stamp held as a blob sorts after every text.
            [
                "sql",
                INSERT,
                [15, b"2026", "s1", "use", '{"outcome": "contradicted"}', "m15"],
            ],
            ["negative_uses", "2026-01-05T00:00:00+00:00"],
            ["negative_uses", "2026-01-06T00:00:00+00:00"],
            # A session that is not UTF-8 raises at its row; the memo stands.
            [
                "sql",
                *_row(16, "2026-01-07T00:00:00Z", {"outcome": "ignored", "id": "m16"}),
            ],
            ["sql", f"UPDATE log SET session = {bad} WHERE seq = 16", []],
            ["negative_uses", "2026-01-06T00:00:00+00:00"],
            ["sql", "UPDATE log SET session = 's1' WHERE seq = 16", []],
            ["negative_uses", "2026-01-06T00:00:00+00:00"],
            ["sql", "DROP INDEX log_by_ts", []],
            ["negative_uses", "2026-01-01T00:00:00+00:00"],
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
            # The floor is the lowest seq; the seq before it does not bind.
            ["negative_uses", "2000-01-01T00:00:00+00:00"],
            ["negative_uses", "2026-01-02T00:00:00+00:00"],
        ],
    )
    loose = (
        "INSERT INTO log VALUES ({seq}, '2026-01-0{day}T00:00:00Z', 's1', 'use', "
        '\'{{"outcome": "contradicted", "ids": ["{id}"]}}\', \'p\', \'{mac}\')'
    )
    since = "2026-01-01T00:00:00+00:00"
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
            ["negative_uses", since],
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
            ["negative_uses", since],
            ["sql", loose.format(seq=1, day=1, id="a", mac="m1"), []],
            ["sql", loose.format(seq="NULL", day=2, id="b", mac="m2"), []],
            *head_steps,
        ],
    )
    return [contradicted, empty, negative, conflicts, bounds, not_integer, renewed]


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

    _event_from_raw = Store._event_from_raw
    _window_floor = store_events._window_floor


def _shim(conn: _Counting) -> Store:
    """An object holding the connection, typed as the `Store` it stands in
    for: the reads touch `_conn`, `_event_from_raw`, `_window_floor` and
    the object's own ``__dict__``."""
    return cast(Store, _ShimType(conn))


def _text(s: str) -> Any:
    if any(0xD800 <= ord(c) <= 0xDFFF for c in s):
        return {"cps": [ord(c) for c in s]}
    return s


def _answer(store: Store, step: list[Any]) -> Any:
    if step[0] in ("contradicted_at", "renewed_at"):
        answer = getattr(store_index, step[0])(store, step[1])
        return sorted([k, v.isoformat()] for k, v in answer.items())
    if step[0] == "negative_uses":
        return store_index.negative_uses(store, datetime.fromisoformat(step[1]))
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
    if step[0] in ("contradicted_at", "renewed_at"):
        return {"ids": [_text(i) for i in step[1]]}
    if step[0] == "negative_uses":
        return {"since": step[1]}
    return {}


def generate() -> dict[str, bytes]:
    lines: list[Any] = [{"ddl": DDL}]
    for name, rows, steps in _scripts():
        lines.extend(_script_lines(name, rows, steps))
    return {"store_use_reads.jsonl": jsonl(lines)}


NAIVE = [
    "2026-01-02T05:30:00",
    "2026-01-02T05:30:00",
    "2026-01-03T05:29:59.999999",
    "2026-01-01T00:00:00",
    "2027-01-01T00:00:00",
]


def _tzset() -> None:
    if sys.platform != "win32":
        time.tzset()


def generate_naive() -> dict[str, bytes]:
    """POSIX only (``POSIX_ONLY``): `time.tzset` is not on Windows."""
    held = os.environ.get("TZ")
    os.environ["TZ"] = NAIVE_TZ
    _tzset()
    try:
        name, rows, _ = _scripts()[2]
        steps: list[list[Any]] = [["negative_uses", since] for since in NAIVE]
        lines: list[Any] = [{"ddl": DDL, "offset": NAIVE_OFFSET}]
        lines.extend(_script_lines(name, rows, steps))
    finally:
        if held is None:
            del os.environ["TZ"]
        else:
            os.environ["TZ"] = held
        _tzset()
    return {"store_use_reads_naive.jsonl": jsonl(lines)}
