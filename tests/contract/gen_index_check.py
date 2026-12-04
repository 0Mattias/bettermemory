"""Fixture: doctor's index check and backup verify's index problems
(`store_index.quick_check`, `fts_integrity`, `tokenizer_drift`,
`index_report`, `index_problems`, `doctor_check`, `optimize`,
`optimize_apart`) and doctor's model (`doctor_model`), into
``index_check.jsonl``, for what SQLite words ``index_check_sqlite.jsonl``,
and for the plain cases ``index_check_plain.jsonl``.

The native build ports them (``native/``, `index_check` and
`doctor_model`) and is held to these files.

A ``store`` row starts from the store `Store.create` makes under
``store_create.json``'s fixed values, runs its ``sql`` script on a plain
connection (memories inserted through the triggers, a body changed with
the update trigger dropped, an index entry or a shadow row deleted, the
FTS5 table made again by another text, ``sqlite_master`` edited under
``writable_schema``, a tokenizer planted in the log), then runs the checks
on a connection opened as the row says (``ro``: read-only through a
``mode=ro`` URI). What SQLite words (a quick_check message, the
integrity-check's text, an error's text after the reference's own
prefix) follows the SQLite release, so ``index_check.jsonl`` keeps the
outcome (`_outcome`): whether quick_check listed anything, the
integrity-check's answer as None, the reference's own text, or its
prefix followed by ``<sqlite>``, or ``<check>`` for the check's own
words; and ``index_check_sqlite.jsonl`` keeps the whole texts, with the
case whose page is overwritten, under the SQLite gate.

A ``doctor`` row runs `doctor_check` over a store directory the row
sets up (none, nothing there, a directory in the file's place, a
bundle's file, a store file) with a scripted `IndexReport`, or with
`Store.open` replaced by a stub that refuses as the row says or opens
the created store read-only under a ticking clock. The path is written
with the case's root as ``<root>``. A ``findings`` row runs
`_from_findings` over scripted findings; a ``model`` row holds the
ranks, the exit codes, `_worst` and `_not_checked`.

A ``plain`` row (``index_check_plain.jsonl``) runs `fts_integrity`,
`index_report` and `index_problems` on a connection in memory holding
only the memories' three columns and an FTS5 table over them, as the
row's script makes them: no path, no key ring and no text of SQLite's or
the interpreter's (the outcome reduction), so that file is ungated and
holds the stated differences (D1: a definition keeping no docsize
table; D2: an error SQLite words in bytes that are not UTF-8, which
`sqlite3` raises as UnicodeDecodeError from Python 3.11 to 3.14), and
the definition's NUL that `sqlite3` refuses.

A ``damaged`` row (``index_check_sqlite.jsonl``) overwrites spans of
the created store's file after its script: page 3 whole, the middle
leaf of the memories table (the scan fails partway, and `sqlite3`'s
cursor has read the row it loses), or the second half of every leaf
(quick_check lists as many problems as it is asked for).

An ``optimize`` row runs `optimize` or `optimize_apart` on a stub store
(the reference's own ``busy_timeout``, ``set_busy_timeout``, ``conn``
and ``path``) over the created store, free, held by another connection's
write lock, read-only, or holding a timeout that does not set, under a
ticking clock; it records the answer, the busy timeout after and the
log line (the root as ``<root>``).

Gates: ``index_check.jsonl`` and ``index_check_sqlite.jsonl`` POSIX only
(stores in a scratch folder; the create writes and checks the key ring's
modes), ``index_check_sqlite.jsonl`` also on the SQLite release.
``index_check_plain.jsonl`` none. Not on the Python version: no text
recorded in ``index_check.jsonl`` or ``index_check_plain.jsonl`` is the
interpreter's or SQLite's, and the two refusals the ``makes`` row records
whole are `sqlite3`'s own words, the same from Python 3.11 to 3.14.
"""

from __future__ import annotations

import logging
import math
import sqlite3
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import patch

from bettermemory import doctor_model, store_index
from bettermemory.doctor_model import (
    Check,
    Finding,
    _from_findings,
    _not_checked,
    _worst,
)
from bettermemory.restore_lock import RestoreRunningError
from bettermemory.search import tokenizer_fingerprint
from bettermemory.store import STORE_FILENAME, Store
from bettermemory.store_index import IndexReport

from . import gen_store_create
from ._common import jsonl

NO_TABLE = "the store has no FTS5 table memories_fts to check"
PREFIXES = (
    "the index could not be read: ",
    "the index's definition could not be made again: ",
)

#: Three memories through the insert trigger.
MEMORIES = (
    "INSERT INTO memories(rowid, id, created, updated, confidence, body, "
    "body_fts, scopes_text, scopes_fts, scopes_json, provenance, source) VALUES "
    "(1, 'm1', 't', 't', 'high', 'b', 'alpha running beta', 's', 'scope one', '[]', "
    "'p', 's'), "
    "(2, 'm2', 't', 't', 'high', 'b', 'gamma delta', 's', 'scope two', '[]', 'p', 's'), "
    "(3, 'm3', 't', 't', 'high', 'b', 'epsilon runs', 's', '', '[]', 'p', 's');"
)

FTS_PORTER = (
    "DROP TABLE memories_fts; CREATE VIRTUAL TABLE memories_fts USING fts5("
    "body_fts, scopes_fts, content='memories', content_rowid='rowid', "
    "tokenize='porter unicode61'); "
    "INSERT INTO memories_fts(memories_fts) VALUES ('rebuild');"
)


def _definition(text: str) -> str:
    """Set memories_fts's ``sqlite_master`` text to `text` (SQL quoted)."""
    quoted = text.replace("'", "''")
    return (
        "PRAGMA writable_schema = ON; "
        f"UPDATE sqlite_master SET sql = '{quoted}' WHERE name = 'memories_fts'; "
        "PRAGMA writable_schema = OFF;"
    )


