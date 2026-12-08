"""Fixture: the store's read tail (unit storetail) in
``store_tail.jsonl`` and ``store_tail_posix.jsonl``: `store_versions.writes_rolled_back`,
`store_tables`' `verifications_for`, `list_imports` and `list_quarantine`,
`Store.status` and `store_keys._fit_read_only`.

``store_tail.jsonl`` (not gated) holds `Store.status` over a plain
SQLite file made with the header's ``status_sql`` and each case's meta
rows, named as the case names it, with an empty key ring and no key: the
answer with ``path``, ``keys_dir`` and ``size_bytes`` as below, or the
class it raised. Its ``store`` row is stated difference D1: the reference
raises ValueError there (``with_suffix`` of a name without a suffix), and
the row holds the answer `d1_wal_beside` computes beside it.

``store_tail_posix.jsonl`` is POSIX only, as every fixture whose stores
are bound to their resolved path (``request_caller_posix``). Each store is ``store_bases.json``'s
``intact`` rebuilt under a scratch directory with its key ring bound to
it, opened by its owner (`Store.open(allow_rekey=True)`) under the fixed
clocks of `gen_store_open_upkeep`.

Rows by ``part``:

- ``tables``: the header's ``writes`` applied in order (``verification``,
  ``import`` and ``quarantine`` through the reference's writers, ``sql``
  run on a second connection between them), then `Store.status`, then
  `verifications_for` of each of the header's ``asked`` lists (the answer
  as ``[memory_id, [stamp, ...]]`` pairs in the dict's order), then
  `list_imports` and `list_quarantine`. Status's ``path`` and
  ``keys_dir`` are placeholders (``<store>``, ``<keys>``) and its
  ``size_bytes`` an outcome (``"stat"``: the sum of the sizes of the file
  and its ``-wal`` as the reader stats them, since page layout follows
  the SQLite build). The bulk read (``bulk``) asks the header's rule's
  ids, which cross `_PROVENANCE_BATCH`, and pins the count of stamps and
  the SHA-256 of ``memory_id|machine_id|merged`` lines in order.
- ``rolled_back``: `writes_rolled_back` around a block that puts a
  ``machines`` row and records a ``resolution_new`` event, on a store set
  up as the case names: ``writable``; ``raised`` (meta's
  ``min_writer_revision`` raised by a second connection after the open);
  ``nested`` (a second `writes_rolled_back` inside the first);
  ``in_batch`` (inside a held `batch` that put a row of its own, with
  ``PRAGMA query_only`` set inside it); ``fails`` (the block raises after
  its writes); ``current`` and ``unreadable`` (meta's
  ``min_writer_revision`` set by the header's ``set_writer`` instead:
  this build's revision, and text `int()` refuses). Each row holds the
  yields, what the block saw of its own row, the rows and events kept
  after, ``PRAGMA query_only`` after, and whether a `batch` then begins
  (``ok``, or the class it raised); ``raised`` is ``body`` or the class
  the context raised.
- ``fit``: `_fit_read_only` of the case's file with the case's key ring:
  ``None``, or the fit's anchor verdict, head seq, head status and last
  row seq. The ``*_not_utf8`` cases run the header's ``not_utf8`` SQL on
  the closed store first.

The header also holds `store_schema._IMPORT_COLUMNS` and
``_QUARANTINE_COLUMNS``, the order of the listed cells.
"""

from __future__ import annotations

import contextlib
import hashlib
import logging
import sqlite3
import tempfile
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from bettermemory import restore_lock, store_keys, store_schema, store_tables
from bettermemory.log import KeyRing
from bettermemory.store import Store
from bettermemory.store_versions import StoreVersionError, writes_rolled_back

from ._common import captured_by, jsonl
from ._fixed import Ticker, fixed
from .gen_log import STORE_ID
from .gen_store_files import load_bases
from .gen_store_open import _engine, _made, setup
from .gen_store_open_upkeep import BIND, LOG0, LOG_STEP, WALL0, WALL_STEP

AT = "2001-02-03T04:05:06Z"


