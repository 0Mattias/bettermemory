"""One SQLite file per store: the bettermemory 9 store.

The v8 store was a directory of markdown files with a derived FTS5 index
beside it; markdown is now the export and import format (``mirror`` and
``migrate_v8``). This store is one file, ``memory.sqlite``, whose tables
ARE the records: memories,
tombstones, episodes, verifications, conflicts, imports and quarantine,
plus the hash-chained log every mutation and telemetry event is a row of
(``bettermemory.log``). There is no derived index to rebuild or to skew:
the FTS5 table and its triggers are the v8 index's own, verbatim, so the
candidate query and its bm25 order are unchanged.

The fold. A mutation row carries the whole record after the change, and
the live write path and ``refold`` apply a row through the same function,
``_apply_mutation``. Replaying the log into a scratch database therefore
reproduces the tables exactly, and a row the replay does not produce is
one that entered outside the store: ``unaccounted``, the label
``provenance_for`` reports for it. ``log_verify`` merges that fold with
the chain report from ``bettermemory.log``.

Transactions. Each mutating method takes the write lock (``BEGIN
IMMEDIATE``) before it reads what it decides on, so the read, every check
and the write are one transaction, then changes the table, appends its log
rows, commits and moves the head checkpoint forward. A failure anywhere,
the commit's included, rolls the table change and the rows back together
and leaves the connection outside any transaction. A mutating call made
inside another's transaction, or inside a ``batch``, joins it under a
savepoint (``Store._transaction``). A long run of writes commits in chunks
of bounded length (``Store._in_chunks``), so no writer, another process
included, waits on it past its busy timeout.

Keys. ``create`` writes the store's key under the keys directory
(``log.default_keys_dir`` unless the caller names one) and records only
its fingerprint in ``meta``. ``open`` finds the key by fingerprint; a
missing or foreign key leaves the store readable and refuses mutations,
naming the key directory, unless the caller opens with
``allow_rekey=True`` (the owner's openers, `open_or_create` and the
migrations, do), when the key is retired, a fresh one written, and a
``rekey`` row appended. Meta's fingerprint is only what the file says:
a key that signs a segment of the log is this store's own whatever meta
names, and stays (`Store.open`). A key file that cannot be read is not a
missing one, and is never replaced. The key ring is bound to one store
file (``<store_id>.path``, `log.KeyRing.bind_store`): an opener of a
second file with the same store id, while the bound file still holds it
(or cannot be read to tell), writes nothing and refuses writes, the
owner's and a reader whose key matches alike.

Foreign segments. A segment of the log whose key this machine does not
hold, after one whose key it does, is rows a writer without the key put
into history this machine signed (`log.chain_segments`). Every read
labels its records ``unaccounted``, as it labels a row whose MAC fails,
save a row this machine's own key signed into it (a daemon that had the
store open while the forged row went in); the leading segments of a
store copied here keep their labels unless ``[security]
strict_provenance`` is set.

The origin anchor. Where this machine's history of the store begins is
kept in the key ring, outside the file (`log.KeyRing.write_origin`):
`create` anchors seq 1, the owner's opener anchors the ``rekey`` row it
writes when it takes over a store copied here, and on a store from before
the anchor existed it anchors the earliest segment this machine holds,
once (`_settle_origin`). The reads check it with the segment map
(`log.chain_trust`). An anchor the log no longer matches means the
history was rewritten where this machine's begins, so every segment whose
key is not held reads as foreign, leading ones included. An anchor never
moves: one whose row no key here verifies because the key that signed it
was lost reads ``unverifiable``, and the reads keep the rule without an
anchor until the key is back.

The parts. Modules beside this one hold parts of the store, to keep each
module under the package's 2,000-line bound (ENG-96); none of them but
`store_open` imports this one at run time, and this one re-exports every
name a caller imports from it. A method a module beside this one holds
is a function of `self: Store` that `Store` binds by name
(`write = _records.write`):

- `store_schema`: the vocabulary, the table texts, the errors and the
  paths a store opens by.
- `store_rows`: records to rows and back, and `_apply_mutation`, the one
  function the write path and the fold apply a mutation row through.
- `store_keys`: the key checks an open makes, and the key ring's binding
  to one store file.
- `store_records`: the methods that write and read records, standing
  answers and tombstones, and the corroboration check.
- `store_journal`: the episode journal's methods, its TTL prune and the
  health report's gauge.
- `store_tables`: verifications, conflicts, imports and quarantine: a put,
  a list and a delete each.
- `store_membership`: the rows of the membership tables, their control
  rows and id counters, and the store id reissue.
- `store_events`: the telemetry rows, the event reads with their window
  memo, and the log's rows.
- `store_fold`: `log verify`: the log's chain and the tables against a
  replay of it, in one pass and one snapshot.
- `store_provenance`: each record's provenance label and the trust reads
  built on it.
- `store_index`: the reads behind search (the FTS candidates, the links,
  the declared scopes) and the document frequency memo.
- `store_open`: the steps of `Store.open` once the file is connected. It
  reads the names this module re-exports, and `log`, through this module
  when it runs, so a patch here reaches the open.
"""

from __future__ import annotations

import contextlib
import json
import logging
import math
import os
import secrets
import shutil
import sqlite3
import threading
import time
import weakref
from array import array
from collections import OrderedDict
from collections.abc import (
    Callable,
    Collection,
    Iterable,
    Iterator,
    Mapping,
    Sequence,
)
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Protocol, TypeVar


from .store_keys import prepare_store_dir
from .erasure import ForgottenIds
from .identity import Actor
from .config import STORE_FILENAME
from .log import (
    REKEY,
    STORE_CREATED,
    HistoryOrigin,
    KeyRing,
    LogRow,
    OriginCheck,
    Segment,
    append_row,
    chain_segments as chain_segments,
    check_origin,
    fingerprint,
    last_rekey_name,
    row_verifies,
)

# `fts_index_text` passes through: bench/integrity/adapters.py reads it here.
from .search import fts_index_text as fts_index_text, tokenizer_fingerprint
from .time_utils import isoformat_utc
from .store_schema import (
    ADDITIVE_SCHEMA,
    CREATED_AFTER_ORPHANS as CREATED_AFTER_ORPHANS,
    DEFAULT_EPISODE_TTL_DAYS,
    FOLDED_TABLES,
    IMPORTED,
    IMPORTED_FROM_V8,
    LOCAL,
    MEMBERSHIP_EVENT_KINDS,
    MEMBERSHIP_MUTATION_KINDS,
    MEMBERSHIP_SCHEMA,
    MEMBERSHIP_STORE_ID,
    MEMBERSHIP_TABLES,
    MUTATION_KINDS,
    PAGE_SIZE as PAGE_SIZE,
    PROPOSALS_INDEX_SCHEMA,
    SESSION_INDEX_SCHEMA,
    PROVENANCE_LABELS,
    SCHEMA,
    SCHEMA_VERSION,
    SYNCED,
    UNACCOUNTED,
    connect_read_only as connect_read_only,
    remove_read_only_copy as remove_read_only_copy,
    _MEMBERSHIP_SPECS as _MEMBERSHIP_SPECS,
    ConcurrentUpdateError,
    EpisodeVolume,
    ForgottenError,
    MemoryNotFoundError,
    MemoryRow,
    NotFoundError,
    NotTombstonedError,
    RecordHome,
    StandingAnswer,
    TombstoneRow,
    TombstonedError,
    TrustRow,
    UnaccountedError,
    UnmigratedV8DirectoryError as UnmigratedV8DirectoryError,
    _add_membership_tables as _add_membership_tables,
    holds_v8_files as holds_v8_files,
    orphan_names as orphan_names,
    orphan_order as orphan_order,
    orphans_beside as orphans_beside,
    refuse_unmigrated_v8 as refuse_unmigrated_v8,
    resolve_keys_dir as resolve_keys_dir,
    store_path,
    version_meta,
)
from .store_admission import (
    StoreRefusedError as StoreRefusedError,
    admit_store as admit_store,
    read_store_meta as read_store_meta,
)
from .store_rows import (
    _MEMORY_COLUMNS as _MEMORY_COLUMNS,
    _UPSERT_MEMORY as _UPSERT_MEMORY,
    _apply_mutation as _apply_mutation,
    _event_from_columns,
    _iso as _iso,
    _load_json,
    _record_columns as _record_columns,
    _scopes_text as _scopes_text,
    _table_rows as _table_rows,
    body_sha256 as body_sha256,
    event_import_payload,
)
from .store_keys import (
    KEY_PRESENT as KEY_PRESENT,
    KeyState as KeyState,
    StoreKeylessError as StoreKeylessError,
    _claim_key_ring,
    key_state as key_state,
    _signing_key,
    _store_id_at as _store_id_at,
    configured_strict_provenance as configured_strict_provenance,
)
from . import restore_lock as _restore_lock
from . import store_records as _records
from .store_records import (
    CORROBORATION_CHECK_SQL as CORROBORATION_CHECK_SQL,
)
from . import store_journal as _journal
from . import store_tables as _tables
from . import store_membership as _membership
from . import store_events as _events
from . import store_fold as _fold
from . import outside_input as _outside
from . import store_provenance as _provenance
from . import store_index as _index
from . import store_returned as _returned
from . import store_digest as _digest
from . import store_forget as _forget
from . import store_ends as _ends
from .store_index import (
    _ADMISSION_INPUTS,
    _DOC_FREQS as _DOC_FREQS,
    _DocFreqInputs,
    _row_mask,
)

log = logging.getLogger("bettermemory.store")


# The mutation kinds that change a record: a memory, a tombstone, an
# episode, a verification, a conflict, an import or a quarantined file. A
# write transaction that commits one counts in `Store.commits`; one that
# commits only telemetry or membership rows does not, since every tool
# call writes those before its own write (the caller's resolution, the
# turn's events) and a retry writes them again to no harm.
RECORD_MUTATION_KINDS = MUTATION_KINDS - MEMBERSHIP_MUTATION_KINDS


# ---------------------------------------------------------------------------
# Connection
# ---------------------------------------------------------------------------


# How long a connection's statements wait for another writer's lock before
# they fail with SQLITE_BUSY, in seconds, by the role the connection plays
# (`Store.set_busy_timeout`). None of the three is measured yet; each is
# the 5.0 s every 9.x connection has opened with. What would set each is
# how long one write transaction holds the lock in use (BEGIN IMMEDIATE to
# COMMIT, logged per transaction with the writer's role): a role's timeout
# belongs above the tail of that distribution, the longest chunk of the
# CLI's long runs (`CHUNK_HOLD_SECONDS`) included, so a waiter never gives
# up on a healthy writer.
#
# The CLI's: every opener that names no other role (`_connect`), the CLI's
# commands and the daemon's own connection.
CLI_BUSY_TIMEOUT_SECONDS = 5.0
# A hook body's, on the daemon's hook workers. A hook's reply is waited for
# under `_daemon_client.HOOK_TIMEOUT_SECONDS` (15 s), so beside the hold
# times what would set it is how many write transactions one hook body
# runs (logged per hook): that count times this has to stay under the
# client's wait.
HOOK_BUSY_TIMEOUT_SECONDS = 5.0
# A tool body's, on the daemon's tool workers and in the stdio server; past
# it the call answers ``store_busy`` (`_handlers.RetryableRefusal`).
TOOL_BUSY_TIMEOUT_SECONDS = 5.0

