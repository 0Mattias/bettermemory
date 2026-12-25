"""A store file beside bettermemory 8 files that never took their import.

`bettermemory migrate v8` builds a new store in a folder of its own and
gives it its name only once the import has committed
(`migrate_v8_staging`), so a run stopped anywhere leaves no store file. The
release candidates before it built the store in place, in two steps, and a
run stopped between them left one of two files at the store's name:

- half made (`half_made`): SQLite's file, with none of a store's rows in it.
  Nothing opens it, and the migration takes its place. With no 8.x records
  beside it, it is what a first start left that ran out of room or was
  stopped, and the next start takes its place (`set_half_made_aside`).
- empty (`never_imported`): a whole store holding no record, whose log has no
  ``migrate_v8`` row, beside 8.x records. Served as it is, it reads as a
  store that lost every memory, so no owner's opener takes it
  (`refuse_unfinished`), and doctor says why.

Both are asked only where they can matter: a store that holds a record is
answered by one indexed read, and one with no 8.x files beside it by a
listing of its directory.
"""

from __future__ import annotations

import contextlib
import json
import logging
import os
import shutil
import sqlite3
import time
from datetime import datetime, timezone
from functools import cache
from pathlib import Path
from typing import TYPE_CHECKING, NoReturn

from . import restore_lock
from ._fsutil import replace_atomic
from .log import MIGRATE_V8, KeyRing
from .mirror_format import EPISODES_DIR, TOMBSTONE_DIR
from .store_schema import (
    ADDITIVE_SCHEMA,
    MEMBERSHIP_SCHEMA,
    SCHEMA,
    UnmigratedV8DirectoryError,
    connect_read_only,
    holds_v8_files,
    is_v8_memory_name,
    orphans_beside,
)

if TYPE_CHECKING:
    from .store import Store

log = logging.getLogger(__name__)

#: The tables a store's creation or an import writes a row into. A file
#: with no row in any of them holds nothing anyone wrote.
_ROW_TABLES = ("meta", "log", "memories", "tombstones", "episodes")
#: How long a look at the file waits for a writer that holds it.
_READ_TIMEOUT_SECONDS = 5.0
#: How long a half-made store has to lie still before it is taken for one
#: that was left (`_left_alone`): making one takes well under 0.1 s.
_STILL_SECONDS = 1.5
#: How much of a file `_names_an_id` reads.
_FRONTMATTER_READ = 4096
#: The characters of an id 8.x gave a memory (a ULID).
_ID_LENGTH = 26


def _tables(conn: sqlite3.Connection) -> set[str]:
    query = "SELECT name FROM sqlite_master WHERE type = 'table'"
    return {str(row[0]) for row in conn.execute(query)}


@cache
def _own_tables() -> frozenset[str]:
    """Every table a store's creation makes, the search index's own too."""
    conn = sqlite3.connect(":memory:")
    try:
        for script in (SCHEMA, MEMBERSHIP_SCHEMA, ADDITIVE_SCHEMA):
            conn.executescript(script)
        return frozenset(_tables(conn))
    finally:
        conn.close()


def half_made(path: Path) -> bool:
    """Whether the file at `path` is a store whose creation was stopped
    before its first commit: SQLite reads it, it has no table but a store's
    own, and no table a store keeps records in has a row. A file that is not a
    database, that cannot be read or that has another program's table is not
    one: what it is, is not known. Writes nothing."""
    try:
        if not path.is_file():
            return False
        conn, scratch = connect_read_only(path, timeout=_READ_TIMEOUT_SECONDS)
    except (OSError, ValueError, sqlite3.Error):
        return False
    try:
        there = _tables(conn)
        return there <= _own_tables() and not any(
            conn.execute(f"SELECT 1 FROM {table} LIMIT 1").fetchone()
            for table in _ROW_TABLES
            if table in there
        )
    except sqlite3.Error:
        return False
    finally:
        conn.close()
        if scratch is not None:
            shutil.rmtree(scratch, ignore_errors=True)


def _stamps(path: Path) -> list[tuple[int, int] | None]:
    """When the file at `path` and its journals were last written, and how
    long each is."""
    out: list[tuple[int, int] | None] = []
    for tail in ("", "-wal", "-journal"):
        try:
            at = os.stat(path.with_name(path.name + tail))
            out.append((at.st_mtime_ns, at.st_size))
        except OSError:
            out.append(None)
    return out


def _left_alone(path: Path) -> bool:
    """Whether nobody is making the store at `path`: nothing is written there
    for `_STILL_SECONDS`, and no process has it open. A release candidate
    before rc20 takes no lock while it makes one."""
    before = _stamps(path)
    until = time.monotonic() + _STILL_SECONDS
    while time.monotonic() < until:
        time.sleep(_STILL_SECONDS / 20)
        if _stamps(path) != before:
            return False
    return restore_lock.probe(path) is None


def _was_a_store(path: Path, keys_dir: Path) -> bool:
    """Whether a key ring is bound to `path`, which is done once a store is
    made: one was there before, and was deleted or emptied."""
    try:
        for binding in keys_dir.glob("*.path"):
            with contextlib.suppress(ValueError):
                if KeyRing(keys_dir, binding.stem).read_binding() == path:
                    return True
    except OSError:
        return True
    return False


def _aside(path: Path, keys_dir: Path) -> Path:
    """The name a half-made store at `path` is kept under. One where a store
    was before is a saved orphan (`store_schema.orphans_beside`), which the
    session brief and doctor name: what was in it is gone. Any other takes the
    place of the last: on a full disk every start leaves one."""
    if _was_a_store(path, keys_dir) and not orphans_beside(path):
        stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
        return path.with_name(f"{path.name}.orphaned-{stamp}.sqlite")
    return path.with_name(f"{path.name}.half-made")