def _v(memory_id: str, **kw: Any) -> dict[str, Any]:
    return {"verification": {"memory_id": memory_id, "verified_at": AT, **kw}}


#: What the ``tables`` store is given, in order.
WRITES: list[dict[str, Any]] = [
    _v(
        "m1",
        verified_head="h1",
        verified_paths=["a.py"],
        verified_path_targets={"a.py": "f00d"},
        verified_absent_path_targets={"gone.py": None},
    ),
    _v(
        "m1",
        machine_id="mach-b",
        verified_commits=["c1"],
        verified_versions=["v1"],
        verified_absent_paths=["x"],
    ),
    # The stamp moved after its payload was signed: nothing merged.
    _v("m2", machine_id="mach-a", verified_head="h2", verified_path_targets={"p": "q"}),
    {
        "sql": "UPDATE verifications SET verified_head = 'h2-moved' WHERE memory_id = 'm2'"
    },
    # The latest payload carries no targets: nothing merged.
    _v("m3", verified_path_targets={"t": "1"}),
    _v("m3", verified_head="later"),
    # Equal by Python's ==: [1.0, true] read back against [1, 1] signed.
    _v("m4", verified_paths=[1, 1], verified_path_targets={"n": None}),
    {
        "sql": "UPDATE verifications SET verified_paths_json = '[1.0, true]' WHERE memory_id = 'm4'"
    },
    # An int head signed, read back as the column's text: not equal.
    _v("m7", verified_head=1, verified_path_targets={"i": "j"}),
    # A row with no signed payload.
    {
        "sql": "INSERT INTO verifications(memory_id, machine_id, verified_at) "
        "VALUES ('m5', NULL, 'plain')"
    },
    # machine_id '' finds the payload signed with None, which differs.
    _v("m6", verified_path_targets={"e": "f"}),
    {"sql": "UPDATE verifications SET machine_id = '' WHERE memory_id = 'm6'"},
    # A NULL machine_id finds the latest payload signed with '' (COALESCE),
    # which differs, not the earlier one signed with None, which is equal.
    _v("m8", verified_path_targets={"a": "b"}),
    _v("m8", machine_id="", verified_head="x", verified_path_targets={"c": "d"}),
    {
        "sql": "UPDATE verifications SET machine_id = NULL, verified_head = NULL "
        "WHERE memory_id = 'm8'"
    },
    # The bulk rows: b000 to b599, one of them signed with targets.
    {
        "sql": "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 599) "
        "INSERT INTO verifications(memory_id, machine_id, verified_at) "
        "SELECT printf('b%03d', i), CASE WHEN i % 7 = 0 THEN 'mach' END, 'bulk' FROM n"
    },
    _v("b001", verified_path_targets={"bulk": "yes"}),
    {
        "import": {
            "source": "src/b.json",
            "content_hash": "h-b",
            "imported_at": AT,
            "memory_id": "m1",
        }
    },
    {"import": {"source": "A.json", "content_hash": "h-a", "imported_at": AT}},
    {
        "import": {
            "source": "src/a.json",
            "content_hash": "h-sa",
            "imported_at": "later",
            "memory_id": "m2",
        }
    },
    {"sql": "INSERT INTO imports VALUES ('c', 'h', 't', 7)"},
    # TEXT PRIMARY KEY lets a source be NULL: listed, first.
    {"sql": "INSERT INTO imports VALUES (NULL, 'h-null', 't', NULL)"},
    {
        "quarantine": {
            "name": "q2",
            "reason": "bad",
            "at": AT,
            "size": 10,
            "sha256": "ab",
        }
    },
    {
        "quarantine": {
            "name": "q1",
            "reason": "r",
            "at": AT,
            "detail": "d",
            "remote": "origin",
        }
    },
    {
        "sql": "INSERT INTO quarantine(name, reason, at, size) VALUES ('q0', 'r', 't', '12x')"
    },
    {
        "sql": "INSERT INTO quarantine(name, reason, at, size) VALUES ('Q3', 'r', 't', 2.5)"
    },
]