_PLAIN_DEFINITION = (
    "CREATE VIRTUAL TABLE memories_fts USING fts5(\n    body_fts, scopes_fts,\n"
    "    content='memories', content_rowid='rowid',\n    tokenize='unicode61'\n)"
)

#: (name, script, read-only). Every script runs after the create.
STORE_CASES: list[tuple[str, str, bool]] = [
    ("created", "", False),
    ("created_read_only", "", True),
    ("memories", MEMORIES, False),
    ("memories_read_only", MEMORIES, True),
    (
        "body_changed_trigger_dropped",
        MEMORIES + " DROP TRIGGER memories_au; "
        "UPDATE memories SET body_fts = 'zeta eta' WHERE rowid = 2;",
        False,
    ),
    (
        "body_changed_read_only",
        MEMORIES + " DROP TRIGGER memories_au; "
        "UPDATE memories SET body_fts = 'zeta eta' WHERE rowid = 2;",
        True,
    ),
    (
        "index_entry_deleted",
        MEMORIES
        + " INSERT INTO memories_fts(memories_fts, rowid, body_fts, scopes_fts) "
        "VALUES ('delete', 3, 'epsilon runs', '');",
        False,
    ),
    (
        "memory_row_deleted_trigger_dropped",
        MEMORIES + " DROP TRIGGER memories_ad; DELETE FROM memories WHERE rowid = 1;",
        False,
    ),
    (
        "docsize_row_deleted",
        MEMORIES + " DELETE FROM memories_fts_docsize WHERE id = 2;",
        False,
    ),
    ("config_rows_deleted", MEMORIES + " DELETE FROM memories_fts_config;", False),
    ("older_definition_porter", MEMORIES + " " + FTS_PORTER, False),
    (
        "porter_text_over_unicode61_index",
        MEMORIES
        + " "
        + _definition(_PLAIN_DEFINITION.replace("'unicode61'", "'porter unicode61'")),
        False,
    ),
    (
        "definition_spelled_otherwise",
        MEMORIES
        + " "
        + _definition(
            "create virtual table if not exists [memories_fts] using FTS5 ("
            "body_fts, scopes_fts, content='memories', content_rowid='rowid', "
            "tokenize='unicode61')"
        ),
        False,
    ),
    (
        "definition_quoted_name",
        MEMORIES
        + " "
        + _definition(
            'CREATE VIRTUAL TABLE "memories_fts" USING fts5(body_fts, scopes_fts, '
            "content='memories', content_rowid='rowid', tokenize='unicode61')"
        ),
        False,
    ),
    (
        "definition_fts4",
        MEMORIES
        + " "
        + _definition(
            "CREATE VIRTUAL TABLE memories_fts USING fts4(body_fts, scopes_fts)"
        ),
        False,
    ),
    (
        "definition_other_name",
        MEMORIES
        + " "
        + _definition(
            "CREATE VIRTUAL TABLE memories_fts2 USING fts5(body_fts, scopes_fts)"
        ),
        False,
    ),
    ("plain_table", "DROP TABLE memories_fts; CREATE TABLE memories_fts(x);", False),
    ("no_fts_table", "DROP TABLE memories_fts;", False),
    (
        "definition_null",
        MEMORIES + " PRAGMA writable_schema = ON; "
        "UPDATE sqlite_master SET sql = NULL WHERE name = 'memories_fts'; "
        "PRAGMA writable_schema = OFF;",
        False,
    ),
    (
        "definition_leading_space",
        MEMORIES
        + " "
        + _definition(
            "  CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, scopes_fts, "
            "content='memories', content_rowid='rowid', tokenize='unicode61')"
        ),
        False,
    ),
    (
        "definition_unknown_tokenizer",
        MEMORIES
        + " "
        + _definition(
            "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, scopes_fts, "
            "content='memories', content_rowid='rowid', tokenize='nosuch')"
        ),
        False,
    ),
    (
        "definition_semicolon_in_args",
        MEMORIES
        + " "
        + _definition(
            "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts; scopes_fts)"
        ),
        False,
    ),
    (
        "memories_without_body_fts",
        "PRAGMA legacy_alter_table = ON; DROP TRIGGER memories_ai; "
        "DROP TRIGGER memories_ad; DROP TRIGGER memories_au; "
        "DROP TRIGGER memory_links_cleanup; ALTER TABLE memories RENAME TO kept; "
        "CREATE TABLE memories(rowid INTEGER PRIMARY KEY, other TEXT);",
        False,
    ),
    (
        "body_fts_not_utf8",
        MEMORIES + " DROP TRIGGER memories_au; "
        "UPDATE memories SET body_fts = CAST(x'ff61' AS TEXT) WHERE rowid = 1;",
        False,
    ),
    (
        "body_fts_not_utf8_nul",
        MEMORIES + " DROP TRIGGER memories_au; "
        "UPDATE memories SET body_fts = CAST(x'ff00ff61' AS TEXT) WHERE rowid = 1;",
        False,
    ),
    (
        "body_fts_blob_and_integer",
        MEMORIES + " DROP TRIGGER memories_au; "
        "UPDATE memories SET body_fts = x'616c706861' WHERE rowid = 1; "
        "UPDATE memories SET scopes_fts = 7 WHERE rowid = 2;",
        False,
    ),
    (
        "shadow_idx_missing",
        MEMORIES + " PRAGMA writable_schema = ON; "
        "DELETE FROM sqlite_master WHERE name = 'memories_fts_idx'; "
        "PRAGMA writable_schema = OFF;",
        False,
    ),
    (
        "shadows_idx_config_missing",
        MEMORIES + " PRAGMA writable_schema = ON; "
        "DELETE FROM sqlite_master WHERE name IN "
        "('memories_fts_idx', 'memories_fts_config'); "
        "PRAGMA writable_schema = OFF;",
        False,
    ),
    (
        "tokenizer_planted",
        "INSERT INTO log(ts, kind, payload, prev_mac, mac) VALUES "
        "('t', 'index_rebuilt', '{\"new_fingerprint\": \"0123456789abcdef0123\"}', 'p', 'm');",
        False,
    ),
    (
        "tokenizer_none",
        "DELETE FROM log WHERE kind = 'store_created'; "
        "DELETE FROM meta WHERE key = 'tokenizer_fingerprint';",
        False,
    ),
    (
        "tokenizer_meta_only",
        "DELETE FROM log WHERE kind = 'store_created'; "
        "UPDATE meta SET value = 'feedface' WHERE key = 'tokenizer_fingerprint';",
        False,
    ),
    ("log_missing", MEMORIES + " DROP TABLE log;", False),
    (
        "log_payload_integer",
        "DROP TABLE log; CREATE TABLE log(seq INTEGER PRIMARY KEY, ts, session, "
        "kind, payload, prev_mac, mac); INSERT INTO log(ts, kind, payload, prev_mac, "
        "mac) VALUES ('t', 'store_created', 5, 'p', 'm');",
        False,
    ),
]


