"""The steps of ``store.Store.open`` once the store's file is connected.

``Store.open`` connects to the file, read-only for the read-only commands,
and hands the connection to ``_open_connected``. That reads meta and the
key's state and binds the store one of four ways: as its owner when the
key is present; as a reader (``_open_reader``) when the open may not rekey
or the key ring is bound to another file; as its owner reclaiming the log
when the key signs a segment of it; or under a new key, with a ``rekey``
row (``_open_rekeyed``). Why each, and what the owner's opener repairs, is
in ``Store.open``'s docstring. ``store`` imports this only when a store
is opened. The names ``store`` re-exports, and its ``log``, are read
through ``store`` when the steps run, so a patch on ``store`` reaches the
open; names ``store`` does not re-export come from their own modules.

The steps are apart from ``store`` so that splitting ``Store.open``
(ENG-97) keeps ``store`` under the package's 2,000-line bound (ENG-96).
"""

from __future__ import annotations

import sqlite3
from pathlib import Path
from typing import TYPE_CHECKING

from . import restore_rows
from . import store as _store
from .log import REKEY, KeyRing, KeyUnreadableError, fingerprint, is_cut_short
from .store_admission import StoreRefusedError
from .store_keys import (
    KeyState,
    _signs_a_segment,
    finish_rotation,
    pending_key_path,
)
from .store_schema import (
    SCHEMA_VERSION,
    _STORE_ID_PATTERN,
    check_versions,
)

#: How many times an owner's open reads the store and its key again when
#: another owner changed them while it waited for the write lock to rekey.
_REKEY_ATTEMPTS = 3

if TYPE_CHECKING:
    from .restore_lock import Closeable
    from .store import Store


def _open_connected(
    cls: type[Store],
    path: Path,
    conn: sqlite3.Connection,
    scratch: Path | None,
    *,
    keys_dir: Path | str | None,
    allow_rekey: bool,
    strict_provenance: bool | None,
    read_only: bool,
    hold: Closeable | None = None,
    attempt: int = 1,
) -> Store:
    """Read the connected store's meta and key and bind it as its owner, a reader or under a new key; takes the open's arguments and returns the store. `hold` is a read-only open's hold on the restore lock (`restore_lock.reading`), which the store keeps until it closes. The owner's open appends the ``store_restored`` row of any restore that could not (`restore_rows.settle`), after the origin anchor's upkeep."""
    meta = _store.read_store_meta(conn, path)
    store_id = meta.get("store_id")
    expected = meta.get("key_fingerprint")
    if not store_id or not expected:
        raise ValueError(f"{path} carries no store id or key fingerprint")
    if not _STORE_ID_PATTERN.fullmatch(store_id):
        raise ValueError(
            f"{path} carries a store id this build never writes "
            f"({store_id[:40]!r}); the key directory is searched by it, "
            f"so the store is not opened"
        )
    schema = int(meta.get("schema_version", "0"))
    if schema > SCHEMA_VERSION:
        raise ValueError(
            f"{path} is schema {schema}; this build reads up to {SCHEMA_VERSION}"
        )
    allow_rekey = check_versions(conn, path, meta, allow_rekey, keys_dir).writes
    if not read_only:
        _store._add_membership_tables(conn, path, meta)
    keyring = KeyRing(
        Path(keys_dir) if keys_dir is not None else _store.resolve_keys_dir(),
        store_id,
    )
    # The owner's opener first claims the key ring for this file
    # (`store_keys._claim_key_ring`): one that is bound to another
    # file still holding this store id is that file's, and this
    # open writes nothing to it or with it. A reader asks the same,
    # writing no binding, since a reader whose key matches would
    # sign with it too (`store_keys.key_state`).
    state = _store.key_state(keyring, path, expected, claim=allow_rekey, conn=conn)
    key, elsewhere = state.key, state.withheld
    matches = key is not None and fingerprint(key) == expected
    if state.state == _store.KEY_PRESENT:
        store = cls._bind(
            path,
            conn,
            keyring,
            key,
            store_id,
            strict_provenance=strict_provenance,
        )
        store._keep_copy(read_only, scratch, hold)
        if allow_rekey:
            store._close_foreign_tail()
            store._settle_origin()
            restore_rows.settle(store)
        return store
    if not allow_rekey or elsewhere is not None:
        return _open_reader(
            cls,
            path,
            conn,
            keyring=keyring,
            key=key,
            store_id=store_id,
            expected=expected,
            state=state,
            elsewhere=elsewhere,
            matches=matches,
            strict_provenance=strict_provenance,
            read_only=read_only,
            scratch=scratch,
            hold=hold,
        )
    segments = _store.chain_segments(
        conn, keyring=keyring, current_fingerprint=expected, current_key=key
    )
    if key is not None and _signs_a_segment(segments, key):
        store = cls._bind(
            path,
            conn,
            keyring,
            key,
            store_id,
            strict_provenance=strict_provenance,
        )
        store._reclaim(segments, meta_fingerprint=expected)
        store._settle_origin()
        restore_rows.settle(store)
        return store
    rekeyed = _open_rekeyed(
        cls,
        path,
        conn,
        keyring=keyring,
        key=key,
        store_id=store_id,
        expected=expected,
        strict_provenance=strict_provenance,
    )
    if rekeyed is not None:
        return rekeyed
    # Another owner rekeyed or reclaimed the store while this one waited
    # for the write lock: open again on what it committed.
    if attempt >= _REKEY_ATTEMPTS:
        raise RuntimeError(
            f"the key of store {path} changed under every one of "
            f"{_REKEY_ATTEMPTS} opens; open it again"
        )
    return _open_connected(
        cls,
        path,
        conn,
        scratch,
        keys_dir=keys_dir,
        allow_rekey=allow_rekey,
        strict_provenance=strict_provenance,
        read_only=read_only,
        hold=hold,
        attempt=attempt + 1,
    )