#: The id lists `verifications_for` is asked.
ASKED: list[list[str]] = [
    ["m1", "m2", "m3", "m4", "m5", "m6", "m7", "nope", "m1", ""],
    [],
    ["m6", "m1"],
    ["nope"],
    ["m8"],
]

#: The bulk read's ids: b649 down to b000, then b000 to b009 again.
BULK_RULE = "b%03d for i from 649 down to 0, then for i from 0 to 9"


def bulk_ids() -> list[str]:
    return [f"b{i:03d}" for i in range(649, -1, -1)] + [f"b{i:03d}" for i in range(10)]


def _write(store: Store, case: Path, op: dict[str, Any]) -> None:
    if "sql" in op:
        conn = sqlite3.connect(case / "memory.sqlite", isolation_level=None)
        try:
            conn.execute(op["sql"])
        finally:
            conn.close()
    elif "verification" in op:
        args = dict(op["verification"])
        memory_id = args.pop("memory_id")
        args["verified_at"] = datetime.fromisoformat(args["verified_at"]).astimezone(
            timezone.utc
        )
        store.put_verification(memory_id, **args)
    elif "import" in op:
        args = dict(op["import"])
        store.put_import(args.pop("source"), **args)
    else:
        args = dict(op["quarantine"])
        store.put_quarantine(args.pop("name"), **args)


def _stamp(stamp: dict[str, Any]) -> dict[str, Any]:
    return dict(stamp)


def _bulk_line(memory_id: str, stamp: dict[str, Any]) -> str:
    merged = "verified_path_targets" in stamp or "verified_absent_path_targets" in stamp
    return f"{memory_id}|{stamp['machine_id']}|{int(merged)}\n"


@contextlib.contextmanager
def _opened(case: Path, recipe: list[dict[str, Any]], bases: dict[str, Any]) -> Any:
    _made("intact", bases, case)
    setup(recipe, case)
    log = Ticker(LOG0, LOG_STEP)
    wall = Ticker(WALL0, WALL_STEP)
    quiet = captured_by(logging.getLogger("bettermemory"), logging.NullHandler())
    with fixed(log=log, wall=wall), _engine(), quiet:
        store = Store.open(
            case / "memory.sqlite", keys_dir=case / "keys", allow_rekey=True
        )
        try:
            yield store
        finally:
            store.close()


def _status(store: Store, case: Path) -> dict[str, Any]:
    status = store.status()
    size = 0
    for name in ("memory.sqlite", "memory.sqlite-wal"):
        with contextlib.suppress(OSError):
            size += (case / name).stat().st_size
    assert status["size_bytes"] == size
    assert status["path"] == str(case.resolve() / "memory.sqlite") or status[
        "path"
    ] == str(case / "memory.sqlite")
    assert status["keys_dir"] == str(case / "keys")
    return {**status, "path": "<store>", "keys_dir": "<keys>", "size_bytes": "stat"}


def _tables_rows(bases: dict[str, Any]) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory() as raw:
        case = Path(raw).resolve() / "c"
        with _opened(case, [BIND], bases) as store:
            for op in WRITES:
                _write(store, case, op)
            rows.append({"part": "tables", "status": _status(store, case)})
            for asked in ASKED:
                got = store_tables.verifications_for(store, asked)
                rows.append(
                    {
                        "part": "tables",
                        "asked": asked,
                        "answer": [[k, [_stamp(s) for s in v]] for k, v in got.items()],
                    }
                )
            got = store_tables.verifications_for(store, bulk_ids())
            lines = "".join(_bulk_line(k, s) for k, v in got.items() for s in v)
            rows.append(
                {
                    "part": "tables",
                    "bulk": BULK_RULE,
                    "stamps": sum(len(v) for v in got.values()),
                    "keys": len(got),
                    "sha256": hashlib.sha256(lines.encode("ascii")).hexdigest(),
                }
            )
            rows.append({"part": "tables", "imports": store_tables.list_imports(store)})
            rows.append(
                {"part": "tables", "quarantine": store_tables.list_quarantine(store)}
            )
    return rows


