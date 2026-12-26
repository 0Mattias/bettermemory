"""What an old log need not say any more, taken out of it (`empty_old`).

The log is the store: nothing is deleted from it, and every change of a
memory stays readable. Most of a long log says something else, though. Each
prompt, each session, each search and each turn's end writes down what it
showed, for the recall not to show it twice, for the lifetimes and for the
reports, and each check of a memory and each repetition of it writes the
whole memory once more. Of a store of 780 MB with 15,000 memories, 440 MB was
the first and 8 MB the second.

After `USAGE_DAYS` no part of the product reads those rows: the longest look
back is the 90 days a fact comes up for. So they are emptied, as a forget
empties a row: the payload becomes `log.ERASED_PAYLOAD` and the row stays,
with its seq, stamp, session, kind and MAC. Every reader passes such a row
over, the chain links as before, and one signed ``emptied`` row vouches for a
whole block of them (`log`, "Emptied rows"), so ``log verify`` answers for
each row, and one changed since reads as changed.

What is emptied is

- a row of `USAGE_KINDS`. A ``use`` that says a memory was wrong stays: an
  older build wrote those, and it holds the memory back until it changes;
- a put of a memory that says nothing the put before it did not say but
  that it was checked or repeated (`_CHECK_FIELDS`), unless the record
  stands on it. The first put of each text stays, and every change does.

The audit trail, the writes and updates, the outside-input labels, the
settings a session made and the grades stay whole (`events.STATE_FIELDS`).

An owner's open does a bounded piece (`empty_some`), so a store in daily use
keeps to the size of half a year's use. `bettermemory log shrink` does all of
it and gives the room back to the disk (`shrink`).
"""

from __future__ import annotations

import json
import logging
import sqlite3
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import datetime, timedelta
from typing import TYPE_CHECKING, Any

from .log import (
    EMPTIED,
    ERASED_PAYLOAD,
    LogRow,
    block_sha256,
    canonical_payload,
    is_erased,
)
from .models import utcnow
from .store_records import CORROBORATION_MARK
from .store_versions import raise_minimums
from .time_utils import isoformat_utc

if TYPE_CHECKING:
    from .store import Store

log = logging.getLogger("bettermemory.store")

#: How long a usage row keeps what it says.
USAGE_DAYS = 180

#: The kinds whose old rows are emptied.
USAGE_KINDS = (
    "conflict_scan",
    "list_tombstones",
    "prompt_recall",
    "recall_held",
    "review_unanswered",
    "search",
    "search_miss",
    "segment_opened",
    "session_brief",
    "show",
    "turn_audited",
    "use",
    "use_token_expired",
)

#: The revision that reads and writes a store holding ``emptied`` rows
#: (schema step 9, `store_steps`).
EMPTY_REVISION = 9

#: The last row of the log looked at, by its seq in meta.
EMPTIED_TO_KEY = "usage_emptied"

#: Rows of usage in one block of an ``emptied`` row: one row changed by
#: another hand makes its whole block read as changed.
BLOCK_ROWS = 1000

#: Rows read in one transaction, which keeps every other writer waiting.
TURN_ROWS = 20_000

#: What a check or a repetition of a memory changes in its record.
_CHECK_FIELDS = (
    "corroborations",
    "last_corroborated",
    "last_verified_at",
    "verified_absent_path_targets",
    "verified_absent_paths",
    "verified_blobs",
    "verified_commits",
    "verified_head",
    "verified_path_targets",
    "verified_paths",
    "verified_versions",
)

#: Ids per ``IN (...)`` list, under SQLite's oldest default variable limit.
_IN_CHUNK = 500


@dataclass(frozen=True)
class Emptied:
    """What a pass emptied, and whether it reached the newest row that is
    old enough."""

    usage: int = 0
    repeats: int = 0
    done: bool = True


def _cutoff(now: datetime | None) -> str:
    return isoformat_utc((now or utcnow()) - timedelta(days=USAGE_DAYS))


def _emptied_to(conn: sqlite3.Connection) -> int:
    row = conn.execute(
        "SELECT value FROM meta WHERE key = ?", (EMPTIED_TO_KEY,)
    ).fetchone()
    text = "" if row is None else str(row[0])
    return int(text) if text.isascii() and text.isdigit() and len(text) < 19 else 0


def _is_due(conn: sqlite3.Connection, cutoff: str) -> bool:
    """Is the first row not looked at yet old enough? Asked without the
    write lock."""
    row = conn.execute(
        "SELECT ts FROM log WHERE seq > ? ORDER BY seq LIMIT 1", (_emptied_to(conn),)
    ).fetchone()
    return row is not None and str(row[0]) < cutoff


def empty_old(
    self: Store, *, now: datetime | None = None, turns: int | None = None
) -> Emptied:
    """Empty what is older than `USAGE_DAYS`, `TURN_ROWS` rows of the log to
    a transaction and at most `turns` of them (the module docstring)."""
    cutoff = _cutoff(now)
    usage = repeats = 0
    while _is_due(self._conn, cutoff):
        if turns is not None:
            if turns == 0:
                return Emptied(usage, repeats, done=False)
            turns -= 1
        with self._transaction() as tx:
            some = _empty(self, tx, cutoff)
        usage += some.usage
        repeats += some.repeats
    return Emptied(usage, repeats)


