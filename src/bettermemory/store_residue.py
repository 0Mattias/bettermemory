"""What a forget leaves in the store's files, and how it is cleared.

`store_forget` takes a memory out of every row. Its words can still stand in
two places then: in the unused part of a page, where SQLite leaves a copy now
and then as it moves rows between pages, and in the write-ahead log, which
holds the pages as they were. `clear_residue` clears both before the forget
answers:

1. the write-ahead log is copied into the file and cut to nothing;
2. a file of up to `LOOK_FIRST` bytes is rewritten from the rows it holds
   (``VACUUM``), which takes a moment there;
3. a larger one is read first (`store_unused`), which holds nobody up. Text
   where no row is stands most often in the two parts that are made of the
   memories, the search index and the digest, and only the one it is in is
   written again. Text in any other part has the file rewritten;
4. what that wrote is copied into the file, and the log cut again.

Other connections keep their pages in memory, and none writes the unused part
of a page back: each reads again what changed under it.
"""

from __future__ import annotations

import logging
import os
import sqlite3
import time
from typing import TYPE_CHECKING

from .log import ERASED
from .store_unused import trees_with_text

if TYPE_CHECKING:
    from .store import Store

log = logging.getLogger("bettermemory.store")

#: The size of a store's file from which on it is read before it is rewritten.
#: A smaller one is rewritten in about the time that it takes to read it.
LOOK_FIRST = 32 << 20

#: How often the file is looked at before it is rewritten all the same: once,
#: and again after each part that was written again.
_LOOKS = 4

_REBUILD = "INSERT INTO memories_fts(memories_fts) VALUES ('rebuild')"

#: For how long a cut of the write-ahead log may keep other writers out.
_A_CUT = 0.1

#: meta's word that the pages freed before this store first forgot a memory
#: have been cleared (`clear_residue`).
RESIDUE_CLEARED_KEY = "freed_pages_cleared"

#: The last ``erased`` row of the log that the file was rewritten after, by
#: its seq in meta, and the last that the write-ahead log was cut after. The
#: native build writes and reads the same two.
RESIDUE_REWRITTEN_KEY = "forgotten_rewritten"
RESIDUE_CUT_KEY = "forgotten_cut"

#: `clear_residue`'s answer where another connection still reads the pages
#: as they were, and a forget's inside a batch, where the commit is to come.
HELD = "held"


def merge_index(tx: sqlite3.Connection) -> None:
    """Merge the search index, so that no word of a deleted row is left in
    it. FTS5 deletes a row by adding marks: its words again, each to say
    that the row is gone. A merge of all of the index is to drop them, but
    does only where it writes the highest level there is. Where the old
    part is no larger than what is new, FTS5 merges below that, and the
    marks stay in what is one part from then on, which it merges no more.
    So then the index, a small one, is built again."""
    tx.execute("INSERT INTO memories_fts(memories_fts) VALUES ('optimize')")
    record = tx.execute("SELECT block FROM memories_fts_data WHERE id = 10").fetchone()
    if not _is_merged(bytes(record[0])):
        tx.execute(_REBUILD)


def _is_merged(record: bytes) -> bool:
    """Is the search index one part at its highest level, or empty, by the
    record in which FTS5 keeps its structure (`fts5StructureDecode` in its
    fts5_index.c)? False for a record that is another, as that of a table
    with `contentless_delete` is."""
    if record[4:8] == b"\xff\x00\x00\x01":
        return False
    numbers: list[int] = []
    number = 0
    for byte in record[4:]:
        number = number << 7 | byte & 0x7F
        if not byte & 0x80:
            numbers.append(number)
            number = 0
    if len(numbers) < 3:
        return False
    levels, parts = numbers[:2]
    if parts == 0:
        return True
    # How many merge there and how many are there, for each level.
    below = numbers[3 : 3 + 2 * (levels - 1)]
    return parts == 1 and len(below) == 2 * (levels - 1) and not any(below[1::2])


def has_residue(self: Store) -> bool:
    """Was something forgotten that the files were not cleared of since?"""
    return _last_erased(self._conn) > _seq_of(self._conn, RESIDUE_CUT_KEY)