#: The row and the event each rolled-back block writes.
MACHINE: dict[str, Any] = {
    "id": "mach-x",
    "facts_json": {"k": "v"},
    "predecessor": None,
    "minted": AT,
}
OUTER: dict[str, Any] = {
    "id": "mach-outer",
    "facts_json": {},
    "predecessor": None,
    "minted": AT,
}
EVENT = ("resolution_new", {"n": 1})

RAISE_WRITER = (
    "INSERT OR REPLACE INTO meta(key, value) VALUES ('min_writer_revision', '99')"
)

#: The cases whose meta gets another ``min_writer_revision`` than
#: ``RAISE_WRITER``'s: this build's own revision, and one `int()` refuses.
SET_WRITER: dict[str, str] = {
    "current": "INSERT OR REPLACE INTO meta(key, value) "
    f"VALUES ('min_writer_revision', '{store_schema.SCHEMA_REVISION}')",
    "unreadable": "INSERT OR REPLACE INTO meta(key, value) "
    "VALUES ('min_writer_revision', 'abc')",
}

ROLLED_CASES = (
    "writable",
    "raised",
    "nested",
    "in_batch",
    "fails",
    "current",
    "unreadable",
)


class _Fails(Exception):
    """What the failing block raises."""


def _count(store: Store, sql: str, arg: str) -> int:
    return int(store.conn.execute(sql, (arg,)).fetchone()[0])


def _machines(store: Store, machine_id: str) -> int:
    return _count(store, "SELECT COUNT(*) FROM machines WHERE id = ?", machine_id)


def _events(store: Store) -> int:
    return _count(store, "SELECT COUNT(*) FROM log WHERE kind = ?", EVENT[0])


def _block(store: Store, seen: dict[str, Any]) -> None:
    store.put_membership("machine", MACHINE)
    store.record_membership(*EVENT)
    seen["inside_rows"] = _machines(store, "mach-x")
    seen["inside_events"] = _events(store)


def _rolled_row(case_name: str, bases: dict[str, Any]) -> dict[str, Any]:
    seen: dict[str, Any] = {"part": "rolled_back", "case": case_name, "yields": []}
    with tempfile.TemporaryDirectory() as raw:
        case = Path(raw).resolve() / "c"
        with _opened(case, [BIND], bases) as store:
            if case_name != "writable":
                conn = sqlite3.connect(case / "memory.sqlite", isolation_level=None)
                try:
                    if case_name in SET_WRITER:
                        conn.execute(SET_WRITER[case_name])
                    elif case_name != "in_batch":
                        conn.execute(RAISE_WRITER)
                finally:
                    conn.close()
            try:
                if case_name == "in_batch":
                    with store.batch():
                        store.put_membership("machine", OUTER)
                        store.conn.execute("PRAGMA query_only = ON")
                        with writes_rolled_back(store) as rolled:
                            seen["yields"].append(rolled)
                            _block(store, seen)
                else:
                    with writes_rolled_back(store) as rolled:
                        seen["yields"].append(rolled)
                        if case_name == "nested":
                            with writes_rolled_back(store) as inner:
                                seen["yields"].append(inner)
                                _block(store, seen)
                        else:
                            _block(store, seen)
                        if case_name == "fails":
                            raise _Fails
            except _Fails:
                seen["raised"] = "body"
            except StoreVersionError as exc:
                seen["raised"] = type(exc).__name__
            seen["rows_after"] = _machines(store, "mach-x")
            seen["outer_after"] = _machines(store, "mach-outer")
            seen["events_after"] = _events(store)
            seen["query_only_after"] = int(
                store.conn.execute("PRAGMA query_only").fetchone()[0]
            )
            try:
                with store.batch():
                    pass
            except Exception as exc:  # noqa: BLE001 - the raise is the record
                seen["batch_after"] = type(exc).__name__
            else:
                seen["batch_after"] = "ok"
    return seen


#: The `_fit_read_only` cases: the store's recipe after the bind, and
#: what is done to the file after the open closes.
FIT_CASES = (
    "fits",
    "unclaimed",
    "missing",
    "not_a_store",
    "refused",
    "restore_locked",
    "mac_not_utf8",
    "kind_not_utf8",
)

