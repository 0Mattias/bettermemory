"""`log verify`'s check of a store: its signed log, and its tables against
a replay of that log.

One pass over the log feeds both halves, row by row, so a log of any
length is never held in memory: `log.ChainWalk` checks each row, and
`_Fold` applies each mutation row through `_apply_mutation` to a scratch
database, whose tables are then compared with the live ones.

All of it is read in one read transaction. A writer commits a memory and
the row that says so together, so inside one snapshot the log and the
tables agree on any store nobody tampered with, however busy it is; read
one after the other, they are two moments of a store that moved, and a
healthy one reads as altered. The head checkpoint is a file and in no
snapshot: `log.ChainWalk` says when it is read, and why.

`refold` and `log_verify` are functions of `self: Store` that `Store`
binds by name.
"""

from __future__ import annotations

import json
import sqlite3
from collections.abc import Iterator
from contextlib import contextmanager
from typing import TYPE_CHECKING, Any

from pydantic import ValidationError

from .log import (
    MAX_SEQ,
    ChainReport,
    ChainWalk,
    Head,
    LogRow,
    is_erased,
    iter_rows,
    read_snapshot,
)
from .store_index import tokenizer_drift
from .store_rows import INDEX_TEXT_COLUMNS, _apply_mutation, _key_label, _table_rows
from .store_schema import (
    FOLDED_TABLES,
    MEMBERSHIP_SCHEMA,
    MEMBERSHIP_TABLES,
    MUTATION_KINDS,
    SCHEMA,
    connect_read_only,
    remove_read_only_copy,
)

if TYPE_CHECKING:
    from .store import Store


class StoreKeptChangingError(sqlite3.OperationalError):
    """A closed store is checked in a private copy, and each copy was behind
    the store again before its check began. Nothing was found wrong."""

    def __init__(self, path: object) -> None:
        super().__init__(
            f"{path} kept changing while it was checked, and nothing was found "
            "wrong; run the command again"
        )


#: How many times `log_verify` takes a fresh copy of a store that was
#: written to since the last one.
_COPY_TRIES = 5


#: The detail of a payload nested past what the parser reads: each Python
#: words its own error differently.
_TOO_DEEP = "nested too deep to read"


class _Fold:
    """The replay of the log's mutation rows (`take`) and its comparison
    with the live tables (`compare`), both inside one read snapshot of
    ``conn``."""

    def __init__(self, conn: sqlite3.Connection) -> None:
        self._conn = conn
        self._problems: list[dict[str, Any]] = []
        self._scratch = sqlite3.connect(":memory:", isolation_level=None)
        self._scratch.row_factory = sqlite3.Row
        self._scratch.executescript(SCHEMA)
        self._scratch.executescript(MEMBERSHIP_SCHEMA)
        self._scratch.execute("BEGIN")

    def close(self) -> None:
        self._scratch.close()

    def take(self, row: LogRow) -> None:
        """Apply one row. A row whose payload cannot be applied is
        reported as ``payload_invalid`` and skipped. A forgotten memory's
        rows put nothing: whether they may be erased at all is the chain's
        to say (`log.row_stands`)."""
        if row.kind not in MUTATION_KINDS or is_erased(row.payload):
            return
        try:
            payload = json.loads(row.payload)
            if not isinstance(payload, dict):
                raise TypeError("payload is not an object")
            _apply_mutation(self._scratch, row.kind, payload, log_mac=row.mac)
        except (ValueError, KeyError, TypeError, ValidationError) as exc:
            self._invalid(row, (str(exc).splitlines() or [""])[0][:200])
        except RecursionError:
            self._invalid(row, _TOO_DEEP)
        except (sqlite3.Error, ArithmeticError, AttributeError) as exc:
            # A value no column takes, or a field of another shape: only an
            # edit makes one, and it must not end the check of the rest.
            self._invalid(row, type(exc).__name__)

    def _invalid(self, row: LogRow, detail: str) -> None:
        self._problems.append(
            {
                "seq": row.seq,
                "kind": row.kind,
                "problem": "payload_invalid",
                "detail": detail,
            }
        )

    def compare(self) -> dict[str, Any]:
        """Each folded table against the live one (`refold`)."""
        self._scratch.execute("COMMIT")
        present = {
            str(r[0])
            for r in self._conn.execute(
                "SELECT name FROM sqlite_master WHERE type = 'table'"
            )
        }
        spelled_elsewhere = tokenizer_drift(self._conn) is not None
        diverged = bool(self._problems)
        reports: dict[str, dict[str, Any]] = {}
        for table in (*FOLDED_TABLES, *MEMBERSHIP_TABLES):
            skip = (
                INDEX_TEXT_COLUMNS if spelled_elsewhere and table == "memories" else ()
            )
            live = _table_rows(self._conn, table, skip=skip) if table in present else {}
            folded = _table_rows(self._scratch, table, skip=skip)
            unaccounted = [k for k, v in live.items() if folded.get(k) != v]
            missing = [k for k in folded if k not in live]
            diverged = diverged or bool(unaccounted or missing)
            reports[table] = {
                "unaccounted": sorted(
                    (_key_label(table, k) for k in unaccounted), key=str
                ),
                "missing": sorted((_key_label(table, k) for k in missing), key=str),
                "rows": len(live),
            }
        return {
            "status": "diverged" if diverged else "ok",
            "tables": {t: reports[t] for t in FOLDED_TABLES},
            "membership": {t: reports[t] for t in MEMBERSHIP_TABLES},
            "problems": self._problems,
        }


