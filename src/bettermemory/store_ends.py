"""The last day a memory holds (`Memory.valid_until`), read from the store.

A memory with an end date ("no merges until Friday") stops coming up by
itself once that day is over: no brief and no prompt recall shows it, and it
is no rule any more. Nothing is written or removed then. A search still finds
it and says that it ended, and another date brings it back.

The date stands in the record's signed row and in no column
(`models.SIGNED_ONLY_FIELDS`), and most stores hold none. So the first record
put with one leaves the seq of its row in meta (`note_end`), and a store
without that word is never searched for any. In one that has it, a connection
reads each ``memory_put`` row from there on once, for the ids that may have a
date, and takes each date from the row the record stands on now.

A day ends with the day of this machine's clock, where the sentence that
names it was said.
"""

from __future__ import annotations

import json
import sqlite3
from collections.abc import Iterable, Mapping
from datetime import date, datetime
from typing import TYPE_CHECKING, Any

from .models import utcnow

if TYPE_CHECKING:
    from .store import Store

__all__ = [
    "ENDS_SINCE_KEY",
    "end_fields",
    "ended_ids",
    "ends_of",
    "has_ended",
    "note_end",
]

#: meta's key for the seq of the first row that put a record with an end date.
ENDS_SINCE_KEY = "valid_until_since"

#: Ids per ``IN (...)`` list, under SQLite's oldest default variable limit.
_IN_CHUNK = 500


def note_end(conn: sqlite3.Connection, payload: Mapping[str, Any], seq: int) -> None:
    """Say in meta that records with an end date start at the row `seq`, when
    `payload`, a ``memory_put``'s, holds the first one."""
    record = payload.get("memory")
    if isinstance(record, Mapping) and record.get("valid_until") is not None:
        conn.execute(
            "INSERT OR IGNORE INTO meta(key, value) VALUES (?, ?)",
            (ENDS_SINCE_KEY, str(seq)),
        )


def has_ended(until: str, now: datetime | None = None) -> bool:
    """Whether the day `until` is over at `now`, on this machine's clock."""
    return date.fromisoformat(until) < (now or utcnow()).astimezone().date()


def end_fields(until: str) -> dict[str, str]:
    """How a reply names an end date: ``until`` a day to come, ``ended`` one
    that is over."""
    return {"ended" if has_ended(until) else "until": until}


def _dated(self: Store) -> set[str]:
    """The ids that a ``memory_put`` row with an end date names: every record
    that has one, and some that had one before."""
    conn = self._conn
    row = conn.execute(
        "SELECT value FROM meta WHERE key = ?", (ENDS_SINCE_KEY,)
    ).fetchone()
    if row is None or not str(row[0]).isdigit():
        return set()
    seen, ids = self._dated
    after = max(seen, int(row[0]) - 1)
    committed = self.committed_seq()
    last = int(conn.execute("SELECT COALESCE(MAX(seq), 0) FROM log").fetchone()[0])
    found = {
        str(raw[0])
        for raw in conn.execute(
            "SELECT json_extract(payload, '$.memory.id') FROM log "
            "WHERE kind = 'memory_put' AND seq > ? "
            "AND instr(payload, '\"valid_until\"') > 0 AND json_valid(payload)",
            (after,),
        )
    }
    if committed is None:
        self._dated = (last, ids | found)
    # A row not committed yet can be taken back, and its seq used again.
    return ids | found


def ends_of(self: Store, ids: Iterable[str]) -> dict[str, str]:
    """The end date of each active record of `ids` that has one."""
    dated = _dated(self)
    wanted = [i for i in dict.fromkeys(ids) if i in dated]
    out: dict[str, str] = {}
    for start in range(0, len(wanted), _IN_CHUNK):
        chunk = wanted[start : start + _IN_CHUNK]
        for memory_id, payload in self._conn.execute(
            "SELECT m.id, l.payload FROM memories m JOIN log l ON l.mac = m.log_mac "
            f"WHERE l.kind = 'memory_put' AND m.id IN ({','.join('?' * len(chunk))})",
            chunk,
        ):
            try:
                until = json.loads(payload)["memory"].get("valid_until")
                if until is not None:
                    date.fromisoformat(until)
                    out[str(memory_id)] = until
            except (ValueError, KeyError, TypeError, AttributeError, RecursionError):
                continue
    return out


def ended_ids(self: Store, ids: Iterable[str], now: datetime | None = None) -> set[str]:
    """The active records of `ids` whose last day is over at `now`."""
    return {i for i, until in ends_of(self, ids).items() if has_ended(until, now)}