#: Cases whose every answer follows how the SQLite release reads a
#: ``sqlite_master`` it calls malformed: in ``index_check_sqlite.jsonl``
#: only.
WORDED_ONLY = frozenset(
    {"definition_other_name", "definition_null", "definition_leading_space"}
)
#: Cases whose quick_check lists what FTS5's own integrity method finds
#: (SQLite 3.44 and later run it; an earlier release does not): their
#: pages, and the problems and report that hold them, are in
#: ``index_check_sqlite.jsonl`` only.
PAGES_WORDED = frozenset(
    {
        "config_rows_deleted",
        "definition_fts4",
        "shadow_idx_missing",
        "shadows_idx_config_missing",
        "definition_semicolon_in_args",
    }
)

#: Texts `_FTS_DEFINITION.match` is asked about directly: a store whose
#: ``sqlite_master`` text starts with white space does not load, so the
#: pattern's leading ``\s*`` is reached here only.
DEFINITIONS = [
    "CREATE VIRTUAL TABLE memories_fts USING fts5(",
    "  \n\tcreate virtual table memories_fts using FTS5 (",
    "CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(x)",
    "Create Virtual Table If Not Exists `memories_fts` Using Fts5\n(",
    "CREATE VIRTUAL TABLE [memories_fts] USING fts5(",
    'CREATE VIRTUAL TABLE "memories_fts] USING fts5(',
    "CREATE VIRTUAL TABLE memories_fts USING fts5",
    "CREATE VIRTUAL TABLE memories_ftsx USING fts5(",
    "CREATE VIRTUAL TABLE main.memories_fts USING fts5(",
    "CREATE VIRTUAL TABLE memories_fts USING fts4(",
    "CREATE VIRTUAL TABLEmemories_fts USING fts5(",
    "CREATE  VIRTUAL\u00a0TABLE memories_fts USING fts5(",
    "CREATE VIRTUAL TABLE memories_fts USING fts5 \u2003(",
    "CREATE VIRTUAL TABLE MEMORIES_FTS USING FTS5(",
    "CREATE VIRTUAL TABLE memories_\u017fts USING fts5(",
    "CREATE VIRTUAL TABLE memories_fts USING \u212aFTS5(",
    "CREATE VIRTUAL TABLE memorie\u017f_ft\u017f USING ft\u017f5(",
    "CREATE VIRTUAL TABLE IF NOT EXI\u017fTS memories_fts USING fts5(",
    "CREATE VIRTUAL TABLE memories_fts u\u017fing fts5(",
    "x CREATE VIRTUAL TABLE memories_fts USING fts5(",
    "",
]


#: Definitions `scratch.execute` is asked to make on a scratch
#: connection holding the memories table. Asked directly: SQLite 3.50.4,
#: the reference's, loads a store whose ``sqlite_master`` text runs on
#: past its statement, and the port's SQLite refuses that store's schema
#: as malformed, so a store cannot carry these texts to both. A tail of
#: white space and comments is made, a C comment left open or a line
#: comment that reaches the end included; anything else after the
#: statement, an empty statement or a NUL is refused. A text of white
#: space, comments and empty statements only runs as nothing, and a
#: statement that returns rows is stepped once: an error on its first
#: row is refused, one past it is not seen.
MAKES = [
    _PLAIN_DEFINITION,
    _PLAIN_DEFINITION + "; ATTACH ':memory:' AS other",
    _PLAIN_DEFINITION + ";;",
    _PLAIN_DEFINITION + "; ;",
    _PLAIN_DEFINITION + "; /* ; */ -- ;",
    _PLAIN_DEFINITION + " ;  ",
    _PLAIN_DEFINITION + ";",
    _PLAIN_DEFINITION + " -- ; ;\n",
    _PLAIN_DEFINITION + ";/*",
    _PLAIN_DEFINITION + "; /* open ;",
    _PLAIN_DEFINITION + "; -- open ;",
    _PLAIN_DEFINITION + ";\f\r\t\n",
    _PLAIN_DEFINITION + ";\v",
    _PLAIN_DEFINITION + "; )",
    _PLAIN_DEFINITION + "; - x",
    _PLAIN_DEFINITION + "; / x",
    _PLAIN_DEFINITION + "\x00",
    _PLAIN_DEFINITION + "/* c \x00",
    _PLAIN_DEFINITION + "; \x00",
    "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts; scopes_fts)",
    'CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, "a;b");;',
    'CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, "a;b");',
    "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, [x;y], `p;q`) ;",
    "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, [x]);;",
    "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, "
    "tokenize = 'unicode61 separators '';''');",
    "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, "
    "tokenize = 'unicode61 separators '';''');;",
    "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts) /* a */ ; /* b */ ;",
    "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, tokenize='nosuch')",
    "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, content='memories', "
    "content_rowid='rowid'); SELECT 1",
    "",
    " \n ",
    ";",
    ";;",
    "-- CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts)",
    "/* CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts)",
    "/* a */ ; /* b */",
    "SELECT 1",
    ";SELECT 1",
    "VALUES (1), (2)",
    "SELECT 1/*",
    "SELECT abs(-9223372036854775807 - 1)",
    "SELECT 1 UNION ALL SELECT abs(-9223372036854775807 - 1)",
]