def clear_residue(self: Store) -> str:
    """Clear what SQLite still holds of deleted rows in the store's files:
    "" when nothing is left, `HELD` where another connection kept it from
    finishing, else what SQLite said.

    Every connection of this build overwrites what it frees (``PRAGMA
    secure_delete``, `store._connect`). That leaves two things: pages an
    earlier build or a tool freed without it, and the copies SQLite itself
    leaves in the unused part of a page when it moves rows between pages.
    One of those can be older than the forget, and hold every word of the
    memory. The module docstring says how they are found and cleared.

    What keeps it from finishing (a reader of older pages, a full disk) is
    logged and never raised, because the memory is already forgotten. meta
    says after which ``erased`` row each half was last done, so the next
    forget, prune or owner's open (`clear_left_residue`) does what is owed."""
    try:
        left = _clear(self)
    except (sqlite3.Error, MemoryError) as exc:
        left = str(exc) or type(exc).__name__
        log.warning(
            "store %s: a memory was forgotten, and the store's freed space is "
            "not cleared yet (%s); the next forget or start tries again",
            self._path,
            left,
        )
        return left
    if left:
        log.info(
            "store %s: another connection kept the write-ahead log from being "
            "cleared after a forget; the next forget or start tries again",
            self._path,
        )
    return left


def clear_left_residue(self: Store) -> None:
    """Clear the files where a stop, a busy store or a full disk kept an
    earlier forget from it. For the owner's open: it waits for no other
    connection, and says nothing, since the next one tries again."""
    try:
        if not has_residue(self):
            return
        waits = self._busy_timeout
        self.set_busy_timeout(0.0)
        try:
            _clear(self)
        finally:
            self.set_busy_timeout(waits)
    except (sqlite3.Error, MemoryError) as exc:
        log.info("store %s: freed space not cleared yet (%s)", self._path, exc)


def _clear(self: Store) -> str:
    conn = self._conn
    # Read before the rewrite: what another connection forgets during it is
    # left for the next.
    last = _last_erased(conn)
    is_first = not conn.execute(
        "SELECT 1 FROM meta WHERE key = ?", (RESIDUE_CLEARED_KEY,)
    ).fetchone()
    if is_first or last > _seq_of(conn, RESIDUE_REWRITTEN_KEY):
        # The rewrite goes through the write-ahead log, all of the file. A
        # reader that keeps the log from being cut would keep each rewrite
        # in it too, and a full disk needs the room.
        if not _cut_log(conn):
            return HELD
        try:
            if not _is_clean(self, thorough=is_first):
                _rewrite(self)
            _say_rewritten(conn, last)
        except sqlite3.Error:
            _cut_log(conn)
            raise
    if not _cut_log(conn):
        return HELD
    if last > _seq_of(conn, RESIDUE_CUT_KEY):
        _put_seq(conn, RESIDUE_CUT_KEY, last)
    return ""


def _is_clean(self: Store, *, thorough: bool) -> bool:
    """Is there no text in the file outside its rows, or none left once the
    search index or the digest was written again? False for a small file,
    which isn't looked at, and where this can't tell: it is rewritten then.
    `thorough` looks for what an earlier build left as well."""
    try:
        if os.stat(self._path).st_size < LOOK_FIRST:
            return False
        for _ in range(_LOOKS):
            found = _look(self, thorough)
            if not found:
                return found is not None
            if not found <= _WRITTEN_AGAIN.keys():
                return False
            for how in sorted({_WRITTEN_AGAIN[name] for name in found}):
                self._conn.execute(how)
            if not _cut_log(self._conn):
                return False
    except (OSError, ValueError) as exc:
        log.info("store %s: not read for what a forget left (%s)", self._path, exc)
    return False


#: The parts of the store that are made of its memories and hold a word for
#: each row, and how each is written again. Both statements give all pages of
#: the part back, which clears them, before they fill it in order.
_WRITTEN_AGAIN = {
    "digest_tokens": "REINDEX main.digest_tokens",
    "memories_fts_data": _REBUILD,
    "memories_fts_idx": _REBUILD,
}

#: The tables whose indexes hold ids, times and the names of kinds. A forget
#: leaves those in the log.
_KEYED = frozenset(
    {
        "digest_records",
        "episodes",
        "homes",
        "log",
        "memories",
        "standing",
        "tombstones",
        "verifications",
    }
)


def _look(self: Store, thorough: bool) -> set[str] | None:
    """`store_unused.trees_with_text` of the file as it stands now, less what
    can't be a memory's words: the indexes of ids, times and kinds, and the
    text of the schema.

    A read transaction holds the file still: while one that began with an
    empty write-ahead log is open, SQLite copies nothing into the file, and
    others write to the log alone. None where a write came in between, for as
    long as this connection waits for another."""
    conn = self._conn
    wal = f"{self._path}-wal"
    until = time.monotonic() + self._busy_timeout
    while True:
        conn.execute("BEGIN")
        try:
            trees = conn.execute(
                "SELECT name, rootpage, tbl_name FROM sqlite_schema WHERE rootpage > 0"
            ).fetchall()
            if not os.path.exists(wal) or os.path.getsize(wal) == 0:
                found = trees_with_text(
                    self._path,
                    [(str(name), int(root)) for name, root, _ in trees],
                    thorough=thorough,
                )
                if found is None or thorough:
                    return found and found - {"sqlite_schema"}
                keyed = {str(name) for name, _, of in trees if name != of in _KEYED}
                return found - {"sqlite_schema"} - keyed
        finally:
            conn.execute("COMMIT")
        if time.monotonic() >= until or not _cut_log(conn):
            return None