def _empty(self: Store, tx: sqlite3.Connection, cutoff: str) -> Emptied:
    """One transaction of `empty_old`: the rows after the last one looked at,
    up to the first that is not old enough. That one ends it though older
    ones follow, where a clock was wrong."""
    after = last = _emptied_to(tx)
    usage: list[list[LogRow]] = [[]]
    puts = False
    rows = tx.execute(
        "SELECT seq, ts, session, kind, mac, "
        "kind = 'use' AND instr(payload, '\"contradicted\"') > 0 "
        "FROM log WHERE seq > ? ORDER BY seq LIMIT ?",
        (after, TURN_ROWS),
    ).fetchall()
    for seq, ts, session, kind, mac, wrong in rows:
        if str(ts) >= cutoff:
            break
        last = int(seq)
        if wrong:
            usage.append([])
        elif kind in USAGE_KINDS:
            if len(usage[-1]) == BLOCK_ROWS:
                usage.append([])
            where = None if session is None else str(session)
            usage[-1].append(LogRow(last, str(ts), where, kind, "", "", str(mac)))
        elif kind == "memory_put":
            puts = True
    if last == after:
        return Emptied()
    blocks = [
        [block[0].seq, block[-1].seq, block_sha256(block)] for block in usage if block
    ]
    marks = ", ".join("?" for _ in USAGE_KINDS)
    for first, end, _digest in blocks:
        tx.execute(
            "UPDATE log SET payload = ? WHERE seq BETWEEN ? AND ? "
            f"AND +kind IN ({marks}) AND payload != ?",
            (ERASED_PAYLOAD, first, end, *USAGE_KINDS, ERASED_PAYLOAD),
        )
    repeats = _repeats(tx, after, last) if puts else []
    for seq, _mac in repeats:
        tx.execute("UPDATE log SET payload = ? WHERE seq = ?", (ERASED_PAYLOAD, seq))
    if blocks or repeats:
        said = {"blocks": blocks, "kinds": list(USAGE_KINDS), "repeats": repeats}
        self._append(tx, EMPTIED, said, session=None)
        raise_minimums(tx, EMPTY_REVISION)
    tx.execute(
        "INSERT INTO meta(key, value) VALUES (?, ?) "
        "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (EMPTIED_TO_KEY, str(last)),
    )
    return Emptied(sum(map(len, usage)), len(repeats))


def _repeats(tx: sqlite3.Connection, after: int, last: int) -> list[list[Any]]:
    """``[seq, mac]`` of each put up to `last` that says what the put of its
    memory before it said, and that no record stands on, for the memories put
    after the row `after`."""
    ids = [
        str(row[0])
        for row in tx.execute(
            "SELECT DISTINCT json_extract(payload, '$.memory.id') FROM log "
            "WHERE kind = 'memory_put' AND seq > ? AND seq <= ?",
            (after, last),
        )
    ]
    out: list[list[Any]] = []
    for start in range(0, len(ids), _IN_CHUNK):
        out += _repeats_of(tx, ids[start : start + _IN_CHUNK], last)
    return sorted(out)


def _repeats_of(
    tx: sqlite3.Connection, ids: Sequence[str], last: int
) -> list[list[Any]]:
    marks = ", ".join("?" for _ in ids)
    said: dict[str, str] = {}
    out: list[list[Any]] = []
    for seq, payload, mac in tx.execute(
        "SELECT seq, payload, mac FROM log WHERE kind = 'memory_put' AND seq <= ? "
        f"AND json_extract(payload, '$.memory.id') IN ({marks}) ORDER BY seq",
        (last, *ids),
    ):
        if is_erased(str(payload)):
            continue
        whole = json.loads(payload)
        whole.pop(CORROBORATION_MARK, None)
        memory_id = str(whole["memory"]["id"])
        whole["memory"] = {
            k: v for k, v in whole["memory"].items() if k not in _CHECK_FIELDS
        }
        says = canonical_payload(whole)
        if says == said.get(memory_id):
            stands = tx.execute(
                "SELECT 1 FROM memories WHERE id = ? AND log_mac = ?", (memory_id, mac)
            ).fetchone()
            if stands is None:
                out.append([int(seq), str(mac)])
        said[memory_id] = says
    return out


def empty_some(self: Store) -> None:
    """A bounded piece of `empty_old`, for the owner's open: it waits for no
    other connection and says nothing, since the next one goes on."""
    waits = self._busy_timeout
    self.set_busy_timeout(0.0)
    try:
        empty_old(self, turns=1)
    except sqlite3.Error as exc:
        log.info("store %s: old usage rows not emptied yet (%s)", self._path, exc)
    finally:
        self.set_busy_timeout(waits)


def shrink(self: Store, *, now: datetime | None = None) -> tuple[Emptied, bool]:
    """`empty_old` to its end, and the file rewritten from the rows it holds
    (`store_forget.rewrite`), so that the room goes back to the disk; False
    beside it where another connection kept the file as large as it was."""
    from .store_residue import rewrite

    return empty_old(self, now=now), rewrite(self)


__all__ = [
    "EMPTIED_TO_KEY",
    "EMPTY_REVISION",
    "USAGE_DAYS",
    "USAGE_KINDS",
    "Emptied",
    "empty_old",
    "empty_some",
    "shrink",
]