#: The refusals `sqlite3` words itself, recorded whole; SQLite's own
#: words are recorded as ``<sqlite>``.
OWN_WORDS = (
    "You can only execute one statement at a time.",
    "the query contains a null character",
)


def _makes_row() -> dict[str, Any]:
    answers = []
    for text in MAKES:
        scratch = sqlite3.connect(":memory:", isolation_level=None)
        scratch.execute(
            "CREATE TABLE memories("
            "rowid INTEGER PRIMARY KEY, body_fts TEXT, scopes_fts TEXT)"
        )
        said: str | None = None
        try:
            scratch.execute(text)
            made = "made"
        except sqlite3.Error as exc:
            made = "refused"
            said = str(exc) if str(exc) in OWN_WORDS else "<sqlite>"
        attached = len(scratch.execute("PRAGMA database_list").fetchall())
        tables = scratch.execute(
            "SELECT count(*) FROM sqlite_master WHERE name = 'memories_fts'"
        ).fetchone()[0]
        scratch.close()
        answers.append([text, made, attached, said, tables])
    return {"k": "makes", "r": answers}


def _definitions_row() -> dict[str, Any]:
    answers = []
    for text in DEFINITIONS:
        m = store_index._FTS_DEFINITION.match(text)
        answers.append([text, None if m is None else m.end()])
    return {"k": "definitions", "r": answers}


#: The differences from the reference this build states (README, the
#: unit's section).
STATED_DIFFERENCES = {
    "D1": (
        "an FTS5 definition without a shadow table (columnsize=0 keeps no "
        "docsize) is checked without it, not read as an index that could "
        "not be read"
    ),
    "D2": (
        "an error whose SQLite message is not UTF-8 (a damaged schema) is "
        "read as that message with U+FFFD, a damaged store, not raised as "
        "UnicodeDecodeError"
    ),
}
#: The plain cases whose answers D1 corrects.
D1_CASES = frozenset({"columnsize_0", "columnsize_0_drift"})
#: The plain cases whose answers D2 corrects.
D2_CASES = frozenset({"schema_not_utf8"})


def _d1_shadowless_fts_integrity(conn: sqlite3.Connection) -> tuple[str | None, int]:
    """`store_index.fts_integrity` as this build answers it (D1): a shadow
    table the store's own definition does not make in the copy (no
    columns there) is not copied, where the reference deletes from it and
    reads it, which fails, and reports the index unreadable."""
    try:
        row = conn.execute(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?",
            ("memories_fts",),
        ).fetchone()
    except sqlite3.DatabaseError as exc:
        return f"the index could not be read: {exc}", 0
    definition = None if row is None or row[0] is None else str(row[0])
    if definition is None or store_index._FTS_DEFINITION.match(definition) is None:
        return NO_TABLE, 0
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
            for name in store_index._FTS_SHADOWS:
                table = f"memories_fts_{name}"
                columns = [
                    str(r[1]) for r in scratch.execute(f"PRAGMA table_info({table})")
                ]
                if not columns:
                    continue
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


class _D2Cursor:
    """A cursor whose reads raise an error SQLite worded in bytes that are
    not UTF-8 as `sqlite3.DatabaseError`, its words decoded with U+FFFD."""

    def __init__(self, cursor: sqlite3.Cursor) -> None:
        self._cursor = cursor

    def fetchone(self) -> Any:
        with _d2_worded():
            return self._cursor.fetchone()

    def fetchall(self) -> Any:
        with _d2_worded():
            return self._cursor.fetchall()

    def __iter__(self) -> Iterator[Any]:
        while True:
            with _d2_worded():
                row = self._cursor.fetchone()
            if row is None:
                return
            yield row


@contextmanager
def _d2_worded() -> Iterator[None]:
    try:
        yield
    except UnicodeDecodeError as exc:
        raise sqlite3.DatabaseError(
            bytes(exc.object).decode("utf-8", "replace")
        ) from None


class _D2Connection:
    """`conn` as this build reads it (D2): `sqlite3` builds the exception
    of an error from SQLite's message decoded strictly, so a message that
    is not UTF-8 (a damaged ``sqlite_master`` whose name or text is not)
    raises UnicodeDecodeError, a ValueError that escapes every check; this
    build reads the message with U+FFFD and the error as the
    `sqlite3.DatabaseError` it is."""

    def __init__(self, conn: sqlite3.Connection) -> None:
        self._conn = conn

    def execute(self, *args: Any) -> _D2Cursor:
        with _d2_worded():
            return _D2Cursor(self._conn.execute(*args))


def _d2_message_not_utf8(conn: sqlite3.Connection) -> _D2Connection:
    """The connection the checks run on under D2."""
    return _D2Connection(conn)


#: The plain cases' table and three rows, on a connection in memory.
PLAIN_BASE = (
    "CREATE TABLE memories(rowid INTEGER PRIMARY KEY, body_fts TEXT, "
    "scopes_fts TEXT); INSERT INTO memories VALUES (1, 'alpha running beta', "
    "'scope one'), (2, 'gamma delta', 'scope two'), (3, 'epsilon runs', '');"
)


def _plain_fts(options: str) -> str:
    """The FTS5 table over the plain rows, with `options`, rebuilt."""
    return (
        "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, scopes_fts, "
        f"content='memories', content_rowid='rowid', tokenize='unicode61'{options}); "
        "INSERT INTO memories_fts(memories_fts) VALUES ('rebuild');"
    )