def _rewrite(self: Store) -> None:
    """Rewrite the file from the rows it holds."""
    conn = self._conn
    rows = "SELECT rowid FROM tombstones ORDER BY rowid"
    named = conn.execute(rows).fetchall()
    # In memory: the rows would stand in a temporary file otherwise.
    conn.execute("PRAGMA temp_store = MEMORY")
    try:
        conn.execute("VACUUM")
    finally:
        conn.execute("PRAGMA temp_store = DEFAULT")
    # The digest names tombstones by a row number that SQLite says a VACUUM
    # may change. No version has been seen to, and building the digest again
    # takes far longer than all of this in a large store, so it is looked for.
    moved = conn.execute(rows).fetchall() != named
    if moved:
        conn.execute("DROP TABLE IF EXISTS digest_state")
        self.digest_mark()


def rewrite(self: Store) -> bool:
    """Rewrite the file from the rows it holds, whatever it was cleared of
    before: False where another connection still reads it as it was."""
    conn = self._conn
    if not _cut_log(conn):
        return False
    last = _last_erased(conn)
    _rewrite(self)
    _say_rewritten(conn, last)
    return _cut_log(conn)


def _say_rewritten(conn: sqlite3.Connection, last: int) -> None:
    """Say in meta that the file holds nothing of what was forgotten up to
    the row `last` of the log."""
    conn.execute(
        "INSERT OR IGNORE INTO meta(key, value) VALUES (?, '1')",
        (RESIDUE_CLEARED_KEY,),
    )
    _put_seq(conn, RESIDUE_REWRITTEN_KEY, last)


def _cut_log(conn: sqlite3.Connection) -> bool:
    """Copy the write-ahead log into the file and cut it to nothing: False
    where another connection keeps it for longer than this one waits.

    SQLite answers at once, and cuts nothing, where another connection is at
    a checkpoint of its own, as each one is after a longer write. And the cut
    keeps every writer out for as long as it waits for a reader. So it waits
    for a moment only, and this in between, when others can write."""
    wait = int(conn.execute("PRAGMA busy_timeout").fetchone()[0])
    until = time.monotonic() + wait / 1000
    while True:
        busy, frames, copied = conn.execute("PRAGMA wal_checkpoint(PASSIVE)").fetchone()
        if not busy and copied == frames:
            conn.execute(f"PRAGMA busy_timeout = {min(wait, int(_A_CUT * 1000))}")
            try:
                cut = conn.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()
            finally:
                conn.execute(f"PRAGMA busy_timeout = {wait}")
            if not cut[0]:
                return True
        if time.monotonic() >= until:
            return False
        time.sleep(_A_CUT / 4)


def _last_erased(conn: sqlite3.Connection) -> int:
    row = conn.execute(
        "SELECT COALESCE(MAX(seq), 0) FROM log WHERE kind = ?", (ERASED,)
    ).fetchone()
    return int(row[0])


def _seq_of(conn: sqlite3.Connection, key: str) -> int:
    """What meta says under `key`, 0 where that is no number."""
    row = conn.execute(
        "SELECT COALESCE(MAX(CAST(value AS INTEGER)), 0) FROM meta WHERE key = ?",
        (key,),
    ).fetchone()
    return int(row[0])


def _put_seq(conn: sqlite3.Connection, key: str, seq: int) -> None:
    """Say `seq` under `key`, unless another connection said more."""
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?, CAST(? AS TEXT)) ON CONFLICT(key) "
        "DO UPDATE SET value = excluded.value "
        "WHERE CAST(excluded.value AS INTEGER) > CAST(value AS INTEGER)",
        (key, seq),
    )


__all__ = [
    "HELD",
    "LOOK_FIRST",
    "RESIDUE_CLEARED_KEY",
    "RESIDUE_CUT_KEY",
    "RESIDUE_REWRITTEN_KEY",
    "clear_left_residue",
    "clear_residue",
    "has_residue",
    "merge_index",
    "rewrite",
]