def _open_reader(
    cls: type[Store],
    path: Path,
    conn: sqlite3.Connection,
    *,
    keyring: KeyRing,
    key: bytes | None,
    store_id: str,
    expected: str,
    state: KeyState,
    elsewhere: Path | None,
    matches: bool,
    strict_provenance: bool | None,
    read_only: bool,
    scratch: Path | None,
    hold: Closeable | None,
) -> Store:
    """Bind the store for reading, keeping its key for checks where this machine has a history of it; returns the reader."""
    reader = cls._bind(
        path,
        conn,
        keyring,
        None,
        store_id,
        strict_provenance=strict_provenance,
    )
    reader._bound_elsewhere = elsewhere
    reader._key_state = state
    reader._keep_copy(read_only, scratch, hold)
    # Meta's fingerprint is only what the file says. When this
    # machine has a history of the store (its key ring holds
    # an origin anchor for it, or its key signs a segment of
    # the log, as the owner's opener, `_open_connected`, reads
    # it), an editor who pointed meta at another key must not
    # thereby switch the reads' checks off, which left a
    # planted record its stored label here while `log verify`
    # read the store tampered. The key is bound for checking
    # pointers, never for writing, and nothing is written to
    # set meta back. Binding it can only take a stored label
    # away: a row still verifies under its own segment's key.
    # An owner's open refused for a key ring bound elsewhere
    # checks under a key meta names too, as the bound store's
    # reads would.
    if key is not None and (
        matches
        or keyring.read_origin() is not None
        or _signs_a_segment(
            _store.chain_segments(
                conn,
                keyring=keyring,
                current_fingerprint=expected,
                current_key=key,
            ),
            key,
        )
    ):
        reader._read_key = key
    return reader


class _KeyMoved(Exception):
    """Under the write lock, meta's key or the key file is not what the
    open read before taking it: another owner rekeyed or reclaimed the
    store first (`_open_rekeyed`)."""