#: (name, script): each runs on a connection in memory, which holds no
#: path and no key ring, so ``index_check_plain.jsonl`` is made the same
#: on every system and under every Python.
PLAIN_CASES: list[tuple[str, str]] = [
    ("plain", PLAIN_BASE + " " + _plain_fts("")),
    ("columnsize_0", PLAIN_BASE + " " + _plain_fts(", columnsize=0")),
    (
        "columnsize_0_drift",
        PLAIN_BASE
        + " "
        + _plain_fts(", columnsize=0")
        + " UPDATE memories SET body_fts = 'zeta' WHERE rowid = 2;",
    ),
    (
        "definition_nul",
        PLAIN_BASE
        + " "
        + _plain_fts("")
        + " PRAGMA writable_schema = ON; UPDATE sqlite_master SET sql = sql || "
        "char(0) || 'x' WHERE name = 'memories_fts'; PRAGMA writable_schema = OFF;",
    ),
    (
        "definition_nul_in_comment",
        PLAIN_BASE
        + " "
        + _plain_fts("")
        + " PRAGMA writable_schema = ON; UPDATE sqlite_master SET sql = sql || "
        "' /* c ' || char(0) WHERE name = 'memories_fts'; "
        "PRAGMA writable_schema = OFF;",
    ),
    (
        "schema_not_utf8",
        PLAIN_BASE
        + " "
        + _plain_fts("")
        + " CREATE TABLE junk(a); PRAGMA writable_schema = ON; "
        "UPDATE sqlite_master SET name = CAST(X'6A756E6BFF' AS TEXT), "
        "sql = 'CREATE TABLE junk(' WHERE name = 'junk'; "
        "PRAGMA writable_schema = RESET;",
    ),
]


def _report_outcome(report: IndexReport) -> dict[str, Any]:
    return {
        "pages": bool(report.pages),
        "fts": _outcome(report.fts),
        "tokenizer": None if report.tokenizer is None else list(report.tokenizer),
        "memories": report.memories,
    }


def _plain_answers(conn: Any, integrity: Any) -> dict[str, Any]:
    """The answers of a plain row, with `integrity` as `fts_integrity`;
    what a check raises past the reference's own catch is the answer."""
    try:
        fts, copied = integrity(conn)
        holder = SimpleNamespace(conn=conn)
        with patch.object(store_index, "fts_integrity", integrity):
            report = store_index.index_report(holder)  # type: ignore[arg-type]
            problems = store_index.index_problems(holder)  # type: ignore[arg-type]
    except ValueError as exc:
        return {"raised": type(exc).__name__}
    return {
        "fts": _outcome(fts),
        "copied": copied,
        "report": _report_outcome(report),
        "problems": _problems_outcome(problems),
    }


def _plain_case(name: str, script: str) -> dict[str, Any]:
    conn = sqlite3.connect(":memory:")
    conn.executescript(script)
    row: dict[str, Any] = {"k": "plain", "case": name, "sql": script}
    row.update(_plain_answers(conn, store_index.fts_integrity))
    if name in D1_CASES:
        row["reference"] = {k: row[k] for k in ("fts", "copied", "report", "problems")}
        row.update(_plain_answers(conn, _d1_shadowless_fts_integrity))
        row["difference"] = "D1"
    if name in D2_CASES:
        row["reference"] = {"raised": row.pop("raised")}
        row.update(
            _plain_answers(_d2_message_not_utf8(conn), store_index.fts_integrity)
        )
        row["difference"] = "D2"
    conn.close()
    return row


def _outcome(text: str | None) -> str | None:
    """`fts`'s outcome: SQLite's (and the interpreter's) wording left out."""
    if text is None or text == NO_TABLE:
        return text
    for prefix in PREFIXES:
        if text.startswith(prefix):
            return prefix + "<sqlite>"
    return "<check>"


def _problems_outcome(problems: list[dict[str, Any]]) -> list[dict[str, Any]]:
    out = []
    for problem in problems:
        p = dict(problem)
        if p["problem"] == "snapshot_unreadable":
            p["detail"] = "<sqlite>"
        else:
            p["detail"] = _outcome(p["detail"])
        out.append(p)
    return out


@contextmanager
def _root() -> Iterator[Path]:
    with tempfile.TemporaryDirectory(prefix="bm-index-check-") as name:
        yield Path(name).resolve()


def _created(case: Path) -> Path:
    case.mkdir()
    with gen_store_create._fixed():
        Store.create(case, keys_dir=case / "keys").close()
    return case / STORE_FILENAME


def _connect(path: Path, read_only: bool) -> sqlite3.Connection:
    if read_only:
        return sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    return sqlite3.connect(path)


def _store_case(
    root: Path, name: str, script: str, read_only: bool
) -> tuple[dict, dict]:
    path = _created(root / name)
    if script:
        edit = sqlite3.connect(path)
        edit.executescript(script)
        edit.close()
    conn = _connect(path, read_only)
    pages = store_index.quick_check(conn)
    fts, copied = store_index.fts_integrity(conn)
    try:
        drift: Any = store_index.tokenizer_drift(conn)
        drift = None if drift is None else list(drift)
    except sqlite3.DatabaseError:
        drift = {"raised": "DatabaseError"}
    except Exception as exc:  # the reference lets it through
        drift = {"raised": type(exc).__name__}
    holder = SimpleNamespace(conn=conn)
    try:
        report = store_index.index_report(holder)  # type: ignore[arg-type]
        reported: Any = {
            "pages": bool(report.pages),
            "fts": _outcome(report.fts),
            "tokenizer": None if report.tokenizer is None else list(report.tokenizer),
            "memories": report.memories,
        }
        problems_worded: Any = store_index.index_problems(holder)  # type: ignore[arg-type]
        problems: Any = _problems_outcome(problems_worded)
    except Exception as exc:
        reported = {"raised": type(exc).__name__}
        problems = problems_worded = {"raised": type(exc).__name__}
    conn.close()
    base = {"k": "store", "case": name, "sql": script, "ro": read_only}
    main = {
        **base,
        "pages": bool(pages),
        "fts": _outcome(fts),
        "copied": copied,
        "drift": drift,
        "report": reported,
        "problems": problems,
    }
    if name in PAGES_WORDED:
        main["pages"] = None
        main["problems"] = None
        if "pages" in reported:
            reported["pages"] = None
    worded = {**base, "pages": list(pages), "fts": fts, "copied": copied}
    worded["problems"] = problems_worded
    return main, worded