# How long one chunk of a long write run goes on taking items under the
# write lock before it commits (`Store._in_chunks`), in seconds; the item
# that crosses it and the commit come on top. Measured on this tree
# (scratch run, Apple silicon, WAL with synchronous NORMAL): one
# transaction per `put_memory` cost 0.56 to 0.64 ms an item against 0.10
# to 0.11 ms inside one transaction, about 0.5 ms a commit, so chunks of
# 0.1 s add about half a percent to the run. With synchronous FULL
# (ENG-328; `native/tools/bench_write.py`'s 5,000 puts, a busy machine,
# interleaved with NORMAL): 0.56 to 0.69 ms an item against 0.53 to 0.62,
# under 0.15 ms more a commit; a chunk still adds under one percent, and
# 5,000 puts through `_in_chunks` (six commits) took 0.85 to 0.90 s
# against 0.97 to 1.02 s before, within the noise.
CHUNK_HOLD_SECONDS = 0.1
# How long a long write run sleeps between two chunks with the write lock
# free (`Store._yield_between_chunks`), in seconds. SQLite's lock is not
# queued: a writer that finds it held sleeps in its busy handler and tries
# again, up to 100 ms apart once it has waited a third of a second, and it
# takes the lock only when a try lands between a chunk's COMMIT and the
# next chunk's BEGIN IMMEDIATE. Without a gap of its own that window is
# only what happens between two chunks (the head checkpoint's write).
# Measured on this tree (scratch run, Apple silicon): a prune of 90,000
# tombstones with two processes writing beside it, twice at each yield.
# With no yield the writers' worst waits were 0.60 to 1.16 s (p99 up to
# 0.83 s) and the prune took 11.1 to 11.9 s. At 0.05 s the worst wait was
# 0.15 to 0.17 s, a thirtieth of the 5 s busy timeout, and the prune took
# 13.0 to 16.0 s while the writers landed about twice as many writes. At
# 0.025 s the worst wait was 0.30 s; at 0.1 s it was 0.17 s, no better,
# and the prune took 17.2 to 20.3 s. No write failed in any run.
CHUNK_YIELD_SECONDS = 0.05


# What a write the store could not take is answered with at the tool
# boundary (`retryable_code`): the code a client branches on.
STORE_BUSY = "store_busy"
STORE_FULL = "store_full"

# The SQLite primary result codes that mean the store, not the call, was in
# the way: another connection held the lock past the busy timeout
# (SQLITE_BUSY) or a table lock (SQLITE_LOCKED), or the disk or the
# database is full (SQLITE_FULL). The call's transaction was rolled back,
# and the same call can succeed once the lock or the space is free.
_RETRYABLE_CODES: dict[int, str] = {
    sqlite3.SQLITE_BUSY: STORE_BUSY,
    sqlite3.SQLITE_LOCKED: STORE_BUSY,
    sqlite3.SQLITE_FULL: STORE_FULL,
}

#: How long an owner's open waits for another owner that is creating the
#: store (`Store.open_or_create`), and how often it looks again.
CREATE_WAIT_SECONDS = 10.0
_CREATE_POLL_SECONDS = 0.05
#: How often a switch to WAL another writer keeps out is tried (`_switch_to_wal`).
_WAL_POLL_SECONDS = 0.05

_T = TypeVar("_T")


class _CreatedElsewhere(Exception):
    """Another owner created the store while this one waited to
    (`Store._create_alone`)."""


class _NotReplaced(Exception):
    """A half-made store stays, where no lock keeps its maker out."""


# Whether a connection found inside a transaction nothing owned has been
# logged in this process (`note_residue`): the first is, later ones are
# not, so a store that keeps failing its rollbacks does not flood the log.
_residue_logged = False
_residue_lock = threading.Lock()


def note_residue(connection: str, then: str) -> None:
    """Log, once per process, that `connection` was found inside a
    transaction no call owned (one a failed rollback left open, holding
    the write lock against every other writer) and what was done about it
    (`then`). The store's own recovery (`Store._transaction`) and the
    daemon's worker reconnect (`daemon._Workers`) say it in these words."""
    global _residue_logged
    with _residue_lock:
        if _residue_logged:
            return
        _residue_logged = True
    log.warning("%s was left inside a transaction; %s", connection, then)


def error_code_name(exc: BaseException) -> str:
    """The SQLite result code an error carries, by name (``SQLITE_BUSY``),
    for a log line; the error's class name when it carries none."""
    name = getattr(exc, "sqlite_errorname", None)
    return name if isinstance(name, str) and name else type(exc).__name__


def retryable_code(exc: BaseException) -> str | None:
    """`STORE_BUSY` or `STORE_FULL` when `exc` is SQLite saying the store
    was busy, locked or full, read from its result code (an extended code
    reads as its primary one); None for every other error."""
    if not isinstance(exc, sqlite3.OperationalError):
        return None
    code = getattr(exc, "sqlite_errorcode", None)
    if not isinstance(code, int):
        return None
    return _RETRYABLE_CODES.get(code & 0xFF)


def _switch_to_wal(conn: sqlite3.Connection) -> str:
    """Put the file in WAL mode and return the mode it is in. A file still in
    another mode (one copied in by hand) is switched here, and SQLite refuses
    that at once, its busy timeout not used, while another connection writes:
    the switch is tried again for as long as any other statement waits."""
    deadline = time.monotonic() + CLI_BUSY_TIMEOUT_SECONDS
    while True:
        try:
            return str(conn.execute("PRAGMA journal_mode = WAL").fetchone()[0])
        except sqlite3.OperationalError as exc:
            if retryable_code(exc) != STORE_BUSY or time.monotonic() >= deadline:
                raise
        time.sleep(_WAL_POLL_SECONDS)


def _connect(path: Path) -> sqlite3.Connection:
    """The one way a store file is opened for writing: admitted first
    (`store_schema.admit_store`, which refuses a file whose schema this
    build did not write before anything is written to it), then the page
    size for a new file, WAL, synchronous FULL (EXTRA where the file cannot
    be in WAL mode), the CLI's busy timeout (a
    connection opened for another role sets its own,
    `Store.set_busy_timeout`), foreign keys on, autocommit off so every
    write is an explicit transaction, and owner-only modes on the file and
    its WAL siblings. Admitted by the restore lock before all of it, and
    checked by it again once the connection has read the store
    (`restore_lock.admit`, ``confirm``)."""
    held = _restore_lock.admit(path)
    try:
        conn = sqlite3.connect(
            str(path), timeout=CLI_BUSY_TIMEOUT_SECONDS, isolation_level=None
        )
        try:
            admit_store(conn, path)
            # A no-op on an existing store: the page size is fixed once the
            # file holds a table, and WAL mode fixes it for good.
            conn.execute(f"PRAGMA page_size = {PAGE_SIZE}")
            conn.execute("PRAGMA foreign_keys = ON")
            mode = _switch_to_wal(conn)
            conn.execute("PRAGMA schema_version").fetchone()
            # FULL, not NORMAL: in WAL mode NORMAL does not sync the WAL at
            # a COMMIT, while the head checkpoint written after each commit
            # is synced; a power loss could then leave the head naming a
            # row the log lost, read as a deleted tail (ENG-328). Where the
            # file system has no WAL the store stays on a rollback journal,
            # which needs EXTRA for the same: FULL does not sync the
            # directory the journal is deleted from, so a power loss could
            # bring the journal, and with it the state before, back.
            conn.execute(f"PRAGMA synchronous = {'FULL' if mode == 'wal' else 'EXTRA'}")
            # What a delete or a shorter update frees is overwritten, so a
            # forgotten memory's words do not wait in a free page for the
            # next write to need it (`store_forget`).
            conn.execute("PRAGMA secure_delete = ON")
            conn.row_factory = sqlite3.Row
            for sibling in (
                path,
                path.with_suffix(path.suffix + "-wal"),
                path.with_suffix(path.suffix + "-shm"),
            ):
                if sibling.exists():
                    with contextlib.suppress(OSError):
                        os.chmod(sibling, 0o600)
            if held is not None:
                held.confirm()
        except Exception:
            conn.close()
            raise
        return conn
    finally:
        if held is not None:
            held.close()


# ---------------------------------------------------------------------------
# The store
# ---------------------------------------------------------------------------