@contextmanager
def _fold(conn: sqlite3.Connection) -> Iterator[_Fold]:
    fold = _Fold(conn)
    try:
        yield fold
    finally:
        fold.close()


def _keep_unaccounted(self: Store, fold: dict[str, Any]) -> None:
    """In place: a connection `reopen` made shares this set, and a worker
    may read it meanwhile. Add first, then drop the rest: each step is one
    call on the set, and between them it holds every id still unaccounted,
    never fewer."""
    found = set(fold["tables"]["memories"]["unaccounted"])
    self._unaccounted_memory_ids.update(found)
    self._unaccounted_memory_ids.intersection_update(found)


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
    with read_snapshot(self._conn), _fold(self._conn) as fold:
        for row in iter_rows(self._conn):
            fold.take(row)
        report = fold.compare()
    _keep_unaccounted(self, report)
    return report


def _check(
    self: Store, conn: sqlite3.Connection
) -> tuple[ChainReport, dict[str, Any], str]:
    """The chain's report, the fold's, and the key fingerprint meta names,
    all of one snapshot of ``conn``."""
    head = self._keyring.read_head()
    with read_snapshot(conn), _fold(conn) as fold:
        named = conn.execute(
            "SELECT value FROM meta WHERE key = 'key_fingerprint'"
        ).fetchone()
        current = str(named[0])
        walk = ChainWalk(
            conn, keyring=self._keyring, current_fingerprint=current, head=head
        )
        for row in iter_rows(conn):
            walk.take(row)
            fold.take(row)
        return walk.finish(), fold.compare(), current


def _only_the_head_is_off(chain: ChainReport, fold: dict[str, Any]) -> bool:
    """The head file names a row past the log as read, or did not read as a
    head, and nothing else is wrong: a writer may have moved it meanwhile."""
    return (
        chain.head["status"] in {"tail_deleted", "absent"}
        and not chain.problems
        and fold["status"] == "ok"
    )


def _holds_head_row(conn: sqlite3.Connection, head: Head | None) -> bool:
    if head is None or not 0 < head.seq <= MAX_SEQ:
        return False
    row = conn.execute("SELECT mac FROM log WHERE seq = ?", (head.seq,)).fetchone()
    return row is not None and str(row[0]) == head.mac


def log_verify(self: Store) -> dict[str, Any]:
    """The chain report merged with the fold: ``tampered`` when a row
    fails its MAC, the chain breaks, the head names a row the log no
    longer has, the origin anchor no longer matches it, or a table
    differs from the fold; ``unverifiable`` when a segment's key or
    the head is absent; ``ok`` otherwise. ``origin`` is the anchor
    check (`log.OriginCheck.to_dict`).

    A store no process has open is read from a private copy
    (`store_schema.connect_read_only`), taken before the head is read here.
    A writer in between moves the head past the copy, which a deleted tail
    looks like. So a head past the log is looked up in the store file
    itself: where that holds the head's row, the store moved on, and a
    fresh copy is checked. So is a head that was not there when the check
    began and is now."""
    chain, fold, current = _check(self, self._conn)
    tries = 0
    while _only_the_head_is_off(chain, fold):
        head = self._keyring.read_head()
        if head is None:
            break
        conn, scratch = connect_read_only(self._path, timeout=self._busy_timeout)
        try:
            if not _holds_head_row(conn, head):
                break
            if tries == _COPY_TRIES:
                raise StoreKeptChangingError(self._path)
            tries += 1
            chain, fold, current = _check(self, conn)
        finally:
            if scratch is None:
                conn.close()
            else:
                remove_read_only_copy(conn, scratch)
    _keep_unaccounted(self, fold)
    report = chain.to_dict()
    problems = [*report["problems"], *fold["problems"]]
    problems.sort(key=lambda p: (int(p["seq"]), str(p["problem"])))
    return {
        "status": report["status"] if fold["status"] == "ok" else "tampered",
        "path": str(self._path),
        "store_id": self._store_id,
        "key_fingerprint": current,
        "rows": report["rows"],
        **{name: report[name] for name in ("erased", "emptied") if name in report},
        "segments": report["segments"],
        "head": report["head"],
        "origin": report["origin"],
        "problems": problems,
        "fold": {
            "status": fold["status"],
            "tables": fold["tables"],
            "membership": fold["membership"],
        },
        "unaccounted_ids": list(fold["tables"]["memories"]["unaccounted"]),
    }