#: Two hundred memories through the insert trigger: the memories table
#: then spans several leaf pages.
BULK = (
    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 200) "
    "INSERT INTO memories(rowid, id, created, updated, confidence, body, body_fts, "
    "scopes_text, scopes_fts, scopes_json, provenance, source) "
    "SELECT i, 'm' || i, 't', 't', 'high', 'b', 'word' || i || ' ' || "
    "replace(hex(zeroblob(40)), '0', 'a'), 's', 'scope', '[]', 'p', 's' FROM n;"
)


def _memories_leaves(path: Path, size: int) -> list[int]:
    """The leaf pages of the memories table, in key order, read from the
    file's b-tree pages."""
    data = path.read_bytes()
    conn = sqlite3.connect(path)
    root = conn.execute(
        "SELECT rootpage FROM sqlite_master WHERE name = 'memories'"
    ).fetchone()[0]
    conn.close()
    leaves: list[int] = []

    def walk(page: int) -> None:
        base = (page - 1) * size
        header = base + (100 if page == 1 else 0)
        if data[header] == 0x0D:
            leaves.append(page)
            return
        cells = int.from_bytes(data[header + 3 : header + 5], "big")
        for i in range(cells):
            at = int.from_bytes(data[header + 12 + 2 * i : header + 14 + 2 * i], "big")
            walk(int.from_bytes(data[base + at : base + at + 4], "big"))
        walk(int.from_bytes(data[header + 8 : header + 12], "big"))

    walk(root)
    return leaves


def _whole_third(leaves: list[int], size: int) -> list[list[int]]:
    """Page 3 overwritten whole."""
    return [[3, 0, size]]