class Store:
    """One store, one file, one connection. ``Store(directory)`` opens the
    store in the directory, creating it on first use, which is what every
    runtime entry point wants; ``create``, ``open`` and ``open_or_create``
    are the explicit forms, and each takes the directory or the file
    itself."""

    _version_readback: bool = False
    _path: Path
    _conn: sqlite3.Connection
    _keyring: KeyRing
    _key: bytes | None
    # A reader's key for checking, never for signing: the key ring's
    # current key, bound by a read-only open whose meta names another key
    # when the key ring holds the store's origin anchor or that key signs
    # a segment of the log (`open`), or by an owner's open refused because
    # the key ring belongs to another store file (`_bound_elsewhere`).
    # None otherwise; `_key` is the one key a mutation signs with.
    _read_key: bytes | None
    # What keeps the key ring from this file (`KeyState.withheld`): the
    # store file it is bound to, or its binding file when the ring is bound
    # to none and this file lacks its history. Writes nothing; None else.
    _bound_elsewhere: Path | None
    # The key's state as this connection's open read it (`key_state`),
    # present once it holds a key to sign with; None only inside `_adopt`.
    _key_state: KeyState | None
    # Opened by `open(..., read_only=True)`, and the private copy's
    # directory it reads from (`connect_read_only`), removed by `close`
    # or, left open, when the store is collected or at exit (`_keep_copy`).
    # `_reader`: a read-only open's hold on the restore lock, given back
    # as it closes (`restore_lock.reading`); None for any other.
    _read_only: bool
    _scratch: Path | None
    _reader: _restore_lock.Closeable | None
    _store_id: str
    _last_appended: LogRow | None
    # The first row the open transaction appended (`committed_seq`).
    _tx_first_seq: int | None
    # How many `_transaction` entries are open on this connection: 0 when
    # none, 1 for the owner of the write transaction, more for the calls
    # nested in it. The one record of who owns the transaction.
    _tx_depth: int
    # Whether the write transaction open on this connection has changed a
    # record (`RECORD_MUTATION_KINDS`); a nested write that fails puts it
    # back to what it was (`_joined`).
    _tx_records: bool
    # The records the open write transaction may have brought back into
    # force, or removed with a ``returned`` mark, each with the record
    # whose change did it: read again and marked once, at the commit
    # (`store_returned`, ENG-200). A nested write that fails puts it back.
    _tx_returns: dict[str, tuple[str, str | None]]
    # How many write transactions this connection has committed that
    # changed a record. The tool boundary reads it before and after a call
    # (`_handlers._kept_or_retryable`): a store error after the count moved
    # is one the call met after its write was kept.
    commits: int
    # How many write transactions, and nested parts of one, this connection
    # has taken back. A reader that keeps rows it read inside one compares it
    # (`membership.Membership._all_projects`).
    taken_back: int
    # The seq up to which `store_ends` read the log on this connection, and
    # the ids it found.
    _dated: tuple[int, set[str]]
    # The busy timeout this connection was opened or last set with, in
    # seconds (`set_busy_timeout`): kept beside the connection so `reopen`,
    # which runs on another thread, reads it without touching a connection
    # SQLite binds to the thread that opened it.
    _busy_timeout: float
    _unaccounted_memory_ids: set[str]
    # (id, log_mac) pairs whose pointer into the log verified; a row gets
    # a new MAC on every mutation, so a stale entry never matches.
    _pointer_cache: dict[tuple[str, str], bool]
    # The hash of the record row each such log row puts, None for one this
    # build can't tell (`store_provenance._row_stands`).
    _logged_rows: dict[tuple[str, str], int | None]
    # The chain's segments (`log.chain_segments`), each with its key when
    # this machine holds it and whether it is foreign: read off the rekey
    # rows once per connection, on the first pointer that needs it.
    _segments: list[Segment] | None
    # A seq up to which no rekey row lies outside `_segments`.
    _segments_end: int
    # What this store has forgotten, for the events this connection writes.
    _forgotten_ids: ForgottenIds
    # The check of the origin anchor the segment map was read under
    # (`log.chain_trust`); None while `_segments` is.
    _origin: OriginCheck | None
    # `[security] strict_provenance` for this connection: None until the
    # first row in a segment whose key is not held needs it, then read
    # once through `load_config` (`strict_provenance`). An opener that
    # passes it explicitly sets it here and nothing is read.
    _strict_provenance: bool | None

    def __init__(
        self,
        path: Path | str,
        *,
        keys_dir: Path | str | None = None,
        strict_provenance: bool | None = None,
    ) -> None:
        opened = self.open_or_create(
            path, keys_dir=keys_dir, strict_provenance=strict_provenance
        )
        self._adopt(
            opened._path,
            opened._conn,
            opened._keyring,
            opened._key,
            opened._store_id,
            strict_provenance=opened._strict_provenance,
        )
        self._read_key = opened._read_key
        self._bound_elsewhere = opened._bound_elsewhere
        self._key_state = opened._key_state

    def _adopt(
        self,
        path: Path,
        conn: sqlite3.Connection,
        keyring: KeyRing,
        key: bytes | None,
        store_id: str,
        *,
        strict_provenance: bool | None = None,
    ) -> None:
        self._path = path
        self._conn = conn
        self._keyring = keyring
        self._key = key
        self._read_key = None
        self._bound_elsewhere = None
        self._key_state = None
        self._read_only = False
        self._scratch = None
        self._reader = None
        self._store_id = store_id
        self._last_appended = None
        self._tx_first_seq = None
        self._tx_depth = 0
        self._tx_records = False
        self._tx_returns = {}
        self.commits = 0
        self.taken_back = 0
        self._dated = (0, set())
        # What `_connect` opened every connection with.
        self._busy_timeout = CLI_BUSY_TIMEOUT_SECONDS
        self._unaccounted_memory_ids = set()
        self._pointer_cache = {}
        self._logged_rows = {}
        self._segments = None
        self._segments_end = 0
        self._forgotten_ids = ForgottenIds()
        self._origin = None
        self._strict_provenance = strict_provenance

    @classmethod
    def _bind(
        cls,
        path: Path,
        conn: sqlite3.Connection,
        keyring: KeyRing,
        key: bytes | None,
        store_id: str,
        *,
        strict_provenance: bool | None = None,
    ) -> Store:
        self = cls.__new__(cls)
        self._adopt(
            path, conn, keyring, key, store_id, strict_provenance=strict_provenance
        )
        if key is not None:
            self._key_state = KeyState(
                KEY_PRESENT, keyring, path, fingerprint(key), key=key
            )
        return self

    @classmethod
    def create(
        cls,
        path: Path | str,
        *,
        keys_dir: Path | str | None = None,
        strict_provenance: bool | None = None,
        named: Path | None = None,
    ) -> Store:
        """A new store at ``path`` with a fresh key. Refuses an existing file.
        Its ``store_created`` row, seq 1, is where this machine's history
        of it begins, and the origin anchor names it; the key ring is bound
        to this file (`log.KeyRing.bind_store`). ``strict_provenance`` is
        `open`'s. ``named`` is the store file this one will become, for one
        made elsewhere first (`migrate_v8_staging`): the saved orphans it
        records are the ones beside that."""
        path = store_path(path)
        if path.exists():
            raise FileExistsError(f"a store already exists at {path}")
        prepare_store_dir(path, keys_dir)
        orphans = orphans_beside(named or path)
        conn = _connect(path)
        try:
            conn.executescript(SCHEMA)
            conn.executescript(MEMBERSHIP_SCHEMA)
            conn.executescript(ADDITIVE_SCHEMA)
            conn.executescript(PROPOSALS_INDEX_SCHEMA)
            conn.executescript(SESSION_INDEX_SCHEMA)
            store_id = secrets.token_hex(16)
            keyring = KeyRing(
                Path(keys_dir) if keys_dir is not None else resolve_keys_dir(),
                store_id,
            )
            key = keyring.create_key()
            from . import __version__

            created = isoformat_utc(datetime.now(timezone.utc))
            meta = {
                "store_id": store_id,
                "schema_version": str(SCHEMA_VERSION),
                **version_meta(),
                "tokenizer_fingerprint": tokenizer_fingerprint(),
                "engine_version": __version__,
                "key_fingerprint": fingerprint(key),
                "created": created,
                MEMBERSHIP_STORE_ID: secrets.token_hex(16),
            }
            if orphans:
                meta[CREATED_AFTER_ORPHANS] = json.dumps([p.name for p in orphans])
            store = cls._bind(
                path, conn, keyring, key, store_id, strict_provenance=strict_provenance
            )
            with store._transaction() as tx:
                tx.executemany(
                    "INSERT INTO meta(key, value) VALUES (?, ?)", list(meta.items())
                )
                first = store._append(
                    tx,
                    STORE_CREATED,
                    {
                        "store_id": store_id,
                        "schema_version": SCHEMA_VERSION,
                        "tokenizer_fingerprint": meta["tokenizer_fingerprint"],
                        "engine_version": __version__,
                        "created": created,
                    },
                    session=None,
                )
            store._record_origin(first, key)
            # The new store's id is fresh, so the key ring was bound to no
            # file: this one is the file it belongs to.
            _claim_key_ring(keyring, path, store_id)
            with contextlib.suppress(OSError):
                os.chmod(path, 0o600)
            # A new store is born with its digest, empty, so every later
            # call only applies the rows it is behind by.
            store.digest_mark()
            return store
        except Exception:
            conn.close()
            raise

    @classmethod
    @_digest.keeps_digest
    @_index.reconciles_tokenizer
    def open(
        cls,
        path: Path | str,
        *,
        keys_dir: Path | str | None = None,
        allow_rekey: bool = False,
        strict_provenance: bool | None = None,
        read_only: bool = False,
    ) -> Store:
        """An existing store. Without ``allow_rekey`` (the default) a store
        whose key under the key directory is missing or foreign opens for
        reading and refuses to mutate, naming the directory; with it the
        key is replaced and a ``rekey`` row appended, which splits the
        chain. The owner's own openers pass it (`open_or_create`, which
        the hooks, the daemon and the CLI open through, and the
        migrations); a reader, a copy on another machine or a daemon
        under the wrong key directory never rekeys by accident.

        Meta's ``key_fingerprint`` is not authenticated: anyone with the
        file can change it. So the owner's opener does not take a
        mismatch at its word. When the key under the key directory signs
        a segment of this log (`_signs_a_segment`), the store is this
        machine's own with rows in it that it did not sign: the key stays
        current, meta is set back to it, and a ``rekey`` row closes the
        chain's last segment when that segment is not the key's
        (`_reclaim`). Only a key that signs none of the log is retired
        and replaced, as for a store copied here without its key. With
        the key in place, the owner's opener still closes a last segment
        a ``rekey`` row it did not write named (`_close_foreign_tail`),
        so its own rows after that segment verify. Neither repair can
        fail the open: a store that cannot be written logs why and opens.

        The owner's opener also keeps the origin anchor (the module
        docstring): the ``rekey`` row it writes for a store copied here is
        where this machine's history of it begins (`_take_over_origin`),
        and on any other writing open a store with no anchor gets one
        (`_settle_origin`). Nothing moves an anchor that exists, a lost key
        included. A reader never writes one.

        Before any of that, the owner's opener claims the key ring for this
        file (`_claim_key_ring`): the ring is found by the store id the
        file carries, so a second file with the same id (a copy in another
        directory, or one made to borrow a known id) would otherwise retire
        the first one's key, or sign with it, and move its head. When the
        ring is bound to another file that still holds this store id (or
        that cannot be read to tell), this open writes nothing and opens as
        a reader does, refusing writes even when its key matches, with a
        warning naming both files. A reader never binds the ring; a reader
        whose key matches reads the binding, and on such a second file
        opens the same way, since a reader with the key can write.

        A key file that is there and cannot be read fails the owner's open
        (`log.KeyUnreadableError`) instead of being replaced; a reader
        opens without it. Which of these the key is, the open reads once
        through `store_keys.key_state` and keeps (`key_state`), in the
        words doctor and posture say it in, and a write it refuses says.

        ``strict_provenance`` is ``[security] strict_provenance`` for this
        connection; None (the default) reads it from the config the first
        time a row needs it (`strict_provenance`).

        ``read_only`` (the read-only commands: `log verify`, `log export`,
        `log anchor`, `stats`, `memory history`, `doctor`, `security scan`)
        opens a reader that writes nothing to the file or beside it
        (`store_schema.connect_read_only`): no WAL switch, no chmod, no
        additive schema step (a reader finds a missing table empty), no
        ``-wal`` or ``-shm`` left behind, and every write fails in
        SQLite. It never rekeys, so it takes no ``allow_rekey``. It holds
        every restore of the store off until it closes
        (`restore_lock.reading`), and is refused while one runs:
        `restore_lock.RestoreRunningError`."""
        from .store_open import _open_connected

        if read_only and allow_rekey:
            raise ValueError("a read-only open never rekeys")
        path = store_path(path)
        if not path.is_file():
            raise FileNotFoundError(f"no store at {path}")
        scratch: Path | None = None
        reader = _restore_lock.reading(path) if read_only else None
        try:
            if read_only:
                conn, scratch = connect_read_only(
                    path, timeout=CLI_BUSY_TIMEOUT_SECONDS
                )
            else:
                conn = _connect(path)
        except BaseException:
            if reader is not None:
                reader.close()
            raise
        try:
            return _open_connected(
                cls,
                path,
                conn,
                scratch,
                keys_dir=keys_dir,
                allow_rekey=allow_rekey,
                strict_provenance=strict_provenance,
                read_only=read_only,
                hold=reader,
            )
        except Exception:
            conn.close()
            if scratch is not None:
                shutil.rmtree(scratch, ignore_errors=True)
            if reader is not None:
                reader.close()
            raise

    @classmethod
    def open_or_create(
        cls,
        path: Path | str,
        *,
        keys_dir: Path | str | None = None,
        strict_provenance: bool | None = None,
    ) -> Store:
        """Open the store at `path`, or create one. Refuses to create one
        in a directory that holds an un-migrated bettermemory 8 store: a
        server pointed at such a directory would otherwise serve an empty
        store and say nothing, and `bettermemory migrate v8` is the
        answer. A store file there that a stopped import left, half made or
        empty, is refused the same way (`store_unfinished`). A half-made file
        anywhere else is what a first start left that ran out of room or was
        stopped: it holds nothing, so a new store takes its place once it has
        lain still. `create` itself is unchanged. ``strict_provenance`` is
        `open`'s."""
        from .store_unfinished import half_made

        path = store_path(path)
        # Two owners of a fresh directory (a daemon still starting and the
        # shim's in-process fallback, two hooks) race here. The store is
        # created in place, so an opener that finds the file before its
        # meta rows commit would refuse it as carrying no store id
        # (ENG-352). Its creator holds the restore lock exclusively, which
        # every writing open takes shared (`restore_lock.admit`): an opener
        # waits for a create under way and opens what it made. The lock
        # leaves no file beside the store, save on Windows, where an empty
        # one may stay that an opener still waited on
        # (`RestoreLock.release`).
        deadline = time.monotonic() + CREATE_WAIT_SECONDS
        final = False
        while True:
            try:
                if path.is_file():
                    try:
                        return cls._open_imported(
                            path, keys_dir=keys_dir, strict_provenance=strict_provenance
                        )
                    except (ValueError, sqlite3.DatabaseError):
                        # Until the deadline: another opener's look at the
                        # file, or one that makes it, is over by then. A file
                        # that is whole now may have been finished since.
                        if final or time.monotonic() >= deadline:
                            raise
                        if not half_made(path):
                            final = True
                            continue
                refuse_unmigrated_v8(path)
                return cls._create_alone(
                    path, keys_dir=keys_dir, strict_provenance=strict_provenance
                )
            except _NotReplaced:
                final = True
            except _CreatedElsewhere:
                pass
            except _restore_lock.RestoreLockedError as exc:
                # A creator writes no marker; a restore does.
                if (
                    not exc.running
                    or exc.marker is not None
                    or time.monotonic() >= deadline
                ):
                    raise
            time.sleep(_CREATE_POLL_SECONDS)

    @classmethod
    def _open_imported(
        cls,
        path: Path,
        *,
        keys_dir: Path | str | None,
        strict_provenance: bool | None,
    ) -> Store:
        """`open` for `open_or_create`, as the owner's process: a store this
        machine writes to whose key moved is its owner's to rekey. Raises
        `UnmigratedV8DirectoryError` for a file a stopped 8.x import left."""
        from . import store_unfinished

        try:
            store = cls.open(
                path,
                keys_dir=keys_dir,
                allow_rekey=True,
                strict_provenance=strict_provenance,
            )
        except (ValueError, sqlite3.DatabaseError) as exc:
            store_unfinished.refuse_half_made(path, exc)
        try:
            store_unfinished.refuse_unfinished(store)
        except BaseException:
            store.close()
            raise
        return store

    @classmethod
    def _create_alone(
        cls,
        path: Path,
        *,
        keys_dir: Path | str | None,
        strict_provenance: bool | None,
    ) -> Store:
        """`create` for `open_or_create`, holding the restore lock of the new
        store's directory exclusively from before the file is made until its
        meta, key and first row are written. Raises `_CreatedElsewhere` when
        the file is there once the lock is held (another owner made it), and
        `restore_lock.RestoreLockedError` when the lock is held elsewhere or
        a restore that did not finish left its marker. A directory where the
        lock cannot be opened gets no lock, and `create` meets the reason
        itself. A half-made store there is set aside first, only under a lock
        that keeps others out (`store_unfinished.set_half_made_aside`); raises
        `_NotReplaced` where there is none."""
        from . import store_unfinished

        if not path.exists():
            prepare_store_dir(path, keys_dir)
        held = None
        with contextlib.suppress(OSError):
            held = _restore_lock.acquire(path, wait=_restore_lock.OPEN_WAIT_SECONDS)
            if held is None or held.previous is not None:
                if held is not None:
                    held.release(clear=False)
                raise _restore_lock.RestoreLockedError(
                    path,
                    _restore_lock.lock_path(path),
                    _restore_lock.read_marker(path),
                    running=held is None,
                )
        try:
            if path.is_file():
                # Under the lock no other owner is making it: what is there
                # is whole by now, or was left half made.
                if held is None or not held.shuts_out_older_builds:
                    raise _NotReplaced
                if not store_unfinished.set_half_made_aside(
                    path,
                    resolve_keys_dir() if keys_dir is None else Path(keys_dir),
                ):
                    raise _CreatedElsewhere
            return cls.create(
                path, keys_dir=keys_dir, strict_provenance=strict_provenance
            )
        finally:
            if held is not None:
                held.release(clear=True)

    def _close_foreign_tail(self) -> None:
        """Close the chain's last segment when a ``rekey`` row this key did
        not write named it: the owner's opener, with meta and the key in
        agreement. Rows this store appends after a forged ``rekey`` row
        would otherwise sit in the segment that row opened, under a key
        nobody here holds, where `log verify` never checks them and only
        the reads' fallback to this machine's own key verifies them
        (`_pointer_verified`). One indexed lookup when there is nothing to
        close; the write lock only when there is."""
        assert self._key is not None
        own = fingerprint(self._key)
        try:
            named = last_rekey_name(self._conn)
        except (sqlite3.Error, TypeError, ValueError) as exc:
            # A row a text of which is not UTF-8, or whose seq is no number.
            log.warning(
                "store %s: the log's last rekey row could not be read (%s); the "
                "store opens, and `bettermemory log verify` reports the row",
                self._path,
                exc,
            )
            return
        if named is None or named == own:
            return
        row: LogRow | None = None
        try:
            with self._transaction() as tx:
                # Another opener may have closed it while this one waited
                # for the lock.
                named = last_rekey_name(tx)
                if named is not None and named != own:
                    row = self._append(
                        tx,
                        REKEY,
                        {"old_fingerprint": named, "new_fingerprint": own},
                        session=None,
                    )
        except (sqlite3.Error, OSError) as exc:
            log.warning(
                "store %s: the log's last segment is under key %s, not this "
                "store's key %s, and it could not be closed (%s); rows written "
                "here will not verify until it is",
                self._path,
                (named or "")[:16],
                own[:16],
                exc,
            )
            return
        if row is None or named is None:
            return
        self._forget_segments()
        log.warning(
            "store %s: the log's last segment, opened by a rekey row this host "
            "did not write, is under key %s; its rows read unaccounted and a "
            "rekey row at seq %d returns the chain to this store's key %s. "
            "`bettermemory log verify` reports the segment",
            self._path,
            named[:16],
            row.seq,
            own[:16],
        )

    def _reclaim(self, segments: Sequence[Segment], *, meta_fingerprint: str) -> None:
        """Keep this machine's key for a store whose meta names another key
        although that key signs a segment of the log (`open`): set meta back
        to the key and, when the chain's last segment is not the key's,
        append the ``rekey`` row that returns the chain to it, naming that
        segment's key as the log gives it, never meta's. The foreign
        segments stay in the log, where every read labels their rows
        ``unaccounted`` and `log verify` reports them."""
        assert self._key is not None
        own = fingerprint(self._key)
        tail = segments[-1].key_fingerprint if segments else own
        foreign = ", ".join(
            f"seq {segment.first_seq} under key {segment.key_fingerprint[:16]}"
            for segment in segments
            if segment.foreign
        )
        appended: LogRow | None = None
        try:
            with self._transaction() as tx:
                tx.execute(
                    "UPDATE meta SET value = ? WHERE key = 'key_fingerprint'", (own,)
                )
                # The last rekey row names the tail when there is one: read
                # under the lock, so a rekey row another opener appended
                # while this one waited (closing the same segment) counts.
                named = last_rekey_name(tx)
                if named is not None:
                    tail = named
                if tail != own:
                    appended = self._append(
                        tx,
                        REKEY,
                        {"old_fingerprint": tail, "new_fingerprint": own},
                        session=None,
                    )
        except (sqlite3.Error, OSError) as exc:
            log.warning(
                "store %s: meta names key %s but this host's key %s signs the "
                "log; the store opens with that key, and meta could not be "
                "set back (%s)",
                self._path,
                meta_fingerprint[:16],
                own[:16],
                exc,
            )
            return
        self._forget_segments()
        closing = (
            "meta is set back to it"
            if appended is None
            else f"a rekey row at seq {appended.seq} returns the chain to it"
        )
        log.warning(
            "store %s: meta named key %s, but this host's key %s signs the log, "
            "so it stays the store's key and no new key is written; %s. Rows no "
            "key on this host signed, after rows it did: %s. They read "
            "unaccounted, and `bettermemory log verify` reports them",
            self._path,
            meta_fingerprint[:16],
            own[:16],
            closing,
            foreign or "none",
        )

    def _forget_segments(self) -> None:
        """Drop this connection's segment map and the anchor check it was
        read under, so the next pointer check reads both again: after a
        repair appended a ``rekey`` row, or an anchor was written."""
        self._segments = None
        self._segments_end = 0
        self._origin = None

    def _record_origin(self, row: LogRow, key: bytes) -> None:
        """Anchor this machine's history of the store at ``row``, signed
        by ``key``, unless an anchor is already there
        (`log.KeyRing.write_origin`). A key ring that cannot be written
        logs why, as the head does: the store opens, and a later writing
        open anchors it (`_settle_origin`)."""
        try:
            written = self._keyring.write_origin(
                seq=row.seq, mac=row.mac, key_fingerprint=fingerprint(key)
            )
        except OSError as exc:
            log.warning("origin anchor for %s not written: %s", self._path, exc)
            return
        if written:
            self._forget_segments()

    def _settle_origin(self) -> None:
        """The owner's opener, on a store with no origin anchor: a store
        from before the anchor existed, or one only read here so far. The
        anchor goes on the first row of the earliest segment whose key this
        machine holds, current or retired, and only when that row verifies
        under the key its segment is held by; with no such segment nothing
        is written. Trust on first use: whatever was done to the file
        before this open is taken as it stands, so a history rewritten
        before it is not caught by the anchor (the rule without one still
        is). On a store whose anchor names no key (written before anchors
        named one) it names the key instead (`_name_origin_key`). Costs one
        file read on a store whose anchor names its key, and never fails
        the open."""
        assert self._key is not None
        existing = self._keyring.read_origin()
        if existing is not None:
            if existing.key_fingerprint is None:
                self._name_origin_key(existing)
            return
        try:
            segments = chain_segments(
                self._conn,
                keyring=self._keyring,
                current_fingerprint=fingerprint(self._key),
                current_key=self._key,
            )
            held = next((segment for segment in segments if segment.held), None)
            if held is None or held.key is None or held.first_row is None:
                return
            verifies = row_verifies(held.key, held.first_row)
        except (sqlite3.Error, ValueError, TypeError) as exc:
            # A row an editor left unreadable (a seq that is not a number;
            # a MAC that is not ASCII reads as one that does not verify,
            # below): no anchor, and the open goes on.
            log.warning(
                "origin anchor for %s not written: the log could not be read (%s)",
                self._path,
                exc,
            )
            return
        if not verifies:
            log.warning(
                "store %s: the first row of the earliest segment this host holds "
                "(seq %d) does not verify under its key; no origin anchor is "
                "written. `bettermemory log verify` reports the row",
                self._path,
                held.first_seq,
            )
            return
        self._record_origin(held.first_row, held.key)

    def _name_origin_key(self, origin: HistoryOrigin) -> None:
        """Name the key that signed the anchored row, on an anchor written
        before anchors named their key, when a key this machine holds still
        verifies the row (the anchor holds): from then on a row rewritten
        under its own MAC reads as the mismatch it is, and one whose key is
        later lost reads ``unverifiable`` rather than as tampering
        (`log.check_origin`). The anchor itself does not move. An anchor
        that does not hold stays as it is and keeps reading as before.
        Never fails the open."""
        try:
            check = check_origin(
                self._conn, keyring=self._keyring, current_key=self._key
            )
        except (sqlite3.Error, ValueError, TypeError, OverflowError) as exc:
            log.warning(
                "store %s: the origin anchor's key not named: the log could not "
                "be read (%s)",
                self._path,
                exc,
            )
            return
        if not check.holds or check.signer is None:
            return
        try:
            self._keyring.name_origin_key(origin, check.signer)
        except OSError as exc:
            log.warning(
                "store %s: the origin anchor's key not named: %s", self._path, exc
            )

    def _take_over_origin(self, row: LogRow) -> None:
        """The owner's opener wrote a new key and the ``rekey`` row ``row``
        for a store whose key it did not hold: where this machine's history
        of the store begins, when no anchor names an earlier row.

        An anchor that exists stays where it is, always. When this machine
        lost the key that signed the anchored row (the key file is gone),
        no key here verifies that row any more; the anchor then reads
        ``unverifiable`` (`log.check_origin`), the store's reads fall back
        to the rule without an anchor, and putting the key file back makes
        it hold again. Moving it to ``row`` instead would accept, for good,
        whatever an editor did to the anchored row before the key went. An
        anchor that names no key is given one when a held key, the one just
        retired among them, still verifies its row (`_settle_origin`)."""
        if self._keyring.read_origin() is None:
            assert self._key is not None
            self._record_origin(row, self._key)
            return
        self._settle_origin()

    def _keep_copy(
        self,
        read_only: bool,
        scratch: Path | None,
        reader: _restore_lock.Closeable | None = None,
    ) -> None:
        # A full copy of the store, and a hold on the restore lock, must not
        # outlive a store never closed.
        self._read_only, self._scratch, self._reader = read_only, scratch, reader
        if scratch is not None:
            weakref.finalize(self, remove_read_only_copy, self._conn, scratch)
        if reader is not None:
            weakref.finalize(self, reader.close)

    def close(self) -> None:
        self._conn.close()
        if self._scratch is not None:
            shutil.rmtree(self._scratch, ignore_errors=True)
            self._scratch = None
        if self._reader is not None:
            self._reader.close()
            self._reader = None

    @property
    def busy_timeout(self) -> float:
        """How long this connection's statements wait for another writer's
        lock, in seconds: the value it was opened or last set with
        (`set_busy_timeout`), read from any thread."""
        return self._busy_timeout

    def set_busy_timeout(self, seconds: float) -> None:
        """Set how long this connection's statements wait for another
        writer's lock before they fail with SQLITE_BUSY: its role's value,
        set by whoever opened it for that role (the daemon's workers)."""
        if not math.isfinite(seconds) or seconds < 0:
            raise ValueError(
                f"a busy timeout is a finite number of seconds, got {seconds!r}"
            )
        self._conn.execute(f"PRAGMA busy_timeout = {int(seconds * 1000)}")
        self._busy_timeout = seconds

    def __enter__(self) -> Store:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()

    # -- identity -----------------------------------------------------------

    @property
    def path(self) -> Path:
        return self._path

    @property
    def conn(self) -> sqlite3.Connection:
        return self._conn

    @property
    def keyring(self) -> KeyRing:
        return self._keyring

    @property
    def keys_dir(self) -> Path:
        return self._keyring.keys_dir

    @property
    def store_id(self) -> str:
        return self._store_id

    @property
    def key_fingerprint(self) -> str:
        return self.meta()["key_fingerprint"]

    @property
    def has_key(self) -> bool:
        return self._key is not None

    @property
    def key_state(self) -> KeyState:
        """The state of this file's key (`store_keys.key_state`), as this
        connection's open read it, or present once it holds a key to sign
        with (an owner's open that rekeyed or reclaimed the store). Doctor
        renders it; posture reads the same function."""
        assert self._key_state is not None
        return self._key_state

    @property
    def can_verify(self) -> bool:
        """Whether this connection checks pointers into the log: it holds
        the key it writes with, or, opened for reading with meta naming a
        key this machine does not hold, this machine has a history of the
        store (an origin anchor, or a segment its current key signs; see
        `open`). ``has_key`` is the narrower question, whether it may
        write."""
        return self._verify_key is not None

    @property
    def _verify_key(self) -> bytes | None:
        """The key reads check this machine's own rows under: the one a
        mutation signs with, else a reader's (`_read_key`)."""
        return self._key if self._key is not None else self._read_key

    @property
    def strict_provenance(self) -> bool:
        """``[security] strict_provenance`` for this connection: as the
        opener passed it, or read once through the config the first time a
        row in a segment whose key is not held is labelled. A store under
        one key throughout never reads it."""
        strict = self._strict_provenance
        if strict is None:
            strict = self._strict_provenance = configured_strict_provenance()
        return strict

    def meta(self) -> dict[str, str]:
        return {
            str(r["key"]): str(r["value"])
            for r in self._conn.execute("SELECT key, value FROM meta ORDER BY key")
        }

    def store_orphans(self) -> list[Path]:
        """The saved orphans this store was created after that are still
        beside it, oldest first; empty for a store that existed before,
        including one copied back from an orphan, which carries no such
        names."""
        row = self._conn.execute(
            "SELECT value FROM meta WHERE key = ?", (CREATED_AFTER_ORPHANS,)
        ).fetchone()
        if row is None:
            return []
        directory = self._path.parent
        return sorted(
            (
                directory / name
                for name in orphan_names(str(row[0]))
                if (directory / name).is_file()
            ),
            key=orphan_order,
        )

    # -- transactions -------------------------------------------------------

    @contextlib.contextmanager
    def _transaction(self) -> Iterator[sqlite3.Connection]:
        """One public call's reads and writes as one unit, on this store's
        connection.

        The outermost entry owns the write transaction: it takes the write
        lock (``BEGIN IMMEDIATE``) before the call reads anything, so every
        check the call makes is made on what it then writes over, and it
        commits at the end. A failure anywhere, the ``COMMIT`` itself
        included (a busy, full or failing disk), rolls back while the
        connection is still in the transaction and leaves this store owning
        nothing, so the next call begins its own. A nested entry (a
        mutating call inside another's, or inside a `batch`) joins the
        owner's transaction under a savepoint: what it writes commits with
        the owner, and its own failure takes back only what it wrote, so a
        caller that catches it goes on from where it stood.

        Ownership is this store's depth counter, never the connection's
        ``in_transaction``: a transaction a failed rollback left open would
        read as one to join. The owner finds such a residue at its entry
        and rolls it back first (`_clear_residue`). The head checkpoint
        moves once, after the owner's commit, to the last row that commit
        holds, and a commit that changed a record counts in `commits`."""
        conn = self._conn
        if self._tx_depth:
            yield from self._joined(conn)
            return
        if conn.in_transaction:
            self._clear_residue(conn)
        self._last_appended = None
        self._tx_first_seq = None
        self._tx_records = False
        self._tx_returns = {}
        # BEGIN before the depth is set: a BEGIN that fails (the busy wait
        # against another writer ran out) leaves this store owning nothing,
        # and the next call begins its own transaction.
        conn.execute("BEGIN IMMEDIATE")
        self._tx_depth = 1
        try:
            if not self._version_readback:
                from .store_versions import require_current_writer

                require_current_writer(conn, self._path)
            yield conn
            self._require_open(conn)
            self._flush_returns(conn)
            conn.execute("COMMIT")
        except BaseException:
            self.taken_back += 1
            self._roll_back(conn)
            raise
        finally:
            self._tx_depth = 0
            self._tx_returns = {}
        if self._tx_records:
            self.commits += 1
        self._move_head()

    def _clear_residue(self, conn: sqlite3.Connection) -> None:
        """Roll back a transaction no call on this store owns: with no
        entry open (depth 0), one the connection is still inside is what a
        failed rollback left (`_roll_back`), and it holds the write lock
        against every other writer. Logged once per process
        (`note_residue`). A rollback that fails again raises, and the call
        that found the residue fails with it."""
        note_residue(f"the connection to store {self._path}", "it was rolled back")
        conn.execute("ROLLBACK")

    def _joined(self, conn: sqlite3.Connection) -> Iterator[sqlite3.Connection]:
        """The nested entry of `_transaction`: a savepoint inside the
        owner's transaction, released on success and rolled back to on
        failure, with the last appended row put back to what it was so the
        head never names a row the rollback took away."""
        self._require_open(conn)
        name = f"nested_{self._tx_depth}"
        appended, first = self._last_appended, self._tx_first_seq
        records = self._tx_records
        returns = dict(self._tx_returns)
        conn.execute(f"SAVEPOINT {name}")
        self._tx_depth += 1
        try:
            yield conn
            conn.execute(f"RELEASE {name}")
        except BaseException:
            self.taken_back += 1
            self._last_appended, self._tx_first_seq = appended, first
            self._tx_records = records
            self._tx_returns = returns
            if conn.in_transaction:
                try:
                    conn.execute(f"ROLLBACK TO {name}")
                    conn.execute(f"RELEASE {name}")
                except sqlite3.Error as exc:
                    log.warning(
                        "store %s: a nested write could not be taken back (%s); "
                        "the owner's transaction is rolled back with it",
                        self._path,
                        exc,
                    )
                    self._roll_back(conn)
            raise
        finally:
            self._tx_depth -= 1

    def _require_open(self, conn: sqlite3.Connection) -> None:
        """Refuse to go on in a transaction SQLite has already rolled back.
        An error inside one (a full disk, an I/O error, an interrupt) can
        end it, and a caller that caught that error would otherwise go on
        writing in autocommit, each statement landing on its own."""
        if not conn.in_transaction:
            raise sqlite3.OperationalError(
                f"the write transaction on store {self._path} was rolled back "
                f"by an error inside it; nothing it wrote was kept"
            )

    def _roll_back(self, conn: sqlite3.Connection) -> None:
        """Roll back the owner's transaction while the connection is still
        in it. One SQLite has already rolled back needs nothing. A rollback
        that fails is logged and the caller's own error goes on: the
        connection then holds a transaction nobody owns, which the next
        call on it rolls back first (`_clear_residue`), the daemon's
        workers close and reopen before their next job (`daemon._Workers`)
        and a process that ends closes."""
        if not conn.in_transaction:
            return
        try:
            conn.execute("ROLLBACK")
        except sqlite3.Error as exc:
            log.warning("store %s: rollback failed: %s", self._path, exc)

    @contextlib.contextmanager
    def batch(self) -> Iterator[Store]:
        """One transaction around many mutations: everything put or
        deleted inside the block commits together or not at all, and the
        head checkpoint moves once, at the commit. A migration runs in
        one, so a failure part way leaves the store as it was. A batch
        opened while a transaction is already open on this store joins it
        (`_transaction`), as a mutating call does."""
        with self._transaction():
            yield self

    def _in_chunks(self, items: Sequence[_T], apply: Callable[[_T], None]) -> None:
        """Apply `apply` to each of `items` in write transactions (chunks)
        of their own, so a long run (a prune, a scope rename over every
        record) leaves other writers, the daemon's hooks and tools among
        them, a way in. A chunk takes items until `CHUNK_HOLD_SECONDS`
        have passed, commits, and the run sleeps `CHUNK_YIELD_SECONDS`
        with the lock free before the next (`_yield_between_chunks`).
        `apply` decides each item again under its chunk's lock, since
        another writer may change it between chunks. No items takes no
        lock. Inside a transaction a caller already holds, every item goes
        into that one.

        A chunk that fails rolls back alone: the chunks before it stay
        committed, and the items after it are not tried. What `apply`
        decides on is still in the store for those, so running the same
        call again finishes the run."""
        if self._tx_depth:
            for item in items:
                apply(item)
            return
        done = 0
        while done < len(items):
            with self._transaction():
                started = time.monotonic()
                while done < len(items):
                    apply(items[done])
                    done += 1
                    if time.monotonic() - started >= CHUNK_HOLD_SECONDS:
                        break
            if done < len(items):
                self._yield_between_chunks()

    def _yield_between_chunks(self) -> None:
        """The pause between two chunks of `_in_chunks`, the write lock
        free, so a writer waiting in its busy handler takes it
        (`CHUNK_YIELD_SECONDS`)."""
        time.sleep(CHUNK_YIELD_SECONDS)

    def _move_head(self) -> None:
        appended = self._last_appended
        if appended is not None:
            try:
                self._keyring.write_head(seq=appended.seq, mac=appended.mac)
            except OSError as exc:
                log.warning("head checkpoint for %s not written: %s", self._path, exc)

    def _append(
        self,
        conn: sqlite3.Connection,
        kind: str,
        payload: Mapping[str, Any],
        *,
        session: str | None,
        ts: str | None = None,
    ) -> LogRow:
        if self._key is None:
            if not self._version_readback:
                # In the words the open read the key's state in (`key_state`).
                raise StoreKeylessError(self.key_state.refusal(self._path))
            # A read that records as it goes, in a transaction that is
            # rolled back at its end (`store_versions.writes_rolled_back`):
            # no row it appends is ever kept, so it is signed with none.
            return append_row(
                conn, key=b"", kind=kind, payload=payload, session=session, ts=ts
            )
        if self._tx_depth:
            # A caller may have caught the error that ended the transaction.
            self._require_open(conn)
        # Meta read again under the write lock: a rekey another connection
        # committed since this one opened names the key to sign with.
        key = _signing_key(conn, self._keyring, self._path, self._key)
        if key != self._key:
            self._key = key
            self._key_state = KeyState(
                KEY_PRESENT, self._keyring, self._path, fingerprint(key), key=key
            )
            self._forget_segments()
        row = append_row(
            conn, key=self._key, kind=kind, payload=payload, session=session, ts=ts
        )
        self._last_appended = row
        if self._tx_first_seq is None:
            self._tx_first_seq = row.seq
        return row

    def _mutate(
        self,
        conn: sqlite3.Connection,
        kind: str,
        payload: Mapping[str, Any],
        *,
        session: str | None,
    ) -> LogRow:
        """Log a mutation and apply it, inside the caller's transaction.
        The row is appended first so the record it puts can carry the
        row's MAC. A record put or deleted names each record it may bring
        back into force, and itself when it is removed, for the commit to
        mark or unmark (`_flush_returns`, ENG-200)."""
        from .store_native import prepare_mutation

        payload = prepare_mutation(conn, kind, payload)
        state = _returned.before(conn, kind, payload)
        row = self._append(conn, kind, payload, session=session)
        _apply_mutation(conn, kind, payload, log_mac=row.mac)
        if kind in RECORD_MUTATION_KINDS:
            self._tx_records = True
        if kind == "memory_put":
            _ends.note_end(conn, payload, row.seq)
        if state is not None:
            for record_id in _returned.candidates(conn, kind, state):
                self._tx_returns.setdefault(record_id, (state.record_id, session))
            if not self._tx_depth:
                self._flush_returns(conn)
        return row

    def _flush_returns(self, conn: sqlite3.Connection) -> None:
        """Write the ``returned`` rows the transaction's record writes call
        for, once, after them (`store_returned.settle`): each named record
        that is active and that no active record supersedes is marked, and
        each that is no longer active, or that an active record supersedes
        again, loses its mark. Run last, so a
        record's own rows stay next to each other in the log, as the
        history reads them, and each record is judged as the transaction
        leaves it (a restore that puts a link back, say)."""
        pending, self._tx_returns = self._tx_returns, {}
        if not pending:
            return
        puts, deletes = _returned.settle(conn, pending)
        for mark, session in puts:
            self._mutate(conn, "returned_put", {"returned": mark}, session=session)
        for deletion, session in deletes:
            self._mutate(conn, "returned_delete", deletion, session=session)

    def mark_returned(
        self, record_id: str, *, via: str, session: str | None = None
    ) -> bool:
        """Mark the active record as come back into force through `via`
        where `_flush_returns` did not: an active record supersedes it
        still, but one its own project's sessions are not shown. Returns
        whether a mark was put."""
        with self._transaction() as tx:
            if not self.has_memory(record_id) or _returned.returned_rows(
                self, [record_id]
            ):
                return False
            mark = {
                "record_id": record_id,
                "via": via,
                "returned": isoformat_utc(datetime.now(timezone.utc)),
            }
            self._mutate(tx, "returned_put", {"returned": mark}, session=session)
        return True

    def settle_returns(self) -> None:
        """Write the ``returned`` rows of the open transaction now, for a
        caller inside it that reads or drops one of the change it made
        (`handlers.write_settle.decided`, whose last try is one transaction).
        Outside one each commit has written its own."""
        if self._tx_depth:
            with self._transaction() as tx:
                self._flush_returns(tx)

    def release_returned(self, record_id: str, *, session: str | None = None) -> bool:
        """Drop the record's ``returned`` mark (`store_returned`): a
        memory_update read it against the rules. Joins the caller's transaction, so the
        release commits with the change that read it. Returns whether a
        mark was there."""
        with self._transaction() as tx:
            if not _returned.returned_rows(self, [record_id]):
                return False
            self._mutate(
                tx, "returned_delete", {"record_id": record_id}, session=session
            )
        return True

    def returned_rows(
        self, ids: Iterable[str] | None = None
    ) -> dict[str, dict[str, str]]:
        """The ``returned`` marks of `ids` (every mark when None)."""
        return _returned.returned_rows(self, ids)

    def _home_row(
        self, record_id: str, kind: str, home: RecordHome | None
    ) -> dict[str, Any] | None:
        """The ``homes`` row a put writes beside its record, or None: no
        home given, or the record already has this very home. A record's
        home is written once (design 1); a put that names another home for
        a homed record raises ValueError before anything is written."""
        if home is None:
            return None
        project, checkout, rule = home
        if not isinstance(project, str) or not project:
            raise ValueError("a home names a project (or global)")
        if not isinstance(rule, str) or not rule:
            raise ValueError("a home names the rule that decided it")
        existing = self._conn.execute(
            "SELECT project, checkout, rule FROM homes WHERE record_id = ?",
            (record_id,),
        ).fetchone()
        if existing is not None:
            if (existing["project"], existing["checkout"], existing["rule"]) == (
                project,
                checkout,
                rule,
            ):
                return None
            raise ValueError(f"{record_id} already has a home; a home is written once")
        return {
            "record_id": record_id,
            "kind": kind,
            "project": project,
            "checkout": checkout,
            "rule": rule,
            "decided": isoformat_utc(datetime.now(timezone.utc)),
        }

    # Records, standing answers and tombstones (store_records.py).
    put_memory = _records.put_memory
    _put_memory = _records._put_memory
    _put_restored = _records._put_restored
    _relink = _records._relink
    _put_relinked = _records._put_relinked
    _standing_row = staticmethod(_records._standing_row)
    put_standing = _records.put_standing
    standing_rows = _records.standing_rows
    body_of = _records.body_of
    get_memory = _records.get_memory
    has_memory = _records.has_memory
    get_many = _records.get_many
    iter_memories = _records.iter_memories
    iter_memory_rows = _records.iter_memory_rows
    memory_ids = _records.memory_ids
    count_memories = _records.count_memories
    has_memories = _records.has_memories
    filename_for = _records.filename_for
    tombstone = _records.tombstone
    put_tombstone = _records.put_tombstone
    get_tombstone = _records.get_tombstone
    tombstone_links = _records.tombstone_links
    iter_tombstones = _records.iter_tombstones
    iter_tombstone_rows = _records.iter_tombstone_rows
    count_tombstones = _records.count_tombstones
    restore = _records.restore
    delete_tombstone = _records.delete_tombstone
    _require_row = staticmethod(_records._require_row)
    write = _records.write
    update = _records.update
    mark_verified = _records.mark_verified
    record_corroboration = _records.record_corroboration
    _corroborated = staticmethod(_records._corroborated)
    _active_or_raise = _records._active_or_raise
    load_one = _records.load_one
    show = _records.show
    load_many = _records.load_many
    light_many = _records.light_many
    light_by_ids = _records.light_by_ids
    texts_of = _records.texts_of
    ids_scoped = _records.ids_scoped
    records_linking_to = _records.records_linking_to
    standing_candidate_ids = _records.standing_candidate_ids
    load_all = _records.load_all
    iter_active = _records.iter_active
    list_summaries = _records.list_summaries
    load_tombstones = _records.load_tombstones
    list_tombstones = _records.list_tombstones
    load_tombstone = _records.load_tombstone
    restore_trimmed = _records.restore_trimmed
    rename_scope = _records.rename_scope
    prune_tombstones = _records.prune_tombstones

    # Forgetting: a removal nothing keeps (store_forget.py).
    forget = _forget.forget
    forget_pruned = _forget.forget_pruned

    # The digest of the records, which a write reads in their place
    # (store_digest.py).
    digest_mark = _digest.digest_mark
    digest_sync = _digest.digest_sync
    digest_memo = _digest.digest_memo
    digest_candidates = _digest.digest_candidates
    digest_shares = _digest.digest_shares
    digest_tokens_of = _digest.digest_tokens_of
    digest_scope_groups = _digest.digest_scope_groups
    digest_admission_rows = _digest.digest_admission_rows
    digest_ambient_ids = _digest.digest_ambient_ids
    digest_unanswered_ids = _digest.digest_unanswered_ids
    digest_unanswered_shas = _digest.digest_unanswered_shas
    light_records = _digest.light_records
    bodies_of = _digest.bodies_of

    # The episode journal (store_journal.py).
    put_episode = _journal.put_episode
    get_episode = _journal.get_episode
    iter_episodes = _journal.iter_episodes
    count_episodes = _journal.count_episodes
    delete_episode = _journal.delete_episode
    write_episode = _journal.write_episode
    write_floor = _journal.write_floor
    episodes_by_session = _journal.episodes_by_session
    episodes_by_swarm = _journal.episodes_by_swarm
    episode_session_ids = _journal.episode_session_ids
    prunable_episode_sessions = _journal.prunable_episode_sessions
    prune_episode_sessions = _journal.prune_episode_sessions
    episode_volume = _journal.episode_volume

    # Verifications, conflicts, imports and quarantine (store_tables.py).
    put_verification = _tables.put_verification
    verifications_for = _tables.verifications_for
    delete_verification = _tables.delete_verification
    put_conflict = _tables.put_conflict
    list_conflicts = _tables.list_conflicts
    delete_conflict = _tables.delete_conflict
    put_import = _tables.put_import
    list_imports = _tables.list_imports
    delete_import = _tables.delete_import
    put_quarantine = _tables.put_quarantine
    list_quarantine = _tables.list_quarantine
    delete_quarantine = _tables.delete_quarantine

    # -- membership (design 8.5) --------------------------------------------
    #
    # The membership tables' rows are `store_membership`'s (bound below);
    # the store id of design 8.7 stays here as a property. Nothing in the
    # store decides membership: the model (`membership.py` and its
    # family) is the rule.

    @property
    def in_batch(self) -> bool:
        """Whether a write transaction is open on this store: a `batch`,
        or a mutating call's own (`_transaction`). Whatever is written
        now commits with it."""
        return bool(self._tx_depth)

    @property
    def membership_store_id(self) -> str:
        """The store id of design 8.7: what exports carry and what, beside
        the machine id, keys a machine at sync and import."""
        row = self._conn.execute(
            "SELECT value FROM meta WHERE key = ?", (MEMBERSHIP_STORE_ID,)
        ).fetchone()
        if row is None:
            raise RuntimeError(f"store {self._path} carries no membership store id")
        return str(row[0])

    # The membership tables (store_membership.py).
    put_membership = _membership.put_membership
    delete_membership = _membership.delete_membership
    record_membership = _membership.record_membership
    membership_rows = _membership.membership_rows
    next_membership_id = _membership.next_membership_id
    next_membership_number = _membership.next_membership_number
    membership_log = _membership.membership_log
    committed_seq = _membership.committed_seq
    wrote_record = _membership.wrote_record
    reissue_membership_store_id = _membership.reissue_membership_store_id

    # Telemetry, the event reads and the log (store_events.py).
    record_event = _events.record_event
    import_event = _events.import_event
    imported_event_keys = _events.imported_event_keys
    iter_events = _events.iter_events
    record_migration = _events.record_migration
    record_capture = _events.record_capture
    capture_rows = _events.capture_rows
    events_of_kinds = _events.events_of_kinds
    # The outside-input label's read (outside_input.py): the records of
    # `ids` whose ``outside_input`` row has no confirmation after it.
    outside_withheld = _outside.withheld
    # The last day a memory holds (store_ends.py).
    ends_of = _ends.ends_of
    ended_ids = _ends.ended_ids
    session_events_of_kinds = _events.session_events_of_kinds
    events_known_to = _events.events_known_to
    events_after = _events.events_after
    body_at = _events.body_at
    events_since = _events.events_since
    _window_floor = _events._window_floor
    iter_events_backward = _events.iter_events_backward
    iter_events_by_stamp_backward = _events.iter_events_by_stamp_backward
    log_rows = _events.log_rows
    # The check of the log and of the tables against it (store_fold.py).
    refold = _fold.refold
    log_verify = _fold.log_verify

    # The search seams and the document frequency memo (store_index.py).
    query_candidates = _index.query_candidates
    ranked_rows = _index.ranked_rows
    ranked_admitted_rows = _index.ranked_admitted_rows
    admitted_rows = _index.admitted_rows
    admitted_share = _index.admitted_share
    newest_rows = _index.newest_rows
    rows_updated_since = _index.rows_updated_since
    index_spelled_here = _index.index_spelled_here
    links_for_many = _index.links_for_many
    inbound_links = _index.inbound_links
    _memory_head = _index._memory_head
    _memoised_document_frequencies = _index._memoised_document_frequencies
    _keep_doc_freqs = staticmethod(_index._keep_doc_freqs)
    declared_scopes = _index.declared_scopes
    pending_conflict_pairs = _index.pending_conflict_pairs
    open_conflict_pairs = _index.open_conflict_pairs
    contradicted_at = _index.contradicted_at
    renewed_at = _index.renewed_at
    negative_uses = _index.negative_uses

    # Provenance and trust (store_provenance.py).
    provenance_for = _provenance.provenance_for
    _segment_for = _provenance._segment_for
    _origin_broken = _provenance._origin_broken
    _pointer_verified = _provenance._pointer_verified
    trust_rows = _provenance.trust_rows
    unaccounted_ids = _provenance.unaccounted_ids
    logged_instead = _provenance.logged_instead
    is_planted = _provenance.is_planted
    provenance_counts = _provenance.provenance_counts
    links_with_status = _provenance.links_with_status
    episode_provenance = _provenance.episode_provenance

    # -- the reads the index used to serve ----------------------------------------

    def document_frequencies(
        self,
        terms: Sequence[str],
        *,
        admit: Callable[[list[str], str | None, Actor | None], bool],
        memoised: bool = False,
    ) -> tuple[int, dict[str, int], dict[str, int]] | None:
        """Document frequencies for `terms` over the admitted collection,
        the v8 index's `corpus_document_frequencies`: `(size, body_df,
        scope_df)`, where `admit` is the search's own admission predicate
        over `(scopes, home project, actor)` (the project the record's
        ``homes`` row names, read in the same query; None for a record
        with none) so the denominator is the ranked set. None when no term
        or no admitted document. With `memoised`,
        the rows' admission inputs and the terms' hits come from the
        store's document frequency memo (`_DOC_FREQS`), read again only
        after a memory changed; the answer is the same."""
        unique = sorted({t for t in terms if t})
        if not unique:
            return None
        if memoised and not (self._tx_depth or self._conn.in_transaction):
            found = self._memoised_document_frequencies(unique, admit)
            return None if found is None else found[:3]
        admitted: set[str] = set()
        for row in self._conn.execute(_ADMISSION_INPUTS):
            client = row["actor_client"]
            model = row["actor_model"]
            actor = (
                Actor(client=client, model=model)
                if (client is not None or model is not None)
                else None
            )
            scopes = _load_json(row["scopes_json"], None)
            if not isinstance(scopes, list):
                continue
            if admit(list(scopes), row["home_project"], actor):
                admitted.add(str(row["id"]))
        if not admitted:
            return None

        def ids_matching(match_expr: str) -> set[str]:
            return {
                str(r["id"])
                for r in self._conn.execute(
                    "SELECT m.id AS id FROM memories m "
                    "JOIN memories_fts f ON f.rowid = m.rowid "
                    "WHERE memories_fts MATCH ?",
                    (match_expr,),
                )
            }

        body_df: dict[str, int] = {}
        scope_df: dict[str, int] = {}
        for term in unique:
            quoted = '"' + term.replace('"', '""') + '"'
            body_hits = ids_matching(f"body_fts : {quoted}") & admitted
            any_hits = ids_matching(quoted) & admitted
            if body_hits:
                body_df[term] = len(body_hits)
            if any_hits:
                scope_df[term] = len(any_hits)
        return len(admitted), body_df, scope_df

    def ranking_statistics(
        self,
        terms: Sequence[str],
        *,
        admit: Callable[[list[str], str | None, Actor | None], bool],
    ) -> tuple[int, dict[str, int], dict[str, int], float | None] | None:
        """What a ranking prices its BM25 leg with, over the collection
        `admit` admits: `document_frequencies(terms, admit=admit,
        memoised=True)` and, fourth, the average BM25 length of the
        admitted records (`search_bm25.compute_idf`'s ``avgdl`` over that
        collection), read from the digest. The average is None where the
        digest did not answer (a store this open may not write, a digest
        not built yet) and inside a transaction; the ranking then takes
        the average of the pool it was handed."""
        unique = sorted({t for t in terms if t})
        if not unique:
            return None
        if self._tx_depth or self._conn.in_transaction:
            found = self.document_frequencies(unique, admit=admit)
            return None if found is None else (*found, None)
        return self._memoised_document_frequencies(unique, admit)

    def _read_doc_freq_inputs(self, head: tuple[int, str]) -> _DocFreqInputs:
        """Every memory row's admission inputs, as the uncached
        `document_frequencies` reads them, grouped by equal inputs. Read
        from the digest's rows with each row's BM25 length where the
        digest answers (`Store.digest_admission_rows`), and from the
        memory rows, with no lengths, where it does not."""
        index: dict[int, int] = {}
        grouped: dict[
            tuple[Any, ...], tuple[list[str], str | None, Actor | None, list[int]]
        ] = {}
        totals: dict[tuple[Any, ...], int] = {}
        numbers: dict[tuple[Any, ...], int] = {}
        group_of = array("i")
        length_of = array("q")
        digest = self.digest_admission_rows()
        rows: Iterable[tuple[int, str, str | None, str | None, str | None, int]]
        if digest is not None:
            rows = digest
        else:
            rows = (
                (
                    int(row["rid"]),
                    str(row["scopes_json"]),
                    row["home_project"],
                    row["actor_client"],
                    row["actor_model"],
                    0,
                )
                for row in self._conn.execute(_ADMISSION_INPUTS)
            )
        for rid, scopes_text, home_project, client, model, length in rows:
            scopes = _load_json(scopes_text, None)
            if not isinstance(scopes, list):
                continue
            position = len(index)
            index[rid] = position
            group_key = (scopes_text, home_project, client, model)
            group = grouped.get(group_key)
            if group is None:
                actor = (
                    Actor(client=client, model=model)
                    if (client is not None or model is not None)
                    else None
                )
                group = (list(scopes), home_project, actor, [])
                grouped[group_key] = group
                totals[group_key] = 0
                numbers[group_key] = len(numbers)
            group[3].append(position)
            totals[group_key] += length
            group_of.append(numbers[group_key])
            length_of.append(length)
        return _DocFreqInputs(
            head=head,
            groups=tuple(
                (scopes, home_project, actor, _row_mask(positions, len(index)))
                for scopes, home_project, actor, positions in grouped.values()
            ),
            index=index,
            terms=OrderedDict(),
            lengths=tuple(totals.values()) if digest is not None else None,
            keys=tuple(grouped),
            group_of=group_of,
            length_of=length_of,
        )

    def _term_masks(self, term: str, inputs: _DocFreqInputs) -> tuple[int, int]:
        """The rows of `inputs` whose body matches `term`, and whose body
        or scopes do. Each is read from the FTS table alone, by row
        number: a phrase matches inside one column, so the rows matching
        in either column are the rows the unfiltered query finds."""

        def rows_matching(match_expr: str) -> int:
            positions = []
            for (rid,) in self._conn.execute(
                "SELECT rowid FROM memories_fts WHERE memories_fts MATCH ?",
                (match_expr,),
            ):
                position = inputs.index.get(int(rid))
                if position is not None:
                    positions.append(position)
            return _row_mask(positions, len(inputs.index))

        quoted = '"' + term.replace('"', '""') + '"'
        in_body = rows_matching(f"body_fts : {quoted}")
        return in_body, in_body | rows_matching(f"scopes_fts : {quoted}")

    def scope_counts(
        self, *, admit: Callable[[list[str], str | None], bool]
    ) -> tuple[int, dict[str, int]]:
        """How many admitted memories there are and how many carry each
        scope, without reading a body. `admit` reads the scopes and the
        project the record's ``homes`` row names (None for none), joined
        in the one query."""
        total = 0
        counts: dict[str, int] = {}
        for row in self._conn.execute(
            "SELECT m.scopes_json AS scopes_json, h.project AS home_project "
            "FROM memories m LEFT JOIN homes h ON h.record_id = m.id"
        ):
            scopes = _load_json(row["scopes_json"], None)
            if not isinstance(scopes, list):
                continue
            if not admit(list(scopes), row["home_project"]):
                continue
            total += 1
            for scope in scopes:
                counts[scope] = counts.get(scope, 0) + 1
        return total, counts

    def scopes_for(self, ids: Sequence[str]) -> dict[str, list[str]]:
        """The scopes of each active record among `ids`, by id, read in
        batched ``IN`` queries without loading a record. An id that names
        no active record is absent."""
        wanted = list(dict.fromkeys(str(i) for i in ids))
        out: dict[str, list[str]] = {}
        for start in range(0, len(wanted), 500):
            chunk = wanted[start : start + 500]
            marks = ", ".join(["?"] * len(chunk))
            for row in self._conn.execute(
                f"SELECT id, scopes_json FROM memories WHERE id IN ({marks})",
                chunk,
            ):
                scopes = _load_json(row["scopes_json"], None)
                out[str(row["id"])] = (
                    [str(s) for s in scopes] if isinstance(scopes, list) else []
                )
        return out

    def category_rows(
        self,
        *,
        category: str,
        admit: Callable[[list[str], str | None], bool],
    ) -> list[str]:
        """The ids of admitted memories in `category`, in id order; `admit`
        reads the scopes and the home project as `scope_counts` does."""
        out: list[str] = []
        for row in self._conn.execute(
            "SELECT m.id AS id, m.scopes_json AS scopes_json, "
            "h.project AS home_project "
            "FROM memories m LEFT JOIN homes h ON h.record_id = m.id "
            "WHERE m.category = ? ORDER BY m.id",
            (category,),
        ):
            scopes = _load_json(row["scopes_json"], None)
            if not isinstance(scopes, list):
                continue
            if admit(list(scopes), row["home_project"]):
                out.append(str(row["id"]))
        return out

    def brief_rows(
        self,
        *,
        admit: Callable[[list[str], str | None], bool],
        provenance: Collection[str],
        exclude_category: str | None = None,
    ) -> list[str]:
        """The ids of memories newest ``updated`` first (id breaking a tie):
        stored label in `provenance`, category other than
        `exclude_category` (any category when None), home admitted
        by `admit`, which reads the record's scopes and the project its
        ``homes`` row names (None for a record with none) as `scope_counts`
        does (a global record's admission reads the projects its scopes
        name), joined in the one query. Never reads a body. The stored label is a pre-filter
        only: the caller re-reads the verified one (`trust_rows`), which a
        failed pointer turns into ``unaccounted``."""
        labels = sorted(set(provenance))
        if not labels:
            return []
        placeholders = ",".join("?" * len(labels))
        category = (
            ""
            if exclude_category is None
            else "AND (m.category IS NULL OR m.category != ?) "
        )
        params: tuple[str, ...] = (
            tuple(labels) if exclude_category is None else (*labels, exclude_category)
        )
        out: list[str] = []
        for row in self._conn.execute(
            "SELECT m.id AS id, m.scopes_json AS scopes_json, "
            "h.project AS home_project FROM memories m "
            "LEFT JOIN homes h ON h.record_id = m.id "
            f"WHERE m.provenance IN ({placeholders}) "
            f"{category}"
            "ORDER BY m.updated DESC, m.id DESC",
            params,
        ):
            scopes = _load_json(row["scopes_json"], None)
            if admit(
                list(scopes) if isinstance(scopes, list) else [], row["home_project"]
            ):
                out.append(str(row["id"]))
        return out

    # -- reopen and the event row decoder ------------------------------------

    def reopen(self, *, busy_timeout: float | None = None) -> Store:
        """Another connection to this store, for another thread: SQLite
        binds a connection to the thread that opened it, so a worker
        thread reads and records through its own. The same key directory,
        and never a rekey: a store this process opened without its key
        stays unable to mutate on the new connection too, and so does one
        whose key ring belongs to another store file. The set of
        memory ids a refold found unaccounted is shared, not copied, so a
        refold on either connection reaches the other, and so is
        ``strict_provenance``: a value the opener passed, or one this
        connection already read, is the new one's too. `busy_timeout` is
        the new connection's role's (`set_busy_timeout`); None keeps this
        connection's."""
        wait = self._busy_timeout if busy_timeout is None else busy_timeout
        other = Store.open(
            self._path,
            keys_dir=self._keyring.keys_dir,
            allow_rekey=False,
            strict_provenance=self._strict_provenance,
            read_only=self._read_only,
        )
        try:
            other.set_busy_timeout(wait)
        except BaseException:
            other.close()
            raise
        other._unaccounted_memory_ids = self._unaccounted_memory_ids
        if self._bound_elsewhere is not None:
            # The owner's open found the key ring bound to another store
            # file. A reader's open looks too, but reads the binding again,
            # and what it finds now (the bound file gone a moment, say) is
            # not this connection's owner's answer. Keep the key for
            # checking only, as the owner's connection does.
            if other._key is not None:
                other._read_key, other._key = other._key, None
            other._bound_elsewhere = self._bound_elsewhere
            other._key_state = self._key_state
        return other

    def _event_from_raw(self, raw: sqlite3.Row) -> dict[str, Any] | None:
        return _event_from_columns(
            str(raw["ts"]),
            None if raw["session"] is None else str(raw["session"]),
            str(raw["kind"]),
            raw["payload"],
        )

    # -- status --------------------------------------------------------------

    def status(self) -> dict[str, Any]:
        size = 0
        for sibling in (
            self._path,
            self._path.with_suffix(self._path.suffix + "-wal"),
        ):
            with contextlib.suppress(OSError):
                size += sibling.stat().st_size
        head = self._keyring.read_head()
        meta = self.meta()
        return {
            "path": str(self._path),
            "store_id": self._store_id,
            "schema_version": int(meta.get("schema_version", "0")),
            "engine_version": meta.get("engine_version"),
            "memories": self.count_memories(),
            "tombstones": self.count_tombstones(),
            "episodes": self.count_episodes(),
            "log_rows": int(
                self._conn.execute("SELECT COUNT(*) FROM log").fetchone()[0]
            ),
            "size_bytes": size,
            "key_fingerprint": meta.get("key_fingerprint"),
            "key_present": self._key is not None,
            "keys_dir": str(self._keyring.keys_dir),
            "head_seq": None if head is None else head.seq,
        }