def set_half_made_aside(path: Path, keys_dir: Path) -> bool:
    """Rename the half-made store at `path`, for its caller to make a new one
    in its place; False when the file is not one, when somebody may be making
    it now (`_left_alone`), or when it cannot be renamed. Nothing is deleted
    but what an earlier call kept. The caller holds the lock a store is made
    under (`Store._create_alone`). The database file goes last: stopped before
    that, what is left is still half made. A link to it stays, and the new
    store is made where it leads."""
    path = path.resolve()
    if not half_made(path) or not _left_alone(path) or not half_made(path):
        return False
    kept = _aside(path, keys_dir)
    try:
        for tail in ("-journal", "-wal", ""):
            left = path.with_name(path.name + tail)
            to = kept.with_name(kept.name + tail)
            if left.exists():
                replace_atomic(left, to)
            else:
                to.unlink(missing_ok=True)
        path.with_name(f"{path.name}-shm").unlink(missing_ok=True)
    except OSError:
        return False
    log.warning(
        "store %s: the file held no store, only what a stopped first start "
        "leaves; it is kept as %s and the store is made anew",
        path,
        kept.name,
    )
    return True


def _names_an_id(page: Path) -> bool:
    """Whether a markdown file under a name 8.x did not give it is one of its
    memories all the same: its frontmatter has an ``id`` like those 8.x
    makes. Another program's page may have one of its own."""
    try:
        with page.open("rb") as handle:
            head = handle.read(_FRONTMATTER_READ)
    except OSError:
        return False
    first, *lines = head.splitlines() or [b""]
    if first.rstrip() != b"---":
        return False
    for line in lines:
        if line.rstrip() == b"---":
            return False
        if line.startswith(b"id:"):
            named = line[len(b"id:") :].strip().strip(b"'\"")
            return len(named) == _ID_LENGTH and named.isalnum()
    return False


def _records_waiting(directory: Path) -> bool:
    """Whether `directory` holds a bettermemory 8 record: a memory, a removed
    one or a journal entry. An event log alone is none: a store that has not
    read it lacks no memory."""
    try:
        pages = [child for child in directory.iterdir() if child.suffix == ".md"]
        if any(is_v8_memory_name(p.name) or _names_an_id(p) for p in pages):
            return True
    except OSError:
        return False
    for pattern in (f"{TOMBSTONE_DIR}/*.tombstone.md", f"{EPISODES_DIR}/*/*.md"):
        try:
            if next(directory.glob(pattern), None) is not None:
                return True
        except OSError:
            continue
    return False


def _holds_no_record(conn: sqlite3.Connection) -> bool:
    return not any(
        conn.execute(f"SELECT 1 FROM {table} LIMIT 1").fetchone()
        for table in ("memories", "tombstones", "episodes")
    )


def imported_directories(conn: sqlite3.Connection) -> frozenset[str]:
    """The 8.x directories whose import has committed into a store, as its
    ``migrate_v8`` rows name them."""
    out: set[str] = set()
    for (text,) in conn.execute(
        "SELECT payload FROM log WHERE kind = ?", (MIGRATE_V8,)
    ):
        try:
            source = json.loads(text).get("source")
        except (ValueError, AttributeError):
            continue
        if isinstance(source, str):
            out.add(source)
    return frozenset(out)


def never_imported(store: Store) -> bool:
    """Whether `store` holds no record, 8.x records are beside it, and no
    migration has ever brought in that directory. A directory that would not
    keep a first session from making the store (`holds_v8_files`) keeps no
    later one from it. A store moved with its directory is asked for one more
    run, which finds what is new, if anything."""
    conn = store.conn
    directory = store.path.parent
    return (
        _holds_no_record(conn)
        and holds_v8_files(directory)
        and _records_waiting(directory)
        and str(directory.resolve()) not in imported_directories(conn)
    )


def unfinished_error(path: Path) -> UnmigratedV8DirectoryError:
    """The refusal of the store file `path`, naming the way on."""
    return UnmigratedV8DirectoryError(
        f"{path.parent} holds a bettermemory 8 store, and {path.name} beside it "
        "holds none of it: it was never imported, or its import did not finish; "
        "run `bettermemory migrate v8` to bring it in (with the Claude Code "
        "plugin, `uvx bettermemory@latest migrate v8`, or `uvx bettermemory==X "
        "migrate v8` for "
        "a release candidate X); the 8.x files are left as they are"
    )


def refuse_unfinished(store: Store) -> None:
    """Raise `UnmigratedV8DirectoryError` when `store` is what a stopped
    import left (`never_imported`)."""
    if never_imported(store):
        raise unfinished_error(store.path)


def refuse_half_made(path: Path, cause: Exception) -> NoReturn:
    """Raise what an opener that met `cause` at `path` ends in: the refusal
    naming the migration when the file is a half-made store beside 8.x
    files, else `cause` itself."""
    if holds_v8_files(path.parent) and half_made(path):
        raise unfinished_error(path) from cause
    raise cause


def unfinished_at(path: Path) -> bool:
    """Whether the store file at `path` is either of the two, for a reader
    that has not opened it (`doctor`). Writes nothing."""
    if not holds_v8_files(path.parent):
        return False
    if half_made(path):
        return True
    from .store import Store

    try:
        with Store.open(path, read_only=True) as store:
            return never_imported(store)
    except (OSError, ValueError, sqlite3.Error):
        return False