def _middle_leaf(leaves: list[int], size: int) -> list[list[int]]:
    """The middle leaf of the memories table overwritten whole: the scan
    of the memories fails after the leaves before it."""
    return [[leaves[len(leaves) // 2], 0, size]]


def _leaf_cells(leaves: list[int], size: int) -> list[list[int]]:
    """The second half of every leaf of the memories table overwritten:
    quick_check lists more problems than it is asked for."""
    return [[leaf, size // 2, size] for leaf in leaves]


#: (name, script, the spans overwritten: [page, from, to] in the page).
DAMAGED_CASES: list[tuple[str, str, Any]] = [
    ("page_3_overwritten", MEMORIES, _whole_third),
    ("memories_leaf_overwritten", BULK, _middle_leaf),
    ("memories_cells_overwritten", BULK, _leaf_cells),
]


def _damaged(root: Path, name: str, script: str, spans_of: Any) -> dict[str, Any]:
    """A copy of the store with `script`'s memories whose spans
    `spans_of` names are overwritten with 0xA5."""
    path = _created(root / name)
    edit = sqlite3.connect(path)
    edit.executescript(script)
    edit.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    edit.execute("PRAGMA journal_mode = DELETE")
    edit.close()
    size = sqlite3.connect(path).execute("PRAGMA page_size").fetchone()[0]
    spans = spans_of(_memories_leaves(path, size), size)
    with path.open("r+b") as f:
        for page, start, end in spans:
            f.seek((page - 1) * size + start)
            f.write(b"\xa5" * (end - start))
    conn = sqlite3.connect(path)
    pages = store_index.quick_check(conn)
    fts, copied = store_index.fts_integrity(conn)
    problems = store_index.index_problems(SimpleNamespace(conn=conn))  # type: ignore[arg-type]
    conn.close()
    report = IndexReport(pages, fts, None, copied, 0.5)
    check = store_index.doctor_check(root / name, report)
    return {
        "k": "damaged",
        "case": name,
        "sql": script,
        "spans": spans,
        "byte": 0xA5,
        "pages": list(pages),
        "fts": fts,
        "copied": copied,
        "problems": problems,
        "check": _spelled(check, root),
    }


def _spelled(check: Check, root: Path) -> Any:
    def walk(value: Any) -> Any:
        if isinstance(value, str):
            return value.replace(str(root), "<root>")
        if isinstance(value, list):
            return [walk(v) for v in value]
        if isinstance(value, dict):
            return {k: walk(v) for k, v in value.items()}
        return value

    return walk(check.to_dict())


LIVE = "@live"

#: Scripted reports: pages, fts, tokenizer, memories, seconds.
REPORTS: list[tuple[str, list[str], str | None, list[Any] | None, int, float]] = [
    ("clean", [], None, None, 3, 0.1234567891),
    ("clean_none", [], None, None, 0, 0.0),
    ("one_page", ["*** in database main ***\nPage 3: bad"], None, None, 3, 0.25),
    ("three_pages", ["p1", "p2", "p3"], None, None, 3, 2.5e-7),
    ("four_pages", ["p1", "p2", "p3", "p4"], None, None, 3, 1.0000005),
    ("fts", [], "fts5: corruption found reading blob 1", None, 2, 5e-7),
    ("fts_empty_text", [], "", None, 2, 1e300),
    ("tokenizer", [], None, ["0123456789abcdef0123", LIVE], 3, 0.0000015),
    ("tokenizer_none", [], None, [None, LIVE], 3, 12.3456785),
    ("tokenizer_empty", [], None, ["", LIVE], 3, 0.1),
    ("tokenizer_short", [], None, ["abé\U0001f600", LIVE], 3, 0.1),
    ("all_three", ["p1", "p2"], "x", ["0" * 64, LIVE], 9, 3.0),
    ("fts_and_tokenizer", [], "y", ["1" * 64, LIVE], 9, 3.0),
    ("pages_and_tokenizer", ["q"], None, ["1" * 64, LIVE], 9, 3.0),
]


def _report(spec: tuple[Any, ...], live: str) -> IndexReport:
    _, pages, fts, tok, memories, seconds = spec
    tokenizer = None if tok is None else (tok[0], live if tok[1] == LIVE else tok[1])
    return IndexReport(tuple(pages), fts, tokenizer, memories, seconds)


class _Opened:
    def __init__(self, conn: sqlite3.Connection) -> None:
        self.conn = conn

    def __enter__(self) -> _Opened:
        return self

    def __exit__(self, *exc: object) -> None:
        self.conn.close()


def _ticker(start: float, step: float) -> Any:
    state = {"now": start}

    def monotonic() -> float:
        value = state["now"]
        state["now"] += step
        return value

    return monotonic


def _doctor_cases(root: Path, live: str) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []

    def row(
        name: str, setup: str, report: Any, opened: str, directory: Path | None
    ) -> None:
        given = None if report is None else _report(report, live)
        check = store_index.doctor_check(directory, given)
        rows.append(
            {
                "k": "doctor",
                "case": name,
                "setup": setup,
                "report": None if report is None else list(report[1:]),
                "open": opened,
                "dir": None if directory is None else directory.name,
                "r": _spelled(check, root),
            }
        )

    row("no_directory", "none", None, "none", None)
    (root / "absent").mkdir()
    row("no_file", "absent", None, "none", root / "absent")
    (root / "not_a_file" / STORE_FILENAME).mkdir(parents=True)
    row("not_a_file", "directory", None, "none", root / "not_a_file")
    bundle = root / "bundle"
    bundle.mkdir()
    (bundle / STORE_FILENAME).write_bytes(b"")
    (bundle / "manifest.json").write_text("{", encoding="utf-8")
    row("bundle", "bundle", None, "none", bundle)
    for spec in REPORTS:
        directory = root / f"r_{spec[0]}"
        directory.mkdir()
        (directory / STORE_FILENAME).write_bytes(b"")
        row(f"report_{spec[0]}", "file", spec, "none", directory)
    refusals: list[tuple[str, BaseException]] = [
        ("restore", RestoreRunningError(root / "x")),
        ("value_error", ValueError("v")),
        ("sqlite_error", sqlite3.DatabaseError("d")),
        ("os_error", OSError("o")),
    ]
    for name, exc in refusals:
        directory = root / f"o_{name}"
        directory.mkdir()
        (directory / STORE_FILENAME).write_bytes(b"")

        def refuse(*args: Any, _exc: BaseException = exc, **kwargs: Any) -> Any:
            raise _exc

        with patch.object(Store, "open", refuse):
            row(f"open_{name}", "file", None, name, directory)
    for name, script in (("open_clean", MEMORIES),):
        path = _created(root / name)
        edit = sqlite3.connect(path)
        edit.executescript(script)
        edit.close()

        def opened(*args: Any, _path: Path = path, **kwargs: Any) -> Any:
            return _Opened(_connect(_path, True))

        with (
            patch.object(Store, "open", opened),
            patch("bettermemory.store_index.time.monotonic", _ticker(100.0, 0.125)),
        ):
            check = store_index.doctor_check(root / name)
        rows.append(
            {
                "k": "doctor",
                "case": name,
                "setup": "store",
                "sql": script,
                "report": None,
                "open": "store",
                "dir": name,
                "r": _spelled(check, root),
            }
        )
    return rows


FINDINGS: list[tuple[str, list[tuple[str, str, str | None]], list[list[Any]]]] = [
    ("none", [], [["path", "p"]]),
    ("all_ok", [("ok", "fine", None), ("ok", "also", "r")], []),
    ("one_warn", [("ok", "fine", None), ("warn", "w1", "rw")], [["a", 1]]),
    ("warn_then_fail", [("warn", "w1", "rw"), ("fail", "f1", None)], []),
    (
        "fail_warn_fail",
        [("fail", "f1", "r1"), ("warn", "w", None), ("fail", "f2", "r2")],
        [],
    ),
    (
        "warn_ok_warn",
        [("warn", "w1", None), ("ok", "o", None), ("warn", "w2", "r")],
        [],
    ),
    (
        "findings_key_kept_in_place",
        [("warn", "w", "r")],
        [["a", 1], ["findings", 0], ["b", 2]],
    ),
]


def _findings_cases() -> list[dict[str, Any]]:
    rows = []
    for name, found, details in FINDINGS:
        check = _from_findings(
            "x",
            [Finding(*f) for f in found],
            ok_summary="all ok",
            details=dict(details),
        )
        rows.append(
            {
                "k": "findings",
                "case": name,
                "findings": [list(f) for f in found],
                "details": details,
                "r": check.to_dict(),
            }
        )
    return rows


def _model_row() -> dict[str, Any]:
    statuses = [
        [],
        ["ok"],
        ["warn", "ok"],
        ["ok", "fail", "warn"],
        ["warn", "warn"],
    ]
    return {
        "k": "model",
        "rank": doctor_model._RANK,
        "exit_codes": doctor_model.EXIT_CODES,
        "worst": [[s, _worst(s)] for s in statuses],
        "not_checked": _not_checked("index", "why", "remedy").to_dict(),
    }


class _Held:
    """`Store.set_busy_timeout` itself, with `busy_timeout`, `conn` and
    `path` read as `Store` reads them, over a connection of the
    generator's."""

    @property
    def busy_timeout(self) -> float:
        return self._busy_timeout

    def set_busy_timeout(self, seconds: float) -> None:
        Store.set_busy_timeout(self, seconds)  # type: ignore[arg-type]

    @property
    def conn(self) -> sqlite3.Connection:
        return self._conn

    @property
    def path(self) -> Path:
        return self._path

    def __init__(self, conn: sqlite3.Connection, path: Path, wait: float) -> None:
        self._conn = conn
        self._path = path
        self._busy_timeout = wait
        self.closed = False
        self.reopened: list[_Held] = []
        self.refuse: BaseException | None = None

    def reopen(self, busy_timeout: float | None = None) -> _Held:
        if self.refuse is not None:
            raise self.refuse
        other = _Held(sqlite3.connect(self._path), self._path, 0.0)
        Store.set_busy_timeout(other, busy_timeout)  # type: ignore[arg-type]
        self.reopened.append(other)
        return other

    def close(self) -> None:
        self.closed = True
        self._conn.close()


class _Lines(logging.Handler):
    def __init__(self) -> None:
        super().__init__(logging.DEBUG)
        self.lines: list[list[str]] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.lines.append([record.levelname.lower(), record.getMessage()])


#: (name, how the store is held, apart, the busy timeout it holds, refusal)
OPTIMIZE_CASES: list[tuple[str, str, bool, float, str | None]] = [
    ("free", "free", False, 5.0, None),
    ("busy", "busy", False, 5.0, None),
    ("read_only", "read_only", False, 2.5, None),
    ("wait_not_finite", "free", False, float("nan"), None),
    ("wait_infinite_busy", "busy", False, float("inf"), None),
    ("free_apart", "free", True, 5.0, None),
    ("busy_apart", "busy", True, 5.0, None),
    ("reopen_refused_sqlite", "free", True, 5.0, "sqlite"),
    ("reopen_refused_os", "free", True, 5.0, "os"),
    ("reopen_refused_value", "free", True, 5.0, "value"),
]


def _line(level: str, text: str, root: Path, sqlite_words: bool) -> list[str]:
    """A log line with the root as ``<root>`` and, where SQLite refused
    the pragma (`sqlite_words`), its words after ``skipped: `` as
    ``<sqlite>``."""
    text = text.replace(str(root), "<root>")
    if sqlite_words and "skipped: " in text:
        text = text.split("skipped: ", 1)[0] + "skipped: <sqlite>"
    return [level, text]


def _seconds(value: float) -> float | str | None:
    """A timeout as JSON holds it: None for NaN, ``inf`` as a string."""
    if value != value:
        return None
    if value == float("inf"):
        return "inf"
    return value


def _optimize_cases(root: Path) -> list[dict[str, Any]]:
    rows = []
    logger = store_index.log
    for name, held, apart, wait, refusal in OPTIMIZE_CASES:
        path = _created(root / f"opt_{name}")
        edit = sqlite3.connect(path)
        edit.executescript(MEMORIES)
        edit.close()
        holder = None
        if held == "busy":
            holder = sqlite3.connect(path, isolation_level=None)
            holder.execute("BEGIN IMMEDIATE")
        conn = _connect(path, held == "read_only")
        store = _Held(conn, path, wait)
        if refusal is not None:
            store.refuse = {
                "sqlite": sqlite3.OperationalError("unable to open database file"),
                "os": OSError(2, "No such file or directory"),
                "value": ValueError("refused"),
            }[refusal]
        lines = _Lines()
        logger.addHandler(lines)
        level = logger.level
        logger.setLevel(logging.DEBUG)
        try:
            with patch(
                "bettermemory.store_index.time.monotonic", _ticker(10.0, 0.0015)
            ):
                if apart:
                    answer = store_index.optimize_apart(store, "schedule")  # type: ignore[arg-type]
                else:
                    answer = store_index.optimize(store, why="shutdown")  # type: ignore[arg-type]
        finally:
            logger.removeHandler(lines)
            logger.setLevel(level)
        if holder is not None:
            holder.execute("ROLLBACK")
            holder.close()
        after = store.busy_timeout
        # A timeout that does not set is the answer over SQLite's refusal.
        sqlite_words = held in ("busy", "read_only") and math.isfinite(wait)
        stats = (
            sqlite3.connect(path)
            .execute("SELECT count(*) FROM sqlite_master WHERE name = 'sqlite_stat1'")
            .fetchone()[0]
        )
        rows.append(
            {
                "k": "optimize",
                "case": name,
                "held": held,
                "apart": apart,
                "wait": _seconds(wait),
                "refusal": refusal,
                "r": answer,
                "after": _seconds(after),
                "reopened": [[o.busy_timeout, o.closed] for o in store.reopened],
                "stat1": bool(stats),
                "log": [
                    _line(lvl, text, root, sqlite_words) for lvl, text in lines.lines
                ],
            }
        )
        conn.close()
    return rows


def _files() -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    live = tokenizer_fingerprint()
    main: list[dict[str, Any]] = []
    worded: list[dict[str, Any]] = []
    with _root() as root:
        for name, script, read_only in STORE_CASES:
            m, w = _store_case(root, name, script, read_only)
            if name not in WORDED_ONLY:
                main.append(m)
            worded.append(w)
        main.append(_definitions_row())
        main.append(_makes_row())
        for name, script, spans_of in DAMAGED_CASES:
            worded.append(_damaged(root, name, script, spans_of))
        main.extend(_doctor_cases(root, live))
        main.extend(_findings_cases())
        main.append(_model_row())
        main.extend(_optimize_cases(root))
    return main, worded


def generate() -> dict[str, bytes]:
    main, _ = _files()
    header = {
        "k": "header",
        "cases": len(main),
        "live": tokenizer_fingerprint(),
        "no_table": NO_TABLE,
        "prefixes": list(PREFIXES),
    }
    return {"index_check.jsonl": jsonl([header, *main])}


def generate_sqlite() -> dict[str, bytes]:
    _, worded = _files()
    header = {"k": "header", "cases": len(worded), "sqlite": sqlite3.sqlite_version}
    return {"index_check_sqlite.jsonl": jsonl([header, *worded])}


def generate_plain() -> dict[str, bytes]:
    rows = [_plain_case(name, script) for name, script in PLAIN_CASES]
    header = {
        "k": "header",
        "cases": len(rows),
        "no_table": NO_TABLE,
        "prefixes": list(PREFIXES),
        "stated_differences": STATED_DIFFERENCES,
    }
    return {"index_check_plain.jsonl": jsonl([header, *rows])}