def _open_rekeyed(
    cls: type[Store],
    path: Path,
    conn: sqlite3.Connection,
    *,
    keyring: KeyRing,
    key: bytes | None,
    store_id: str,
    expected: str,
    strict_provenance: bool | None,
) -> Store | None:
    """Replace the store's key with a new one and append the rekey row naming both; returns the store bound under the new key, or None when another owner changed the key while this one waited for the write lock (the caller opens again on what it wrote).

    The decision to rekey was made on reads taken before the write lock.
    Under it meta and the key file are read again, and the segment map
    with them: an owner that rekeyed first is seen here, and this open
    writes nothing (ENG-416). The new key is written to the pending key
    file (`store_keys.pending_key_path`) and made current only after the
    commit, by `store_keys.finish_rotation`, which keeps the old key under
    its fingerprint first. So a failed commit leaves the key ring as it
    was (a pending key meta does not name signs nothing), and a kill after
    the commit is finished by the next open's `key_state`, as a rotation
    is. The origin anchor, where this machine's history of the store
    begins when no anchor names an earlier row, is written before the
    commit, so a kill after it cannot leave the next open to anchor an
    earlier segment (`Store._settle_origin`); an anchor this open wrote is
    taken back if the commit fails, and one a killed rekey left on a row
    that was never committed is dropped (`_drop_unborn_origin`)."""
    store = cls._bind(
        path, conn, keyring, None, store_id, strict_provenance=strict_provenance
    )
    pending = pending_key_path(keyring)
    anchored = False
    try:
        with store._transaction() as tx:
            row = tx.execute(
                "SELECT value FROM meta WHERE key = 'key_fingerprint'"
            ).fetchone()
            if row is None or str(row[0]) != expected or keyring.load_current() != key:
                raise _KeyMoved
            segments = _store.chain_segments(
                tx, keyring=keyring, current_fingerprint=expected, current_key=key
            )
            if key is not None and _signs_a_segment(segments, key):
                raise _KeyMoved
            # The key that signed the chain's last segment, as the log
            # names it: the rekey row records what it replaced, and meta
            # is only what the file says.
            previous = segments[-1].key_fingerprint if segments else expected
            if key is not None:
                _require_retirable(keyring, key, path)
            _drop_unborn_origin(keyring, tx, pending, expected, path)
            new_key = keyring.create_key_at(pending)
            store._key = new_key
            store._key_state = KeyState(
                _store.KEY_PRESENT, keyring, path, fingerprint(new_key), key=new_key
            )
            tx.execute(
                "UPDATE meta SET value = ? WHERE key = 'key_fingerprint'",
                (fingerprint(new_key),),
            )
            rekeyed = store._append(
                tx,
                REKEY,
                {"old_fingerprint": previous, "new_fingerprint": fingerprint(new_key)},
                session=None,
            )
            if keyring.read_origin() is None:
                try:
                    anchored = keyring.write_origin(
                        seq=rekeyed.seq,
                        mac=rekeyed.mac,
                        key_fingerprint=fingerprint(new_key),
                    )
                except OSError as exc:
                    # `_take_over_origin` tries again after the commit.
                    _store.log.warning(
                        "origin anchor for %s not written: %s", path, exc
                    )
    except _KeyMoved:
        return None
    except BaseException:
        if anchored:
            keyring.replace_origin(None)
        raise
    store._forget_segments()
    if finish_rotation(keyring, path, fingerprint(new_key)) is None:
        _store.log.warning(
            "store %s: the new key %s is committed but kept at %s; the next "
            "open makes it the current key",
            path,
            fingerprint(new_key)[:16],
            pending,
        )
    _store.log.warning(
        "store %s was opened without its key (fingerprint %s); a new key "
        "%s was written and the log rekeyed",
        path,
        previous[:16],
        fingerprint(new_key)[:16],
    )
    store._take_over_origin(rekeyed)
    restore_rows.settle(store)
    return store


def _require_retirable(keyring: KeyRing, key: bytes, path: Path) -> None:
    """Refuse, before anything is written, a rekey whose old key cannot be
    kept under its fingerprint because the retired name holds another key
    (`KeyRing.retire_current`): `StoreRefusedError`, which every opener
    reports in its one line."""
    target = keyring.retired_path(fingerprint(key))
    try:
        held = target.read_bytes()
    except FileNotFoundError:
        return
    except OSError as exc:
        raise KeyUnreadableError(target, exc) from exc
    if held != key and not is_cut_short(held):
        raise StoreRefusedError(
            path,
            f"its key cannot be replaced: {target}, where the key in hand would "
            "be kept, holds another key; move that file aside and open the store "
            "again",
        )


def _drop_unborn_origin(
    keyring: KeyRing,
    conn: sqlite3.Connection,
    pending: Path,
    expected: str,
    path: Path,
) -> None:
    """Remove an origin anchor a rekey wrote before a commit that never
    happened (a kill between the two): it names a row past the log's end,
    under the pending key the same rekey wrote, which meta does not name.
    Only such an anchor is removed; every other one stays where it is."""
    origin = keyring.read_origin()
    if origin is None or origin.key_fingerprint is None:
        return
    try:
        held = pending.read_bytes()
    except OSError:
        return
    if (
        fingerprint(held) != origin.key_fingerprint
        or origin.key_fingerprint == expected
    ):
        return
    last = conn.execute("SELECT MAX(seq) FROM log").fetchone()[0]
    if last is not None and origin.seq <= int(last):
        return
    keyring.replace_origin(None)
    _store.log.warning(
        "store %s: the origin anchor at seq %d named a row a rekey never "
        "committed; it is removed",
        path,
        origin.seq,
    )