#: What the ``*_not_utf8`` fit cases run on the closed store: the last log
#: row's cell made bytes SQLite cannot hand back as UTF-8.
NOT_UTF8: dict[str, str] = {
    "mac_not_utf8": "UPDATE log SET mac = CAST(X'ff' AS TEXT) "
    "WHERE seq = (SELECT MAX(seq) FROM log)",
    "kind_not_utf8": "UPDATE log SET kind = CAST(X'ff' AS TEXT) "
    "WHERE seq = (SELECT MAX(seq) FROM log)",
}


def _fit_row(case_name: str, bases: dict[str, Any]) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as raw:
        case = Path(raw).resolve() / "c"
        with _opened(case, [BIND], bases):
            pass
        store_file = case / "memory.sqlite"
        keys = case / "keys"
        ring = KeyRing(keys, STORE_ID)
        key = ring.load_current()
        with contextlib.ExitStack() as stack:
            if case_name == "unclaimed":
                (keys / f"{STORE_ID}.path").unlink()
                conn = sqlite3.connect(store_file, isolation_level=None)
                conn.execute("DELETE FROM log WHERE seq > 1")
                conn.close()
            elif case_name == "missing":
                store_file = case / "absent.sqlite"
            elif case_name == "not_a_store":
                store_file = case / "notes.txt"
                store_file.write_bytes(b"not a database\n" * 100)
            elif case_name == "refused":
                conn = sqlite3.connect(store_file, isolation_level=None)
                conn.execute("CREATE VIEW admitted_never AS SELECT 1")
                conn.close()
            elif case_name in NOT_UTF8:
                conn = sqlite3.connect(store_file, isolation_level=None)
                conn.execute(NOT_UTF8[case_name])
                conn.close()
            elif case_name == "restore_locked":
                held = restore_lock.acquire(store_file, wait=0.0)
                assert held is not None
                stack.callback(held.release, clear=True)
            fit = store_keys._fit_read_only(store_file, ring, key)
    row: dict[str, Any] = {"part": "fit", "case": case_name}
    if fit is None:
        row["answer"] = None
    else:
        row["answer"] = {
            "origin": [fit.origin.status, fit.origin.seq, fit.origin.reason],
            "head_seq": None if fit.head is None else fit.head.seq,
            "head_status": fit.head_status,
            "log_end": None if fit.log_end is None else fit.log_end.seq,
            "fits": fit.fits,
        }
    return row


#: The tables `Store.status` reads, made on a plain SQLite file.
STATUS_SQL = (
    "CREATE TABLE meta(key TEXT PRIMARY KEY, value); "
    "CREATE TABLE memories(id TEXT); CREATE TABLE tombstones(id TEXT); "
    "CREATE TABLE episodes(id TEXT); CREATE TABLE log(seq INTEGER PRIMARY KEY); "
    "INSERT INTO memories VALUES ('a'), ('b'); INSERT INTO tombstones VALUES ('c'); "
    "INSERT INTO episodes VALUES ('e'), ('f'), ('g'), ('h'); "
    "INSERT INTO log VALUES (1), (2), (3);"
)

_META = [
    ["schema_version", "6"],
    ["engine_version", "9.0.0"],
    ["key_fingerprint", "ab"],
]

#: The store file's name and its meta rows, per case.
STATUS_CASES: list[dict[str, Any]] = [
    {"name": "memory.sqlite", "meta": _META},
    {"name": "store", "meta": _META},
    {"name": "a.b.sqlite", "meta": [["schema_version", " +3_0 "]]},
    {"name": "memory.sqlite", "meta": [["schema_version", 7], ["engine_version", 1.5]]},
    {"name": "memory.sqlite", "meta": [["schema_version", "x"]]},
    {"name": "memory.sqlite", "meta": []},
]

STATED_DIFFERENCES = {
    "D1": "Store.status sums the file and <name>-wal for every name; the "
    "reference spells the -wal with Path.with_suffix, which raises "
    "ValueError for a name without a suffix"
}