# ---------------------------------------------------------------------------
# Per-request store resolution
# ---------------------------------------------------------------------------


class StoreSource(Protocol):
    """Where a request's store comes from. `ToolHandlers.for_request` asks
    this at every tool call; the shipped source returns one store for
    every request. A hosted, multi-tenant deployment replaces the
    policy behind this seam and nothing else."""

    def for_request(self, ctx: Any | None) -> Store: ...


class DefaultStoreSource:
    """The one-store policy: every request is served from the process
    store. `principal_of` exposes the attested caller a later policy
    would key on, resolved through `identity.bind`, the same binder the
    session registry uses."""

    def __init__(self, store: Store) -> None:
        self._store = store

    def for_request(self, ctx: Any | None) -> Store:
        return self._store

    def principal_of(self, ctx: Any | None) -> str | None:
        from . import identity

        return identity.bind(ctx).actor.principal


__all__ = [
    "Store",
    "DEFAULT_EPISODE_TTL_DAYS",
    "EpisodeVolume",
    "TrustRow",
    "FOLDED_TABLES",
    "IMPORTED",
    "IMPORTED_FROM_V8",
    "LOCAL",
    "MEMBERSHIP_EVENT_KINDS",
    "MEMBERSHIP_MUTATION_KINDS",
    "MEMBERSHIP_SCHEMA",
    "MEMBERSHIP_STORE_ID",
    "MEMBERSHIP_TABLES",
    "MUTATION_KINDS",
    "RecordHome",
    "StandingAnswer",
    "PROVENANCE_LABELS",
    "SCHEMA",
    "SCHEMA_VERSION",
    "STORE_FILENAME",
    "SYNCED",
    "UNACCOUNTED",
    "ConcurrentUpdateError",
    "DefaultStoreSource",
    "ForgottenError",
    "MemoryNotFoundError",
    "MemoryRow",
    "NotFoundError",
    "NotTombstonedError",
    "StoreSource",
    "store_path",
    "TombstoneRow",
    "TombstonedError",
    "UnaccountedError",
    "event_import_payload",
]