def _status_answer(status: dict[str, Any], path: Path) -> dict[str, Any]:
    size = 0
    for sibling in (path, Path(f"{path}-wal")):
        with contextlib.suppress(OSError):
            size += sibling.stat().st_size
    assert status["size_bytes"] == size
    assert status["path"] == str(path)
    return {**status, "path": "<store>", "keys_dir": "<keys>", "size_bytes": "stat"}


def d1_wal_beside(store: Store) -> dict[str, Any]:
    """`Store.status` with the ``-wal`` spelled as SQLite spells it, the
    file's name with ``-wal`` after it (D1)."""
    path = store._path
    size = 0
    for sibling in (path, Path(f"{path}-wal")):
        with contextlib.suppress(OSError):
            size += sibling.stat().st_size
    head = store._keyring.read_head()
    meta = store.meta()
    return {
        "path": str(path),
        "store_id": store._store_id,
        "schema_version": int(meta.get("schema_version", "0")),
        "engine_version": meta.get("engine_version"),
        "memories": store.count_memories(),
        "tombstones": store.count_tombstones(),
        "episodes": store.count_episodes(),
        "log_rows": int(store._conn.execute("SELECT COUNT(*) FROM log").fetchone()[0]),
        "size_bytes": size,
        "key_fingerprint": meta.get("key_fingerprint"),
        "key_present": store._key is not None,
        "keys_dir": str(store._keyring.keys_dir),
        "head_seq": None if head is None else head.seq,
    }


def _status_row(case: dict[str, Any]) -> dict[str, Any]:
    row: dict[str, Any] = dict(case)
    with tempfile.TemporaryDirectory() as raw:
        base = Path(raw).resolve()
        path = base / case["name"]
        (base / "keys").mkdir()
        conn = sqlite3.connect(path, isolation_level=None)
        try:
            conn.row_factory = sqlite3.Row
            conn.executescript(STATUS_SQL)
            for key, value in case["meta"]:
                conn.execute("INSERT INTO meta VALUES (?, ?)", (key, value))
            store = Store.__new__(Store)
            store._path = path
            store._conn = conn
            store._keyring = KeyRing(base / "keys", STORE_ID)
            store._store_id = STORE_ID
            store._key = None
            try:
                answer: dict[str, Any] = {
                    "answer": _status_answer(store.status(), path)
                }
            except Exception as exc:  # noqa: BLE001 - the raise is the record
                answer = {"answer": {"raised": type(exc).__name__}}
            if case["name"] == "store":
                corrected = {"answer": _status_answer(d1_wal_beside(store), path)}
                assert corrected != answer
                row.update(corrected)
                row["reference"] = answer["answer"]
                row["difference"] = "D1"
            else:
                row.update(answer)
        finally:
            conn.close()
    return row


def generate() -> dict[str, bytes]:
    rows = [_status_row(case) for case in STATUS_CASES]
    header = {
        "fixture": "store_tail",
        "store_id": STORE_ID,
        "status_sql": STATUS_SQL,
        "stated_differences": STATED_DIFFERENCES,
        "cases": len(rows),
    }
    return {"store_tail.jsonl": jsonl([header, *rows])}


def generate_posix() -> dict[str, bytes]:
    bases = load_bases()
    rows = _tables_rows(bases)
    rows += [_rolled_row(name, bases) for name in ROLLED_CASES]
    rows += [_fit_row(name, bases) for name in FIT_CASES]
    header = {
        "fixture": "store_tail_posix",
        "store_id": STORE_ID,
        "recipe": [BIND],
        "writes": WRITES,
        "bulk_rule": BULK_RULE,
        "machine": MACHINE,
        "outer": OUTER,
        "event": list(EVENT),
        "raise_writer": RAISE_WRITER,
        "set_writer": SET_WRITER,
        "not_utf8": NOT_UTF8,
        "import_columns": list(store_schema._IMPORT_COLUMNS),
        "quarantine_columns": list(store_schema._QUARANTINE_COLUMNS),
        "cases": len(rows),
    }
    return {"store_tail_posix.jsonl": jsonl([header, *rows])}


__all__ = ["d1_wal_beside", "generate", "generate_posix"]
